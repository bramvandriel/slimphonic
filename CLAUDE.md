# Project: Slimphonic (Rust)

A lightweight, low-dependency digital audio workstation for Linux, built
with Rust and a native egui GUI. Minimal system dependencies (no GTK/Qt
requirement) and a clean separation between the real-time audio engine
and the UI are core design goals, not just a starting constraint —
several plugin-hosting decisions below (hand-rolled CLAP/LADSPA/VST3 hosts
instead of SDK crates) exist specifically to keep that true.

## How these docs are laid out

This file is loaded into every session and subagent, so it holds only what
applies everywhere: the design goals, the real-time invariants, the
data-model shapes, the UI region names, an index and the conventions.
Everything else lives next to the code, in nested `CLAUDE.md` files that
Claude Code loads when a file inside that directory is read or edited, or
in `docs/` (tracked, never auto-loaded: read it when the index points
there). A nested file loads only for files *inside* its directory:
`audio.rs`, `clap_host.rs`, `vst3_host.rs` and the `app_*.rs` files sit at
`src/` itself and pull in nothing, so read the file the index names before
working on one of them.

**If you are a subagent:** your brief and your agent definition
(`.claude/agents/`) say what to read. Use the index below only to find the
one area file your files belong to; do not read the rest of `docs/`.

- `docs/guards.md` — every audit test and ritual check that can fail a change: what trips it,
  how to satisfy it. Read before the first build.
- `docs/ui-layout.md` — every Tracks, Mixer, Browser and panel behaviour in full (`src/ui/CLAUDE.md`
  points here); `docs/audio-engine.md` — the engine, clip player and frozen player in full
  (`src/audio/CLAUDE.md` points here). A subagent reads the entry for what it is changing.
- `docs/recipes.md` — "how do I ..." one-liners naming the function or file (test fixtures,
  warnings, held notes, rebuilding a `.clap`).
- `docs/code-map.md` — every file directly in `src/` (which loads no nested
  file), the concept it owns and the area document to read; each area file
  opens with the same kind of map for its own directory.
- `docs/windows-port.md` — the Windows port's handbook: the seams, what Windows fills in, the first day's order.
- `docs/design-notes.md` — what each plan in `plans/` decided and which of
  it shipped. `plans/` is gitignored on purpose (working notes, local to
  whoever is working on the project; finished ones in `plans/done/`), so a
  fresh clone has only this record. Read a feature's entry before reworking
  it; add or update one when a plan ships.
- `StyleGuideAndTips.md` — an index to the numbered lessons (*how* to build
  and fix things here), which live in the area files under their old numbers.
- `AdversarialReviewGuide.md` — the checklist for the periodic "adversarial
  review" passes; follow its chapters rather than improvising a review.
- `docs/claude-md-move-map.md` — where each section of the old single
  `CLAUDE.md` and `StyleGuideAndTips.md` went.
- `.claude/skills/subagents-manager/SKILL.md` — how a managing session
  delegates work to agents and merges it back; `.claude/agents/implementer.md`
  and `explorer.md` are the agent types it spawns.
- `.claude/skills/consistency-review/SKILL.md` — the whole-codebase hunt for
  missing abstractions and things done in more than one way, every layer; reports
  effort/impact to Bram, never fixes.
- `.claude/skills/feature-development/SKILL.md` — a new feature from Bram's ask to merged code:
  the questions, the research (our code, other DAWs, users, audio practice), the plan's shape.
- `.claude/skills/plan-review/SKILL.md` — how a plan in `plans/` is reviewed
  before it is built: Bram's six questions, the review lenses, folding findings in.
- `README.md` and `CONTRIBUTING.md` are the short public-facing versions.

## Where things live

| Area | Read |
|---|---|
| Audio engine and its real-time rules: `audio.rs`, `audio/`, `audio_backend/` (cpal, `jack/`, `auto.rs`), `lock.rs`, `published.rs`, `live_events.rs`, `plugin_readouts.rs`, `metering.rs`, `rt_priority.rs`, `atomic_value.rs`, the MIDI effects stage (`audio/midi_stage.rs`) | `src/audio/CLAUDE.md` |
| Recording and external input: `audio_input*`, `take_writer*`, `take_timing.rs`, `clock_drift*`, `take_drift*` | `src/audio_input/CLAUDE.md` |
| Plugin hosting, format-neutral: `effects.rs`, `instrument.rs`, `ladspa.rs`, `plugin_*.rs`, `param_mirror.rs`, restarts, parameter sync, `thread_pool.rs`, `audio_role.rs`, plugin kinds and MIDI effects | `docs/plugin-hosting.md` |
| Plugin sandbox (crash-isolated hosting): `plugin_sandbox/` | `src/plugin_sandbox/CLAUDE.md` |
| CLAP host: `clap_host.rs`, `clap_host/`, `embedded_gui.rs`, `crates/clap_abi` | `src/clap_host/CLAUDE.md` |
| VST3 host: `vst3_host.rs`, `vst3_host/`, `crates/vst3_abi` | `src/vst3_host/CLAUDE.md` |
| Session model: `main.rs` types, every `app_*.rs`, automation, project file, undo, track hierarchy, time signature, loop range, MIDI I/O and clock sync, Ableton Link (`link_sync.rs`, `link_sync/`, `app_link_sync.rs`), settings, the control scheme (`controls.rs`), untrusted-input loading, MIDI clip performance (`midi_performance.rs`) | `docs/session-model.md` |
| MIDI generators (Schrittmacher) | `src/midi_generator/CLAUDE.md` |
| GUI: `ui/`, fonts, theme, widgets, every plugin panel, the egui lessons (one line each; full text in `docs/ui-lessons.md`) | `src/ui/CLAUDE.md` |
| Web plugin catalogue: `web_catalog/`, `app_web_catalog.rs`, `catalog/linux.json` | `src/web_catalog/CLAUDE.md` |
| Online libraries (Splice, BandLab, Freesound in a web window): `online_libraries/`, `app_online_libraries.rs`, `ui/online_libraries_ui.rs` | `src/online_libraries/CLAUDE.md` |
| DSP, music and plumbing crates (`swing`, `arp_patterns`, `chords` ...) | `crates/CLAUDE.md` (`crates/chaos_osc/CLAUDE.md`, `crates/physmod_core/CLAUDE.md`) |
| Bundled CLAP plugins, the Arpeggiatore MIDI effect among them | `plugins/CLAUDE.md` (`plugins/slimphonic_triadic_synth/CLAUDE.md`) |
| Any file directly in `src/`: its concept and its area document, one row per file | `docs/code-map.md` |
| The before-commit ritual, `.clap` rebuilds | `scripts/ritual.sh --help` |
| The website, slimphonic.eu: only `website/` is published | `.github/workflows/website.yml` |
| A new feature, from the ask to the plan and the close | `.claude/skills/feature-development/SKILL.md` |
| Delegating to agents, worktrees, merging | `.claude/skills/subagents-manager/SKILL.md` |

## Tech stack

- **Language:** Rust (2021 edition)
- **Build target:** `x86-64-v2` (SSE4.2, SSSE3, POPCNT: every x86-64 CPU
  since about 2009), set once in `.cargo/config.toml` for the app and,
  since cargo reads it from every directory below the repo root, for each
  `plugins/*` and `crates/*` project built on its own. Moving to `x86-64-v3`
  (AVX2) is not planned: it would exclude the Celeron/Pentium Silver
  machines sold until about 2020. A `RUSTFLAGS` variable would replace
  that flag; add flags through `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS`,
  which merges with it.
- **Audio I/O:** behind one `audio_backend::AudioBackend` trait. On Linux two real
  backends: `cpal` output plus one libpulse capture per input device, and JACK
  (pipewire-jack's `libjack.so.0`, dlopened and bound by hand, so no build dependency;
  inputs arrive inside the process callback on the output's clock). `AutoBackend` picks
  one: JACK first, cpal when no server answers, overridable by the Backend row of Settings >
  Audio…, `settings.json` or `SLIMPHONIC_BACKEND`. Under JACK lost output links are relinked
  within a second; `SLIMPHONIC_JACK_AUTO_RECONNECT=0` turns that off. `NoInputs` stands in
  for capture elsewhere; tests run the engine on `audio_backend::fake`.
- **Audio file decode:** `symphonia` (WAV, AIFF, MP3, AAC, MP4-container
  formats), behind `crates/audio_decode`, which the app, the Sampler and
  the Drum Kit all decode through; no separate WAV-only crate.
- **MIDI I/O:** `midir` for device I/O; MIDI clips round-trip through
  real Standard MIDI Files on disk (`midi_file.rs`), not a custom format.
- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt).
- **Plugin hosting:** hand-rolled hosts, **not** the `clack`/`vst3-host`
  SDK crates the project originally planned to use (`plans/
  CLAUDE-scaffolding-era.md` keeps that plan for history): both C ABIs are
  small and stable enough to bind directly, and doing so keeps the
  dependency tree minimal. CLAP is the primary format, and every bundled
  instrument is an ordinary CLAP plugin, not special-cased Rust DSP; LADSPA
  is effects only; VST3 hosts effects and instruments with native GUI and
  state. A plugin is an instrument, an audio effect or a MIDI effect (notes in,
  notes out, before the instrument; `HostedKind`), in CLAP and VST3 alike. One format-neutral layer above all three (`plugin_source.rs`) and
  one format registry below the session (`plugin_format.rs`): the app's
  load, save and undo paths never branch on the format.
- **Realtime scheduling:** `libc` (direct `SCHED_FIFO` attempt) + `zbus`
  (blocking D-Bus client for RealtimeKit), the standard unprivileged way
  desktop Linux grants real-time thread priority, so the audio thread
  needs no special group (`rt_priority::raise_audio_thread_priority_async`).
  Test builds never request it (one `cargo test` run would use up the
  user's whole RealtimeKit allowance); `SLIMPHONIC_REALTIME=0` skips it
  at runtime. While the transport plays, a take records or an export runs, the app holds
  off system suspend (`platform/suspend.rs`, over the same `zbus`);
  `SLIMPHONIC_INHIBIT=0` skips that. Under JACK the app raises the callback
  thread itself (PipeWire's own request fails on this machine's portal) and the pool's
  workers join at exactly that priority. Every OS call (these, the core count, CPU pressure) sits behind
  `src/platform/`, a stub elsewhere; a test keeps them out of the audio and
  pool code.
- **Serialization:** `serde`/`serde_json` for the project file format
  (`project.rs`): a hand-written, versioned-by-hand schema, not a
  `#[derive]` on the runtime structs, so the two shapes evolve apart.
- **Web catalogue (no HTTP crate):** `sha2` and `image` (png, jpeg) are the
  only crates it added. Downloads and archives go through the system `curl`,
  `tar`, `unzip`, `ar` and `7z`, all run by `web_catalog/tools.rs`, the only
  file that names `Command` (a test greps `src/` for it).
- **Export encoders:** `flac-codec`, `mp3lame-encoder` (LAME, LGPL) and
  `vorbis_rs`, compiled in on every system and named only by
  `src/encoders.rs`. WAV is our own `wav_writer`.

## Architecture

Three layers, cleanly separated:

1. **Audio engine** (`audio.rs`, `audio/`) — runs on the backend's callback
   thread. Its real-time rules hold for every change that touches code the
   audio thread runs, whichever directory it sits in (the plugin hosts, the
   bundled plugins, the readouts the GUI draws). The full text, with the
   reasons, is `src/audio/CLAUDE.md`, "Real-time rules"; the invariants:
   - A live value is a plain atomic on `TrackHandle`, written by the GUI;
     anything bigger goes over `published::Published` (a `Mailbox`): the
     GUI publishes a copy, the audio thread installs it, the GUI frees the
     old one. No shared lock, no allocation or free on the audio thread.
   - The audio thread only ever `try_lock`s, through `lock::LockIgnorePoison`,
     and a failed try skips that block's work, never stalls.
   - With Threads on Auto, independent tracks render on the parallel graph's
     workers (`audio/parallel.rs`), bit for bit the serial mix: every rule
     here holds for those workers too, and the callback may wait for a task a
     worker claimed (`src/audio/CLAUDE.md`, "The parallel track graph").
   - Every hosted plugin is split in two: an audio half behind a
     `lock::AudioMutex` (taken by the GUI only for a pointer swap), and a
     main-thread half (`native_gui`) that serves every main-thread call.
     Live notes and controllers reach the audio half through
     `live_events.rs`; per-frame meters come back through `plugin_readouts.rs`.
   - A plugin restart takes no lock: a request sets `ATTENTION_RESTART`, the
     GUI's per-frame pass runs the suspend handshake (`docs/plugin-hosting.md`).
   - Events are sample-accurate (a frame offset per note, `f64` beat math),
     gains ramp per block, FTZ/DAZ is on. A plugin must honour the offset too
     (`plugins/CLAUDE.md` has the pattern and the two tests a new instrument needs).
   - The callback is wrapped in `catch_unwind`; a GUI watchdog rebuilds a
     stalled stream. `playhead_samples` has one writer, the callback; the GUI
     posts seeks (`pending_seek`).
   - Accepted residual risk (the user, 2026-09-25): swapping a plugin during
     playback can lose that one track or slot one block, counted by the
     dropout counters. Not to be reopened unless the counters show losses.
2. **Session model** — tracks, clips, routing, undo/redo, all GUI-thread-
   owned. `main.rs` holds only type *definitions* plus `SlimphonicApp`'s
   top-level `update`; the behaviour is split by domain into `app_*.rs`
   files, each listed with its concern in `docs/session-model.md`. When a
   request touches one domain, go straight to its `app_*.rs` file.
3. **GUI** (`ui/`, one file per panel) — reads and writes the session model,
   drives playback commands, never touches audio buffers directly.

### Core data-model patterns

Two patterns repeat throughout the codebase; reach for them first before
inventing a third way to shape new state (full text, with the history of
why: `docs/session-model.md`).

- **One `Track` struct, one `TrackKind` enum** (`Instrument`, `Bus`,
  `Sample`, `Recording`, `Automation`, `Group`, `Midi`, `Reference`), not eight track types. Each
  kind turns pieces on or off inside shared rendering/drag/reorder code
  (`draw_track_name_button`, `track_shows_mute_solo`,
  `Track::shows_input_knobs`). A `Group` is a Bus with membership
  (`TrackKind::is_bus_like`), `Recording` a structural superset of `Sample`
  (`TrackKind::supports_sample_clips`), a `Midi` track notes only, no audio
  (`TrackKind::plays_notes`, `makes_audio`), and a MIDI generator a `MidiClip`
  with `generator: Option<Generator>`, not a fourth clip kind. Parallel,
  bespoke shapes have been corrected back to this one three times.
- **Library clip / instance split**, the same shape for MIDI, sample and
  automation clips: a *library* entry holds the content, independent of
  where it is used; a lightweight *instance* (an id, a reference, a
  placement) records one placement on one track's lane. The placement is
  one shared `clip_placement::Placement`, reached through `Deref` and the
  `PlacedClip` trait, so moving, trimming, hit-testing and persisting are
  written once. Automation also has a flattened *placed* shape the audio
  thread reads, rebuilt every frame.

## UI layout

Five-region `eframe` layout. These are the agreed names for each region;
use them in code comments, commit messages and conversation, never ad hoc
descriptions like "the left panel". Each region in full: `docs/ui-layout.md`.

- **Top menu** (`ui/top_bar.rs`) — full width: transport, tempo, time
  signature, project name, the **Settings** menu (Audio…, Control
  scheme…, Play helpers…, Collaboration…, UI scale; Welcome screen…, About Slimphonic…).
- **Status bar** (id `"feedback_row"`) — full width, below the Top menu:
  transient feedback only. Not a right-click menu.
- **Browser** (`ui/file_browser.rs`) — left: the Samples, Instruments,
  Effects and Clips tabs (the plugin catalogue lives in the Instruments and Effects
  tabs' "From web" section and the Manage plugins dialog).
- **Tracks** (`ui/tracks.rs`) — the track list, one row per `Track`, with
  its timeline lane. Deliberately not called "Sequencer."
- **Mixer** (`ui/mixer.rs`) — right: one row per track, aligned with the
  Tracks rows; knobs and the routing cables.
- **MIDI and audio effects** (`ui/effects_ui.rs`) — bottom: the selected track's
  or Master's effect chain, a track's MIDI effects at the left of the same one-scrollbar row.
- **Plugin wrapper window** (`ui/effects_ui.rs`) — the instrument and
  effect editor windows.
- **Export dialog** (`ui/export_ui.rs`) — File > Export… (Ctrl+Shift+E):
  a modal over the main window; renders offline and writes the files.

## Established conventions

- **Licences:** the app is GPL-3.0-or-later; every `crates/*`, `plugins/*`,
  `tools/clap_gui_probe` and `tools/piano_set_builder` project is `MIT OR Apache-2.0` (its Cargo.toml
  and the two symlinked licence files). A building block never copies or
  depends on app code; a new crate or plugin gets the same `license` line
  and symlinks. A new dependency must be GPL-3.0-compatible, and for a
  building block permissive too.
- **Dependency versions:** a new dependency starts at the version crates.io
  shows that day (`cargo search <crate> --limit 1`), never a version typed
  from memory: the first commit's `egui = "0.29"` was two years old, and
  Cargo never crosses a 0.x minor on its own. `scripts/ritual.sh deps`
  (once the dependency-refresh plan's D0 lands) lists how far each one has
  fallen behind; the managing session runs it at the start of each campaign.
- **Pre-1.0, backward compatibility is not a goal.** No released version
  exists, nothing depends on an old project-file shape or API. Rename,
  restructure or remove outright when it makes the code cleaner; no
  deprecated aliases, no migration layers "just in case". Revisit at v1.0.
- **Before every commit:** `scripts/ritual.sh --auto` (`--help` for the tiers and the other
  options). Every unit, implementers' included, runs `scripts/ritual.sh --auto --no-smoke` on its
  own uncommitted changes (new files too) BEFORE its commit; a clean tree needs
  `--base <ref>` to check committed work. It picks a tier from the changed files and prints it, the deciding file and the
  steps: **docs** (`*.md`, `docs/`, `.claude/`, `website/`) runs the source-reading audits; **plugin** (only
  files of a `crates/<x>` the app does not compile, or of a `plugins/<x>`) runs each project's own
  ritual, the app tests that load the `.clap` files, no whole-app suite; **tests** (only app test
  files, `*tests.rs` or under a `*_tests/` folder: test, clippy, fmt, no build); **normal**
  (`src/ui/`, `fonts.rs`, `theme.rs`, `assets/` but presets, the palette) runs build, the
  whole test suite, clippy on stable, fmt and licences; **full** (every other path, and any
  doubt) is the whole ritual: build, test, clippy with warnings denied (stable only
  locally: CI also runs the `+1.99.1` clippy, for the app and for each crate and plugin), `cargo fmt --check`, licences and the release smoke runs (`SLIMPHONIC_SMOKE=1`,
  which plays a built-in song and prints one `[smoke]` line with the dropout counters, then
  `[smoke] shutdown done` and, after the plugins' exit calls, `[smoke] exit done`), plus `--crate`/`--plugin` for each changed crate or plugin. Plain
  `scripts/ritual.sh` is still the full ritual. All of it clean before a change is done.
  The managing session's `--merge-check` builds its smoke runs with the fast profile, not release.
  CI (`.github/workflows/ci.yml`, daily, also the `+1.99.1` clippy) runs the same for the app and for each
  `crates/*` and `plugins/*` project separately, with warnings denied
  through `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS`, so a crate's own
  tests must keep compiling even when only the app uses it.
- **A change to DSP or the audio path also gets the offline benchmarks, once per branch, run by
  the managing session at the merge** (never by an implementer: a cold release build of the app's
  tests takes over ten minutes; `.claude/skills/subagents-manager/SKILL.md` section 9):
  `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`
  (`clap_host/bench.rs`, `audio/bus_routing_tests/bench_tests.rs`'s `bench_mix_callback`). Old
  vs new must run in one process, interleaved: `SLIMPHONIC_BENCH_BASELINE=<dir of the old
  .clap files>`, plus `SLIMPHONIC_BENCH_COMPARE=1` to bit-compare outputs.
  This laptop's clocks swing 3x between runs with the power profile, so
  note `powerprofilesctl get` with the numbers.
- **Rebuilding a committed `.clap`:** `scripts/ritual.sh rebuild-clap
  <plugin>` (release build, `X.clap.tmp`, then `mv`). Never `cp` onto a
  `.clap`: a running app has the old one mmap'd and dies with SIGBUS.
  Commit the rebuilt binary with its source.
- **Worktrees, master and merging:** the user works directly on `master`
  and runs the app from the main checkout, so `master` is always left
  runnable and ritual-clean. Claude develops in a worktree, merges once
  ritual-clean by cherry-pick onto `master`, pushes and reports; asks first
  only for anything risky (a schema change, a plugin-swap lock window, a
  deleted feature). Never checkout or switch branches in the main checkout;
  never merge over the user's uncommitted edits, and never merge or run the
  smoke while his app runs (`pgrep -x slimphonic`). Subagents never merge or
  push. The full procedure, the brief template and the cleanup:
  `.claude/skills/subagents-manager/SKILL.md`.
- **Two or three implementers in parallel** (Bram, 2026-12-24), each with its own area, worktree
  and target folder; every app build through `scripts/buildq.sh`, one at a time; units prove
  themselves with clippy and their own tests, the full ritual runs once over the bundle; reviews
  start while the tests run; nothing builds while Bram plays. Skill sections 1, 3 and 8.
- **The DAW look:** every button, toggle, dropdown and field is ours, never a stock egui
  one. Buttons and toggles are built on `widgets::pill_core` in one of two styles,
  `PillStyle::DAW` (chrome: `pill_button`, `pill_toggle`) or `PillStyle::PANEL` (plugin
  panels: `button_pill`, `toggle_pill`), plus `PillStyle::TRACK` for the track name pill; dropdowns are `widgets::dropdown`, fields go through
  `widgets::flat_field`. Hover is a square exactly the face's rect behind the rounded face
  (only four corner dots show); no outlines. Enforced by `button_audit.rs`
  (`no_bare_button_in_the_daw_chrome`, `no_second_pill_painter`, exception marker
  `// not a pill: <why>`) and `popups.rs` tests. Full text: `src/ui/CLAUDE.md` lesson 25.
- **Every agent-written commit gets an independent review before it merges** (Bram, 2026-12-05:
  "do not save time by dropping intermediate reviews"): a fresh, read-only reviewer that did not
  write it, on every unit, small and deletion-only ones included; the managing session reading the
  diff does not count. The first iteration is rarely the slimmest: the review's follow-up is part
  of the unit. Speed comes from tooling and structure, never from skipping this. A reviewer's
  finding that only guards a rare, visible or temporary state is dropped before it is briefed,
  not built and removed later. Procedure: `.claude/skills/subagents-manager/SKILL.md` section 5.
- **Challenge Bram before building** (Bram, 2026-12-13: "you were a bit too sycophantic, I want
  you to point out my errors and avoid automatic validation"). His suggestions, requests and
  hunches about a cause are input, not decisions, until they have been checked.
  - Check each against the code or the facts before answering. Then say, in this order:
    what is wrong or unclear in it, if anything; what it costs or breaks; what he may have
    overlooked; whether you would do it, and what you would do instead.
  - No validation openers ("agreed", "good point", "you are right", "your wording is better").
    If the suggestion is simply right, build it and say what was done.
  - Say so before building when: his premise is factually off (a term, what a control does, what
    the code does today); two of his statements conflict; the suggestion adds a second mechanism,
    an exception or a special case; it contradicts a decision he recorded earlier (quote it); or
    a cheaper way reaches the same goal.
  - A wording of his is built to the letter only after its gaps are named (a missing name, reason
    or unit).
  - When you do not know, say that. Never agree to fill the gap.
  - Disagreement is one short paragraph with the evidence, then his call. Once he has decided
    with the facts in front of him, build it without reopening it.
- **A pinned value that moves is not re-pinned by whoever moved it** (Bram, 2026-12-13): a golden
  hash, a bit-identity or level figure. The implementer stops and reports; a fresh reader verifies
  the cause; then the new value is pinned.
- **No machine-specific solutions** (Bram, 2026-12): a fix holds for any Linux machine, never for
  this laptop's GPU, sound card or power profile. Claude installs nothing on his machine: it names
  the package.
- **Tests stay lean** (the six rules in `.claude/agents/implementer.md`, "Tests"; the review that
  set them: `docs/design-notes.md`, "Test review"). One rule, one test, as a table over the items;
  shared helpers (`test_tmp::TestDir`, `headless_frame`, `panel_probe`, `clap_test_host`,
  `wav_writer`) instead of a local copy; no test that something removed stays removed; no
  committed `#[ignore]`d listening, scoring or diagnostic harness; a pure conversion is tested by
  calling it, not through a save and reopen. Real-time, bit-identity, sample-accuracy,
  untrusted-input, crash-recovery and save-rollback tests are never trimmed for size.
- **Recorded audio: protect what is used, not every file.** A take the song uses, or one a crash
  left behind, must not be lost by accident. A take nothing uses (discarded, undone, never
  reopened) only has to survive 30 days: the start-up cleanup removes it. No scan, walk or guard
  to keep or resurface unused audio.
- **New state goes into an `app_state` group** (`src/app_state.rs`: takes, computer keys,
  renames, dialogs, perf readouts, save state, id counters, Tracks view; a track's view state is
  `Track::view`), never as a loose `SlimphonicApp` field; a test caps the field count
  (`source_audit::slimphonic_app_stays_grouped`). **Put code in the most logical place, never bent around a size limit.** Past 4,000 lines
  the ritual prints a warning and the managing session schedules a split (by concept, as
  `ui/tracks/`, `ui/effects_ui/` and `ui/file_browser/` are); 7,000 is the hard stop
  (`no_source_file_grows_past_7000_lines`). Test modules live in their own files (`#[cfg(test)] mod x;`).
- **A new panel, or a substantially reworked one, takes a read-only view and returns
  actions** for the app to apply (`ui/links_ui.rs`: `links_view`, `draw_links_dialog`,
  `apply_link_action`). Existing panels are not converted for their own sake.
- **Never `git add -A`**; stage files by name. Two stray paths
  (`session.txt`, `test_song/`) are deliberately left untracked. When
  another agent works in the same checkout, `git status --short` shows its
  files too; touch only your own.
- **Formatting:** `rustfmt` with `max_width = 100` (`rustfmt.toml`), in the
  main project and every crate or plugin you touched. Comments say *why*,
  briefly; no history narration.
- **Shared behaviour belongs in a shared function**, not copy-pasted per
  track kind or panel (`ui/tracks.rs`'s `draw_lane`, `draw_track_name_
  button`, `hit_test_edges`, ...), and new state extends the two data-model
  patterns above rather than adding a parallel shape.
- **Loading foreign/untrusted content** (a format this app did not write, a
  hand-edited `project.json`, a third-party kit) goes through
  `load_safety.rs`: `LoadWarnings` first (one per load, every problem
  reported once at the end), `load_guarded` as the `catch_unwind` backstop.
  Never a silent `unwrap_or_default()`. Detail: `docs/session-model.md`.
- **A background job's `DISPLAY` may be the user's live desktop.** Prefer
  the redirected smoke run over anything that opens a window, and no
  screenshot or input tooling without confirming the display is isolated.
  Redirect `cargo run` output to a file rather than piping it through
  another command: piping beside `timeout` has dropped buffered stdout.
- **`rust-analyzer` is installed** (matching the active toolchain): use it
  for symbol lookup, references and renames instead of grepping in the
  larger files.
- **`catalog/linux.json` is generated in the catalogue repo**
  (`~/Projects/slimphonic-catalog`): edit `overlay/<catalog_id>.json`, run
  `python3 -I tools/catalog_refresh.py --oas oas/index.json --overlay
  overlay/ --hidden hidden.json --categories categories.json --out linux.json`,
  copy the result to `catalog/linux.json` here, run `cargo test manifest`,
  and commit both repos. Never hand-edit the vendored file.
