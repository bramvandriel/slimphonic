# Project: Slimphonic (Rust)

A lightweight, low-dependency digital audio workstation for Linux, built
with Rust and a native egui GUI. Minimal system dependencies (no GTK/Qt
requirement) and a clean separation between the real-time audio engine
and the UI are core design goals, not just a starting constraint —
several plugin-hosting decisions below (hand-rolled CLAP/LADSPA hosts
instead of SDK crates) exist specifically to keep that true.

## How these docs are laid out

This file is loaded into every session and subagent, so it holds only what
applies everywhere: the design goals, the real-time rules, the data-model
shapes, the UI region names, an index and the conventions. Everything else
lives next to the code, in nested `CLAUDE.md` files that Claude Code loads
when a file inside that directory is read or edited, or in `docs/` (tracked,
never auto-loaded: read it when the index points there). A nested file loads
only for files *inside* its directory: `audio.rs`, `clap_host.rs`,
`vst3_host.rs` and the `app_*.rs` files sit at `src/` itself and pull in
nothing, so read the file the index names before working on one of them.

- `docs/design-notes.md` — what each plan in `plans/` decided and which of
  it shipped. `plans/` is gitignored on purpose (working notes, local to
  whoever is working on the project: lettered `A.`–`Z.` first, then dated
  `20260918.`; finished ones in `plans/done/`), so a fresh clone has only
  this record. Read a feature's entry before reworking it; add or update
  one when a plan ships.
- `StyleGuideAndTips.md` — now an index: its numbered lessons (*how* to
  build and fix things here, updated whenever a new class of mistake gets
  made and fixed) live in the area files below, under their old numbers.
- `AdversarialReviewGuide.md` (tracked) is a third kind: a structured
  checklist of review areas (correctness/duplication/reuse, comments,
  real-time audio safety, reviewing a not-yet-built design doc, spec/
  API-surface completeness, re-verifying old findings, untrusted
  input) built from this project's own review history plus external
  best-practice research. Read it, and follow its own chapters, before
  running one of the "adversarial review" passes this project does
  periodically — that's the standard process now, not something to
  improvise fresh per request.
- `docs/claude-md-move-map.md` — where each section of the old, single
  `CLAUDE.md` and `StyleGuideAndTips.md` went.
- `README.md` and `CONTRIBUTING.md` are the short public-facing versions.

## Where things live

| Area | Read |
|---|---|
| Audio engine: `audio.rs`, `audio/`, `audio_backend/`, `lock.rs`, `published.rs`, `live_events.rs`, `plugin_readouts.rs`, `metering.rs`, `rt_priority.rs`, `atomic_value.rs` | `src/audio/CLAUDE.md` |
| Recording and external input: `audio_input*`, `take_writer*`, `take_timing.rs`, `clock_drift*`, `take_drift*` | `src/audio_input/CLAUDE.md` |
| Plugin hosting, format-neutral: `effects.rs`, `instrument.rs`, `ladspa.rs`, `plugin_*.rs`, `param_mirror.rs`, restarts, parameter sync, `thread_pool.rs`, `audio_role.rs` | `docs/plugin-hosting.md` |
| CLAP host: `clap_host.rs`, `clap_host/`, `embedded_gui.rs`, `crates/clap_abi` | `src/clap_host/CLAUDE.md` |
| VST3 host: `vst3_host.rs`, `vst3_host/`, `crates/vst3_abi` | `src/vst3_host/CLAUDE.md` |
| Session model: `main.rs` types, every `app_*.rs`, automation, project file, undo, track hierarchy, time signature, loop range, MIDI I/O and clock sync, settings | `docs/session-model.md` |
| MIDI generators (Schrittmacher) | `src/midi_generator/CLAUDE.md` |
| GUI: `ui/`, fonts, theme, widgets, every plugin panel, the egui lessons | `src/ui/CLAUDE.md` |
| Web plugin catalogue: `web_catalog/`, `app_web_catalog.rs`, `catalog/linux.json` | `src/web_catalog/CLAUDE.md` |
| DSP and plumbing crates | `crates/CLAUDE.md` (`crates/chaos_osc/CLAUDE.md`, `crates/physmod_core/CLAUDE.md`) |
| Bundled CLAP plugins | `plugins/CLAUDE.md` (`plugins/slimphonic_triadic_synth/CLAUDE.md`) |
| The before-commit ritual, `.clap` rebuilds | `scripts/ritual.sh --help` |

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
- **Audio I/O:** behind one `audio_backend::AudioBackend` trait; today
  `cpal` output (ALSA, on a modern desktop PipeWire's ALSA layer) plus one
  libpulse capture per input device; tests run the engine on
  `audio_backend::fake`. Detail: `src/audio/CLAUDE.md`.
- **Audio file decode:** `symphonia` (WAV, AIFF, MP3, AAC, MP4-container
  formats), behind `crates/audio_decode`, which the app, the Sampler and
  the Drum Kit all decode through; no separate WAV-only crate
- **MIDI I/O:** `midir` for device I/O; MIDI clips round-trip through
  real Standard MIDI Files on disk (`midi_file.rs`), not a custom format
- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt). Fonts and headless text
  measuring: `src/ui/CLAUDE.md`.
- **Plugin hosting:** hand-rolled hosts for both formats actually
  supported today, **not** the `clack`/`vst3-host` SDK crates the
  project originally planned to use (see `plans/CLAUDE-scaffolding-era.md`
  for that original plan, kept for history) — both formats' C ABIs are
  small and stable enough to bind directly, and doing so keeps the
  dependency tree minimal, which is a stated project goal, not just
  incidental:
  - **CLAP** (`clap_host.rs`, `clap_host/`) — the primary format; every
    bundled instrument is an ordinary CLAP plugin, not special-cased Rust
    DSP. `src/clap_host/CLAUDE.md`.
  - **LADSPA** (`ladspa.rs`) — effects only. `docs/plugin-hosting.md`.
  - **VST3** (`vst3_host.rs`, `vst3_host/`, `crates/vst3_abi`) — effects and
    instruments, native GUI, state. `src/vst3_host/CLAUDE.md`.
  - One format-neutral layer above all three (`plugin_source.rs`) and one
    format registry below the session (`plugin_format.rs`): the app's load,
    save and undo paths never branch on the format. `docs/plugin-hosting.md`.
- **Realtime scheduling:** `libc` (direct `SCHED_FIFO` attempt) + `zbus`
  (blocking D-Bus client for RealtimeKit) — the standard *unprivileged*
  way desktop Linux grants real-time thread priority (what PipeWire/
  PulseAudio/JACK all use too), so the audio callback thread doesn't
  need the user in a special `realtime` group. See
  `rt_priority::raise_audio_thread_priority_async`. Test builds never
  request real-time priority (one `cargo test` run would otherwise use
  up the user's whole RealtimeKit allowance), and
  `SLIMPHONIC_NO_REALTIME=1` skips it at runtime too, to try the "not
  real-time" warning on a machine where real-time works.
- **Serialization:** `serde`/`serde_json` for the project file format
  (`project.rs`) — a hand-written, versioned-by-hand schema, not a
  direct `#[derive]` on the runtime session structs (see `docs/session-model.md`,
  "Project file format", for why that split matters).
- **Web catalogue (no HTTP crate):** `sha2` (the one hash: an archive's
  sha256) and `image` with `png` + `jpeg` (catalogue pictures) are the
  only crates it added. Downloads and archives go through the system
  `curl`, `tar`, `unzip`, `ar` and `7z`, all run by `web_catalog/
  tools.rs`, the only file that names `Command` (a test greps `src/` for
  it): argument arrays, never a shell; capped output; a killed child is
  always reaped.

## Architecture

Three layers, cleanly separated:

1. **Audio engine** (`audio.rs`; detail in `src/audio/CLAUDE.md`) — runs on
   the backend's callback thread: `EngineProcess` is the
   `audio_backend::Process` every stream calls once per block,
   `mix_callback` per sub-block of at most `MAX_BLOCK_FRAMES`. Real-time-
   safety rules that actually hold in this codebase, not just aspirations;
   they apply to every change that touches audio-thread code:
   - Every value the audio thread reads live (volume, pan, mute, tempo,
     ...) is a plain atomic (`AtomicU32`/`AtomicBool`, with `f32` values
     stored via their bit pattern — see `store_f32`/`load_f32`), owned
     by `TrackHandle`. The GUI thread writes these directly; there is no
     command queue.
   - A GUI-built value that *isn't* a single atomic (the track list
     itself, each track's notes, routes and bound input, the automation
     lists, the preview source) is handed over through `published::
     Published` (an `rt_handoff::Mailbox`): the GUI publishes a new
     copy, the audio thread installs it at block start and retires the
     old one, and the GUI frees that (`AudioEngine::collect_retired`,
     once per frame). No lock is shared, so neither side can make the
     other miss or wait, and the audio thread never allocates or frees
     for it. What's left behind a `Mutex` the audio thread `try_lock()`s
     is either audio-thread-only (commented as such at the field) or one
     of the render-critical plugin locks (the instrument slot, an
     effect chain's `slots`, an effect slot's `processor`), which other
     threads take only for rare structural edits. A `try_lock` failure
     just means that block skips whatever it was about to read, never a
     stall. Every lock site goes through
     `lock::LockIgnorePoison` rather than `.lock().unwrap()`: the
     callback's `catch_unwind` (below) would otherwise leave a poisoned
     mutex that reads as "busy" forever.
   - Every hosted plugin is split in two. Its **audio half** sits behind
     a `lock::AudioMutex` (`TrackHandle::instrument`, `EffectSlot::
     processor`, and the chain's `EffectChain::slots`), which has only
     two accesses: `try_lock_audio` for the audio thread, and
     `lock_structural` for the GUI to add, remove or replace a plugin,
     held for a pointer swap only, never around plugin code or I/O. Its
     **main-thread half** (`clap_host::ClapMainThread`, `vst3_host::
     Vst3Gui`, behind `native_gui`, a lock the audio thread never takes)
     serves every main-thread call both specs allow alongside
     `process()`: parameter reads and adoption, state save/load,
     latency, GUI, timers, presets, pad and sample loads (which the
     bundled plugins hand to `process()` through a `Mailbox`). So no GUI
     action other than a structural edit can make the audio thread miss
     a render lock; `lock_discipline_tests.rs` proves it by holding
     every render lock while the GUI paths run. Live note/CC/pitch-bend
     events from the MIDI thread and the GUI go through `live_events.rs`
     (a wait-free single-consumer ring the callback drains while it
     holds the instrument), and per-frame GUI readouts (gain reduction,
     sampler playhead, recorder status) come from `plugin_readouts.rs`
     (atomics the plugin wrapper publishes after each `process`).
   - **Accepted residual risk, by the user's decision (2026-09-25):**
     replacing an instrument, or adding or removing an effect, *during
     playback* has a sub-microsecond window (the structural pointer
     swap) in which that one track or effect can lose one block. The
     dropout counters count it (`lost_instrument_lock`,
     `lost_effect_lock`). Closing it would mean moving plugin ownership
     into audio-thread-only state. That is deliberately not done: don't
     reopen it unless the counters show losses during plugin swaps or
     users hear a glitch while swapping plugins during playback.
   - **A plugin's restart takes no lock** (`plugin_restart.rs`, both
     formats): a restart request only sets `ATTENTION_RESTART`; the GUI's
     per-frame pass runs a suspend handshake and the format's cycle with no
     lock held, the effect passing dry and the instrument silent meanwhile.
     Detail: `docs/plugin-hosting.md`.
   - Events are sample-accurate: every scheduled note carries its frame
     offset into the block (`Instrument::note_on_at`, CLAP `header.time`,
     VST3 `sampleOffset`), and beat-to-sample arithmetic is `f64`.
     Fader/pan/master gain ramp linearly across the block (`ramp_gain`),
     and the audio threads enable FTZ/DAZ so denormals can't stall them.
   - **The plugin side must honour that frame offset too, or notes drift.**
     Every bundled instrument renders up to each event's `header.time`
     before applying it, and its `reset` restores the start-up state; the
     pattern and the tests a new instrument needs: `plugins/CLAUDE.md`.
   - Per-frame GUI-to-audio snapshots (note lists, automation) are
     republished only when they changed (`Published::
     publish_if_changed`).
   - The callback itself is wrapped in `std::panic::catch_unwind` — a
     panic anywhere inside it produces one silent block instead of
     permanently killing the stream (a real, previously-shipped bug
     class: the transport's play/stop flag and playhead position are
     plain atomics with no way to tell whether anything is still alive
     to act on them, so a dead callback thread was otherwise invisible
     from the GUI). A separate heartbeat counter + GUI-side watchdog
     (`SlimphonicApp::check_audio_watchdog`) additionally detects a
     *stalled-but-not-panicked* callback (observed live: an ALSA
     underrun the driver didn't cleanly recover from) and rebuilds the
     stream.
   - `playhead_samples` has exactly one writer: the callback itself. A
     GUI-side `stop()`/`seek()` posts a request (`pending_seek`) instead
     of writing the atomic directly — two direct writers to that one
     atomic (the callback's own per-block advance, and a GUI action)
     used to race, with visibly inconsistent results depending on which
     write physically landed last. The playhead is in samples, so a
     tempo change rescales it (and every frozen note-off deadline) at
     the next block, keeping the beat position (`begin_block`).
     `AudioEngine::stop_at(beats)` stops with the playhead on a start
     position; every caller names where.
   - The engine also owns the song's loop range, the master mix, the
     routing graph, delay compensation and the master bus's oversampled
     clip: `src/audio/CLAUDE.md`.
2. **Session model** — tracks, clips, routing, undo/redo, all GUI-
   thread-owned. `main.rs` holds only type *definitions* plus
   `SlimphonicApp`'s top-level `eframe::App::update`/generic glue; the
   behaviour is split by domain into `app_*.rs` files, each listed with its
   concern in `docs/session-model.md`. When a request only touches one
   domain, go straight to its `app_*.rs` file rather than `main.rs`.
3. **GUI** (`ui/`, one file per panel — see "UI layout" below) — reads/
   writes the session model, drives playback commands, never touches
   audio buffers directly.

### Core data-model patterns

Two patterns repeat throughout the codebase; reach for them first before
inventing a third way to shape new state (full text, with the history of
why: `docs/session-model.md`).

- **One `Track` struct, one `TrackKind` enum** (`Instrument`, `Bus`,
  `Sample`, `Recording`, `Automation`, `Group`) — not six separate track
  types. Each kind turns specific pieces on or off inside shared
  rendering/drag/reorder code (`draw_track_name_button`,
  `track_shows_mute_solo`, `Track::shows_input_knobs`). A `Group` is a Bus
  with membership (`TrackKind::is_bus_like`), `Recording` a structural
  superset of `Sample` (`TrackKind::supports_sample_clips`), and a MIDI
  generator a `MidiClip` with `generator: Option<Generator>`, not a fourth
  clip kind. Parallel, bespoke shapes have been corrected back to this one
  three times.
- **Library clip / instance split**, the same shape for MIDI, sample and
  automation clips: a *library* entry holds the content, independent of
  where it is used; a lightweight *instance* (an id, a reference, a
  placement) records one placement on one track's lane. The placement is
  one shared `clip_placement::Placement`, reached through `Deref` and the
  `PlacedClip` trait, so moving, trimming, hit-testing and persisting are
  written once. Automation also has a flattened *placed* shape the audio
  thread reads, rebuilt every frame.

## UI layout

Five-region `eframe` layout. These are the agreed names for each
region — use them consistently in code comments, commit messages, and
conversation, not ad hoc descriptions like "the left panel":

- **Top menu** (`ui/top_bar.rs`) — full width: transport, tempo, time
  signature, project name, the **Audio** settings popup.
- **Status bar** (id `"feedback_row"`) — full width, below the Top menu:
  transient feedback only. Not a right-click menu.
- **Browser** (`ui/file_browser.rs`) — left: the Samples, Instruments,
  Effects, Clips and Web tabs.
- **Tracks** (`ui/tracks.rs`) — the track list, one row per `Track`, with
  its timeline lane. Deliberately not called "Sequencer."
- **Mixer** (`ui/mixer.rs`) — right: one row per track, aligned with the
  Tracks rows; knobs and the routing cables.
- **Filters & Effects** (`ui/effects_ui.rs`) — bottom: the selected track's
  or Master's effect chain.
- **Plugin wrapper window** (`ui/effects_ui.rs`) — the instrument and
  effect editor windows.

Each region in full: `src/ui/CLAUDE.md`.

## Established conventions

- **Pre-1.0, backward compatibility is not a goal.** No released version
  exists yet, no one is depending on an old project-file shape or a
  stable API surface, and there's no install base to avoid breaking.
  Don't preserve an old on-disk field/variant name, keep a deprecated
  function around, or add a translation/migration layer "just in case"
  — rename, restructure, or remove outright when it makes the code
  cleaner or the naming clearer, the same way any other pre-release
  project would. Clean code and clear naming win over compatibility
  every time until v1.0 actually ships; revisit this note once it has.
- **Before every commit:** run `scripts/ritual.sh` (`--help` for its
  options; `--crate <path>` or `--plugin <name>` checks a crate or plugin
  as its own project, `--no-smoke` skips the smoke run). It runs
  `cargo build --quiet`, `cargo test --quiet`,
  `cargo clippy --quiet --all-targets` with warnings denied on stable and
  on `+1.99.1`, `cargo fmt --check`, and a runtime smoke test
  (`SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release --quiet > FILE
  2>&1`, redirected to a file rather than piped through another command
  — piping alongside `timeout` has silently dropped buffered stdout in
  practice; build the release binary first so the 30 s aren't spent
  compiling: 15 s of play leaves the rest for cargo, the plugin scan
  and the shutdown, which 20 s did not always cover). Smoke mode
  (`app_smoke.rs`) plays a built-in song for
  `SLIMPHONIC_SMOKE_SECS` (default 15), prints one `[smoke]` line with
  the dropout counters, and closes through the normal exit path, which
  prints `[smoke] shutdown done`. All of it clean before considering a
  change done. A change to DSP or the audio path also gets the offline
  benchmarks: `cargo test --release bench_ -- --ignored --nocapture
  --test-threads=1` (`clap_host/bench.rs`, each bundled plugin through
  the host; `audio.rs`'s `bench_mix_callback`). Old vs new must run in
  one process, interleaved: set `SLIMPHONIC_BENCH_BASELINE=<dir of the
  old .clap files>` (plus `SLIMPHONIC_BENCH_COMPARE=1` to bit-compare
  outputs). This laptop's clocks swing 3× between separate runs with the
  power profile, so separate runs don't compare; note the profile
  (`powerprofilesctl get`) with the numbers. CI (`.github/workflows/ci.yml`) reruns the
  first three with warnings denied (through
  `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS`, not `RUSTFLAGS`) plus `cargo fmt --check`, for
  the app and for each `crates/*` and `plugins/*` project separately —
  so a crate's own tests must keep compiling even when only the app
  uses it (the sample_asset tests had silently rotted that way).
- **Rebuilding a committed `.clap`:** `scripts/ritual.sh rebuild-clap
  <plugin>` builds it in release and copies it to `X.clap.tmp`, then `mv`s
  that over `X.clap`; never `cp` onto a `.clap`: a running app has the old
  one mmap'd and dies with SIGBUS (`plugins/CLAUDE.md`, section 18).
  Commit the rebuilt binary with its source.
- **Hybrid worktree/master workflow:** the user works directly on
  `master` — no branch of their own — and tests the app by running
  `cargo run` in the project root, so `master` should always be left in
  a runnable, ritual-clean state. Claude does its own development in an
  isolated worktree (as it defaults to anyway). The merge rule (the
  user's decision, 2026-10-09): merge once ritual-clean — review and the
  before-commit ritual happen in the worktree, then merge into `master`
  (fast-forward when possible) and push, and report afterwards. Ask first
  only for anything risky (a schema change, a plugin-swap lock window, a
  deleted feature). Subagents never merge or push; the managing session
  does. Before merging, check
  `git status` on the main checkout for uncommitted work of the user's
  own that might overlap the files just changed, and use the safe
  stash-aside procedure if it does, rather than merging straight over
  it. Once merged, delete the worktree and its branch (both locally and
  on `origin`) right away rather than leaving it around "in case" — the
  user is the sole developer here, so an old worktree lingering on disk
  is just clutter, never a second in-progress line of work someone else
  might still need. Plugin (`plugins/*`, plus any `crates/*` DSP crate a
  plugin alone depends on) and main-app (`src/*`) work can proceed in
  parallel with little collision risk, since a bundled plugin builds as
  its own separate Cargo project outside the main `cargo build` (see
  "Where things live" above) — the one real seam is a crate both sides
  depend on at once (`crates/clap_abi`, `crates/vst3_abi`, ...).
- **Formatting:** `rustfmt` with `max_width = 100` (`rustfmt.toml`);
  run `cargo fmt` in the main project and in every crate/plugin you
  touched. Comments say *why*, briefly; no history narration.
- **Never `git add -A`** — name files explicitly. Two stray paths
  (`session.txt`, `test_song/`) show up as untracked in this working
  copy and are deliberately left alone; they aren't part of the source
  tree.
- Prefer extending the two data-model patterns above (unified `Track`/
  `TrackKind`, library/instance split) over introducing a parallel,
  bespoke shape for new track/clip-like state — this has been corrected
  back mid-project once already (see "Core data-model patterns").
- A widget/behavior shared by more than one track kind or panel belongs
  in a shared function (`ui/tracks.rs`'s `draw_lane`, `draw_track_name_
  button`, `hit_test_edges`, ...), not copy-pasted per call
  site — several of the file's own doc comments exist specifically to
  explain which piece is the one reusable primitive.
- **Loading foreign/untrusted content** (a file format this app didn't
  write, a hand-edited `project.json`, a third-party drum-kit format,
  ...) goes through `load_safety.rs`'s two primitives rather than a
  silent `.unwrap_or_default()`/best-effort-empty-result: `LoadWarnings`
  is the *primary* mechanism — one instance per top-level load/import
  operation, threaded through every sub-step, flushed into
  `status_message` exactly once at the end, so several unrelated
  problems in one load are all reported instead of overwriting each
  other down to just the last one — and `load_guarded` is a
  `catch_unwind` backstop, secondary and never the first line of
  defense: validate and report what couldn't be loaded first, and only
  fall back to a generic "something unexpected happened" message for a
  genuine internal bug. See `docs/design-notes.md`'s `20260924.
  UntrustedInputHardening` entry for the full reasoning and
  every call site using it today.
- **`rust-analyzer` is installed** (`rustup component add rust-analyzer`,
  matching the active `rustc` toolchain) — use it for symbol lookup,
  go-to-definition/references, inline type/error info and rename-
  refactor instead of grepping or re-deriving a type by hand, especially
  in the larger files (`audio.rs`, `ui/tracks.rs`, `ui/widgets/`).
- **`catalog/linux.json` is generated in the catalogue repo**
  (`~/Projects/slimphonic-catalog`): edit its `overlay/<catalog_id>.json`,
  run `python3 -I tools/catalog_refresh.py --oas oas/index.json --overlay
  overlay/ --hidden hidden.json --categories categories.json --out linux.json`, copy the result to `catalog/linux.json`
  here, run `cargo test manifest`, and commit both repos. Never hand-edit
  the vendored file.

## 9. Working in this repo generally

- **Verify isolation when working alongside a concurrent agent**: run
  `git status --short` periodically and confirm the file list matches
  what *you* intended to touch — files outside that list are the other
  agent's own concurrent work, not yours to read into or worry about.
- **Never `git add -A`**; stage files by name. `CLAUDE.md` calls this
  out explicitly, and it's the only way to avoid accidentally sweeping
  up another agent's in-progress, unrelated changes in a shared
  working copy.
- **A background job's `DISPLAY` may be the user's real, live desktop**,
  not an isolated sandbox — confirmed once this session via `wmctrl -l`
  showing the user's actual browser/Signal windows. Launching `cargo
  run` (not `--release`, or without redirecting output) can pop a real
  window on the user's actual screen. Prefer non-interactive,
  redirected smoke tests (`SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release
  --quiet > logfile 2>&1`) over anything that assumes an isolated X server, and
  don't reach for screenshot/interaction tooling (`xdotool`, `scrot`)
  without first confirming the display is actually isolated.
- **Piping `cargo run` through `timeout` and another command can
  silently drop buffered stdout** — redirect to a file instead of
  piping when smoke-testing.
