# Web plugin catalogue (`src/web_catalog/`)

Loaded when a file under `src/web_catalog/` is read. The session side is
`app_web_catalog.rs` (`docs/session-model.md`), the rows
`ui/web_tab.rs` (`src/ui/CLAUDE.md`). Regenerating `catalog/linux.json`:
the root `CLAUDE.md`, "Established conventions". The design record and
its decisions: `docs/design-notes.md`, "20261009. Web plugin catalogue".

## Map

| File | Owns |
|---|---|
| `catalog/linux.json` | The vendored catalogue manifest, generated in the catalogue repo; never hand-edited. |
| `catalog/windows.json` | The same for Windows: 38 installs (all ZIP), 28 links. |
| `src/app_web_catalog.rs` | The plugin catalogue's session model: catalogue, one `InstallJob` per entry, `status_of`; the only writer of install records. |
| `src/app_web_catalog/tests.rs` | Test-only: `WebCatalog` and its worker against a fake `curl`, a temporary settings folder and plugin folder. |
| `src/ui/web_inspector.rs` | One entry's details in its own OS window, acting through `web_tab::apply`; also in `src/ui/CLAUDE.md`. |
| `src/ui/web_tab.rs` | The catalogue rows (the plugin tabs' From web section) and their install status; changes things only through `WebCatalog`'s mutators; also in `src/ui/CLAUDE.md`. |
| `src/web_catalog/archive.rs` | Reading a downloaded archive without trusting it: list, filter safe members, extract, verify what landed. |
| `src/web_catalog/archive_tests.rs` | Test-only: the member filter, the after-extraction check and `extract_members` against a misbehaving fake `tar`. |
| `src/web_catalog/content.rs` | A content pack beside a plugin (Surge XT's patches): downloaded by the same Install, one folder, removed only as it was placed. |
| `src/web_catalog/data_folder.rs` | A vendor data folder (`~/.u-he/<Name>`) beside an installed plugin: placement, updates, what an uninstall may remove. |
| `src/web_catalog/download.rs` | Fetching the archive with `curl` through `tools.rs` and checking its sha256. |
| `src/web_catalog/editor_marks.rs` | The editor marker: a web-installed plugin's first GUI creation runs under a marker; one left at start holds that plugin's editor until Retry. |
| `src/web_catalog/format.rs` | What the catalogue asks of a plugin format: listed, target dir, loaded, used by a track. |
| `src/web_catalog/github.rs` | The inspector's "Refresh": a live GitHub snapshot (stars, last push, latest release) via curl; no egui. |
| `src/web_catalog/github_tests.rs` | Test-only: `github.rs` against a fake `curl` answering from fixtures. |
| `src/web_catalog/image_tests.rs` | Test-only: `images.rs` with a fake `curl`, fixtures written with real encoders, and hostile files. |
| `src/web_catalog/images.rs` | A catalogue entry's picture: fetched, cached on disk, decoded on the worker thread into RGBA, with limits set first. |
| `src/web_catalog/install.rs` | Installing, updating and uninstalling one entry; blocking functions for the worker, returning a `Record`. |
| `src/web_catalog/install_tests.rs` | Test-only: `download.rs` and `install.rs` offline with a fake `curl` and real tarballs (`Rig`). |
| `src/web_catalog/manifest.rs` | The manifest's serde types, `validate`, `glob_match` and `FormatAliases` (VST3 to CLAP id map). |
| `src/web_catalog/mod.rs` | The module root of the Web catalogue; declares the submodules. |
| `src/web_catalog/probe.rs` | Probing a downloaded plugin library in a child process (`SLIMPHONIC_PROBE`) so a crash only kills the child. |
| `src/web_catalog/availability_tests.rs` | Test-only: `catalogue_on` per OS, the shipped file loading. |
| `src/web_catalog/probe_tests.rs` | Test-only: `probe.rs` (no `//!` head). |
| `src/web_catalog/refresh.rs` | The signed catalogue refresh: fetch `linux.json` + `.minisig`, verify against Bram's key, validate, cache, re-verify the cache at start. |
| `src/web_catalog/refresh_tests.rs` | Test-only: `refresh.rs` against a fake `curl` and fixtures signed once by a throwaway key (`testdata/catalog_refresh/`). |
| `src/web_catalog/tools.rs` | The one place that spawns external programs (`curl`, `tar`, `unzip`, `ar`, `7z`), every argument and output bounded; also the long-lived web child, the sandbox's plugin host child (`spawn_plugin_host`) and the file manager showing a folder (`show_folder`, never waited for). |
| `src/web_catalog/tools_tests.rs` | Test-only: `tools.rs` argv, validation, parsers and `run()` against fake tools and real archives. |
| `src/web_catalog/worker.rs` | The catalogue's jobs, one `OneShot` each (installs and uninstalls one at a time): requests in, replies out, no app state; no egui. |

**`src/web_catalog/`** — the plugin catalogue and everything that
checks it; no egui anywhere in it, each file one concern:
- `manifest` — the serde types, `validate` (the one place every manifest
  byte is checked: https, asset hosts, no `..`, globs, bounded strings,
  schema version), `glob_match` and `FormatAliases` (VST3 class id to
  CLAP plugin id, for `dedupe_formats` in the Browser and both pickers) and
  `HiddenPlugin` (the catalogue's Editor-hidden `PluginKey` list, validated) and
  `PluginCategoryRow` (the curated categories, validated the same way: a bad key, an
  unknown category or a duplicate fails the manifest); `FormatAliases::alias` maps a key
  to its other format's key both ways (an id paired with several class ids is left out);
  `License::kind` (`OpenSource` or `FreeClosedSource`, which has no `source` and no
  `github`, and installs only by `vendor-download` or `manual-link`; a `vendor-download`
  is only ever closed source: `validate` enforces both; an open-source entry installs from
  GitHub or, since 2026-11-14, from `gitlab.com` by `gitlab-asset`: a release's
  `/-/releases/<tag>/downloads/` link or a numbered job's `/-/jobs/<id>/artifacts/raw/` file,
  `pinned_gitlab_file`; a job artefact can expire, and the entry then fails until re-pinned) and
  `DataInstall` (`install.data`: a vendor data folder, `InstallTo::UHeData` or, with
  its `under` folder, `InstallTo::XdgData`; the library `.so` inside the folder takes the
  folder's name, one beside it its own, `DataInstall::library_product`);
  an entry's `kind` (`PluginKind`: `instrument`, `effect`, `both`, `midi-effect`) picks the
  tab whose From web lists it (a `midi-effect` the Effects tab's), and a `midi-effect` entry's
  plugin and class ids become `PluginPrefs`'s curated kinds, so a VST3 (which has no MIDI
  effect class: LibreArp scans as an instrument) lists and drops as a MIDI effect;
  loads the host's embedded file and reads the host's builds (`Entry::host_install`).
- `tools` — the only spawner of external programs, plus the pure
  listing parsers; Windows looks in `%SystemRoot%\System32` before `$PATH`, whose `tar` may be
  Git's (no ZIP), and decodes a tool's output from the code page (`platform::process::tool_text`); `MAX_LIST_ENTRIES` is 100 000 (Cardinal lists 57 220). A zip made on
  Windows lists DOS attributes (`-rw----`, host `fat`/`ntf`): files or folders, never links.
- `probe` — the `SLIMPHONIC_PROBE=<path>` child mode (run first in
  `main`, like `SLIMPHONIC_SMOKE`: no window, no audio, no settings;
  loads the file with the format's own `plugins_in_file`, prints one
  JSON line) and `Quarantine`, a marker file around an in-process load
  so a crash there is found at the next start-up. The scans (CLAP, VST3
  and LADSPA) arm the marker of every library but a bundled plugin, only around
  that library's own load (`QuarantineWatch` as `plugin_library::ScanSafety::arm`;
  a web-installed file is marked by its installed file, any other by the path
  opened), so a crash marks only the culprit; a smoke run arms none, and a test
  only on the thread that redirected the settings folder. Two kinds of
  quarantined file, told apart by `record_for_path` (an install record names it):
  a web install waits for "Try again"; a library the user brought is skipped by
  every scan until the Manage plugins footer's Rescan pill, which clears those markers first
  (`release_user_quarantine`) and arms them again, with the hover
  `QUARANTINED_USER_REASON` and a start-up notice that points at Rescan.
  A web-installed marker is not final: on the first frame a `OneShot` probes each
  quarantined web file in a child (`WebCatalog::start_recheck`; a missing slot's "Rescan and
  reload" runs the same check on its one file, `recheck_file`, never in a smoke
  run or without a settings folder), and a clean one loses its marker, leaves
  `quarantined` and is rescanned (`poll_recheck`); a bad one keeps the probe's
  words for its row's hover. The start-up notice names only files not yet
  `reported` (a field of their marker, so a retried file that crashes again is
  news again) and points at Manage plugins.
- `format` — what the catalogue asks of a `PluginFormat`, all through
  its `CatalogueSpec` in `plugin_format.rs`: the entry's ids and globs,
  target dir, loaded this session, in use by a track. The preferred
  format with globs is installed, so CLAP whenever the entry has it.
- `archive` — list, then `safe_members` (pure: regular files only, no
  `..`, no absolute paths, no `\` anywhere: `unzip` reads one as a
  separator in a Windows-made zip; on Windows no `:`, a drive or a hidden stream; there `tar`
  reads a ZIP, `read_as`), extract only those, then `verify_extracted`
  (no symlinks landed). The declared expansion is capped at 64 times the
  archive (xz over unstripped binaries: Dragonfly 25, DPF 12.6) and 4 GB.
- `download` — curl with a size kill-switch (the part file is measured,
  Content-Length may be absent), resume and cancel, at most 5 redirects
  ending on the install kind's own hosts (`InstallKind::asset_hosts`);
  `verify_sha256`.
- `install` — `plan_install` (refuse early), the pipeline (download,
  verify, extract, probe each hit in a child, place), uninstall, and the
  `Record` stored in settings. Never replaces a path the entry's record
  does not list; files are renamed into place, a bundle directory is
  swapped with `renameat2(RENAME_EXCHANGE)`, on Windows by renaming the old one aside first
  (`swap_in`; an uninstall sets aside too: a loaded library cannot be deleted there, so
  `<name>.<n>.<pid>.tmp` waits for `sweep_leftovers`, and `plugins_under` skips it); a plugin whose ids the
  system already provides refuses with "installed by your system". A data-folder entry
  (u-he) places the folder as `~/.u-he/<Name>` before the probe and copies its `.so` to
  `<Name>.clap` or into a `<Name>.vst3` bundle; the folder itself is `data_folder`'s.
- Adoption — `adopt_unrecorded` (`set_scanned` runs it after every scan): an entry with no
  record, not link-only, whose chosen format's scanned library is a direct child of that
  format's `target_dir()`, or sits in a bundle folder that is (`X.vst3`, `X.clap/`, a real
  folder, not a link), gets a `Record` listing that file or the whole bundle, plus its data
  folder when one exists where an install would put it (no file list, so an uninstall keeps
  it and a reinstall may update it); scanned version or "unknown". It is saved once, so a
  lost record does not leave it "installed by your system". Libraries elsewhere (`/usr`, a
  plain subfolder) stay the system's.
- `data_folder` — a vendor data folder (`InstallTo::UHeData`, `~/.u-he/<Name>`; or
  `InstallTo::XdgData`, `<data home>/<under>/<Name>`: Charlatan 3's
  `~/.local/share/charlatan/presets`, its library `Charlatan3.so` placed as `Charlatan3.clap`).
  `data_roots(catalog)` lists every root a data folder may sit directly in; uninstall
  (`Request::Uninstall::data_roots`) and the start-up sweeps touch data folders only there.
  The user's own presets
  and the plugin's settings live beside the download's files; the rule is that those stay.
  `~/.u-he` is under the passwd entry's home (`getpwuid_r`), not `$HOME`: the u-he library
  resolves it that way as it loads (and writes into it). The record lists the folder
  (`Record::data_dirs`, directly inside `~/.u-he` only) and every file the downloads placed
  there with its sha256 (`Record::data_files`, relative to `~/.u-he`). An update replaces
  only listed files; any other file already there is the user's and stays (the download's
  copy skipped unless it is the same bytes). Uninstall removes only listed files that still
  hold their recorded bytes (a changed one is the user's), never through a link, then the
  folders that leaves empty; a folder still holding files stays, and the status line says
  so ("kept your presets and settings in ~/.u-he/Zebralette3"; the Uninstall buttons' hover
  says it beforehand). A record from before the list existed (`data_files: None`) has its
  whole folder kept. A marker file, `.slimphonic-install.json`, tells our folders from the
  vendor's: `Installing { pid }` from the first copy until the app has saved the record (a
  folder whose process died is an orphan, replaced by the next install and removed by the
  start-up sweep, `sweep_orphaned_data`), and `Kept` after an uninstall, which lets a
  reinstall of the same entry merge into it. A folder without a marker or record is never
  replaced. The real u-he tarballs (Zebralette 3, Triple Cheese, Podolski, listed
  2026-10-12) ship `Support/`, `UserPresets/` and `PresetDatabase/` empty, so an update
  never overwrites the plugin's settings there; they do ship `Data/Scripts/*_Presets.tagsdb`
  and `<Name>default.txt`, which the vendor's own `cp -R` overwrites on an update too.
- `content` — an entry's `content` (a `.tar.gz`, `InstallTo::SurgeData`): the same Install
  downloads and verifies it with the build before anything is placed. Its `SurgeXTData` folder is
  brought beside `Surge XT` in the local data folder, then swapped in. A non-empty `Surge XT` we
  did not place, or a `surge-xt` with patches, is left and nothing is downloaded; the question and
  the row count the pack only when it will be (`WebCatalog::download_bytes`, worked out after each
  scan). The record (`Record::content`) names the folder, the pack's sha256 and the files and
  bytes placed: the same pack is not fetched again, and uninstall or a newer pack removes the
  folder only while it has both figures, else it stays. An install whose pack would be fetched
  (none yet, or its folder gone) is offered as an update.
- `worker` — one `OneShot` per job: requests in, replies out, a panic is
  that job's failure; installs and uninstalls run one at a time.
- `images` — fetch, cache (32 MB) and decode a picture to RGBA on a
  job of its own, limits set before decoding; absent means the placeholder.
- `github` — the inspector's Refresh: two unauthenticated API calls,
  once per 24 h, session memory only.
- `refresh` — the signed catalogue refresh (C13). `PUBLIC_KEY` is Bram's minisign key
  (id 97C258F2D52E3872; the secret key is offline with him). The
  Instruments and Effects tabs' draw (their From web section) calls
  `WebCatalog::refresh_catalog_if_due`: at most once a day across runs (the stamp file
  `last-check`), the worker fetches `linux.json.minisig` then `linux.json` from
  `raw.githubusercontent.com/bramvandriel/slimphonic-catalog/main/` (curl through `tools`,
  1 KB and 2 MB caps). `check` takes it only if the signature verifies over the exact bytes
  (prehashed or legacy), `validate` passes whole (any problem refuses, nothing is applied
  partially), `min_app_version` is at most ours and `generated_at` is newer than the
  catalogue in use (equal: up to date). The accepted pair is cached in
  `~/.cache/slimphonic/web/catalog/` (`linux.json`, `linux.json.minisig`); at start
  `WebCatalog::new` loads it only after `check` again, else the embedded catalogue. A 404 for
  the signature (none published yet) and a network failure are one stderr line; a refusal is
  one Status bar line, "Catalogue update refused: <reason>". A swap replaces the catalogue's
  part of `PluginPrefs` (`replace_catalog`) and keeps the user's. Since `generated_at` is a
  date, a second update on the same day reaches no app that already took the first.

**Publishing a catalogue update (Bram).** In `~/Projects/slimphonic-catalog`, after
`catalog_refresh.py` has written `linux.json`, run `minisign -Sm linux.json` (secret key
`~/.minisign/minisign.key`), check with `minisign -Vm linux.json -P
RWRyOC7V8ljCl6LjPEZvukjQk44YosUwsiTvHoJGaD8xVPvOJPII78/b`, then commit and push `linux.json`
and `linux.json.minisig` in one commit (a `linux.json` whose signature is for other bytes is
refused, with a Status bar line, by every app that checks before the pair is complete). Bump `generated_at` (a date): an
equal one counts as up to date. Copy `linux.json` into this repo's `catalog/` as before: it
is the embedded fallback. A manifest using a kind or field an older app does not parse (`midi-effect` and
`gitlab-asset` need 0.7.2) raises `min_app_version` (the generator's `MIN_APP_VERSION`) and the app's version with it.

`catalog/linux.json` is the vendored manifest (70 entries, 27 editor's
picks; 16 entries free closed source; two `midi-effect`s, TeAr (CLAP only) and LibreArp (VST3
only, the one `gitlab-asset`)), synced from the catalogue repo (see the root `CLAUDE.md`, "Established conventions").
`ui/web_tab.rs` draws the rows and applies their actions through
`WebCatalog`; `ui/web_inspector.rs` is the inspector. `SLIMPHONIC_PROBE`
is the second child mode beside `SLIMPHONIC_SMOKE`.

- `catalogue_on(Os)` (`mod.rs`): a system's platform key (`linux-x86_64`, `windows-x86_64`), file name (embedded, fetched and cached under it: "linux.json" above is `windows.json` there) and embedded copy; `None` on macOS, where the Browser draws no "From web" section and no Manage plugins button (`available_on`).

## Testing

- One `*_tests.rs` per file: `tools_tests` (argv, parsers, exit codes, and the only-tools-spawns-processes audit), `archive_tests`, `install_tests`, `probe_tests`, `refresh_tests`, `github_tests`, `image_tests`; the app side is `app_web_catalog/tests.rs` (`for_tests` builds a state).
- A test removes what it creates (a `Drop` on the rig, as `tools_tests.rs` does). `docs/guards.md`, `docs/recipes.md`.
