#!/usr/bin/env python3
"""A throwaway feasibility probe, not part of the app: can a small
out-of-process WebKitGTK window log in to a sound site, render its sound
pages and route the site's own downloads into one inbox folder that
Slimphonic's Samples tab could watch?

Uses only what a desktop distro already ships (PyGObject, GTK 3,
WebKit2GTK 4.1); nothing is bundled and the app never links GTK.

    python3 -I web_sounds.py                    # the window: tabs, downloads strip
    python3 -I web_sounds.py --probe URL OUT.png  # load, wait, snapshot, exit

Each finished download prints one JSON line on stdout
({"event": "downloaded", "site": ..., "path": ...}): the whole protocol a
host would need. Every finished file is also a drag source (text/uri-list)
in the strip at the bottom, so it can be dropped on any XDND target.
"""

import json
import os
import sys
from pathlib import Path
from urllib.parse import urlparse

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gdk, GLib, Gtk, WebKit2  # noqa: E402

SITES = [
    ("Splice", "https://splice.com/sounds"),
    ("BandLab", "https://www.bandlab.com/sounds"),
    ("Freesound", "https://freesound.org/"),
]
# WebKitGTK's own user agent says "Linux"; a site that only tests for a
# desktop Safari or Chrome gets one. Off by default, the probe reports both.
SAFARI_UA = (
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 "
    "(KHTML, like Gecko) Version/18.0 Safari/605.1.15"
)

DATA_DIR = Path(GLib.get_user_data_dir()) / "slimphonic" / "web_sounds"
INBOX = Path(os.environ.get("SLIMPHONIC_SOUNDS_INBOX", Path.home() / "Samples" / "Inbox"))


def emit(event, **fields):
    print(json.dumps({"event": event, **fields}), flush=True)


def site_of(uri):
    host = urlparse(uri or "").hostname or ""
    for name, url in SITES:
        if host.endswith(urlparse(url).hostname.removeprefix("www.")):
            return name
    return "Other"


def make_context():
    """One context for every tab, so a login on one page holds for all of
    them and survives a restart (cookies in SQLite under DATA_DIR)."""
    manager = WebKit2.WebsiteDataManager(
        base_data_directory=str(DATA_DIR / "data"),
        base_cache_directory=str(DATA_DIR / "cache"),
    )
    context = WebKit2.WebContext(website_data_manager=manager)
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    context.get_cookie_manager().set_persistent_storage(
        str(DATA_DIR / "cookies.sqlite"), WebKit2.CookiePersistentStorage.SQLITE
    )
    return context


def make_view(context, ua_override):
    view = WebKit2.WebView(web_context=context)
    settings = view.get_settings()
    settings.set_enable_developer_extras(True)
    if ua_override:
        settings.set_user_agent(SAFARI_UA)
    return view


class Downloads:
    """Routes every download the site itself starts into INBOX/<site>/
    and lists the finished ones as drag sources."""

    def __init__(self, context, on_finished):
        self.on_finished = on_finished
        context.connect("download-started", self.started)

    def started(self, _context, download):
        site = site_of(download.get_request().get_uri())
        download.connect("decide-destination", self.decide, site)
        download.connect("finished", self.finished, site)
        download.connect("failed", lambda _d, err: emit("failed", site=site, error=err.message))

    def decide(self, download, suggested, site):
        folder = INBOX / site
        folder.mkdir(parents=True, exist_ok=True)
        name = Path(suggested or "download").name or "download"
        target = folder / name
        stem, suffix, n = target.stem, target.suffix, 1
        while target.exists():
            target = folder / f"{stem} ({n}){suffix}"
            n += 1
        download.set_destination(target.as_uri())
        return True

    def finished(self, download, site):
        path = GLib.filename_from_uri(download.get_destination())[0]
        emit("downloaded", site=site, path=path)
        self.on_finished(path)


def file_row(path):
    row = Gtk.ListBoxRow()
    box = Gtk.EventBox()
    box.add(Gtk.Label(label=Path(path).name, xalign=0))
    row.add(box)
    box.drag_source_set(
        Gdk.ModifierType.BUTTON1_MASK,
        [Gtk.TargetEntry.new("text/uri-list", 0, 0)],
        Gdk.DragAction.COPY,
    )
    box.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris([Path(path).as_uri()]))
    return row


def run_window(ua_override):
    context = make_context()
    win = Gtk.Window(title="Slimphonic sounds probe")
    win.set_default_size(1200, 860)
    win.connect("destroy", Gtk.main_quit)
    tabs = Gtk.Notebook()
    for name, url in SITES:
        view = make_view(context, ua_override)
        view.load_uri(url)
        tabs.append_page(view, Gtk.Label(label=name))
    strip = Gtk.ListBox()
    scroller = Gtk.ScrolledWindow()
    scroller.set_min_content_height(110)
    scroller.add(strip)

    def add(path):
        strip.prepend(file_row(path))
        strip.show_all()

    Downloads(context, add)
    for existing in sorted(INBOX.glob("*/*"), key=lambda p: p.stat().st_mtime):
        add(str(existing))
    pane = Gtk.Paned(orientation=Gtk.Orientation.VERTICAL)
    pane.pack1(tabs, True, False)
    pane.pack2(scroller, False, False)
    win.add(pane)
    win.show_all()
    emit("ready", inbox=str(INBOX))
    Gtk.main()


def run_probe(url, out_png, ua_override, settle_ms=8000, download_url=None):
    """Loads `url` with no window shown on screen (run it on a Broadway or
    nested display), waits for the page's scripts to settle, snapshots it
    and reports what loaded. `download_url` also exercises the download
    routing with a plain file."""
    context = make_context()
    # Under Broadway WebKitGTK hands the page a negative viewport
    # (innerWidth -122880, any window kind): a collapsed snapshot there says
    # nothing about the site. On a real X11 display the size holds.
    win = Gtk.OffscreenWindow()
    view = make_view(context, ua_override)
    view.set_size_request(1280, 900)
    win.add(view)
    win.show_all()
    report = {"url": url, "ua_override": ua_override}

    def done_snapshot(_view, result):
        try:
            surface = view.get_snapshot_finish(result)
            surface.write_to_png(out_png)
            report["snapshot"] = out_png
        except GLib.Error as e:
            report["snapshot_error"] = e.message
        report["title"] = view.get_title()
        report["final_uri"] = view.get_uri()
        if download_url:
            view.download_uri(download_url)
            GLib.timeout_add(20000, quit_probe)
        else:
            quit_probe()

    def quit_probe():
        emit("probe", **report)
        Gtk.main_quit()
        return False

    def failed(_view, _event, failing_uri, error):
        report.setdefault("load_errors", []).append(f"{failing_uri}: {error.message}")
        return False

    def finished_download(path):
        report["downloaded"] = path
        quit_probe()

    view.connect("load-failed", failed)
    Downloads(context, finished_download)
    view.load_uri(url)

    def measured(_view, result):
        try:
            report["page"] = view.evaluate_javascript_finish(result).to_string()
        except GLib.Error as e:
            report["page_error"] = e.message
        view.get_snapshot(
            WebKit2.SnapshotRegion.VISIBLE,
            WebKit2.SnapshotOptions.NONE,
            None,
            done_snapshot,
        )

    def settle():
        # What the page itself sees: a collapsed snapshot with a full-width
        # viewport and plenty of text is a snapshot problem, not a site one.
        script = (
            "JSON.stringify({w: innerWidth, h: innerHeight,"
            " text: document.body.innerText.length,"
            " audio: document.querySelectorAll('audio').length,"
            " downloadish: [...document.querySelectorAll('a,button')]"
            ".filter(e => /download/i.test(e.textContent + (e.getAttribute('aria-label')"
            " || ''))).length})"
        )
        view.evaluate_javascript(script, -1, None, None, None, measured)
        return False

    GLib.timeout_add(settle_ms, settle)
    Gtk.main()


def main(argv):
    ua_override = "--safari-ua" in argv
    argv = [a for a in argv if a != "--safari-ua"]
    if len(argv) >= 3 and argv[0] == "--probe":
        run_probe(argv[1], argv[2], ua_override, download_url=argv[3] if len(argv) > 3 else None)
    else:
        run_window(ua_override)


if __name__ == "__main__":
    main(sys.argv[1:])
