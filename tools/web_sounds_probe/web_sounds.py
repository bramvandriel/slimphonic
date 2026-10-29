#!/usr/bin/env python3
"""A throwaway feasibility probe, not part of the app: can a small
out-of-process WebKitGTK window log in to a sound site, render its sound
pages and route the site's own downloads into one inbox folder that
Slimphonic's Samples tab could watch?

Uses only what a desktop distro already ships (PyGObject, GTK 3,
WebKit2GTK 4.1); nothing is bundled and the app never links GTK.

    python3 -I web_sounds.py [flags]              # the window
    python3 -I web_sounds.py --probe URL OUT.png  # load, wait, snapshot, exit

Flags: --full (start with the whole site, not the compact view),
--safari-ua, --no-dmabuf, --no-gpu (the last two to compare smoothness).

In the window: Ctrl+Shift+F toggles compact/full for the open tab,
Ctrl+Shift+D writes the page's outline to DATA_DIR/outlines/ (what a
site's stylesheet in sites/ is tuned from), Ctrl+Shift+S makes the open
page the tab's start page and Ctrl+Shift+H goes back to it. A tab
reopens where it was left.

Each finished download prints one JSON line on stdout
({"event": "downloaded", "site": ..., "path": ...}): the whole protocol a
host would need. Every finished file is also a drag source (text/uri-list)
in the strip at the bottom, so it can be dropped on any XDND target.
"""

import json
import os
import sys
import time
from pathlib import Path
from urllib.parse import urlparse

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gdk, GLib, Gtk, WebKit2  # noqa: E402

HERE = Path(__file__).resolve().parent
# (tab name, start page, compact stylesheet in sites/ or None, fix-up
# script in sites/ or None: scripts run in compact and full view alike)
SITES = [
    ("Splice", "https://splice.com/sounds", "splice.css", None),
    ("BandLab", "https://www.bandlab.com/sounds", None, "keep_scroll.js"),
    ("Freesound", "https://freesound.org/", None, None),
]
# WebKitGTK's own user agent says "Linux"; a site that only tests for a
# desktop Safari or Chrome gets one.
SAFARI_UA = (
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 "
    "(KHTML, like Gecko) Version/18.0 Safari/605.1.15"
)
# Every site in compact mode: animations and transitions finish at once
# (0.01 ms rather than none, so a page waiting for animationend or
# transitionend still gets it).
CALM_CSS = """
*, *::before, *::after {
  animation-duration: 0.01ms !important;
  animation-delay: 0s !important;
  animation-iteration-count: 1 !important;
  transition-duration: 0.01ms !important;
  transition-delay: 0s !important;
  scroll-behavior: auto !important;
}
"""

DATA_DIR = Path(GLib.get_user_data_dir()) / "slimphonic" / "web_sounds"
INBOX = Path(os.environ.get("SLIMPHONIC_SOUNDS_INBOX", Path.home() / "Samples" / "Inbox"))


def emit(event, **fields):
    print(json.dumps({"event": event, **fields}), flush=True)


def site_of(uri):
    host = urlparse(uri or "").hostname or ""
    for name, url, *_files in SITES:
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


class Pages:
    """Per tab, the page it reopens at ("last") and its home ("start"),
    in DATA_DIR/pages.json."""

    FILE = DATA_DIR / "pages.json"

    @classmethod
    def _all(cls):
        try:
            return json.loads(cls.FILE.read_text())
        except (OSError, ValueError):
            return {}

    @classmethod
    def get(cls, site):
        entry = cls._all().get(site)
        return entry if isinstance(entry, dict) else {}

    @classmethod
    def set(cls, site, key, uri):
        pages = cls._all()
        pages.setdefault(site, {})[key] = uri
        cls.FILE.parent.mkdir(parents=True, exist_ok=True)
        cls.FILE.write_text(json.dumps(pages, indent=2))


class SiteView:
    """One tab: a web view whose compact stylesheets can be switched on and
    off without a reload."""

    def __init__(self, context, flags, name, url, css_file, js_file):
        self.name, self.url = name, url
        self.content = WebKit2.UserContentManager()
        if js_file:
            self.content.add_script(
                WebKit2.UserScript(
                    (HERE / "sites" / js_file).read_text(),
                    WebKit2.UserContentInjectedFrames.TOP_FRAME,
                    WebKit2.UserScriptInjectionTime.START,
                    None,
                    None,
                )
            )
        self.view = WebKit2.WebView(web_context=context, user_content_manager=self.content)
        settings = self.view.get_settings()
        settings.set_enable_developer_extras(True)
        settings.set_enable_smooth_scrolling(False)
        if "--no-gpu" in flags:
            settings.set_hardware_acceleration_policy(WebKit2.HardwareAccelerationPolicy.NEVER)
        if "--safari-ua" in flags:
            settings.set_user_agent(SAFARI_UA)
        self.css = CALM_CSS + ((HERE / "sites" / css_file).read_text() if css_file else "")
        self.compact = False
        self.set_compact("--full" not in flags)

    def set_compact(self, on):
        self.content.remove_all_style_sheets()
        if on:
            self.content.add_style_sheet(
                WebKit2.UserStyleSheet(
                    self.css,
                    WebKit2.UserContentInjectedFrames.TOP_FRAME,
                    WebKit2.UserStyleLevel.USER,
                    None,
                    None,
                )
            )
        self.compact = on

    def load_once(self):
        """Opens where this tab was last left, else at its start page (the
        library page once you have saved one with Ctrl+Shift+S)."""
        if self.view.get_uri() is None:
            pages = Pages.get(self.name)
            self.view.load_uri(pages.get("last") or self.start_page())
            self.view.connect("load-changed", self.remember)

    def start_page(self):
        return Pages.get(self.name).get("start") or self.url

    def remember(self, view, event):
        uri = view.get_uri() or ""
        # Only this site's own pages: a login redirect to an identity
        # provider would otherwise become the page the tab reopens at.
        if event == WebKit2.LoadEvent.FINISHED and site_of(uri) == self.name:
            Pages.set(self.name, "last", uri)

    def go_home(self):
        self.view.load_uri(self.start_page())

    def save_start_page(self):
        uri = self.view.get_uri()
        if uri:
            Pages.set(self.name, "start", uri)
            emit("start_page", site=self.name, uri=uri)

    def write_outline(self):
        def done(_view, result):
            try:
                text = self.view.evaluate_javascript_finish(result).to_string()
            except GLib.Error as e:
                emit("outline_failed", site=self.name, error=e.message)
                return
            folder = DATA_DIR / "outlines"
            folder.mkdir(parents=True, exist_ok=True)
            path = folder / f"{self.name.lower()}-{time.strftime('%Y%m%d-%H%M%S')}.txt"
            path.write_text(text)
            emit("outline", site=self.name, path=str(path))

        script = (HERE / "page_outline.js").read_text()
        self.view.evaluate_javascript(script, -1, None, None, None, done)


class Downloads:
    """Routes every download the site itself starts into INBOX/<site>/
    and lists the finished ones as drag sources."""

    def __init__(self, context, on_finished):
        self.on_finished = on_finished
        context.connect("download-started", self.started)

    def started(self, _context, download):
        # By the page the download started from: the file itself often
        # comes from a CDN host (BandLab's did, and landed in Other/).
        view = download.get_web_view()
        site = site_of(view.get_uri() if view else None)
        if site == "Other":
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
    box.add(Gtk.Label(label=f"{Path(path).parent.name} / {Path(path).name}", xalign=0))
    row.add(box)
    box.drag_source_set(
        Gdk.ModifierType.BUTTON1_MASK,
        [Gtk.TargetEntry.new("text/uri-list", 0, 0)],
        Gdk.DragAction.COPY,
    )
    box.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris([Path(path).as_uri()]))
    return row


def run_window(flags):
    Gtk.Settings.get_default().set_property("gtk-application-prefer-dark-theme", True)
    context = make_context()
    win = Gtk.Window(title="Slimphonic sounds probe")
    win.set_default_size(1200, 860)
    win.connect("destroy", Gtk.main_quit)
    tabs = Gtk.Notebook()
    sites = [SiteView(context, flags, *site) for site in SITES]
    for site in sites:
        tabs.append_page(site.view, Gtk.Label(label=site.name))
    # A tab loads when first shown: three live sites at once cost more than
    # the one being looked at.
    tabs.connect("switch-page", lambda _t, _page, n: sites[n].load_once())
    sites[0].load_once()

    def title():
        site = sites[tabs.get_current_page()]
        mode = "compact" if site.compact else "full site"
        win.set_title(f"Slimphonic sounds probe: {site.name}, {mode} (Ctrl+Shift+F)")

    tabs.connect_after("switch-page", lambda *_: title())

    def on_key(_w, event):
        ctrl_shift = Gdk.ModifierType.CONTROL_MASK | Gdk.ModifierType.SHIFT_MASK
        if event.state & ctrl_shift != ctrl_shift:
            return False
        site = sites[tabs.get_current_page()]
        key = Gdk.keyval_to_lower(event.keyval)
        if key == Gdk.KEY_f:
            site.set_compact(not site.compact)
            title()
            return True
        if key == Gdk.KEY_d:
            site.write_outline()
            return True
        if key == Gdk.KEY_h:
            site.go_home()
            return True
        if key == Gdk.KEY_s:
            site.save_start_page()
            return True
        return False

    win.connect("key-press-event", on_key)

    strip = Gtk.ListBox()
    scroller = Gtk.ScrolledWindow()
    scroller.set_min_content_height(110)
    scroller.add(strip)
    scroller.set_no_show_all(True)

    def add(path):
        strip.prepend(file_row(path))
        strip.show_all()
        scroller.show()

    Downloads(context, add)
    pane = Gtk.Paned(orientation=Gtk.Orientation.VERTICAL)
    pane.pack1(tabs, True, False)
    pane.pack2(scroller, False, False)
    win.add(pane)
    win.show_all()
    for existing in sorted(INBOX.glob("*/*"), key=lambda p: p.stat().st_mtime):
        add(str(existing))
    title()
    emit("ready", inbox=str(INBOX))
    Gtk.main()


def run_probe(url, out_png, flags, settle_ms=8000, download_url=None):
    """Loads `url` with no window shown on screen (run it on a Broadway or
    nested display), waits for the page's scripts to settle, snapshots it
    and reports what loaded. `download_url` also exercises the download
    routing with a plain file; SLIMPHONIC_PROBE_JS_FILE swaps the script
    whose result is reported as "page" (page_outline.js, say)."""
    context = make_context()
    # Under Broadway WebKitGTK hands the page a negative viewport
    # (innerWidth -122880, any window kind): a collapsed snapshot there says
    # nothing about the site. On a real X11 display the size holds.
    win = Gtk.OffscreenWindow()
    files = next((f for n, _u, *f in SITES if site_of(url) == n), [None, None])
    site = SiteView(context, flags, site_of(url), url, *files)
    view = site.view
    view.set_size_request(1280, 900)
    win.add(view)
    win.show_all()
    report = {"url": url, "compact": site.compact}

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
        js_file = os.environ.get("SLIMPHONIC_PROBE_JS_FILE")
        script = (
            Path(js_file).read_text()
            if js_file
            else "JSON.stringify({w: innerWidth, h: innerHeight,"
            " text: document.body.innerText.length})"
        )
        view.evaluate_javascript(script, -1, None, None, None, measured)
        return False

    GLib.timeout_add(settle_ms, settle)
    Gtk.main()


def main(argv):
    flags = {a for a in argv if a.startswith("--") and a != "--probe"}
    args = [a for a in argv if a not in flags]
    if "--no-dmabuf" in flags:
        # Read by the web processes WebKit starts, so set before the first view.
        os.environ["WEBKIT_DISABLE_DMABUF_RENDERER"] = "1"
    if len(args) >= 3 and args[0] == "--probe":
        run_probe(args[1], args[2], flags, download_url=args[3] if len(args) > 3 else None)
    else:
        run_window(flags)


if __name__ == "__main__":
    main(sys.argv[1:])
