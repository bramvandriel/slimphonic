# Project: Slimphony (Rust)

A lightweight, low-dependency digital audio workstation for Linux, built
with Rust and a native egui GUI. Minimal system dependencies (no GTK/Qt
requirement) and a clean separation between the real-time audio engine
and the UI are core design goals, not just a starting constraint —
several plugin-hosting decisions below (hand-rolled CLAP/LADSPA hosts
instead of SDK crates) exist specifically to keep that true.

> This file describes the current architecture. Feature-level design
> docs (what's being built next, and why) live in `plans/`, lettered
> `A.`, `B.`, `C.`, ... in the order they were written — read the
> highest letter for the most recent plan. `plans/` is gitignored on
> purpose (working notes, not shipped project content), so it's local
> to whoever's working on the project at the time, not part of the
> repo history.

## Tech stack

- **Language:** Rust (2021 edition)
- **Audio I/O:** `cpal` — cross-platform backend, ALSA on Linux (via
  whatever ALSA itself routes to — PipeWire's ALSA compatibility layer
  on a modern desktop; see `audio::pick_target_sample_rate`'s own doc
  comment for a real gotcha this caused: that layer's "default" device
  advertises a misleadingly wide sample-rate range that doesn't reflect
  what its own shared graph actually runs natively)
- **Audio file decode:** `symphonia` (WAV, AIFF, MP3, AAC, MP4-container
  formats) — no separate WAV-only crate
- **MIDI I/O:** `midir` for device I/O; MIDI clips round-trip through
  real Standard MIDI Files on disk (`midi_file.rs`), not a custom format
- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt)
- **Plugin hosting:** hand-rolled hosts for both formats actually
  supported today, **not** the `clack`/`vst3-host` SDK crates the
  project originally planned to use (see `plans/CLAUDE-scaffolding-era.md`
  for that original plan, kept for history) — both formats' C ABIs are
  small and stable enough to bind directly, and doing so keeps the
  dependency tree minimal, which is a stated project goal, not just
  incidental:
  - **CLAP** (`clap_host.rs`) — the primary format; every bundled
    instrument (Sampler, TriadicSynth) is itself an ordinary CLAP plugin, not
    special-cased Rust DSP. Implements notes, per-parameter automation,
    raw MIDI CC/pitch-bend passthrough, `clap.gui` (embedded via
    `embedded_gui.rs`'s own X11 companion-window technique — see that
    module's doc comment for why a true child window isn't possible
    through eframe/egui-winit's current public API), `clap.timer-
    support`, and `clap.state` (used by the bundled Sampler to persist
    which sample it's playing).
  - **LADSPA** (`ladspa.rs`) — effects only (the format has no note/MIDI
    concept), plugged into the same `effects::Effect`/`EffectChain`
    abstraction a CLAP effect uses, so the chain itself never needs to
    know which format backs a given slot.
  - **VST3** (`vst3_host.rs`, `crates/vst3_abi`) — a genuinely separate
    wrapper from `clap_host.rs` (COM/vtable ABI has nothing in common
    with CLAP's plain C structs), sharing only the `Effect`/`Instrument`
    trait line above it. Hosts both effects and instruments (note-on/
    off, pitch bend via `IMidiMapping`), same-or-split processor/
    controller classes, one main stereo bus. No GUI embedding, no MIDI
    CC passthrough, no generic state persistence yet — see that file's
    own top-of-file doc comment for the full, current scope list.
- **Realtime scheduling:** `libc` (direct `SCHED_FIFO` attempt) + `zbus`
  (blocking D-Bus client for RealtimeKit) — the standard *unprivileged*
  way desktop Linux grants real-time thread priority (what PipeWire/
  PulseAudio/JACK all use too), so the audio callback thread doesn't
  need the user in a special `realtime` group. See
  `audio::raise_audio_thread_priority_async`.
- **Serialization:** `serde`/`serde_json` for the project file format
  (`project.rs`) — a hand-written, versioned-by-hand schema, not a
  direct `#[derive]` on the runtime session structs (see Architecture
  below for why that split matters).

## Architecture

Three layers, cleanly separated:

1. **Audio engine** (`audio.rs`) — runs on the `cpal` callback thread
   (`mix_callback`). Real-time-safety rules that actually hold in this
   codebase, not just aspirations:
   - Every value the audio thread reads live (volume, pan, mute, tempo,
     ...) is a plain atomic (`AtomicU32`/`AtomicBool`, with `f32` values
     stored via their bit pattern — see `store_f32`/`load_f32`), owned
     by `TrackHandle`. The GUI thread writes these directly; there is no
     command queue.
   - Anything the audio thread needs that *isn't* a single atomic value
     (the track list itself, per-track note/automation lists, the
     instrument slot) lives behind a `Mutex`, and the audio thread only
     ever `try_lock()`s it — it never blocks waiting for the GUI thread.
     A `try_lock` failure just means that block skips whatever it was
     about to read, never a stall. The GUI thread is free to use a
     normal blocking `.lock()`.
   - The callback itself is wrapped in `std::panic::catch_unwind` — a
     panic anywhere inside it produces one silent block instead of
     permanently killing the stream (a real, previously-shipped bug
     class: the transport's play/stop flag and playhead position are
     plain atomics with no way to tell whether anything is still alive
     to act on them, so a dead callback thread was otherwise invisible
     from the GUI). A separate heartbeat counter + GUI-side watchdog
     (`SlimphonyApp::check_audio_watchdog`) additionally detects a
     *stalled-but-not-panicked* callback (observed live: an ALSA
     underrun the driver didn't cleanly recover from) and rebuilds the
     stream.
   - `playhead_samples` has exactly one writer: the callback itself. A
     GUI-side `stop()`/`seek()` posts a request (`pending_seek`) instead
     of writing the atomic directly — two direct writers to that one
     atomic (the callback's own per-block advance, and a GUI action)
     used to race, with visibly inconsistent results depending on which
     write physically landed last.
   - Owns the master mix, per-track routing graph (any track can route
     to any other, 1-to-N fan-out — resolved as a topological sort each
     block, see `mix_callback`'s own comment on why), transport, and the
     oversampled hard-clip on the master bus (`oversampling.rs` — clips
     at a higher rate than the output, then filters back down, so the
     clip's own harmonics don't fold back as aliasing).
2. **Session model** — tracks, clips, routing, undo/redo, all GUI-
   thread-owned. See "Core data-model patterns" below for the two
   shapes almost everything here is built from. `main.rs` itself now
   holds only type *definitions* (`Track`/`TrackKind`, `SlimphonyApp`,
   `InstrumentSlot`, `RouteEdge`/`RouteTarget`, `ClipRef`,
   `DragPayload`, the per-kind clip/instance structs, ...) plus
   `SlimphonyApp`'s own top-level `eframe::App::update`/generic glue —
   the actual *behavior*, split by domain into `app_*.rs` (`plans/
   S.MainRsRefactor.md`, a pure file move with no behavior change):
   - `app_tracks.rs` — track/instrument/effect lifecycle: add/remove/
     reorder a track, load a CLAP/VST3 instrument or effect onto one,
     change an existing track's instrument, and the instrument-editor
     GUI lifecycle (exclusive-open, long-hidden-editor teardown,
     latency-cache refresh).
   - `app_midi.rs` — the MIDI clip/instance lifecycle (create, import,
     rename, clone, delete, place, move, remove) for `piano_roll::
     MidiClip`/`MidiClipInstance`. Also `first_instance_of`/
     `tracks_placing` (re-exported from `main.rs` so `ui/tracks.rs`'s
     existing imports keep working) and `make_unique_name`.
   - `app_samples.rs` — the same library/instance lifecycle for Sample-
     track clips (`SampleLibraryClip`/`SampleClipInstance`), plus the
     Sampler/Recorder loading paths that create or reload one.
   - `app_automation.rs` — both automation binding mechanisms' own
     session-model glue (track-bound clips, and a MIDI clip's own
     clip-bound lanes), plus resolving both into the audio thread's
     flattened `PlacedAutomationTrack`/`PlacedMidiAutomation` shapes
     every frame.
   - `app_project_io.rs` — project file I/O (new/open/save) plus the
     sample-folder housekeeping (`cleanup_unused_samples`/`rename_
     sample_file`) that only ever runs as part of saving.
   - `app_transport.rs` — the main song transport: play/stop, the
     audio-callback watchdog, song/loop-length helpers.
   - `app_clip_preview.rs` — the standalone clip-audition transport
     (previewing a MIDI clip from the library/piano-roll independent
     of the song's own transport) — not to be confused with
     `app_transport.rs`'s own, separate main transport.
   - `app_undo.rs` — undo/redo: the snapshot types and the
     snapshot/push/restore/undo/redo machinery itself.
   - `alloc_tracking.rs` — a `#[cfg(test)]`-only counting allocator, so
     one specific test (`effects::sidechain_tests`) can prove a hot
     path doesn't allocate; never compiled into a real build.
   - `piano_roll.rs`/`automation.rs` hold the underlying *data* these
     lean on (`MidiClip`, `AutomationPoint`/curve evaluation, ...), as
     before — unaffected by this split.
   When a request only touches one of these domains (e.g. "fix MIDI
   clip renaming," "the Sample track loader," "undo isn't restoring
   X"), go straight to the matching `app_*.rs` file rather than
   `main.rs` itself — `main.rs` is now the place to look only for a
   type's own *shape*, or genuinely cross-cutting `SlimphonyApp`
   glue that doesn't belong to one domain.
3. **GUI** (`ui/`, one file per panel — see "UI layout" below) — reads/
   writes the session model, drives playback commands, never touches
   audio buffers directly.

### Core data-model patterns

Two patterns repeat throughout the codebase; reach for them first before
inventing a third way to shape new state.

- **One `Track` struct, one `TrackKind` enum** (`Instrument`, `Bus`,
  `Sample`, `Automation`) — not four separate track types. Each kind
  turns specific pieces on or off (an Automation track has no volume
  knob or mute/solo, a Bus has no instrument, ...) inside shared
  rendering/drag/reorder code, rather than duplicating that code per
  kind. `ui/tracks.rs`'s `draw_track_name_button`/`track_shows_input_
  knob`/`track_shows_mute_solo` are the concrete "capability" seams this
  pattern is built from. This was a deliberate correction mid-project —
  an earlier automation-track implementation started as a parallel,
  bespoke type and was reverted specifically for duplicating logic the
  unified `Track` already had.
- **Library clip / instance split**, the same shape for MIDI clips,
  sample clips, and automation clips: a *library* entry (the actual
  content — `piano_roll::MidiClip`, `SampleLibraryClip`,
  `automation::AutomationLibraryClip`) exists independent of where it's
  used, and a lightweight *instance* (`MidiClipInstance`,
  `SampleClipInstance`, `AutomationClipInstance` — just an id, a
  reference to the library entry, and a placement) records one specific
  placement on one specific track's lane. The same library clip can be
  placed many times, or zero times (kept for later reuse). Automation
  additionally has a *placed* shape (`automation::PlacedAutomationTrack`/
  `PlacedAutomationClip`) — the audio thread's own flattened, absolute-
  time view, rebuilt fresh from the library/instance model every frame
  (`SlimphonyApp::resolve_automation_tracks`/`resolve_midi_automation`)
  rather than the audio thread ever touching GUI-side library/instance
  state directly.

### Automation

Two independent binding mechanisms, deliberately never merged into one
mechanism (see `plans/D.Automation.md` for the full design):

- **Track-bound** (`parameters.rs` + `automation.rs`): a
  `TrackKind::Automation` track's clip drives any `parameters::
  Parameter` — today, a track's own Volume/Pan (`ParameterId::
  TrackVolume`/`TrackPan`); a hosted CLAP plugin's own parameters are
  discoverable (`parameters::list_parameters`) but not yet wired up to
  be automation targets on the audio thread. Several automation tracks
  targeting the same parameter *sum*, then hard-clip — never last-
  write-wins. A manual knob drag in progress wins over automation for
  as long as the drag lasts (`TrackHandle::{volume,pan}_user_
  controlled`), resuming automation on release.
- **Clip-bound** (`piano_roll::MidiAutomationLane`): a MIDI clip's own
  automation (Pitch Bend / Mod Wheel / a specific CC number, picked from
  the piano roll's own "Vel" pane once it isn't showing Velocity)
  travels *with the clip* — clip-relative, resolved to raw MIDI CC/
  pitch-bend messages (`instrument::Instrument::control_change`/
  `pitch_bend`, sent as a raw `CLAP_EVENT_MIDI` event by
  `clap_host.rs`) sent alongside the clip's notes to whatever track
  currently plays it. Never resolved through `ParameterId` — dragging
  the clip to a different instrument track re-routes it for free,
  since it was never bound to a specific track/plugin in the first
  place.

### Project file format (`project.rs`)

A plain folder: `project.json` (everything except raw media) +
`samples/` (WAVs the project uses, copied in on save if not already
there) + `midi/` (one real `.mid` file per MIDI clip). The on-disk
schema (`ChannelData`, `MidiInstanceData`, `InstrumentData`, ...) is
hand-written and explicitly field-mapped to/from the runtime session
structs in `save_project`/`open_project` — not a `#[derive]` straight on
`Track`/`MidiClip` — specifically so the on-disk shape can stay stable
(with `#[serde(default)]` fields for backward compatibility) while the
runtime shape evolves freely. `channels` (its own deliberately-kept-old
name, predating the in-app `Channel` → `Track` rename) has no persisted
per-track id yet — cross-references (e.g. an automation track's target)
are saved by *position* in that array, resolved back to the reloaded
track's own freshly-assigned runtime id in one pass once every channel
has loaded.

## UI layout

Five-region `eframe` layout. These are the agreed names for each
region — use them consistently in code comments, commit messages, and
conversation, not ad hoc descriptions like "the left panel":

- **Top menu** (`TopBottomPanel::top`, id `"top_bar"`, `ui/top_bar.rs`)
  — full width. Global transport (play/stop/record), tempo, time
  signature, project name, and the **Audio** settings popup (Sample
  Rate / Buffer — moved off the bar itself and into one button's popup
  so they don't crowd it; the master clip's own oversampling factor,
  a third control that used to live here too, is no longer user-
  facing — `audio::default_oversampling_factor` alone decides it now,
  keyed off the project's sample rate).
- **Status bar** (`TopBottomPanel::top`, id `"feedback_row"`) — full
  width, 22px, directly below the Top menu. Transient feedback only:
  load/connect errors, live drag-and-drop status. Not a right-click
  menu — that's a separate, unrelated concept (context menus on tracks/
  clips).
- **Browser** (`SidePanel::left`, id `"file_browser"`, `ui/
  file_browser.rs`) — fixed width, always visible. Tabs for Samples,
  Instruments/Effects (plugins), and the MIDI clip library.
- **Tracks** (`CentralPanel`, `ui/tracks.rs`) — the track list, top to
  bottom, one row per `Track` regardless of `TrackKind` (see "Core
  data-model patterns" above). Per row, left to right: reorder handle,
  input-gain knob (Instrument only), name (a button — clicking opens
  whatever picker/editor/rename that kind's name button means, per
  `draw_track_name_button`), mute/solo (not on Automation), then the
  timeline lane. Deliberately not called "Sequencer."
- **Mixer** (`SidePanel::right`, id `"mixer"`, `ui/mixer.rs`) — fixed
  width, always visible. One row per track, vertically aligned with the
  Tracks region's rows (same row-height constant, `ROW_HEIGHT`, shared
  by both — this is why an Automation track still reserves a same-
  height empty mixer row rather than being skipped outright). Pan/
  volume knobs, a routing endpoint for cable-based routing to Master or
  a bus, and (per `plans/D.Automation.md` section 5) a ring around a
  knob currently targeted by an Automation track.
- **Filters & Effects** (`TopBottomPanel::bottom`, id `"bottom_panel"`,
  `ui/effects_ui.rs`) — empty by default. When a track or Master is
  selected, shows its effect chain (LADSPA/CLAP slots, either format
  through the same `EffectChain`) plus a read-only summary of its
  current routing. Routing *management* (pulling/dropping cables) lives
  entirely in the Mixer pane; this pane only displays the result.

Knobs have no native widget — hand-drawn with `egui::Painter`
(`ui/widgets.rs`), driven by drag or scroll-to-adjust; double-click
enters an exact value.

## Established conventions

- **Before every commit:** `cargo build --quiet`, `cargo test --quiet`,
  `cargo clippy --quiet --all-targets`, and a runtime smoke test
  (`timeout 20 cargo run --release --quiet`, redirected to a file rather
  than piped through another command — piping alongside `timeout` has
  silently dropped buffered stdout in practice). All four clean before
  considering a change done.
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
  button`, `hit_test_edges_generic`, ...), not copy-pasted per call
  site — several of the file's own doc comments exist specifically to
  explain which piece is the one reusable primitive.
