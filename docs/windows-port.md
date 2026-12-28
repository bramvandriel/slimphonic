# The Windows port: the handbook

Where a Claude Code session on Windows starts; "Next session" below is, since 2026-12-28, for the
session on Linux that takes over. The Linux side prepared the seams (plan
`plans/20261107.WindowsPrework.md`, local to the Linux checkout; its record is in
`docs/design-notes.md`); this file says what exists, what Windows fills in, and in what order.
The prework is complete (W0..W7, 2026-11-07): `scripts/ritual.sh --windows-check` reports zero
errors and zero (non-dead-code) warnings and fails on either.

## Next session

The hand-over of 2026-12-28: development goes back to Linux. A session there has only what is in
git. What each plan decided and what its open units are is in `docs/design-notes.md` (the last six
entries, and "Slim Winds: the first listen"); a unit that needs a decision or a design before it can be
briefed says so there.

### State

- Where `master` stands: see `git log`. How many tests pass: the last lines of the full ritual.
- As the log reads, the last work on Linux is `a6ddb864` (2026-12-25, just after midnight), and
  everything from `046760a7` on, that one included, was written on Windows. Nobody has used that
  work on Linux. The daily CI builds and tests `master` on Ubuntu, which proves neither windows nor sound. The tag
  `linux-last-good` (2026-11-07) is older than much of the Linux work: it is the point to go back to,
  not the point to compare with.

### First on Linux

Before each commit: `scripts/ritual.sh --auto`.

1. Read the last CI run. Make the licence files anew with `scripts/ritual.sh licenses`, as the export
   encoders joined: it needs `cargo-about` and the network, and rewrites `THIRD-PARTY-LICENSES.txt` of
   the app and of every plugin. The ritual compares them, but skips that check without `cargo-about`.
   Then run the full ritual (`scripts/ritual.sh`), smoke runs included. Expected red, there and probably in
   CI from 29 December on: `clap_contract_matches_golden_for_every_bundled_plugin`, for `winds` only (the
   committed Linux `winds.clap` has 8 parameters, the golden 9); step 3 cures it.
2. Prove that the move of the Sampler's bake into `crates/sample_asset` changed no sound, before its
   `.clap` is rebuilt. The move is `9597861a`. On `9597861a~1`, in a worktree, copy in
   `plugins/slimphonic_sampler/src/bake_pin_tests.rs` (use `EditToggles` for `SampleEdits` and
   `normalize_mode_from_param` for `NormalizeMode::from_index`, called with `edits.3 as f32` since it
   takes an `f32`; add the `mod bake_pin_tests;` line to that commit's `lib.rs`), and record the 16 Linux hashes. On master pin them beside the Windows
   ones through `slice_play_tests::pin` (made `pub(crate)`) and lift the `cfg(all(test, windows))` gate
   on the module in the plugin's `lib.rs` to `cfg(test)`. The 14 rows with Keep onsets off prove the
   move: one of those that differs is a finding, not a new pin. The two rows with Keep onsets on (ratio
   1500; ratio 853 with tune -300) differ from that commit by design, since kept onsets now land on the
   even positions: record those two on master as Linux's own values, and pin them once a fresh reader
   has checked them.
3. `scripts/ritual.sh rebuild-clap sampler` and `scripts/ritual.sh rebuild-clap drumkit`, then
   `scripts/ritual.sh --plugin sampler --plugin drumkit`, and commit both: the code they share changed
   after their Linux builds, and the Sampler's sound did too (Keep onsets, the hit on the first frame,
   the Slicer's ranking: "One sample editor").
   Do the same for `winds` (`scripts/ritual.sh rebuild-clap winds`, then `--plugin winds`): its Linux
   build is from before Section, and since its control list changed, the bundled plugins' contract test
   (`clap_contract`) fails on Linux until then (`git log -- plugins/slimphonic_winds crates/wind_core`).
   For the others only tests, comments and functions they do not call changed: no rebuild needed.
4. Run the offline benchmarks `CLAUDE.md` asks for after a change to DSP or the audio path, none of
   which has run on Linux for this work: `cargo test --release bench_ -- --ignored --nocapture
   --test-threads=1`, old against new as it says there.
5. Do the checks below, and delete each marker that passes.

### The Linux checks

28 `LINUX-CHECK:` markers in 22 files (after `//`, and one after `#` in `scripts/ritual.sh`); the marker
has the full instruction.

| Area | File | Check |
|---|---|---|
| Closing | `src/clap_host/library.rs`, `src/vst3_host/module.rs` | after a third-party CLAP (`deinit`) and VST3 (`ModuleExit`) plugin was used, the app exits by itself and the next start reports no crash |
| Plugin scan | `src/plugin_library.rs` | the second start lists the same plugins and opens none, except libraries that failed to open, which are tried again at every scan |
| Plugin windows | `src/ui/effects_ui/native_gui_service.rs` | the X11 key grab: Space and letters reach Slimphonic, digits the plugin; a held note ends when another program gets the focus |
| | `src/ui/effects_ui/instrument_window.rs` | hold A in a docked editor, click [X], release: the note ends |
| | `src/ui/wrapper_overlay.rs` | two monitors: the Size picker's list stands under its pill |
| Crash protection | `src/platform/channel.rs`, `src/platform/shm.rs` | a protected plugin loads, plays, and without a dropout |
| | `src/platform/doorbell.rs` | `cargo test plugin_sandbox` passes |
| | `src/plugin_sandbox/link.rs`, `src/plugin_sandbox/wire.rs` | its settings survive save and reopen; an export with it finishes |
| Recording and songs | `src/audio_backend/pulse_input.rs` | the Welcome screen names the default microphone and Test plays it back, on both backends; "No input device" with every input off |
| | `src/app_project_io.rs` | opening another song with Record armed; a broken project after an unsaved recording |
| Export | `src/encoders.rs` (4) | all four formats play with title and artist; `flac -t`; the `.deb` without libsndfile; no encoder symbol in `nm -D` |
| Idle | `src/gui_wake.rs` | the meters move while playing; near 0 % CPU when idle |
| Online libraries | `src/online_libraries/child/view.rs` (4) | tabs keep their page; two tabs preload; Splice's sign-in and compact view; downloads and their rows |
| | `src/app_online_libraries.rs`, `src/ui/online_libraries_ui.rs` | reopened within a minute the page is there; it fills the window after a library is switched off |
| Catalogue | `src/web_catalog/manifest.rs` | sign and publish `linux.json` (see "Not in this repository") |
| Builds | `crates/sample_asset/src/bake.rs`, `plugins/slimphonic_sampler/src/bake_pin_tests.rs` | steps 2 and 3 above |
| | `scripts/ritual.sh` | `rebuild-clap sampler` gives the same bytes with `CARGO_INCREMENTAL=1` as with 0 |

### New from the night of 27 December to the 28th

- A start opens only the plugin files that changed ("The remembered plugin scan" in the design notes).
- A crash-protected plugin opens its wrapper and its own window with one click, returns the focus, and
  a maximised window keeps its size (`plugin_sandbox/gui.rs`, `app_tracks.rs`,
  `embedded_gui/windows.rs`). A window that closes gives the focus to the main window: one rule for
  all windows, pinned ones open or not ("Pin on plugin wrapper windows").
- Notes and chords in a strip in the Sampler, the Sample editor and under the clips of Expanded rows,
  which are taller for it (`sample_analysis.rs`, `ui/widgets/note_strip.rs`, `ui/tracks/note_strips.rs`,
  `RowLayout::strip_height` in `track_layout.rs`). The names follow the "Note names" setting and are
  near-white everywhere; on the Tracks lanes they stand on an opaque fill in the track's darkened colour.
- Slim Wind Instruments has a Section knob, 1 to 6 players per key: 2 and 3 add the neighbouring
  recordings, 4 to 6 a detuned unison double of each player, ever wider. Its panel has one Trumpet row
  (Open, Straight, Harmon) ("Slim Winds: the first listen").
- The Sample editor has the clip's fade handles, and ticks and counts the onsets Keep onsets kept
  (`ui/tracks/sample_editor_window.rs`; `Baked::onsets`, `ClipAudio::onsets`).
- Keep onsets keeps the beat: each kept onset lands where an even stretch puts it, in the Sampler and
  in clips. Known limit, no task: the zoomed-out waveform and the note names of such a clip are drawn
  as if stretched evenly, so they are off inside a gap between two onsets only ("One sample editor").
- A row's round height buttons stay where they are as it expands, clear of the Tracks list's scrollbar
  (`ui/tracks/header.rs`).
- A dragged sample never makes a Reference track; only + Add does ("Reference Mastering").
- Knobs and value fields turn on a drag in both directions (`drag_amount`,
  `ui/widgets/drag_field.rs`).
- The piano roll's selection box has its stretch handles in Paint and Cut too (`piano_roll.rs`).
- The Welcome screen has a Playback and a Recording row (`ui/welcome_dialog.rs`).
- The Tracks pane opens on 7.7 bars (`TracksView::HOME_VISIBLE_BARS`, `app_state/tracks_view.rs`).
- No window of ours is created invisible: the rule stands on `WindowPlacements::place`
  (`ui/window_placement.rs`), and `wrapper_waits` there holds a wrapper back behind a dialog.
- Closing calls CLAP `deinit` beside VST3's module exit (`plugin_library.rs`, `PerLibrary::end_idle`).
- A smoke run ends with `[smoke] exit done` (`main.rs`) and leaves a crash record as a normal run does
  (`app_smoke.rs`, `crash_record.rs`), in the real cache folder: one that faults shows at the next start
  and can turn Crash protection on (Bram, 2026-12-28: "Keep as built (Recommended)").
- A WAV with an unusable ACID tempo loads without a warning (`crates/wav_meta`).

### The queue, in order

Entries 1 to 6 are described in `docs/design-notes.md`.

1. Notes and chords: the handles reach through the strip (4c), the analysis saved with the song (2b),
   and Bram's answer on the flats under By key ("Notes and chords shown on samples").
2. "Clip plays on {track}" and a sound for a MIDI clip on no track: five units, none built ("What a MIDI
   clip plays on").
3. One header for the piano roll, the automation editor and the Sample editor; an undo history per
   sample clip ("One sample editor").
4. New or changed plugin files opened and closed in a child process first ("The remembered plugin
   scan", unit 2).
5. One "root of this sample" function for the Sampler's Detect and the note names ("Comparing the two
   pitch detectors on the Starter Pack").
6. Later: onsets the user can pick up and move in the Sample editor ("One sample editor").
7. Tests that scan this machine's real plugin folders, and so open third-party plugins:
   `SlimphonicApp::for_test()` (`main.rs`) and the rescan tests in `app_web_catalog/tests.rs`. They need
   the scan roots (`scan_roots` of each format) redirected to a temp folder.
8. On Windows only:
   - a clean shut-down of the sandbox child, which is killed today: it gets 4 seconds ("Plugin sandbox
     on Windows");
   - extra outputs, two monitors, and an installer, which also registers `.slimphonic` (`slimphonic
     <path>` already opens a song; Linux has `packaging/linux`);
   - Ableton Link, still a stub there (`build.rs` returns early; the seam table has the defines);
   - docked editors by hand, not done as far as is recorded: with `SLIMPHONIC_GUI_DEBUG=1`, one
     third-party instrument and one effect, in CLAP and in VST3 (Surge XT and Surge XT Effects). Each
     must appear docked, with a `[gui] companion ...: docked into ...` line, and again after Generic and
     back and after close and reopen; click a text field in it, type and paste, click the bar and back,
     Alt+Tab away and back;
   - our windows turn white and the main window stops redrawing after a third-party editor was
     open; back on 2026-12-28, cause not known ("Docked plugin editors on Windows");
   - the audio output was rebuilt four times in eight minutes in that session ("The stream configuration is
     no longer valid and must be rebuilt"), each first try failing with "Cannot change thread mode after it
     is set (os error -2147417850)" before a retry by device id worked; a link with the white windows is not known;
   - why the second start opened one VST3 file of 24 again is not known ("The remembered plugin scan").

### Not in this repository

- `plans/` stays on the Windows machine, the three live ones being `20261226.SampleNotesAndChords.md`,
  `20261226.SampleEditor.md` and `20261227.ClipPlaysOn.md`. Copy the folder by hand if it is wanted.
- According to the Windows session, not checkable from this repository: the catalogue repo has
  `linux.json` with 28 picks on its branch `picks-28`, pushed (`d209f50`) but not signed. Run `git fetch`
  there first. Bram signs it on Linux; `linux.json` and `linux.json.minisig` reach `main` in one push.

### Still Bram's to give

- A text: the remark at the next start after a sandbox child had to be ended by force ("Plugin sandbox on
  Windows"). The texts built on a proposal are accepted (2026-12-28), except a later one to confirm:
  "onsets not kept: the stretch is too extreme" ("One sample editor").
- A choice: "Note names" (Default, By key) sits in the Top menu's keyboard-layout popup
  (`ui/widgets/popups.rs`), where he could not find it (2026-12-28). An idea, not decided: a row in the
  Settings menu that writes the same setting.
- A choice: whether to build the saw voice for the Welcome screen and unplaced clips (units S and W,
  "What a MIDI clip plays on"). He asked on 2026-12-28 whether it still can be; not decided.
- A choice by ear: whether Detect keeps folding a root it is certain of into A3..F5 ("Comparing the two
  pitch detectors on the Starter Pack").
- A listen to the Section knob ("Slim Winds: the first listen"): steps 2 and 3 against 4 to 6, a section
  or a chorus; the doubles' detunes (+4, +2 and -4 cents) and the 0.6 width at 6, both set by
  calculation, not by ear; slurs in Mono glide; the horn, where some keys have fewer players.
- A listen: a Triadic track under a Winds track for the "Synth" idea, which stays an idea (same entry).

## The cross-check of 2026-12-20

`scripts/ritual.sh --windows-check` is clean again (the app, tests included: the four tests
using `std::os::unix` and the `sweep_orphaned_data` re-export were the only errors since
2026-11-07). Since 2026-12-26 it needs `gcc-mingw-w64-x86-64`: the export encoders
(`src/encoders.rs`) build C sources for the target. Every `crates/*`, `plugins/*` and `tools/*` project was also run through
`cargo check --all-targets --target x86_64-pc-windows-gnu` from its own folder (the ritual checks
only the app): all are OK, no errors and no warnings, except:
- `tools/piano_set_builder`: no Rust error; its `ogg_next_sys` build script needs a C compiler for
  the target (`x86_64-w64-mingw32-gcc`), which this machine lacks (the same limit as the Link shim).
  Check it on Windows with MSVC.
- `plugins/slimphonic_piano`: one test used `std::os::unix::fs::symlink`; now `#[cfg(unix)]`.

Slim Piano and Slim Wind Instruments find their `sounds/` as decision 6 says; read from the code, not run on
Windows: there (in the plugin crates, which use std's) `canonicalize` returns a `\\?\` path, which `join` handles, and no part of it
is built with `/`.

All 24 plugins have a Windows `.clap`, rebuilt without incremental compilation in `048c0c50` on
2026-12-27.

What remains for Windows, none of it checkable from Linux: every `// WINDOWS:` row below, the
Link shim's compile and `tools/piano_set_builder` on MSVC.

## Working on Windows (day 1, 2026-11-07)

- Run `cargo` from PowerShell, not Git Bash: Git Bash's `/usr/bin/link` shadows MSVC's
  `link.exe` and every build script fails with "link: extra operand".
- Clone with `core.autocrlf=false`: CRLF sources trip the source-text audits.
- Bundled plugins: `scripts\rebuild-clap.ps1 <plugin>` or `-All` (the Windows `rebuild-clap`;
  a shared `CARGO_TARGET_DIR` makes `-All` build the shared crates once).
- Clippy on Windows denies every warning but dead code (`-- -D warnings -A dead_code`), the
  cross-check's rule: the Linux-only features leave unused helpers until their seams fill.
- `cargo test` runs clean on Windows.

## Checks on Windows

- `scripts\check.ps1` is the check for a unit or a merge (`ritual.sh` does not run here): fmt,
  then clippy and the tests in one turn of the queue. `-Quick` leaves the tests out, `-Filter "undo mixer"` runs only those tests.
- One app build at a time: any other command that compiles the app goes through
  `scripts\buildq.ps1 <command>`; `BUILDQ_FIRST=1` puts a merge at the head of the line.
  `check.ps1` queues itself; wrapping it in `buildq.ps1` is harmless, since a call inside a turn
  (marked by `BUILDQ_HELD`, never set by hand) runs at once.
- `check.ps1` puts `C:\Windows\System32` first on `PATH` (a tar test fails on Git's `tar`) and
  passes clippy `-A dead_code`; a cargo command typed by hand needs both too.
- Where Windows refuses scripts ("running scripts is disabled"), start one with
  `powershell -NoProfile -ExecutionPolicy RemoteSigned -File scripts/check.ps1`.

## Day 3 on Windows (2026-12-22)

- All 24 `.clap` files rebuilt; `cargo test` clean again.
- Stack: Windows gives the main thread 1 MiB (Linux 8), and MSVC debug frames are larger, so
  `.cargo/config.toml` links the app with `/STACK:8388608` and `platform/test_stack.rs` gives
  test threads 8 MiB (`RUST_MIN_STACK`, set before `main`).
- `platform::fs::canonicalize` is the only canonicalize in `src/` (`every_canonical_path_comes_from_platform_fs`): on Windows it drops the `\\?\`
  prefix where the plain path names the same file, so canonical paths match picked ones.
- `platform::process` is filled in (liveness, the creation time for the session marker).
- The Crash protection sandbox runs on Windows, a protected plugin's editor in a window of its
  child's own (`docs/plugin-hosting.md`, "The plugin's window"), and its tests run; the
  wastebasket's and the catalogue's that need a fake `curl` or Linux's entries are gated to Linux.
- The intermittent access violation in the plugin tests (since 2026-11-25) was a test whose
  two fake plugins shared one `FakeState`, so the first dropped read the other's freed host
  (`effect_notes_tests.rs`); glibc's heap hid it on Linux. A vectored exception handler that
  prints a backtrace found it in three runs.
- cpal 0.18's WASAPI lists one output config per rate, 8 kHz first; the cpal backend took the
  first config and ran at 8 kHz (a second of sound, then every block refused as bad audio).
  `devices` and `open` now read every config (`known_rates_in_ranges`): 48 kHz, smoke clean.
  Left open: some bundled plugin produces bad audio at 8 kHz, on any system.
- Three pinned renders (`time_gate` clips, the metering click, the master-clip oversampler)
  have a Windows value: their input goes through the C runtime's `sin`/`cos`.

## The Recycle Bin (2026-12-23)

`platform/trash/recycle_bin.rs` recycles a deleted sample and Ctrl+Z renames it back. A file that
cannot be recycled where it is (`TrashError::NoBin`) is only deleted after "Delete for good?".
The safety link is made first because of the oversized case below. A test build never calls the shell.

Proven on Bram's machine:
- `IFileOperation` with flags 0x80454 (`FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOFX_RECYCLEONDELETE`) and a progress sink.
- `PostDeleteItem` gives the new path, `C:\$Recycle.Bin\<SID>\$R<random>.<ext>`, with success code
  0x00270008 (not `S_OK`). The extension's case may change.
- `PreDeleteItem`'s flags are 0x282 when the item will be recycled and 0x202 when it will be deleted
  for good (bit 0x80, `TSF_DELETE_RECYCLE_IF_POSSIBLE`). Returning `E_ABORT` there keeps the file.
- `std::fs::rename` from the `$R` path back restores the file; removing the matching `$I` record
  afterwards leaves no dangling entry. The same name twice gives two `$R` paths. A 315-character
  path recycles and restores.
- `PerformOperations` returns `S_OK` even when the operation was aborted: read the sink.
- A locked file: `S_OK`, aborted, item result 0x80270027, no path, the original still there.
- A file larger than the bin: flags 0x282 (it claims it will recycle), `S_OK`, no path, and the
  file is gone. `FOFX_EARLYFAILURE` does not prevent it. A hard link made before survives, and
  renaming it back restores the file; after a normal recycle, removing the link leaves `$R` intact.
- A plain rename onto an existing path overwrites it on Windows.

Open: a removable, FAT, exFAT or network drive and a bin that is switched off (the refusal there
is inferred), and whether recycling a file evicts older ones, earlier undo targets included.
OneDrive folders may refuse the hard link, so a delete there would only offer permanent deletion: untested.

## Third-party plugins in tests (Bram, 2026-11-07)

A test that hosts a real installed plugin picks it from a pinned list of simple, deterministic
plugins (`KNOWN_VST3_*` in `app_automation.rs`), never whatever sorts first, and never a
complex or nonlinear one; IK Multimedia's MODO plugins are ignored for tests and evaluations
altogether. What was seen on Bram's Windows machine, for the record:

| Plugin | In the demo song's byte-for-byte state round trip |
|---|---|
| ValhallaSupermassive (effect) | round-trips exactly: the pinned Windows effect |
| Surge XT, Surge XT Effects | the Linux tests' plugins; the pinned instrument (install it on Windows for that coverage) |
| Vital | restores, but writes its built-in `samples` buffer back shifted by a few zero bytes |
| Youlean Loudness Meter 2 | one byte differs (1 → 19): a meter's state holds what it measured |
| MODO BASS 2 | JUCE `preset_name` and parameter data differ, and loading it in the test process made `a_later_connect_reapplies_the_remembered_gain` fail in the same run |
| Amped - Stevie T | `createInstance` failed before the COM `TUID` layout; an amp simulator, not for tests |

Done on day 1: the `x86-64-v2` target for `windows-msvc`; the fifteen plugins built for it;
`platform::memory` (working set), `platform::stdout` (stdout/stderr pipe redirect: the standard handle and
the C runtime's fd 1; local time); VST3 on Windows (`InitDll`, the single-file `.vst3`
layout, the COM `TUID` layout and HRESULT result codes in `vst3_abi`, class ids written and
read in their canonical text form everywhere); each system embeds its own catalogue.
Verified on real plugins: the VST3 search root `%COMMONPROGRAMFILES%\VST3`, the bundle folder
`Contents/x86_64-win`, moduleinfo class ids against the factory's, and `platform::dylib::this`.

## Decisions (Bram, 2026-11-07)

1. Toolchain: `x86_64-pc-windows-msvc` for everything a user runs; `x86_64-pc-windows-gnu` is the
   portability check from Linux and CI (`scripts/ritual.sh --windows-check`).
2. No Windows code from Linux: every seam has a Linux arm and a non-Linux stub that compiles and
   returns an error, `None` or "not on this system" (never `todo!()`), marked `// WINDOWS: <what
   to fill in>`.
3. LADSPA is absent on Windows; the format registry lists it on Linux only.
4. Online libraries: WebView2 in our own process on Windows (`online_libraries/win/`); any other
   non-Linux system answers "not available on this system yet".
5. The web plugin catalogue on Windows reads its own `windows.json` and installs plugins shipped as a ZIP.
6. Bundled `.clap` plugins live in `plugins/<crate>/<target>/x.clap`, the folder chosen by
   `platform::Os::target_folder`; the Windows session adds `x86_64-pc-windows-msvc/`.
   A plugin may also carry data beside its target folders: the Slim Piano reads
   `plugins/slimphonic_piano/sounds/{grand,upright,electric,harpsichord}` and the Slim Wind Instruments
   `plugins/slimphonic_winds/sounds/` (a folder per instrument) from `<folder of the real .clap>/../sounds/`
   (`loader.rs`, `piano_core::shared::sounds_dir`; the path comes from `clap_plugin_support::plugin_path()`, byte-exact on Unix and
   lossy UTF-8 elsewhere), so the Windows `piano.clap` finds the same `sounds/` one level above
   `x86_64-pc-windows-msvc/`. The sets are committed (`plugins/CLAUDE.md`).
7. The cross-check runs on demand and in CI, not in the full ritual.

## The two seam shapes

- **A per-OS table** (search roots, the bundle folder, library names, a tool's executable test)
  is a pure function of `platform::Os` (`enum Os { Linux, Windows, MacOs }`, with `Os::CURRENT`
  chosen by cfg). All three arms are ordinary code compiled everywhere and tested on Linux for
  all three values.
- **A per-OS call** (poll, sleep, statvfs, exchange, is-alive, passwd home) has a Linux arm gated
  `#[cfg(target_os = "linux")]` holding today's code and tests byte for byte, and a stub arm
  gated `#[cfg(not(target_os = "linux"))]`, as `fd_waker.rs` does. The stub is
  proven by the cross-check only; it is never compiled on Linux, so no Linux test claims it.

## Seams

| Seam | Linux arm | Windows fills in | Test |
|---|---|---|---|
| `platform/rt` | `SCHED_FIFO`, RealtimeKit, `RLIMIT_RTTIME`, PipeWire raise (`platform/rt/linux.rs`) | filled in (`platform/rt/windows.rs`): MMCSS "Pro Audio", see "Real-time priority on Windows" below | `platform/rt/windows/tests.rs` (no test calls MMCSS) |
| `platform/clock` | `clock_gettime(CLOCK_MONOTONIC)` | nothing: the `Instant` arm already serves | `src/platform/mod.rs` audits |
| `audio_backend` (`mod.rs`, `cpal.rs`, `jack/`, `no_inputs.rs`, `pulse_input.rs`, `pulse_volume.rs`) | cpal (ALSA) and JACK (cfg-gated Linux, `default_backend` pushes it only there); libpulse capture and volume; `NoInputs` when no capture exists | filled in: cpal over WASAPI, capture input (`wasapi_input.rs`), and an installed low-latency driver picked in Settings > Audio… (`asio.rs`, playback only, its first two outputs) | `audio_backend::fake` |
| Extra audio outputs (`AudioBackend::outputs`, `set_extra_outputs`; External Hardware Output Buses) | JACK: one port per slot (`audio_backend/jack/output.rs`); cpal lists none, so `set_extra_outputs` returns `ExtraOutputsError::Unsupported` and the Audio Output Bus says what the system needs (`extra_outputs_need`) | WASAPI has no per-port routing: the Windows session's call is a multichannel device (or an aggregate) that lists its channels as ports, or none (the Bus then says it needs a driver that offers them) | `extra_outputs_reach_the_process_zeroed_and_tagged_by_slot` (`engine_backend_tests.rs`), `outputs_lists_playback_ports_grouped_by_client` (`jack/tests.rs`) |
| MIDI out (`midi/note_sender.rs`, `midi_sync/sender.rs`) | `midir` over ALSA seq, ports by stable id | nothing: `midir` works on Windows (WinMM) | `notes_cc_and_program_change_reach_a_fake_port_in_order` |
| `embedded_gui` (`embedded_gui.rs`, `clap_host/gui.rs`, `vst3_host`) | X11 embedding | filled in for CLAP and VST3 (`embedded_gui/windows.rs`), see "Docked plugin editors on Windows" below | `a_gui_is_negotiated_in_this_systems_window_api`, `a_view_is_asked_for_this_systems_platform_type`, `the_hook_takes_the_grabbed_keys_of_the_docked_window_and_nothing_else`; no test opens a window |
| Drops onto a plugin GUI (`embedded_gui/xdnd_io.rs`, `route_os_drops_to_plugin`, `take_dropped_files`, `offer_path`: a Browser drag released on the GUI, handed over as if it came from the file manager) | an XDND relay and `XdndProxy` on the wrapper window | from Explorer nothing to do (OLE delivers a drop to the `IDropTarget` of the plugin's own child window); keep `with_drag_and_drop(true)` on the wrappers for the egui fallback. A Browser drag (`offer_path`) is filled in (`embedded_gui/ole_offer.rs`): a `DoDragDrop` that drops at once when the plugin has an OLE drop target under the pointer, else a `WM_DROPFILES` posted to its window with `WS_EX_ACCEPTFILES`, which has no reply, so the Status bar says nothing. Check by hand: a JUCE plugin and a `.wav`, from Explorer and from the Browser. Unproven until tried by hand: the offer after a release with no further input (`DoDragDrop` documents `QueryContinueDrag` only on a button or key change). macOS: the deepest registered `NSView` takes it (from knowledge, not verified) | `a_file_is_offered_only_where_the_plugin_has_a_drop_target`, `a_posted_file_arrives_with_its_path_and_the_point_in_the_window`; the OLE drop itself has no test |
| `fd_waker`'s `mod imp` | `epoll` on the fds the GUI watches (the one OS arm left outside `platform/`; moving it there is a follow-up) | an event or socket based waker; the non-Linux arm compiles and wakes nothing | the Linux arm's tests |
| `platform::dylib` | `dlopen` with `RTLD_NOW\|RTLD_LOCAL`; the VST3 `ModuleEntry` raw handle | `LoadLibraryExW`; `InitDll` | every plugin-loading test |
| `platform::fd` | `poll(…, 0)` on the GUI thread, `POLL*` mapping | nothing: fd support is not offered on Windows; a plugin asking for `posix_fd_support` gets no extension | the run loop's tests |
| `platform::fs` | `chmod 755`, `is_file` + mode bit, `statvfs`, `renameat2(RENAME_EXCHANGE)`, `getpwuid_r`, `gnu_get_libc_version` | no mode bits (no-op); `PATHEXT` via `candidate_names`; `GetDiskFreeSpaceExW`; `ReplaceFileW` or a `MoveFileExW` pair (`swap_in` falls back to renaming the old one aside, then the new one in, on `Unsupported`); none (`dirs::home_dir` serves); none (an unknown glibc never blocks) | `platform::fs` tests, `web_catalog` install tests |
| `platform::process` | `/proc/<pid>` exists; `ExitStatusExt::signal`; `/proc/self/exe` | filled in: `OpenProcess` + `GetExitCodeProcess` for liveness, `GetProcessTimes` creation time for the session marker's start time; none; `current_exe` | `platform::process` tests, `tools::candidate_names` test |
| `platform::{cpu,memory,pressure}` | sysfs core topology, `/proc/self/statm`, `/proc/pressure/cpu` | cpu filled in: `GetLogicalProcessorInformationEx`, the physical cores of the highest efficiency class (all of them when equal), half the logical CPUs when the call fails; memory filled in: `GetProcessMemoryInfo`'s working set; no pressure reading (`None`) | `platform::cpu`, `memory`, `pressure` tests |
| `platform::stdout` | the process's stdout and stderr moved onto pipes, local calendar time (`localtime_r`) | filled in: `SetStdHandle` plus the C runtime's fd for the pipes, `SystemTimeToTzSpecificLocalTime` for the local time; the cross-check compiles both | `platform::stdout` tests |
| `platform/os` | `Os::CURRENT`, `target_folder`, `Display` | nothing; the per-OS tables key on it | `platform::os` tests |
| Plugin search roots (`clap_host/scan.rs` `system_roots`, `vst3_host/scan.rs` `default_roots`, `ladspa.rs` `search_paths_for`) | the Linux folders; macOS `Library/Audio/Plug-Ins` filled in; LADSPA Linux only | confirm `%COMMONPROGRAMFILES%\CLAP`/`VST3` and `%LOCALAPPDATA%\Programs\Common\CLAP`/`VST3` (written from memory) | `roots_for_the_three_systems` in each file |
| VST3 bundle binary (`plugin_library::bundle_binary`) | `Contents/x86_64-linux`, `.so` | confirm `Contents/x86_64-win`, `.vst3` (from memory) | `bundle_binary_per_os`, `the_vst3_bundle_subdir_is_one_literal` |
| Online libraries (`online_libraries/child/mod.rs`) | the WebKitGTK child (`ffi`, `view`, `bench`, `check` gated to Linux) | WebView2 in our own process (`online_libraries/win/`): pages dock, resize, hide and quit, with the bar's commands, preloading, downloads, the sign-in steps, the compact view and the notice of a page that stopped; when the whole browser process ends the web view stops, as a dead child does on Linux; still missing: the online check and the page benchmark. `child::run` answers `NOT_AVAILABLE` where neither exists | `online_libraries/win/tests.rs`, `the_non_linux_child_answers_check_libs_with_not_available`; no test opens a page |
| LADSPA (`plugin_format::formats`) | `[LADSPA, CLAP, VST3]` | `[CLAP, VST3]`: LADSPA stays absent (decision 3); a LADSPA key in a loaded project is an unlisted prefix | `the_registry_lists_ladspa_on_linux_only`, `a_ladspa_key_off_linux_is_an_error_naming_the_format` |
| Web plugin catalogue (`web_catalog::catalogue_on`) | `catalog/linux.json`, the "From web" rows, the Manage plugins button | the same over `catalog/windows.json`, ZIP archives only, through `%SystemRoot%\System32\tar.exe` (decision 5); a loaded library cannot be deleted, so an update or uninstall renames it aside and the next start's sweep removes it | `each_system_has_its_own_builds_and_file_and_macos_has_none`, `no_from_web_section_and_no_manage_button_without_a_catalogue`, `a_zip_installs_its_plugin_and_nothing_beside_it` |
| `web_catalog/tools.rs` | `curl`, `tar`, `unzip`, `ar`, `7z` by argv, found on `PATH` through the per-OS `candidate_names` | `.exe` and `PATHEXT`; Windows 10+ ships `curl` and `tar` only | `tools::candidate_names` test |
| `platform::suspend` | `org.gnome.SessionManager.Inhibit` (flag 4, suspend only), logind's `sleep` lock as the fallback, on the inhibitor's worker thread | filled in: `SetThreadExecutionState(ES_CONTINUOUS \| ES_SYSTEM_REQUIRED)` on that worker thread while held, `ES_CONTINUOUS` to release; the screen may blank | `platform::suspend` tests (fake lock, and the real call on Windows), `keep_awake_tests` |
| `platform::sleep` | `clock_nanosleep` + `prctl` | filled in: `thread::sleep` in a loop to the deadline (std waits on a high-resolution timer itself since Rust 1.75); the slack request is declined | `platform::sleep` tests, `midi_sync` timing tests |
| Ableton Link (`link_sync.rs`, `link_sync/shim.cpp`, `build.rs`) | `build.rs` compiles the C++17 shim over the vendored Link and asio headers (`third_party/ableton_link/`) with `LINK_PLATFORM_UNIX=1`, `LINK_PLATFORM_LINUX=1` and links `pthread`; `link_sync::Link` wraps it | a C++17 toolchain (MSVC) on the build machine and the Windows defines in `build.rs`: `LINK_PLATFORM_WINDOWS=1`, `INCL_EXTRA_HTON_FUNCTIONS=1`, `_WIN32_WINNT=0x0601`, and probably `ws2_32` and `iphlpapi` (inferred from Link's own CMake files, not tried). Off Linux `build.rs` does nothing (the Windows check has no MinGW `g++`) and `Link::new` returns the stub's `UNAVAILABLE` ("Ableton Link is not available in this build"), so the sync menu's checkbox reports it and the rest of the app is unaffected. macOS would define `LINK_PLATFORM_MACOSX=1` | `link_sync/fake_tests.rs` (the stub's message), the fake-backed `app_link_sync_tests`; the real-shim tests are `cfg(all(test, target_os = "linux"))` |

The bundled resources (plugins, factory presets, default drum kits) are found under one root,
`plugin_library::resources_root`: `$SLIMPHONIC_DATA_DIR`, else `<exe folder>/../lib/slimphonic`
when it exists (the Linux installed layout), else the checkout. Another system's installed
layout (a folder beside the `.exe`, an app bundle's `Resources`) changes that one second rule.

### Real-time priority on Windows

The cpal callback (in its first block), each pool worker (as it joins) and a plugin host child's
audio thread (before its first job) register themselves with MMCSS as "Pro Audio"; a worker the
mixer no longer wants, or a thread that ends, gives its slot back. The Audio popup reads
"RT (MMCSS)". There is no runaway guard. Test builds do not register, except the sandbox tests'
host children, each a process of its own. Proven by experiment (2026-12-23):

- `AvSetMmThreadCharacteristicsW("Pro Audio", &mut index)` acts on the calling thread only and
  returns a handle; `AvRevertMmThreadCharacteristics(handle)` undoes it.
- A second call on a registered thread returns NULL with error 1552; the first registration stays.
- At most 32 registered threads per process: the 33rd fails with error 565, whatever the task
  index. A child process has its own 32.
- `AvSetMmThreadPriority(handle, n)`: 0 normal, 1 high, 2 critical.
- `GetThreadPriority` cannot tell a registered thread from a plain `TIME_CRITICAL` one (both read
  15); the NT priority can (16 or higher, `NtQueryInformationThread`), and so can keeping the handle.
- A registered thread is sometimes demoted for a moment (it then reads -7, NT 1): the priority is
  not a steady signal.

### Docked plugin editors on Windows

The companion window is a `WS_CHILD` of the plugin wrapper, the plugin's window a child of the
companion; the main window owns the wrapper. Proven by experiment (2026-12-23):

- Right after `show_viewport_immediate` RETURNS, `WindowFromDC(wglGetCurrentDC())` is that
  viewport's window, also for two wrappers with one title and a minimised one. Inside the closure
  it is another window of ours. It rests on eframe 0.34.3 leaving the viewport's surface current
  (`glow_integration.rs`, `render_immediate_viewport`): check again at every eframe upgrade.
- It needs WGL. Under eframe's EGL fallback it returns null: docking gives up, the wrapper shows the Generic tab and a line is logged.
- A docked child paints over the wrapper's content through resize, minimise and restore.
- While the child has the focus winit reports the wrapper unfocused; `GetFocus` names the child.
- Not for a deferred viewport (the Online libraries window): the call has no "after it returns".
  That one is found by its title inside its own closure (`remember_titled_window`).
- Keys: one `WH_GETMESSAGE` hook on the GUI thread, from the first companion on, takes the
  `KeyGrab` keys pressed inside a companion before `TranslateMessage` and turns the message into
  `WM_NULL`, so no `WM_CHAR` follows. A taken key's repeats and release are taken wherever they
  arrive. The hook puts a taken key in a queue and invalidates the wrapper's window; `route_keys`
  reads the queue in the frame that follows.
- Focus: Windows moves it to no child window on a click. The same hook does (`focus_pressed`): a
  mouse press in the plugin focuses the window pressed unless the focus is inside already, one
  on the wrapper's own area (the bar, not its title or border) takes it back. When the wrapper is
  active again Windows focuses the wrapper itself; a subclass on it (`focus_keeper`; `WM_ACTIVATE`
  is sent, so the hook never sees it) notes the window that had the focus and gives it back, until
  a `hide`. So does lighting the keyboard pill (`set_key_grab`), whose click took the focus out of
  the plugin.

A floating companion instead of a docked one was tried and cost key handling and focus.

Never create a window of ours invisible to show it later: they draw with OpenGL. Wrappers and their
bar's overlay did so from `7e830433` (25 December) on, to hide that winit shows a new window before
it sizes and places it. In optimised builds, once a third-party plugin's editor had been open, a
reopened wrapper and every window of ours opened after it (a MIDI editor) stayed white, the main
window stopped updating while the app kept working, and later the app faulted inside the graphics
driver, which shows where it broke, not why. Debug builds were stable; the mechanism is not known. Bisected on
2026-12-27 with optimised builds: `2985df53` stable, `ed09588f` white, master white, master
with only the hidden start off stable (Surge XT, Vital, Serum 2; CLAP and VST3). Ruled out: docking
with `SetParent` against floating, egui_glow's GL error checks, the keyboard focus commits, the
driver's state (a restart).

**The fault came back on 2026-12-28, open.** An optimised build of master `f51171ba`, which has the rule
above, turned white again, so the rule alone does not prevent it; whether this is the same cause is not
known. Keep the rule. Observed, twice within fifteen minutes, with Serum 2 (VST3) on a track:
- First: the tester maximised that track's MIDI editor; Windows closed the app as hung (event 1002,
  16:57:44). Second: the MIDI editor opened white, the main window no longer redrew, and what enlarging the
  white window exposed was black. The process still answered: GUI thread waiting for messages, CPU near zero.
- The log ends the same way both times: the Serum 2 wrapper docked and open, then `closed by the app,
  opening Some(PianoRoll(..))`, `companion ..: hidden`, `wrapper "..": visible false`. In the second run
  the next window of ours, the MIDI editor, was white; the first run was reported as the same white wrapper
  and ended in the hang. In the first run a bundled instrument's wrapper was opened and closed in between.
- In the white run the wrapper was hidden and minimised (`WS_MINIMIZE`); the companion was a hidden `WS_POPUP`
  owned by the main window, with one `VSTGUI...` child. `d3d11.dll`, `dxgi.dll` and `dcomp.dll` were loaded
  beside `opengl32.dll`.

Treat it as a regression (Bram, 2026-12-28: "We had something stable in the past, now it is
broken"): make the steps reproduce it at will, then bisect with Fast-profile builds. Steps: open Serum 2's
editor, open that track's MIDI editor (which closes the wrapper), maximise it. Stable: `79a5eedf` (27
December, 21:57), which he used that evening with Serum 2. White: `f51171ba`. Not established: whether these
steps fail on `79a5eedf` too, so whether the fault was absent there or only not triggered; the builds of 28
December 09:29 and 12:14 were used for hours without a report of it. The window-related commits between, in order:
- `fe8e0343` a protected plugin's window opens with its wrapper; [X] gives the main window the focus
- `7b3af0a5` Escape gives the focus too; a raised window keeps its maximised size
- `723c93fe` a wrapper opened behind a dialog is created after it, not hidden
- `2e5d5c71` the window rule written at the builders (comments only)
- `de290f07` the `SLIMPHONIC_GUI_FLOAT` experiment removed from `embedded_gui/windows.rs`
- `a99af3a7`, `9a003bff` the window rule and the editor's focus explained (comments only)
- `01ad5147` CLAP `deinit` at closing
- `5bd1d031` a fault while closing leaves a record

The mechanism is not established. One untested idea: the plugin leaves a drawing context of its own current
on our GUI thread when its window is hidden (weakened: VSTGUI draws with Direct2D/Direct3D on Windows). A
cure must hold for any machine.

Next time: start with `SLIMPHONIC_GUI_DEBUG=1`, `SLIMPHONIC_PLUGIN_DEBUG=1` and `SLIMPHONIC_FRAME_LOG=1` (a
`[frames]` line a second shows whether frames still run), and make a memory dump before closing the app.
Two full dumps of the white state are on the Windows machine, unread for want of a debugger (Microsoft's
WinDbg): `C:\Development\slim-logs\slimphonic-white-20261228-170349.dmp` and one made with Task Manager.
Proposed, not built: under `SLIMPHONIC_GUI_DEBUG`, log every open, show, hide, resize and maximise of our own
editor windows; only plugin wrappers log today, so the open and the maximise above are not in the log.

winit also makes a window on a monitor of the system's choice, in that monitor's scale, so the
overlay is sent its position again once its own scale is known
(`wrapper_overlay::overlay_position`).

A wrapper can show at a wrong spot for an instant. Not pursued (Bram, 2026-12-28: "Drop it
(Recommended)"). `WindowPlacements::place` gives the position at creation; egui-winit 0.34.3 applies it
twice, as a logical position at creation and as a physical one after it. Whether the two disagree on a
scaled display was never measured.

Not tried yet:
- The overlay on two monitors of different scaling.
- Keys in a plugin that runs its own thread for its window (the hook does not see that thread), or
  through an IME; keys in a JUCE plugin, which installs its own `WH_GETMESSAGE` hook that runs
  before ours and may eat a key first (try with Surge XT).

Known flaws with two monitors of different scaling:
- A wrapper left on the other monitor can reopen off-screen or in the wrong place: its position is
  remembered in its own points, replayed in the main window's, and kept on a guessed monitor.
- A wrapper cannot be dragged more than about 40 % onto the other monitor, cause not known.
  `SLIMPHONIC_GUI_DEBUG=1` logs each change of a wrapper's scale and each size it is sent; a scale
  that flips back and forth during the drag is the loop we suspect.

Known limits of a protected plugin's editor (a window of its host child's own, `EditorWindow`):
- It can go behind Slimphonic when a Slimphonic window is clicked: it has no owner in the app.
- Windows picks its place, not beside the wrapper; its title is the plugin's name only.
- While the user drags its title bar or border the child answers no request (they time out after
  2 s), and a resize reaches the plugin on release.
- A move to a monitor with another scale is not followed, and it has no GUI scale control.
- The 60 s hidden-window rule does not free it.
- A plugin that destroys its own window may reopen blank: [X] and the button only hide and show.

## Every `// WINDOWS:` marker

Each stub arm and each table cell the Windows session fills in carries a `// WINDOWS:` comment
(`grep -rn 'WINDOWS:' src`). `every_windows_marker_is_in_the_handbook` (`src/source_audit.rs`)
fails when a file has a marker and this section does not name the file. In the order of the
first day:

| File | Item | What to do |
|---|---|---|
| `build.rs` | the Ableton Link shim's compile (`cfg` on `CARGO_CFG_TARGET_OS`; the Windows arm is the early return) | `x86_64-pc-windows-msvc`: drop the early return for it, add the three defines and the system libraries beside the Linux ones; `x86_64-pc-windows-gnu` (the check) keeps the return |
| `app_self_test.rs` | `isolate_from_the_user` | the `dirs` crate uses Known Folders on Windows and ignores `HOME`: isolate the config, state, data and cache folders another way (or point the self-test's home through a parameter) |
| `platform/fd.rs` | `poll_ready` | nothing: no fd support; CLAP `posix_fd_support` is not offered. VST3 `IRunLoop` is, on every system: its timers work, `registerEventHandler` returns OK and the handler never fires on Windows |
| `platform/fs.rs` | `set_executable` | nothing: a file runs by its extension |
| `platform/fs.rs` | `is_hidden` | a name starting with `.` already hides; the `cfg(windows)` arm adds `FILE_ATTRIBUTE_HIDDEN` |
| `platform/fs.rs` | `is_executable` | `PATHEXT` decides, see `candidate_names` in `web_catalog/tools.rs` |
| `platform/fs.rs` | `free_bytes` | `GetDiskFreeSpaceExW` (the caller's available bytes) |
| `platform/fs.rs` | `exchange` | `ReplaceFileW` or a `MoveFileExW` pair through a scratch name |
| `platform/fs.rs` | `passwd_home` | none: `dirs::home_dir` already serves |
| `platform/fs.rs` | `write_atomic` (every project file: temp beside, rename over) | `std::fs::rename` already replaces on Windows (`MoveFileExW` with replace); `Durability::Synced` uses `sync_all`, nothing to fill |
| `embedded_gui.rs` | `main_window_pointer` (X11 `QueryPointer` on the main window; `None` on macOS: a file drag then has no position) | filled in (`embedded_gui/windows.rs`): `GetCursorPos` + `ScreenToClient`, divided by the scale, `None` outside the client area |
| `platform/os.rs` | `boot_id` (`/proc/sys/kernel/random/boot_id`) | boot time from `GetTickCount64`, or leave the fixed string |
| `platform/os.rs` | `machine_id` (`/etc/machine-id`, empty when unreadable: the saved collaborator id is then kept) | the registry's `MachineGuid` |
| `platform/os.rs` | `login_name` (`$USER`, else `$USERNAME`) | `GetUserNameW`, or leave `%USERNAME%` |
| the sessions folder | `settings::sessions_dir()` = `state_dir()/sessions`, one `<pid>.json` per window | nothing to fill: `state_dir()` maps to local app data |
| `platform/signals.rs` | `install_crash_recorder` (the crash record) | done (`platform/signals/win.rs`): `SetUnhandledExceptionFilter`, so only a fault nothing handled is recorded, plus a vectored handler for heap corruption alone, which never reaches the filter; the raw stack words from `Rsp` up, and the loaded modules written in the form of Linux maps lines, so `crash_record.rs` has one parser. A plugin that installs its own crash reporter replaces our filter, and that crash may go unreported. A fail-fast (`abort`, a panic that may not unwind) reaches no handler and leaves none |
| `platform/signals.rs` | `install_exit_recorder` | nothing yet: no exit hook sees `ExitProcess`, so a plugin that quits the process goes unreported |
| `platform/process.rs` | `kill`, `die_with_parent` (the sandbox's host child) | done: `TerminateProcess`; a Job object with `KILL_ON_JOB_CLOSE` instead of `PR_SET_PDEATHSIG`, joined by the parent (`end_with_this_process`); what a plugin starts leaves the job |
| `platform/doorbell.rs` | `Doorbell` (futex wake and wait on a shared word) | done: an auto-reset Event beside the word (`Sleeper`, empty on Linux), duplicated into the child (`WaitOnAddress` is in-process only) |
| `platform/shm.rs` | `SharedMemory` (memfd, populate, touch, `mlock`) | done: `CreateFileMappingW` + `MapViewOfFile`, touched but not locked; the fd is a handle, duplicated into the child |
| `platform/channel.rs` | `Channel` (socketpair as the child's fd 0, `SCM_RIGHTS`) | done (`platform/channel/win.rs`): a named pipe with overlapped I/O as the child's stdin; the memory handle is duplicated into the child and its value sent over the pipe |
| `plugin_sandbox/mod.rs` | `AVAILABLE` (`false` off Linux: every plugin in-process, no Generic-tab checkbox, a crash turns no protection on) | done: `true` |
| `platform/gui_thread.rs` | the child's main thread before and between a plugin's windows; nothing on Linux | done: per-monitor-v2 DPI awareness and `OleInitialize` before the load, the message queue drained on every pass of the child's loop |
| `platform/dylib.rs` | `open` | done: `LoadLibraryExW` with `LOAD_WITH_ALTERED_SEARCH_PATH` (the plugin's own folder, then the standard order with PATH); lazy binding does not exist on Windows |
| `platform/dylib.rs` | `this` (the `cfg(all(test, windows))` arm) | verified on Windows (the LADSPA and fake-plugin tests use it) |
| `vst3_host/module.rs` | `open_and_enter` | done: `InitDll` and `ExitDll` when exported, the second as the process ends (`exit_modules`; CLAP's `deinit` likewise, `clap_host::deinit_entries`); no unload |
| `plugin_format.rs` | `formats` | LADSPA stays absent (decision 3); nothing to fill in |
| `web_catalog/mod.rs` | `catalogue_on` | the signed `windows.json` in the catalogue repo (decision 5) |

The non-Linux arms of `audio_backend` and `fd_waker` carry no marker: they are the features
themselves (WASAPI, an event waker).

## `// LINUX-CHECK:` markers

The Windows work changed code Linux runs too, and nobody has run it there yet. A
`// LINUX-CHECK: <what to do, and what must be true>` line sits above each such change whose
behaviour only a run on Linux can prove; what merely has to compile gets none, the Linux build
finds that. `grep -rn "LINUX-CHECK" src crates plugins scripts` lists them. Delete a marker once its check
passed on Linux.

## macOS: `// MACOS:` and `// MACOS-CHECK:` markers

`// MACOS:` sits above code only a Mac runs. `// MACOS-CHECK: <what to do, and what must be true>`
sits above what only a run on a Mac can prove; `grep -rn "MACOS-CHECK" .` lists them, and a marker
goes once it passed on a Mac (some are spelled `MAC-CHECK:`; grep that too). `build.rs` on a Mac
builds the bundled plugins into `plugins/<crate>/aarch64-apple-darwin/`. A Mac user may commit those `.clap` files like the
Linux and Windows ones, though this build does not remap the home folder out of them as
`scripts/ritual.sh rebuild-clap` does on Linux.

## First day on Windows

1. Install the MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and the Visual
   Studio build tools.
2. Rebuild the plugins whose source is newer than their committed Windows `.clap`:
   `scripts\rebuild-clap.ps1 <plugin>`, into
   `plugins/<crate>/x86_64-pc-windows-msvc/<name>.clap` (a renamed `.dll`;
   `plugin_library::bundled_clap` picks the folder).
3. `cargo build`, then `cargo test`: the Linux-only tests are gated `cfg(all(test, target_os =
   "linux"))` or `cfg(unix)`, listed by `grep -rnE 'all\(test, target_os|cfg\(unix\)' src`.
4. Fill the markers (section above) in this order: fd, fs and process, dylib (rt and
   sleep are done), then the audio backend (WASAPI input and output, in the shape of
   `audio_backend/jack/`: a backend file behind `AudioBackend`, pushed in `default_backend`; a new `BackendId` variant, whose `match`es the compiler then points out), plugin
   GUIs (`embedded_gui/windows.rs`; done), and last WebView2 for the online libraries.
   Folders already work (`dirs`).
5. The ritual's Windows variant: `scripts/ritual.sh` and `rebuild-clap` are bash; a PowerShell
   script or a `cargo xtask` is the session's call. The smoke run plays out loud on the real
   device; the two-backend smoke run has no JACK there. After any shared change run
   `scripts/ritual.sh --windows-check` from Linux or CI: it fails on any error and on any
   warning that is not dead code (the Windows session removes those as it fills the seams).

## Open questions for the Windows session

- On a Modern Standby laptop on battery, Windows ends a system-required request about five minutes after the sleep timeout, so a long take can still be cut: untested.
- WASAPI shared versus exclusive mode, and the buffer sizes each allows.
- `tools/install_clap_plugins.sh` is bash and `.so`-shaped (it symlinks into `~/.clap`); what replaces it on Windows. `scripts/rebuild-clap.ps1` stands in for `rebuild-clap`.
- The smoke run there: it plays out loud on the real device.
- Test builds use a `cfg!(test)` temporary root set before `main` through `.init_array`
  (`platform/test_tmp.rs`); Windows needs another way.
- `fd_waker.rs`'s epoll arm still sits outside `platform/` (the tree-wide guard allows the file); a later unit may move it.
- The catalogue's glibc facts (`gnu_get_libc_version`) answer `None` off Linux, so no plugin is held back by an unknown glibc.
- `cargo check` for `x86_64-pc-windows-gnu` reports dead code (the Linux-only features are absent, so their helpers are unused); the check ignores "never used" warnings, and the list shrinks as the seams fill.
