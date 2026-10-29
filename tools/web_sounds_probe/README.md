# Web sounds probe

A throwaway feasibility test, not part of the app: a small WebKitGTK window
in its own process that shows Splice, BandLab Sounds and Freesound in tabs,
keeps one login across tabs and restarts, sends every download the site
itself starts to `~/Samples/Inbox/<Site>/`, and lists the finished files
in a strip at the bottom, each one draggable (`text/uri-list`) onto
anything that takes a file drop.

It needs only what Ubuntu already ships: `python3-gi`, GTK 3 and
`gir1.2-webkit2-4.1`. Slimphonic never links any of it.

    python3 -I tools/web_sounds_probe/web_sounds.py
    python3 -I tools/web_sounds_probe/web_sounds.py --safari-ua   # if a site sulks

Each tab opens in a compact view: animations and transitions finish at
once on every site, and a site with a stylesheet in `sites/` (Splice so
far) also loses its top navigation, promo banner, FAQ and footer.

- `Ctrl+Shift+F` toggles compact and the full site for the open tab
  (the window title says which); the full site is the way to log in.
- `Ctrl+Shift+D` writes the open page's outline (landmarks, roles,
  `data-testid`s) to `~/.local/share/slimphonic/web_sounds/outlines/`,
  the input for tuning a site's stylesheet.
- `Ctrl+Shift+S` makes the open page the tab's start page (say Splice's
  Your Library or BandLab's Claimed); `Ctrl+Shift+H` goes back to it.
  Both pages per tab live in `pages.json` there.
- A tab loads only when first opened, and reopens where it was left.
- BandLab gets `sites/keep_scroll.js`: after a click that is not a link,
  a list that jumps back to the top within 2 s is put back (its Download
  menu re-renders the list). Scrolling or clicking again ends it.
- A download lands in the folder of the tab it started from, whatever
  host serves the file.
- `--full` starts in full view; `--no-dmabuf` and `--no-gpu` change how
  WebKit draws, to compare smoothness.

Logins and cookies live in `~/.local/share/slimphonic/web_sounds/`;
`SLIMPHONIC_SOUNDS_INBOX` moves the inbox. Each finished download also
prints one JSON line on stdout, the whole protocol a host would read.

`--probe URL OUT.png [DOWNLOAD_URL]` loads a page without showing it,
snapshots it and reports what the page saw; run it on a Broadway display
(`broadwayd :7`, then `GDK_BACKEND=broadway BROADWAY_DISPLAY=:7`) to keep it
off the desktop. Under Broadway WebKitGTK reports a negative viewport, so a
collapsed layout there is not evidence against the site.

## What to check by hand

1. Splice: log in with email and password (not "Continue with Google").
   Does a sound's download icon save a WAV into `Inbox/Splice/`?
2. BandLab: log in the same way, open a pack, download one sound. Does
   the page render properly, and does the file land in `Inbox/BandLab/`?
3. Close and reopen: are you still logged in on both?
4. Previews: do sounds play when clicked?
5. Drag a row from the strip onto a Drum Kit pad in Slimphonic (the
   Tracks lanes do not take OS drops yet).
