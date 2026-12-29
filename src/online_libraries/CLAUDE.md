# Online libraries (`src/online_libraries/`)

Loaded when a file under `src/online_libraries/` is read. Sound services (Splice, BandLab,
Freesound, Looperman, FreePats, and any the user adds in the window's Settings tab) shown as
their real websites in a window of their own, with the files their
download buttons fetch landing in a folder per service that the Samples tab lists. The plan
and every decision: `plans/20261029.OnlineLibraries.md` (section 7 binding, 8 and 9 Bram's);
the record: `docs/design-notes.md`, "Online libraries".

## Map

| File | Owns |
|---|---|
| `src/online_libraries/mod.rs` | The module root; the default data folder (`~/.local/share/slimphonic/online`, on Windows `%LOCALAPPDATA%\slimphonic\online`), download root (`~/Samples/Online`) and `.incoming`. |
| `src/online_libraries/recipe.rs` | A site's recipe as data (`sites/<id>.json` + its CSS and JS), what it `offers` (samples or SoundFonts), `sign_in_state`, `checks_sign_in_on`, `redirects_to_login_from`; `UserLibrary` (one the user added: name, search page, login page) and `OnlineLibrarySettings` (hidden ids, added libraries, in the settings file); `active`, the one rule of which libraries show (never none); `validate` runs in a test. |
| `src/online_libraries/sign_in.rs` | `TabSignIn`, one tab's sign-in state machine (login once, home once after signing in, mismatch at the deadline), and the watcher script. Pure. |
| `src/online_libraries/check.rs` | The online check's verdicts (missing, unexpected, unparsable, blocked) and its page script. Pure. |
| `src/online_libraries/bench.rs` | The page benchmark's pure side: the page script (load timing, 2 s settle, 3 s scripted scroll with every frame interval), `RunResult`, median/percentile/late counts, the summary table. |
| `src/online_libraries/preload.rs` | Which tabs the child loads in the background (`preload_targets`: the most recently used, then the nearest by tab order, at most two), `UsedTabs`, and `Seen`, the 5 s "used" rule. Pure. |
| `src/online_libraries/tabs.rs` | `Tabs`, what the web view does and when, without a toolkit: the tab on show, preloading, sign-in steps, the compact view, the download events. Each input returns the `Action`s the engine's shell (`child/view.rs`) performs in order. |
| `src/online_libraries/downloads.rs` | A download's way from `.incoming/<n>` into `<Service>/<yyyy-mm-dd>/`, the day it started, under a name reserved then; the same name in earlier day folders goes (`remove_earlier_copies`). No GTK. |
| `src/online_libraries/names.rs` | Download names made safe (`clean_file_name`, `folder_name`, over `src/names.rs`), the download kinds, archive stems, macOS litter, `path_is_inside`. Pure. |
| `src/online_libraries/protocol.rs` | The JSON-lines protocol between the app and its web child (`Command`, `Event`), the bounded line reader. `Command::Visible` tells the view its page is shown or hidden, once per change; the Linux child ignores it. |
| `src/online_libraries/sites/` | The recipes: `<id>.json`, Splice's compact stylesheet, BandLab's `keep_scroll.js`, and `outline.js` (the page outline the checks write). |
| `src/online_libraries/child/mod.rs` | The web child: our binary under `SLIMPHONIC_WEB=<json>` (modes `embed`, `standalone`, `check-libs`, `online-check`), dies with its parent. |
| `src/online_libraries/child/ffi.rs` | GLib, GObject, GTK 3, WebKitGTK 4.1 and JavaScriptCore loaded by dlopen in the child only. |
| `src/online_libraries/child/view.rs` | The GTK shell of `tabs.rs`: plug or standalone window, one view per recipe in a stack, the shared context, stdin commands, the signals handed to `Tabs`, its actions performed. |
| `src/online_libraries/child/check.rs` | The `online-check` mode: every recipe's page off-screen, one verdict line per site, an exit code. |
| `src/online_libraries/child/bench.rs` | The `online-bench` mode: one site at a time, `runs` fresh contexts and views each (off-screen or visible), the web processes' RSS from `/proc`, one JSON line per run, the table on stderr. |
| `src/online_libraries/win/mod.rs` | The web view on Windows, WebView2 in our own process: its end of the link in a GUI-thread `thread_local`, drained by the root pass; the shell of `tabs.rs` (one controller per tab, made when first shown or preloaded); the bar's commands on the tab on show, a link's new window opened in its own page, a page's downloads placed and followed for `tabs.rs`, the sign-in watcher and the recipe's fix-up script put in before a tab's first page and the watcher's messages checked (`accept_report`), the compact stylesheet as a `<style>` element in every document while signed in, a page whose process is gone told (`gone_because`; the whole browser process ending closes the link instead, as a dead child does), Ctrl+Space queued for the companion's `route_keys`, the keyboard ours from a click beside the page until one on it; the guard around every callback. |
| `src/online_libraries/win/loader.rs` | Finds the installed WebView2 runtime and asks its DLL for an environment; the only file that names them. |
| `src/online_libraries/win/tests.rs` | Test-only: a controller arriving after Quit is closed, a panic in a callback closes the link, which folders hold a runtime, which keys in a page are the DAW's, a download's size and end, a forged message dropped, the compact script's CSS literal and its late id, which process failures are told. |
| `src/online_libraries/bench_tests.rs` | Test-only: the benchmark's statistics, table text, JSON round trip and script. |
| `src/online_libraries/recipe_tests.rs` | Test-only: the shipped recipes are valid, `validate` names each broken rule, hosts and sign-in rules. |
| `src/online_libraries/sign_in_tests.rs` | Test-only: `TabSignIn` (login once, home once, mismatch at the deadline, the bar's toggle) and the watcher script. |
| `src/online_libraries/check_tests.rs` | Test-only: the online check's verdicts and its page script. |
| `src/online_libraries/downloads_tests.rs` | Test-only: `.incoming` to the service's day folder, same-name downloads across days, failures, stale files. |
| `src/online_libraries/names_tests.rs` | Test-only: name cleaning, uniqueness, download kinds, macOS litter, `path_is_inside`. |
| `src/online_libraries/preload_tests.rs` | Test-only: the preload targets (no history, history first, edges), `mark_used`, the 5 s rule. |
| `src/online_libraries/tabs_tests.rs` | Test-only: `Tabs`' action lists (showing, preloading, sign-in, downloads, a crash) and its stale timers. |
| `src/online_libraries/protocol_tests.rs` | Test-only: the protocol's round trips, wire format, skipped lines and the bounded reader. |
| `src/online_libraries/child/tests.rs` | Test-only: the child's arguments and its library loading. |
| `src/app_online_libraries/tests.rs` | Test-only: the app side against an in-process child (pipes), the lock, the 15-minute clock, the editor rule, packs. |
| `src/app_online_libraries.rs` | The app side: the child's process and the link to it (`Link::pair` over channels, `Link::new` over a child's pipes; `LinkEvents::close` closes it, and so does the first send after the far side dropped its `LinkCommands`), the lock on the data folder, the window's clock, notices for the Status bar, unpacking packs. |
| `src/ui/online_libraries_ui.rs` | The window (on the plugin wrappers' bar, tab strip and docking), its status line under the page (`status_line`, `draw_status_line`: one row per running download, oldest at the top, the line growing upward as downloads start and the page shrinking with it (`status_line_height`); each row is its own bar, the DAW accent filling it in proportion or sweeping left to right while no size is known (Splice streams its files), white text on top: "name · size" at the right from the child's `DownloadProgress` bytes, each row's own destination ("Download to: Library" or "Project", fixed when its download started) at the left; an arrived row stays full until `SHOW_AFTER_ARRIVAL_SECS` (4 s) after it arrived and never less than `MIN_SHOW_SECS` (1.5 s) from its start, then the line shrinks back to one row; idle, the last download line) and the Samples tab's Online libraries section (a tree row per service: the triangle or the name shows or hides the service's download folder as ordinary sample rows, listed nowhere else, "No downloads yet" while it has none; the underlined link after the name ("download samples" or "download SoundFonts", the recipe's `offers`; "open" without it) opens the window on the service; "Open Folder" in the row's menu; like a library's heading, the row is no keyboard item; the folders and files under it take Enter and the arrows as a library's do, through the same `handle_tree_navigation` and `set_sample_dir_open`). |
| `.github/workflows/online-canary.yml` | The weekly check of the public pages; a changed page opens one issue. |

## Rules

- **The app never loads GTK or WebKit.** Everything that touches them is in `child/`, run in
  a child process; the app talks to it only through `protocol.rs` lines. A crash there costs
  the window, never the session.
- **The libraries on show are `recipe::active(settings)`** in the app and the web child
  alike; a Settings-tab change saves the settings and restarts the child. One library
  always stays on, so the Samples tab keeps a way into the window.
- **Nothing in code names a site.** Hosts, pages, selectors, stylesheets and fix-up scripts
  are the recipe's. A site's redesign is a recipe edit plus a passing online check.
- **What the child reports is untrusted input.** Lines are read with a limit; a reported file
  is believed only inside its service's folder (`path_is_inside`); a download's name is
  cleaned (`clean_file_name`); a pack is unpacked only after the plugin installer's archive
  checks (`archive::safe_pack_members`, `extract_whole`, `verify_extracted`).
- **Portable by seam.** The child sets its own `GDK_BACKEND=x11` at the start of `run`; the
  app side names no toolkit (`child::REQUIREMENT`). File and library-folder names go through
  one rule on every OS (`names::safe_file_name`, through `clean_file_name`, which keeps a
  suggestion's last path component, and `folder_name`). The data folder's lock is `File::try_lock`. Folders come
  from `dirs`.
- **One shell per system.** `child/{ffi,view,bench,check}` are cfg-gated to Linux; elsewhere `child::run` answers every command with `child::NOT_AVAILABLE`, through the same `check-libs` path as a missing WebKitGTK. Windows starts no child: `win/` holds WebView2 in the app's process.
- **On Windows no borrow or lock is held across a WebView2 call**, which may run a callback at once: `win::drain` runs before `online()` is taken, a callback never takes it, and each runs under `win::guarded` (a panic closes the link, never the app).
- **Writing never blocks the GUI.** Commands go through a bounded queue on a writer thread;
  a child that stops reading is marked unresponsive and dropped.
- **The child inherits a desktop's environment, not ours** (`tools::long_lived_env`): the
  display, session bus, language and input method (`GTK_IM_MODULE`, `XMODIFIERS`), the
  desktop scale, and every `WEBKIT_*` switch, so a WebKit workaround set in the user's shell
  (which GPU renders, `WEBKIT_DISABLE_DMABUF_RENDERER`) reaches the web view.
- **Preloading.** When the tab on show finishes loading, the child loads up to two other
  tabs behind it, one after the other (the next starts at the previous one's load end or
  after 20 s): first the most recently *used* tabs (shown and loaded for 5 s, kept in the
  child's memory only), then the nearest by tab order, left first. A tab that already has a
  view is skipped. Each loaded page costs 600-1000 MB, hence two, and never more than two
  preloaded pages the user has not shown yet at once (`tabs.rs`, `Tab::preloaded_unshown`); hidden
  libraries are not tabs, so never loaded. Logged as `[web] preloading <site>`.
- **The docked page knows it is active and focused** (XEmbed, `EmbeddedPluginGui::
  xembed_set_active`): the companion tells the plug it is embedded, then activates and
  focuses it while the window or the page holds the keyboard, and gives the plug the X focus
  when it asks (a click into the page). Without it GTK and WebKit took the page for a
  background window.
- **Space belongs to the page.** The docked window grabs only Ctrl+Space (the transport, as in
  a plugin wrapper); bare Space reaches a search box or a preview's play key.
- **A fix-up script reads no more of the page than it must.** A click is a play button as
  often as anything else: `keep_scroll.js` remembers the elements the user scrolled and scans
  the page only to find a re-rendered scroller's successor.
- **On Linux our scripts run in their own JavaScript world** (`sign_in::WORLD`), so a page can
  neither see nor forge the watcher's messages. WebView2 has none: `win::accept_report` believes
  only the tab's own site about itself, which could forge a message and gain the compact stylesheet
  and its own login and home page loaded, once each; another site can only switch compact off.
- **A page the view cannot show is a download** (`view::on_decide_policy`, `is_file_to_download`): WebKit's
  default downloads only a `Content-Disposition: attachment` and silently ignores any other unshowable
  response, so a plain link to a pack (FreePats' `.7z`) did nothing. Main frame only, never an iframe's.
- **Only the site's own downloads, the real website.** No private APIs, no scraping, no way
  around a bot check; Google sign-in does not work in an embedded browser and is not tried.

## Fixing a recipe

1. The weekly canary opens an issue, or a page shows the full site with a Status bar line
   ("…'s page has changed").
2. Run the check with outlines, signed out or signed in (the app closed, so the data folder
   is free):
   `SLIMPHONIC_WEB='{"mode":"online-check","outline":true}' target/release/slimphonic`
   (add `"signed_in":true` for the logged-in pages). It prints one verdict per site and
   writes `~/.local/share/slimphonic/online/outlines/<site>.txt`.
3. Read the outline for the attributes the site uses now (Splice marks its elements with
   `data-qa`, not `data-testid`), edit `sites/<id>.json` (and its CSS), run the check again
   until it exits 0, and `cargo test online_libraries`.

## Measuring the pages

`scripts/online-bench.sh [--runs N] [--site ID]... [--visible]` (needs `target/release/slimphonic`)
runs the child's `bench` mode under three WebKit variants (none, `WEBKIT_DISABLE_DMABUF_RENDERER=1`,
`WEBKIT_WEB_RENDER_DEVICE_FILE=/dev/dri/renderD129`); or directly
`SLIMPHONIC_WEB='{"mode":"bench","runs":3,"sites":["splice"]}' target/release/slimphonic`.
Signed out, a scratch data folder, one site at a time, each run a cold fresh view; the app
may stay open. One JSON line per run on stdout, a median table per site on stderr; exit 1
when a run failed or timed out (60 s).

- `ttfb` the server's first answer, `dcl` the page usable, `load` loaded (ms from navigation
  start): these are mostly the site and the network.
- `idle` the longest gap between frames during the 2 s after load (a script busy while idle).
- `frames`, `p50`, `p95`, `max` the frame intervals of a 3 s scripted scroll of the page's
  main scroller; `late` > 25 ms, `vlate` > 50 ms (a long main-thread block; WebKit has no
  Long Tasks API). `frames 0` means rAF did not tick.
- `MB` transferred (where the browser reports it), `rssMB` the web processes' resident memory.

Off-screen frame times miss the final on-screen compositing step; `--visible` includes it but
opens real windows on the desktop. Slow `ttfb`/`load` with smooth frames is the site; late
frames while scrolling are rendering (ours or the page's scripts).

## Testing

- One `*_tests.rs` per concern (`recipe_tests`, `downloads_tests`, `sign_in_tests`, `names_tests`, `protocol_tests`, `preload_tests`, `tabs_tests`, `check_tests`); the app side is `app_online_libraries/tests.rs`.
- Tests never open a page window or the network; page measuring is the ignored `bench_tests.rs`/`child/bench.rs` path.
- `docs/guards.md` (processes only through `web_catalog::tools`).
