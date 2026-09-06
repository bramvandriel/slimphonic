# Project: minimal Linux DAW (Rust)

A lightweight, low-dependency digital audio workstation for Linux, built with
Rust and a native egui GUI. Prioritize minimal system dependencies (no GTK/Qt
requirement) and a clean separation between the real-time audio engine and
the UI.

## Tech stack

- **Language:** Rust (2021 edition)
- **Audio I/O:** `cpal` — cross-platform audio backend, uses ALSA on Linux
- **WAV read/write:** `hound`
- **MIDI I/O:** `midir` — device I/O for recording/playing MIDI
- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (no system GTK/Qt
  dependency, just X11/Wayland + OpenGL which every Linux desktop already has)
- **Plugin hosting (later phases):**
  - CLAP support via `clack` (clack-host) — MIT/Apache licensed, no SDK
    licensing friction, implement first
  - VST3 support via `vst3-host` — wraps Steinberg's SDK safely, add once the
    plugin-hosting abstraction is proven with CLAP. Note: VST3 hosting is
    legally gated by Steinberg (GPLv3 or commercial license) regardless of
    implementation.

## Architecture

Keep three layers cleanly separated:

1. **Audio engine** — runs on the `cpal` callback thread. Must stay
   allocation-free and lock-free once plugins are involved (later phases).
   Owns the master mix, per-track buffers, and playback/record transport
   state.
2. **Project/session model** — tracks, clips (WAV region or MIDI region),
   channel settings (volume, pan, mute), selected channel, and a plugin-host
   abstraction (a trait that both a future CLAP and VST3 backend implement,
   so higher layers don't care which format a channel uses).
3. **GUI (eframe)** — reads/writes the session model, drives playback
   commands, never touches audio buffers directly.

## UI layout

Five-region `eframe` layout. These are the agreed names for each region —
use them consistently in code comments, commit messages, and conversation,
not ad hoc descriptions like "the left panel":

- **Top menu** (`TopBottomPanel::top`, id `"top_bar"`) — full width. Global
  transport (play/stop/record), tempo, time signature, project name.
- **Status bar** (`TopBottomPanel::top`, id `"feedback_row"`) — full width,
  22px, directly below the Top menu. Transient feedback only: load/connect
  errors, live drag-and-drop status ("Dragging X — drop on..."). Not a
  right-click menu — that's a separate, unrelated concept in this app
  (context menus on channels/clips), which is why this region is called
  "Status bar" rather than "Context menu".
- **Browser** (`SidePanel::left`, id `"file_browser"`) — fixed width, always
  visible. Tabs for browsing Samples, Instruments/Effects (plugins), and the
  MIDI clip library.
- **Channels** (`CentralPanel`) — the channel list, top to bottom. Each
  channel row = one instrument, WAV, or CLAP plugin. Per row, left to
  right: reorder handle, volume knob, instrument name, mute button, then a
  horizontal timeline lane where MIDI or audio-clip regions are placed.
  Deliberately not called "Sequencer" — there's no step-sequencer grid here,
  just channel rows with clip lanes, and "Sequencer" would set the wrong
  expectation.
- **Mixer** (`SidePanel::right`, id `"mixer"`) — fixed width, always
  visible. One row per channel, vertically aligned with the Channels
  region's rows. Each row has a pan knob and a VU-metered volume knob, plus
  a routing endpoint for cable-based signal routing to Master or a bus.
- **Filters & Effects** (`TopBottomPanel::bottom`, id `"bottom_panel"`) —
  empty by default. When a channel or Master is selected, shows that
  channel's effect chain (plugin slots) plus a read-only summary of its
  current inputs and outputs (who feeds it, gains, and where it currently
  goes). Not called "...& Routing" — routing *management* (pulling and
  dropping cables) lives entirely in the Mixer pane; this pane only
  displays the resulting state, it never edits it.

Important: the main panel's channel row height and the mixer's row height
must share one constant so rows stay visually aligned as channels are
added/removed.

Knobs have no native widget — draw them by hand with `egui::Painter`
(circle stroke + a line/dot indicating position), driven by drag or
scroll-to-adjust. Double-clicking allows for floats to be entered (range 0 to 100)

## Phased plan

1. **Playback engine** — load/play WAV files on multiple tracks, per-track
   gain, master volume, simple timeline with placed clips, transport
   (play/pause/stop, cursor).
2. **MIDI** — `midir` for MIDI in/out, recordable MIDI clips.
3. **Plugin hosting abstraction** — trait-based audio processor interface a
   channel can host; implement backed by CLAP via `clack` first.
4. **VST3 support** — add via `vst3-host` behind the same abstraction, plus
   a native window (`winit`/`raw-window-handle`) for opening a plugin's own
   editor GUI (this can never render inside egui directly — plugin editors
   need a native platform window handle).

## Current task

Scaffold the initial `cargo` project:

- Set up `eframe`/`egui` and get an empty window compiling and running.
- Implement the four-panel layout described above with placeholder/dummy
  content (a couple of fake channel rows, a fake file list) so the panel
  structure and alignment can be visually verified.
- No audio playback, file loading, or real data yet — this phase is purely
  about getting the window and panel skeleton right.
- Keep the row-height-alignment constant mentioned above in place from the
  start, even with dummy data.

When done, show a summary of the files created/changed and confirm the app
builds and runs with `cargo run`.
