# Web plugin catalogue (`src/web_catalog/`)

Loaded when a file under `src/web_catalog/` is read. The session side is
`app_web_catalog.rs` (`docs/session-model.md`), the rows
`ui/web_tab.rs` (`src/ui/CLAUDE.md`). Regenerating `catalog/linux.json`:
the root `CLAUDE.md`, "Established conventions". The design record and
its decisions: `docs/design-notes.md`, "20261009. Web plugin catalogue".

**`src/web_catalog/`** — the Web tab's catalogue and everything that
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
  is only ever closed source: `validate` enforces both) and
  `DataInstall` (`install.data`: a vendor data folder, `InstallTo::UHeData` only);
  embeds `catalog/linux.json` through `include_str!`.
- `tools` — the only spawner of external programs, plus the pure
  listing parsers; `MAX_LIST_ENTRIES` is 100 000 (Cardinal lists 57 220). A zip made on
  Windows lists DOS attributes (`-rw----`, host `fat`/`ntf`): files or folders, never links.
- `probe` — the `SLIMPHONIC_PROBE=<path>` child mode (run first in
  `main`, like `SLIMPHONIC_SMOKE`: no window, no audio, no settings;
  loads the file with the format's own `plugins_in_file`, prints one
  JSON line) and `Quarantine`, a marker file around an in-process load
  so a crash there is found at the next start-up. The scans arm a
  web-installed file's marker only around that file's own load
  (`QuarantineWatch` as `plugin_library::ScanSafety::arm`, CLAP and VST3
  alike), so a crash marks only the culprit; a smoke run arms none, and a
  test only in a redirected settings folder.
- `format` — what the catalogue asks of a `PluginFormat`, all through
  its `CatalogueSpec` in `plugin_format.rs`: the entry's ids and globs,
  target dir, loaded this session, in use by a track. The preferred
  format with globs is installed, so CLAP whenever the entry has it.
- `archive` — list, then `safe_members` (pure: regular files only, no
  `..`, no absolute paths, no `\` anywhere: `unzip` reads one as a
  separator in a Windows-made zip), extract only those, then `verify_extracted`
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
  swapped with `renameat2(RENAME_EXCHANGE)`; a plugin whose ids the
  system already provides refuses with "installed by your system". A data-folder entry
  (u-he) places the folder as `~/.u-he/<Name>` before the probe and copies its `.so` to
  `<Name>.clap` or into a `<Name>.vst3` bundle; the folder itself is `data_folder`'s.
- `data_folder` — a vendor data folder (`InstallTo::UHeData`), where the user's own presets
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
- `worker` — the thread installs run on: requests in, replies out, a
  panic is that job's failure, a dead thread respawns on the next send.
- `images` — fetch, cache (32 MB) and decode a picture to RGBA on the
  worker, limits set before decoding; absent means the placeholder.
- `github` — the inspector's Refresh: two unauthenticated API calls,
  once per 24 h, session memory only.

`catalog/linux.json` is the vendored manifest (57 entries, 23 editor's
picks; 10 entries free closed source), synced from the catalogue repo (see the root `CLAUDE.md`, "Established conventions").
`ui/web_tab.rs` draws the rows and applies their actions through
`WebCatalog`; `ui/web_inspector.rs` is the inspector. `SLIMPHONIC_PROBE`
is the second child mode beside `SLIMPHONIC_SMOKE`.
