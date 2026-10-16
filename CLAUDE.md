# Project: Slimphonic (Rust)

A lightweight, low-dependency digital audio workstation for Linux, built
with Rust and a native egui GUI. Minimal system dependencies (no GTK/Qt
requirement) and a clean separation between the real-time audio engine
and the UI are core design goals, not just a starting constraint —
several plugin-hosting decisions below (hand-rolled CLAP/LADSPA hosts
instead of SDK crates) exist specifically to keep that true.

> This file describes the current architecture. Feature-level design
> docs live in `plans/`: the first ones lettered `A.`–`Z.` in the order
> they were written, everything after that prefixed with its date
> (`20260918.`). Finished ones move to `plans/done/`. `plans/` is
> gitignored on purpose: working notes, local to whoever is working on
> the project. Because a fresh clone has none of them, the "Design
> notes" section near the end of this file summarizes what each plan
> decided and which of it shipped.
>
> `StyleGuideAndTips.md` (tracked) is different in kind: a living
> reference for *how* to build/fix things here (recurring egui layout
> bugs, CLAP-hosting conventions, reuse-before-build notes), updated
> whenever a new class of mistake gets made and fixed. Read it before
> touching `ui/*.rs` or `clap_host.rs`/`crates/clap_abi`.
>
> `AdversarialReviewGuide.md` (tracked) is a third kind: a structured
> checklist of review areas (correctness/duplication/reuse, comments,
> real-time audio safety, reviewing a not-yet-built design doc, spec/
> API-surface completeness, re-verifying old findings, untrusted
> input) built from this project's own review history plus external
> best-practice research. Read it, and follow its own chapters, before
> running one of the "adversarial review" passes this project does
> periodically — that's the standard process now, not something to
> improvise fresh per request.
>
> `README.md` and `CONTRIBUTING.md` are the short public-facing
> versions.

## Tech stack

- **Language:** Rust (2021 edition)
- **Audio I/O:** behind one `audio_backend::AudioBackend` trait (one
  callback per block, a `DuplexBlock` with the inputs and the output to
  fill; platform `#[cfg]`s only in its backend files and
  `rt_priority.rs`). Today's backend, `audio_backend::cpal_pulse`:
  `cpal` output, ALSA on Linux (via whatever ALSA itself routes to —
  PipeWire's ALSA compatibility layer on a modern desktop; see
  `cpal_pulse::pick_target_sample_rate`'s own doc comment for a real
  gotcha this caused: that layer's "default" device advertises a
  misleadingly wide sample-rate range that doesn't reflect what its own
  shared graph actually runs natively), plus one libpulse capture per
  input device, shared by every track bound to it. Tests run the engine
  on `audio_backend::fake` (blocks pumped by the test, no sound server;
  `FakeInputBackend` for scripted capture devices).
- **Audio file decode:** `symphonia` (WAV, AIFF, MP3, AAC, MP4-container
  formats), behind `crates/audio_decode`, which the app, the Sampler and
  the Drum Kit all decode through; no separate WAV-only crate
- **MIDI I/O:** `midir` for device I/O; MIDI clips round-trip through
  real Standard MIDI Files on disk (`midi_file.rs`), not a custom format
- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt). The face is DejaVu Sans
  Condensed (`assets/fonts/`, tracked, with its licence; DejaVu Sans Mono
  for monospace), set up by `fonts::font_definitions()` with egui's emoji
  fonts as fallbacks. Tight on purpose: `fonts::text_breathing_room` (two
  measured spaces) is added on top of tabs', pills' and buttons' own
  padding. Anything that measures text headlessly (panel probes, width
  tests) uses `fonts::context()`, a context with these fonts at the
  window's scale, never `Context::default()`.
- **Plugin hosting:** hand-rolled hosts for both formats actually
  supported today, **not** the `clack`/`vst3-host` SDK crates the
  project originally planned to use (see `plans/CLAUDE-scaffolding-era.md`
  for that original plan, kept for history) — both formats' C ABIs are
  small and stable enough to bind directly, and doing so keeps the
  dependency tree minimal, which is a stated project goal, not just
  incidental:
  - **CLAP** (`clap_host.rs`, split by concern into `clap_host/`:
    `host_ext` (with `host_ext/run_loop` for timers and fds, `host_ext/
    unoffered` for asks this host doesn't answer), `scan`, `events`, `plugin_core`, `library`, `params`,
    `effect`, `instrument`, `main_thread`, `gui`, `restart`) — the primary format;
    every bundled instrument (Sampler, Triadic Synth, Drum Kit, Luthier)
    is itself an ordinary CLAP plugin, not
    special-cased Rust DSP. `clap_entry.init` gets the library's own
    file, as the spec says for Linux, with one named exception
    (`clap_host/library.rs`'s `init_path`, `INIT_WITH_BUNDLE_DIR`, used
    by the scan, every load and the `SLIMPHONIC_PROBE` child through
    `open_library`): Ildaeil's three binaries, lying directly in a
    `*.clap` bundle directory that holds `carla-bridge-native`, get that
    directory, since Ildaeil looks for its bundled Carla tools beside the
    path `init` gets and otherwise falls back to the system's
    `/usr/lib/carla`. Implements notes, per-parameter automation,
    raw MIDI CC/pitch-bend passthrough, `clap.gui` (a floating-only GUI as its own window, from the wrapper bar's "Plugin window" button; otherwise embedded via
    `embedded_gui.rs`'s own X11 companion window, reparented into the
    wrapper viewport's X11 window on its first frame, found by the
    unique WM_CLASS every wrapper gets (`embedded_gui::wrapper_app_id`
    via `with_app_id`; a title can't work, winit's X11 `title()` is
    always empty). Docked, the wrapper's visibility alone shows and
    hides the GUI, whatever has focus; a failed dock is logged and
    floats. `SLIMPHONIC_GUI_DEBUG=1` logs every dock/map/unmap; the
    `#[ignore]`d `native_gui_live_docks_and_stays_visible` test checks it all with Vital on the
    real display — see that module's doc comment; an open GUI gets a
    frame only when its timers are due, `NativeGui::pump` returning the
    wait, or a watched fd is ready (a grabbed key on the companion's X11
    connection, or a plugin's own run-loop fd): `fd_waker.rs`, one
    process-wide epoll thread over `dup`s of those fds, one-shot (rearmed
    once the GUI thread has serviced the fd, so a level-triggered fd wakes
    at most once per frame), wakes as a whole capped at 60 Hz, and an fd
    still ready after 50 services in a row backed off to one wake per
    100 ms until it drains (busy-but-drained and never-drained look the
    same; neither stops being serviced); a registered fd is polled
    through that `dup`, and its number checked against it (`kcmp`), so a
    closed and reused number reads as closed; timers clamp to 16 ms for
    both formats (`plugin_run_loop::MIN_TIMER_PERIOD`): never at the
    display's rate just because a GUI is open; a closed
    editor is hidden, and reopens as the same GUI within 60 s
    (`hidden_editor_live`); a GUI hidden that long (its window closed) is
    destroyed, one per frame, through the real teardown
    (`destroy_long_hidden_editors`, `GUI_DESTROY_AFTER_HIDDEN_SECS`), so a
    plugin nobody sees stops drawing (Vital's hidden render threads cost
    about a fifth of a core), and the next open builds it fresh on the
    Native tab; it waits while an app drag is in flight, while the
    plugin's own window is open, and for a plugin on
    `KEEP_HIDDEN_EDITORS_ALIVE` (by `PluginKey`, empty);
    `destroyed_editor_live_recreates` checks Vital and Surge XT CLAP and
    VST3 come back alive), `clap.timer-support` and
    `clap.posix-fd-support` (both on `plugin_run_loop.rs`'s `RunLoop`, the
    one run loop CLAP and VST3 share: timers and fds per instance, capped
    at 256 and 64, serviced with no reference held across a plugin call
    and a re-check before each, so a handler that unregisters itself or
    another mid-pass is safe; fds belong to the plugin, not its GUI, and
    are serviced from the per-frame pass whether an editor is open or
    not), and `clap.state` (used by the bundled Sampler to persist
    which sample it's playing; host side, `mark_dirty` bumps the
    instance's dirty epoch, `PluginReadouts::state_dirty_epoch`, which
    the unsaved-changes fingerprint reads, except while the host itself
    loads the plugin's state (`PluginReadouts::while_host_loads_state`,
    format-neutral; CLAP's `ClapPluginCore::while_host_loads_state` wraps it),
    so an opened or undone project reads as saved; not an undo point),
    and `clap.mini-curve-display/3` (draft; `clap_host/mini_curve.rs`):
    the host answers `get_hints` with its own axis ranges per curve kind
    (`axis_hints`: a gain response is 20 Hz-20 kHz, ±18 dB), owns the value
    buffers (at most 4 curves, one `u16` per physical pixel, reallocated
    only on a resize) and reads back only its own buffers and clamped
    counts; `changed` is the `ATTENTION_CURVE` bit and `set_dynamic` an
    atomic. The effect slot asks for the curve only while it is on
    screen, which observes it and renders at most once per pass (a static
    curve on `changed`, a dynamic one at most 30 Hz); the per-frame
    `retire_unseen_mini_curves` unobserves any curve no slot drew last
    pass, so no call site has to. Every `[main-thread]` host callback goes
    through `host_ext::main_thread_state`, which refuses a call from
    another thread with a warning assembled on the stack.
  - **LADSPA** (`ladspa.rs`) — effects only (the format has no note/MIDI
    concept), plugged into the same `effects::Effect`/`EffectChain`
    abstraction a CLAP effect uses, so the chain itself never needs to
    know which format backs a given slot.
  - **VST3** (`vst3_host.rs`, split into `vst3_host/`: `scan`, `load`,
    `plugin_core`, `process_objects`, `host_objects`, `gui`, `effect`,
    `instrument`, `bus_layout`, `restart`, `midi_map`, `param_info`, `module`,
    `module_info`; `crates/vst3_abi`) (tests: `fake_plugin.rs`, an in-process fake VST3 plugin, combined or split, with a call log, failure injection, refcounts kept in its state, configurable buses and latency, restart requests from any thread or `process`, `IMidiMapping`, `IUnitInfo`, per-param step counts, flags and units, value text both ways, and an editor view (`IPlugView` with content-scale support, resizable or not, size constraints, a `resizeView` from inside `onSize`), loaded through `load_from_factory`, the seam under `load_vst3`; `crates/vst3_abi` has the `size_of`/`offset_of` layout tests) — a genuinely separate
    wrapper from `clap_host.rs` (COM/vtable ABI has nothing in common
    with CLAP's plain C structs), sharing only the `Effect`/`Instrument`
    trait line above it, the param delivery (`param_mirror.rs`) and the
    library opener (`plugin_library.rs`). Hosts both effects and instruments (note-on/
    off with channel, release velocity and `kIsLive`; CC and pitch bend as
    parameter points at their frame offsets through the `IMidiMapping`
    table, `vst3_host/midi_map.rs`, handed to the audio half through a
    `Mailbox`; JUCE's "MIDI CC" proxy params hidden), a `ProcessContext` every block
    (`process_objects::process_context`, from the same `TransportInfo::
    musical_fields` CLAP's transport event reads: tempo, signature, project
    time in samples and quarters, bar position, cycle, playing/recording/
    cycle flags; `systemTime`, the monotonic clock at each engine block's
    start), a zero-sample param flush (zero-
    channel, never-null buses) for a bypassed or muted slot and for a save
    with no stream, same-or-split processor/
    controller classes. Buses (`bus_layout.rs`): `setBusArrangements`
    asks stereo in/out (mono in if declared mono; a mono out is
    duplicated), main in/out, an aux second input (fed from the slot's
    sidechain source like CLAP's port) and event input 0 are activated,
    the rest switched off, and `process` gets a preallocated real buffer
    for every declared bus (inactive inputs silent and flagged, outputs
    scratch). Scan (`vst3_host/scan.rs`): `$VST3_PATH` (colon-separated) before
    `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3` and the multiarch folder; a
    bundle with a `moduleinfo.json` is listed from it without loading anything
    (`module_info.rs`: JSON5 trailing commas and comments stripped outside strings,
    1 MB cap, sub-categories as an array, Compatibility kept in `Vst3PluginInfo::
    replaces` for a later remap; an unusable file is a `LoadWarnings` line on stderr and
    the module is loaded instead), any other is loaded, names and sub-categories from
    `PClassInfoW` (`IPluginFactory3`) else `PClassInfo2`. Only "Audio Module Class"
    classes are listed (a controller class may also say "Instrument"), and a class is an
    instrument when its sub-categories hold the "Instrument" token
    (`is_instrument_class`; Bram 2026-10-13), the event-input probe only for a class with
    none, so an effect with a MIDI input lists under Effects. Modules (`module.rs`, the
    one opener for scan, probe and load): the module opened once per process
    (`plugin_library::PerLibrary`): `ModuleEntry`, `GetPluginFactory`, then `IPluginFactory3::setHostContext` with a
    host application kept for the process; `ModuleExit` never (a module is never
    unloaded). The web catalogue's probe always loads (`plugins_in_file`). Bring-up
    (`load_from_factory`) follows the spec's order: component and
    controller `initialize`, the component handler installed and a split
    pair connected, then state (inside `PluginReadouts::
    while_host_loads_state`: a saved one component, controller
    `setComponentState`, controller `setState`; a fresh plugin synced from
    `getState`), the parameters read as the plugin holds them (so controls
    start at real values, no override latched), `setupProcessing`,
    `activateBus`, `setActive`, `setProcessing`, a re-read, and the load's
    own chatter dropped (queued edits, the cycle-covered restart bits).
    A refused `initialize`/`setupProcessing`/`setActive` fails the load
    through one unwind (`Bringup::fail`, no `terminate` after a failed
    `initialize`); a refused state is a log warning, the plugin loads with
    what it kept. Teardown: the audio half drops first, then `Vst3Gui`
    stops processing (`Vst3Core::shutdown_processing`, idempotent), clears
    the handler, disconnects and terminates the controller; `Vst3Core`
    terminates the component. Every host-object callback runs under
    `ffi_guard` with null checks; the component handler is safe from any
    thread (a plugin may call it from `process` or its own thread):
    edits go through a lock-free `rt_handoff::BoundedMpsc` of a `Copy`
    enum (1024, overflow drops, warns once and resyncs), `restartComponent`
    ORs into an atomic mask plus `ATTENTION_RESTART`, `setDirty` honours
    the host-load suppression, and the GUI thread drains on
    `ATTENTION_PARAM_EDIT`. Every restart flag is handled
    (`vst3_host/restart.rs`, `Vst3Gui::service_restart`):
    `kLatencyChanged`, `kIoChanged` (buses renegotiated, new `BusBuffers`
    through the handshake's mailbox, the sidechain following) and
    `kPrefetchableSupportChanged` run one cycle on the shared suspend
    handshake (several requests coalesce into one; the latency is read
    again, so delay compensation follows); `kReloadComponent` is that
    cycle plus a state round trip while inactive (component `getState`,
    `setState`, controller `setComponentState`, values re-read before the
    audio half resumes; "<plugin> reloaded.", never a remove-and-add, so
    the slot and its automation targets stay); `kParamValuesChanged`,
    `kParamTitlesChanged`/`kParamIDMappingChanged` (a changed count or id
    list is handled as a reload) and `kMidiCCAssignmentChanged` (the
    whole MIDI table re-read) on the main thread
    with no cycle; note expression, I/O titles, routing info and key
    switches are logged once each (no consumer). Bits raised during a cycle
    or a load that a cycle covers are dropped (`CYCLE_RESTART_BITS`). JUCE
    only re-queries on a latency change; the spec's cycle costs a few dry
    blocks per such preset change, limited like any restart. An off-thread call is accepted with one
    warning per callback (`plugin_callback_guard::guarded`, `OffMainThread::
    Accept`), except `resizeView` and the run loop's, which are refused
    (`Refuse`); the handler, frame and host application each log an
    interface asked for and not offered once (debug level, stderr only). The host application also answers
    `IPlugInterfaceSupport`. Creating a component/controller and
    tearing one down (`Vst3Core`'s and `Vst3Gui`'s `Drop`) both run under
    `plugin_library::lock_module_entry` (shared by every format), the spec's one-UI-thread rule made structural: a
    JUCE plugin whose last instance drops on one thread while another
    thread's `createInstance` starts spins in `MessageManagerLock` forever
    (`live_surge_xt_vst3_load_racing_the_last_drop_never_hangs`); editor
    views stay outside it (an attached JUCE view makes its thread JUCE's
    message thread). Native GUI embedding (`IPlugView`, X11
    XEmbed; its `Linux::IRunLoop` is the shared `plugin_run_loop.rs`,
    woken by `fd_waker.rs`, with no fd poll interval, refusing a call
    from any thread but the loading one as CLAP's `[main-thread]`
    callbacks do, and released with the `Vst3Gui`, handlers and fd
    watches included) through `Vst3Gui`, the editor sized like CLAP's
    (`gui.rs`, `host_objects::ViewSizing`): `setContentScaleFactor(pixels_per_
    point)` before `getSize` and on a change (sizes stay physical pixels; a
    JUCE editor multiplies it with the desktop scale it reads itself, exactly
    as its CLAP does with `set_scale`: Surge XT opens 2396x1493 at 1.5 on a
    144-dpi display, 1597x995 at 1.0), `canResize` deciding whether the wrapper
    resizes it (`checkSizeConstraint`, then `onSize` only for a changed size,
    never before `attached`; a size chosen before it goes out right after), a
    `resizeView` granted on the main thread with one `onSize` and recorded for
    the wrapper, refused from inside the host's own `onSize`, and `onFocus` on a
    change of the wrapper's focus (`NativeGui::set_focus`; hidden counts as
    unfocused); the
    VST3 half of `plugin_gui::NativeGui`
    — the same trait a CLAP plugin's `clap.gui` state now also
    implements, so the wrapper window/companion-window machinery above
    it is fully format-agnostic (`plans/20260920.Vst3Gui.md`).
    Parameters mirror both ways between the editor and this app's own
    panels; what the processor reports in its output parameter changes
    is adopted on the poll's priority path and never sent back
    (`ProcessorOutput`, see "Automation"). A parameter is presented from
    its `ParameterInfo` (`param_info.rs`, at load and on
    `kParamTitlesChanged`): `stepCount` n makes it stepped with n steps
    over 0..1 (`ControlMeta::step_count`, clamped to 1024; 1 is a toggle),
    `kIsList` an enum, `kIsProgramChange` hidden, and `unitId` its module,
    named through `IUnitInfo` one level deep ("Osc 1/Filter"); its value
    text comes from `getParamStringByValue` and typed text goes through
    `getParamValueByString` (`NativeGui::param_text`/
    `param_value_from_text`, the same calls CLAP's `value_to_text`/
    `text_to_value` answer; one `plugin_gui::ParamTextCache` per instance
    for both). Project save/load persists component and controller state
    (`getState`/`setState`, `Vst3SavedState` inside `SavedPluginState`,
    below); `IComponentHandler2::
    setDirty(true)` bumps the same dirty epoch as CLAP's `mark_dirty`.
    No channel pressure yet (nothing produces it) — see that file's own
    top-of-file doc comment for the full, current scope list.
  - **One format-neutral layer above all three** (`plugin_source.rs`):
    `PluginSource` names a loaded plugin (library plus in-file id) for an
    effect slot (`EffectSlot::source`), an instrument slot (`Track::slot`,
    `InstrumentSlot::{Empty, Plugin}` over one `InstrumentHandle`), the
    undo snapshots and the project file alike; `SavedPluginState` (`Clap`:
    the `clap.state` blob; `Vst3`: `Vst3SavedState`; LADSPA keeps none) is
    a plugin's whole state. Saving reads it on the main-thread half,
    `NativeGui::save_state` after `NativeGui::await_param_delivery` (or
    `Effect`/`Instrument::flush_params_offline` with no stream:
    `EffectSlot::save_state`, `TrackHandle::save_instrument_state`).
    Restoring is part of loading (`PluginSource::instantiate_effect`/
    `instantiate_instrument`): VST3's spec puts it inside the bring-up,
    CLAP loads it on the main-thread half before the audio half is handed
    over. A state the plugin took wins over the saved parameter values; a
    refused one falls back to them and is reported (`Instantiated::
    state_refused`: a project open's `LoadWarnings`, an undo's status
    line). Adoption of a plugin's own param change is `NativeGui::
    adopt_param_value` too. So the app's load, save and undo paths
    (`app_tracks::load_instrument_onto_track`/`load_effect`,
    `app_project_io::plugin_to_data`/`read_saved_state`, `app_undo`'s
    `SlotSnap::Plugin`) never branch on the format: a new format adds a
    variant to `PluginSource`/`SavedPluginState` with its arms in
    `plugin_source.rs`, its `NativeGui` impl and its `PluginSourceData`
    mapping (`app_project_io::source_from_data`/`source_to_data`).
  - **One format registry below the session** (`plugin_format.rs`):
    `FORMATS`, a static table of one `FormatSpec` per format (LADSPA, CLAP,
    VST3: scan order, and preference order where a plugin comes in two),
    holds what the format-neutral code differs on: the label, the
    `PluginKey` prefix and id rule, scan roots and scan, `plugins_in_file`,
    the Browser's "Browse for more" extensions, the bundle binary's
    extension, the facts-line note, whether the plugin has its own GUI (the
    param poll) and, for a catalogue format, a `CatalogueSpec` (the entry's
    ids and globs, the install folder, "loaded", the probe's extensions and
    libraries, staging a data folder's `.so`). A scanned plugin is
    `AnyPluginInfo`, an `Arc<dyn ScannedPlugin>` each host module
    implements for its scan record (path, in-file id, key id, name, vendor,
    version, instrument, bundled, `PluginSource`, hover, features or
    sub-categories, Effects-tab group). `PluginKey`, the scan, the Browser,
    `plugin_facts`, the instrument categories, the catalogue
    (`web_catalog/format.rs`), the archive's plugin names and the probe
    child read these and never name a format. A scan returns a
    `PluginScan`: the plugins plus every library file it could not load
    (`UnloadablePlugin`: format, path, reason; each host's
    `scan_libraries` gathers them as `plugin_library::LibraryScan`'s
    `FailedLibrary`: the loader's error, no entry symbol, a refused init, a
    `.vst3` bundle without a Linux binary, or a quarantined web install,
    `ScanSafety::load`'s `QUARANTINED_REASON`). A new format adds a
    `PluginFormat` variant, its `FormatSpec`, a `ScannedPlugin` impl, its
    `plugin_source.rs` arms (above) and, for the catalogue, a manifest
    field. What still branches: `FormatAliases::alias` (the manifest pairs
    CLAP and VST3 by schema) and the slot constructors that take the
    main-thread half out of a fresh plugin (`EffectSlot::new`,
    `TrackHandle::set_instrument`).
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
  direct `#[derive]` on the runtime session structs (see Architecture
  below for why that split matters).
- **Web catalogue (no HTTP crate):** `sha2` (the one hash: an archive's
  sha256) and `image` with `png` + `jpeg` (catalogue pictures) are the
  only crates it added. Downloads and archives go through the system
  `curl`, `tar`, `unzip`, `ar` and `7z`, all run by `web_catalog/
  tools.rs`, the only file that names `Command` (a test greps `src/` for
  it): argument arrays, never a shell; capped output; a killed child is
  always reaped.

## Architecture

Three layers, cleanly separated:

1. **Audio engine** (`audio.rs`) — runs on the backend's callback
   thread: `EngineProcess` is the `audio_backend::Process` every stream
   calls once per block, `mix_callback` per sub-block of at most
   `MAX_BLOCK_FRAMES`. The engine never names a platform API; a stream
   reports xruns, errors and shutdown through `StreamEvents` (the
   dropout counters), and stamps every block on the engine's monotonic
   `FrameClock` (blocks and frames, kept across stream rebuilds; its
   block count is the watchdog's heartbeat). Each block also records
   when its first frame is heard (`FrameTiming`, from the callback time
   and reported output latency) and, per rendered block, its output
   frame and song position plus where playback last started and
   stopped (`take_timing::TransportStampCell`, a seqlock of plain
   atomics): what frame-exact takes are resolved from. Real-time-safety
   rules that actually hold in this codebase, not just aspirations:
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
     formats; Bram: right away, also while playing). CLAP
     `request_restart`, an audio-ports/note-ports rescan that needs the
     plugin inactive, or a VST3 `restartComponent` (any thread, `process`
     included) only sets `ATTENTION_RESTART`; the GUI's per-frame pass
     (`service_plugin_callbacks`) runs a suspend handshake
     (`RestartHandshake::run`, generic over what it hands back): it asks
     the audio half to stop, the audio half stops processing itself
     (CLAP `stop_processing`, VST3 `setProcessing(false)`) at its next
     visit (`RestartHandshake::audio_gate`, first thing on every path into
     the plugin: process, flush, reset) and acknowledges; the main thread
     then runs the format's cycle with no lock held (CLAP,
     `clap_host/restart.rs`: deactivate, activate at the same rate and
     block size, start, warm up, re-read ports and note dialect; VST3,
     `vst3_host/restart.rs`: `setActive(false)`, the bus negotiation again
     for `kIoChanged`, `setupProcessing`, `activateBus`, `setActive(true)`
     on the main thread, then `setProcessing(true)` and the warm-up on an
     audio-role thread) and hands new port or bus buffers back through a
     `Mailbox`. Meanwhile an effect passes dry and an instrument
     is silent (about 17-20 ms for Vital, Surge XT and Odin 2): the dropout
     counters' `plugin_restarts`, never a lost lock and not in the "⚠ N"
     total. With no stream (or none visiting the plugin) the main thread
     marks it suspended under a momentary `try_lock_audio` and does the
     audio half's part itself. Requests made during the cycle are its own
     echo and dropped; after 3 restarts in 10 s a plugin's requests are
     ignored until it goes 10 s without asking (`QUIET_TO_RECOVER`: a
     loop never does, a user stepping through presets that change the
     latency does once they pause), one status line per such episode; a
     successful restart says "<plugin> restarted." in the status bar, at
     most every 2 s (`RESTART_NOTICE_INTERVAL`); a refused activate
     leaves it inactive, never called from the audio thread, with a
     status line. The limiter (`RestartLimiter::admit_or_report`), the
     notice and the counter are the same for both formats.
   - Events are sample-accurate: every scheduled note carries its frame
     offset into the block (`Instrument::note_on_at`, CLAP `header.time`,
     VST3 `sampleOffset`), and beat-to-sample arithmetic is `f64`.
     Fader/pan/master gain ramp linearly across the block (`ramp_gain`),
     and the audio threads enable FTZ/DAZ so denormals can't stall them.
   - **The plugin side must honour that frame offset too, or notes drift.**
     A plugin that applies all of a block's events at frame 0 starts and
     stops every note up to one whole buffer early (10.7 ms at 512
     frames/48 kHz, 21 ms at 1024), by a different amount per note:
     audible jitter against the other tracks, note lengths that wobble,
     and timing that changes with the Buffer setting. The Triadic Synth
     did exactly this until 2026-09-27. The fix, and the pattern every
     bundled instrument's `process` follows (Triadic Synth, Sampler,
     Drum Kit, Luthier): walk the time-ordered input events and, before
     applying each one, render the block from the last rendered frame up
     to that event's `header.time` (clamped to the block); apply it; after
     the last event, render the rest. Note-on, note-off, param changes
     and MIDI all land on their own frame that way, at no extra cost, since
     `render` works on any sub-slice of the block. Proof: the Triadic
     Synth's `a_note_starts_on_its_own_frame` and `mid_block_events_match_
     a_block_split_at_their_frames` (`plugins/slimphonic_triadic_synth/
     src/plugin_tests.rs`); a new instrument needs the same two tests.
     `reset` (which the host calls on every Stop) likewise returns an
     instrument to its start-up state, so each Play sounds identical
     (`reset_returns_to_the_start_up_state`).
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
   - **The loop wraps to a range, at its exact frame.** The GUI pushes
     the song end (`set_song_end_beats`) and the loop range
     (`set_loop_range`: both ends packed in one `AtomicU64`,
     `schedule::AtomicLoopRange`, so no torn pair; `(0, song_end)`
     without a range) every frame. One pure function, `schedule::
     wrap_plan`, decides each block: a pass ends at the range end while
     the audio-thread latch `RoutingScratch::wrap_to_range` is set, else
     at the song end, and every wrap lands on the range start and sets
     the latch. The latch is re-decided from the playhead (`pos < end`)
     only on a seek, a fresh Play, a range change and when recording
     stops, never per block: a block ending exactly on the range end (or
     a tempo rescale rounding onto it) would otherwise play on to the
     song end. A range that is NaN, negative, empty or shorter than the
     block in samples is ignored (`LoopSamples::resolve`). After a wrap
     the scheduler chases notes and sample clips that span the range
     start (`schedule_block`). While a take runs (`set_recording`) the
     transport never wraps; it plays on past the range and the song end.
     Plugins get the cycle this block plays (`TransportInfo::
     loop_start_beats`/`loop_end_beats`: the range, or its start to the
     song end past it), reported inactive while a take runs (CLAP
     `IS_LOOP_ACTIVE` off; VST3 `kCycleValid` without `kCycleActive`).
     MIDI clock out relocates to the range start at a wrap, and the
     metronome clicks the song's beat units on each side of a wrap.
   - Owns the master mix, per-track routing graph (any track can route
     to any other, 1-to-N fan-out — resolved as a topological sort each
     block, see `plan_routing`'s own comment on why; plugin delay
     compensation delays a track feeding a Bus or Group to that sum's
     latest input, and the tracks going to Master to the latest path
     there, `compute_latency_compensation_into`), transport, and the
     oversampled hard-clip on the master bus (`oversampling.rs` — clips
     at a higher rate than the output, then filters back down, so the
     clip's own harmonics don't fold back as aliasing). The output stream
     is 32-bit float, so there is no master-bus dither.
2. **Session model** — tracks, clips, routing, undo/redo, all GUI-
   thread-owned. See "Core data-model patterns" below for the two
   shapes almost everything here is built from. `main.rs` itself now
   holds only type *definitions* (`Track`/`TrackKind`, `SlimphonicApp`,
   `InstrumentSlot`, `RouteEdge`/`RouteTarget`, `ClipRef`,
   `DragPayload`, the per-kind clip/instance structs, ...) plus
   `SlimphonicApp`'s own top-level `eframe::App::update`/generic glue —
   the actual *behavior*, split by domain into `app_*.rs` (`plans/
   S.MainRsRefactor.md`, a pure file move with no behavior change):
   - `app_tracks.rs` — track/instrument/effect lifecycle: add/remove/
     reorder a track, load a CLAP/VST3 instrument or effect onto one,
     change an existing track's instrument, and the instrument-editor
     GUI lifecycle (exclusive-open, a closed editor hidden, so it
     reopens as it was, and its GUI destroyed after 60 s hidden,
     `destroy_long_hidden_editors`; latency-cache refresh).
     One policy for every plugin editor, instrument or effect
     (`EditorWindow`, `open_editor`, `close_editor`,
     `editor_close_requests`): at most one is open, it stays open, and it
     closes only on a click in the Tracks pane, Escape (in the main window
     or the editor) or another editor opening, never on a click in the
     Browser, Mixer, Filters & Effects pane or Top menu, nor on focus
     loss.
   - `app_midi.rs` — the MIDI clip/instance lifecycle (create, import,
     rename, clone, delete, place, move, remove) for `midi_clip::
     MidiClip`/`MidiClipInstance`. Also `first_instance_of`/
     `tracks_placing` (re-exported from `main.rs` so `ui/tracks.rs`'s
     existing imports keep working) and `make_unique_name`. Also the
     generator lifecycle: `create_generator_clip` (a Browser template
     dropped on a lane), `apply_generator_edits` (the editor's deferred
     `GeneratorEdit`s, each `Instant`, `Begin` or `Continue`: the
     first two open an undo step, `Continue` folds into it), `set_
     generator` (an undo/redo result, no new history entry) and
     `rerender_generators` (after a time-signature change or a load).
   - `app_samples.rs` — the same library/instance lifecycle for Sample-
     track clips (`SampleLibraryClip`/`SampleClipInstance`), plus the
     Sampler/Recorder loading paths that create or reload one.
   - `app_inputs.rs` — a Sample track's external input (a "Recording
     track"): connect/disconnect through `audio_input.rs`'s backend
     trait (never on the GUI thread — a worker, polled), the auto-
     rename/color on connect, and `update_recording` (arm/record-button
     state to a running take, via `take_writer.rs`).
   - `app_automation.rs` — both automation binding mechanisms' own
     session-model glue (track-bound clips, and a MIDI clip's own
     clip-bound lanes), plus resolving both into the audio thread's
     flattened `PlacedAutomationTrack`/`PlacedMidiAutomation` shapes
     every frame.
   - `app_project_io.rs` — project file I/O (new/open/save, inside a
     `plugin_files::ProjectFiles` scope) plus the sample-folder
     housekeeping (`cleanup_unused_samples`/`rename_sample_file`) that
     only ever runs as part of saving.
   - `app_routing.rs` — routing edits: `connect_route` (every new
     connection, through `routing_graph::would_create_cycle`, the one
     loop check) and deleting a Bus that still receives audio (the
     Reroute / Break / Cancel dialog, `routing_graph::reroute_around`)
     or a Group that holds tracks (Ungroup and reroute tracks / Delete
     group and tracks / Cancel).
   - `app_grouping.rs` — Group Tracks: grouping the selection (Ctrl/
     Cmd+G), ungrouping and dissolving (Ctrl/Cmd+Shift+G, the track
     menu), the track drop (`drop_tracks`, which also links a free
     Automation track dropped into an Instrument, Samples or Bus track)
     and Add Automation (`add_automation_for`: a Linked Automation Track
     below its parent, or a free last child of a Group): each worked out
     by `track_hierarchy`'s and `routing_graph::membership_routes`' pure
     functions first, then applied whole as one undo step.
   - `app_transport.rs` — the main song transport: play/pause/stop, the
     audio-callback watchdog, song/loop-length helpers, and the song's
     loop range (`SlimphonicApp::song_loop`, pushed every frame by
     `push_song_loop`) with the start position (`transport_start`,
     `loop_range::TransportStart`: transport state, not saved, not
     undoable). Play always plays from the playhead (`begin_playing`,
     which first raises the engine's recording flag when a take will
     start, so not even the first block wraps; punch-ins raise it the
     same way, `update_recording` lowers it once no take runs); Pause
     keeps the playhead and the start position; the two-stage Stop lives
     in `stop_all` alone (first to the start position, a second to the
     song start), so Pause, an external clock's Stop and a clip preview's
     stop (to the start position) never reset it. A ruler click is
     `click_ruler_at`; range gestures go through `begin_loop_range_edit`
     / `apply_loop_range_edit` (`revert_loop_range_edit` while a create
     drag is under the minimum) / `end_loop_range_edit` (one undo step,
     retracted if nothing changed; the start position, and the playhead
     while not playing, follow the range start) and `remove_loop_range`.
     New and Open leave the transport stopped at the loaded range's
     start, else 0.
   - `app_midi_sync.rs` — external MIDI clock sync (the BPM field's
     right-click menu): switching mode/port, and applying a followed
     clock's tempo and Start/Continue/Stop/Song Position through the
     same transport paths as the Top menu (`start_transport_now`,
     `pause_transport`, `seek_transport` in `app_transport.rs`).
   - `app_clip_preview.rs` — the standalone clip-audition transport
     (previewing a MIDI clip from the library/piano-roll independent
     of the song's own transport) — not to be confused with
     `app_transport.rs`'s own, separate main transport. Also the
     editors' Space (piano roll and generator window, `toggle_song_from_
     clip`; the automation clip editor, `toggle_song_from_automation_
     clip`): playing or counting in, it pauses; stopped, it plays the song
     (no count-in, through `begin_playing`, the start position untouched)
     from the loop range's start when there is one, else from the clip's
     first placement (on its resolved track for a MIDI clip; the song
     start for an unplaced automation clip); an unplaced MIDI clip goes
     to `start_clip_preview` instead. Ctrl+Space is the clip audition.
   - `app_smoke.rs` — `SLIMPHONIC_SMOKE` mode: builds a tiny song in
     memory, plays it, reports the dropout counters and closes (the
     ritual's smoke run, see "Established conventions").
   - `app_web_catalog.rs` — the Web tab's session model: `WebCatalog`
     (the catalogue, one `InstallJob` state machine per entry being
     installed or removed, `status_of` for what a row shows, the GitHub
     Refresh and picture state). The worker thread never touches the
     app; `poll`, once per frame from `update()`, turns its replies into
     state, and is the only place `settings.web_installed` is written
     and the only caller of `rescan_plugins` for an install.
   - `app_undo.rs` — undo/redo: the snapshot types and the
     snapshot/push/restore/undo/redo machinery itself. A restore matches
     tracks by id and keeps every surviving track's live instrument,
     effect slots and editor state; only an added, removed or swapped
     instrument is built or torn down (a swapped-out plugin's full state
     is stashed on that undo entry). Effect chains (every track's and
     Master's) are in the snapshot too, as slot ids and sources in order,
     no plugin state: adding (`add_effect_to_chain_at`, every entry point;
     a plugin that fails to load leaves no step), removing (`remove_effect`)
     and reordering (the pane's drag, `effect_chain_reordered` once it ends
     in a new order) are one step each; bypass is not a step. A restore
     (`restore_chain`) keeps a slot whose id survives as it is, only
     reordered; a slot leaving its chain (a removal, or undoing an add)
     has its whole state and param values stashed on the checkpoint
     (`stash_outgoing_effect`; a deleted track's slots too), and a slot
     coming back is rebuilt under the same `EffectSlot::id`
     (`rebuild_effect_slot`, `EffectSlot::reuse_id`) with that state, its
     bypass (applied after the state) and sidechain source; the Automation
     tracks' targets on it come back with the snapshot's targets, so
     editor windows, placements and targets find it. The loop range is part of a
     snapshot; restoring it leaves the start position alone. Neither undo
     nor project open ever opens an editor: only a user's pick does
     (`open_editor_after_pick`).
     App undo never changes a kept plugin's parameters: those belong to
     each instrument/effect editor window's own undo (`param_undo.rs`,
     one `EditHistory` per window, one entry per gesture over the edits
     its panel made; Ctrl+Z in that window only, never while a text
     field has focus). The Filters & Effects pane has none: it sits in
     the main window, where Ctrl+Z is the app's. Also the unsaved-
     changes check: `dirty_fingerprint` (every 0.25 s while a project is
     open, and on a close request, `has_unsaved_work`) hashes
     `build_dirty_snapshot` plus every plugin's param values (not its
     read-only ones: a meter published as a param is the plugin's output)
     and dirty epoch and each effect chain (`chain_fingerprint`: order, plugin
     identity, bypass, sidechain source; values and ids hashed directly,
     no names), compared with the one `mark_saved` took at the last
     save/open. A user's preset load, editor undo of a state or Drum Kit
     pad load counts as a change (`ClapPluginCore::host_changed_state`); about 170 µs
     for 32 tracks with 35 000 params.
   - `app_clips.rs` — the placement operations every clip kind shares
     (move, remove, finish a Ctrl+drag duplicate), generic over
     `clip_placement::PlacedClip`; the kind-named entry points in
     `app_midi.rs`/`app_samples.rs`/`app_automation.rs` are one-line
     wrappers over these.
   - `app_plugin_host.rs` — per-frame host services for hosted plugins
     beyond their parameters: `service_plugin_callbacks` (each instance's
     `PluginReadouts` attention bits, one swap per instance: CLAP's
     `request_callback` and a ready run-loop fd, served through
     `NativeGui::service_attention`, never the audio lock), the
     `clap.log` drain (`plugin_log.rs`'s
     lock-free queue, WARNING and worse to the status bar, rate-limited),
     and each plugin's track name/color/kind (`NativeGui::set_track_info`:
     CLAP `clap.track-info`, VST3 `ChannelContext::IInfoListener`,
     notified only on a change; `Track::color` is the shared colour),
     and the CLAP `clap.param-indication` automation marks (PRESENT/
     PLAYING/OVERRIDING per Automation-track target, sent on change).
   - `midi_clip.rs`/`automation.rs` hold the underlying *data* these
     lean on (`MidiClip`/`MidiNote`, `AutomationPoint`/curve
     evaluation, ...). `piano_roll.rs` is the MIDI clip editor, with its
     pure note operations in `piano_roll/edit_ops.rs`. It shows the clip
     audition's cursor, else the playing song's playhead mapped into the
     clip's content by `app_midi::song_to_content_beat` (a placement on
     the resolved track, a Group's included, first; the trim, a song-bars
     generator's phase and the clip loop as playback walks them, through
     `playing_trim` and `midi_clip::content_beat_at`); a generator's step
     marker follows the same mapper.
   When a request only touches one of these domains (e.g. "fix MIDI
   clip renaming," "the Sample track loader," "undo isn't restoring
   X"), go straight to the matching `app_*.rs` file rather than
   `main.rs` itself — `main.rs` is now the place to look only for a
   type's own *shape*, or genuinely cross-cutting `SlimphonicApp`
   glue that doesn't belong to one domain.
3. **GUI** (`ui/`, one file per panel — see "UI layout" below) — reads/
   writes the session model, drives playback commands, never touches
   audio buffers directly.

### Core data-model patterns

Two patterns repeat throughout the codebase; reach for them first before
inventing a third way to shape new state.

- **One `Track` struct, one `TrackKind` enum** (`Instrument`, `Bus`,
  `Sample`, `Recording`, `Automation`, `Group`) — not six separate track
  types. A `Group` is a Bus with membership: Bus behaviour reaches it
  through `TrackKind::is_bus_like`, never a copy.
  Each kind turns specific pieces on or off (an Automation track has no
  volume knob or mute/solo, a Bus has no instrument, ...) inside shared
  rendering/drag/reorder code, rather than duplicating that code per
  kind. `ui/tracks.rs`'s `draw_track_name_button`/`track_shows_mute_
  solo` and `Track::shows_input_knobs` are the concrete "capability" seams this
  pattern is built from. This was a deliberate correction mid-project —
  an earlier automation-track implementation started as a parallel,
  bespoke type and was reverted specifically for duplicating logic the
  unified `Track` already had. `Recording` is itself a second
  correction of the same kind (`20260919.RecordingTrackSplit` in the
  Design notes below): it started as a Sample track with a bound input
  hanging off it, which read to users as one track that unpredictably
  grew recording controls, and was split into its own kind — a
  structural superset of `Sample` via `TrackKind::supports_sample_clips`,
  not a parallel reimplementation. A third time, the MIDI generator
  (`20261010` in the Design notes): a `MidiClip` whose `generator:
  Option<Generator>` turns `notes` and `loop_end` into a cache
  `rerender_generator` rewrites from its parameters, so every lane,
  Group, audition, undo and save path is the MIDI clip's own, with no
  fourth clip kind to teach them. `notes_mut` and `set_loop_markers`
  assert there is no generator and the editor dispatch (generator
  clips open `generator_ui`, never the piano roll) keeps hand edits off
  the cache; the phase (`Phase::ClipStart | SongBars`) is resolved in
  `instance_notes` alone.
- **Library clip / instance split**, the same shape for MIDI clips,
  sample clips, and automation clips: a *library* entry (the actual
  content — `midi_clip::MidiClip`, `SampleLibraryClip`,
  `automation::AutomationLibraryClip`) exists independent of where it's
  used, and a lightweight *instance* (`MidiClipInstance`,
  `SampleClipInstance`, `AutomationClipInstance` — just an id, a
  reference to the library entry, and a placement) records one specific
  placement on one specific track's lane. The placement itself is one
  shared `clip_placement::Placement` (start, trim, a length that follows
  the clip until an edge is dragged) embedded in every instance kind,
  reached through `Deref` and the `PlacedClip` trait, so moving,
  trimming, extending, hit-testing and persisting are written once
  (`app_clips.rs`, `clip_placement.rs`'s `apply_resize`, `ui/tracks.rs`'s
  generic `hit_test_body`/`hit_test_edges`/`classify_press`) — Rust has no
  inheritance; this composition is the "base clip". The same library clip can be
  placed many times, or zero times (kept for later reuse). Automation
  additionally has a *placed* shape (`automation::PlacedAutomationTrack`/
  `PlacedAutomationClip`) — the audio thread's own flattened, absolute-
  time view, rebuilt fresh from the library/instance model every frame
  (`SlimphonicApp::resolve_automation_tracks`/`resolve_midi_automation`)
  rather than the audio thread ever touching GUI-side library/instance
  state directly.

### Automation

Two independent binding mechanisms, deliberately never merged into one
mechanism (see `plans/D.Automation.md` for the full design):

- **Track-bound** (`parameters.rs` + `automation.rs`): a
  `TrackKind::Automation` track's clip drives one or more `parameters::
  Parameter`s (`Track::automation_targets`, every target getting the
  same curve — picked in the two-column dialog its name button opens,
  `ui/automation_targets_ui.rs`), each addressed uniformly through
  `ParameterId::PluginParam(ParameterOwner, index)` — `ParameterOwner` names *what* it's on: this
  DAW's own built-in Volume/Pan and Input gain/Input pan
  (`ParameterOwner::TrackStrip`, indices in `parameters::strip` — folded onto this same `effects::EffectControl`-shaped addressing
  in `plans/Y.DawNativeControlsAsClapPlugins.md`, rather than a pair of
  dedicated `ParameterId` variants pointing at dedicated `TrackHandle`
  atomics, which is how this used to work), a track's own instrument
  slot, one of its own insert-effect-chain slots, or one of Master's own
  — discoverable via `parameters::list_parameters` and resolved on the
  audio thread by `audio::apply_track_automation`, one phase of
  `mix_callback`. Several automation tracks targeting the same parameter *sum*,
  then hard-clip — never last-write-wins. A **Linked Automation Track**
  (`Track::linked_to`, a child of an Instrument, Samples or Bus track)
  automates only its parent's own parameters: `track_hierarchy::
  link_allows` is the one rule (reached through `target_allowed` for a
  track that may be free), used by the targets dialog (which then
  lists only the parent and has no "Add last tweaked"),
  `Track::add_automation_target` (every target edit), a drop that links
  and `check_invariants`. When a plugin goes (a replaced instrument, a
  removed effect, a deleted track), every Automation track's targets on
  it go too (`SlimphonicApp::plugin_removed`).
- **The user's input wins over automation for the rest of the pass**
  (`automation_override.rs`): once the user moves a parameter,
  automation leaves it alone until the song wraps (at the loop range's
  end, or the song end), Stop is pressed or playback starts again, even after they let go. Three input sources
  latch it: (a) a DAW knob/slider edit — drag, scroll or typed value,
  in the Mixer, a bundled plugin panel or the generic slider panel —
  plus a VST3 editor's begin/performEdit (`EffectControl::
  set_user_controlled` on both drag edges, `parameters::
  apply_user_edit` on every change, which latches *before* writing the
  value so an automation pass in between can't win); (b) a change in a
  plugin's own native GUI, adopted by `poll_plugin_params` (latched
  before its compare-exchange, `EffectControl::latched_for`); (c) a live CC or
  pitch bend from a hardware controller (`TrackHandle::control_change`/
  `pitch_bend`), which silences that track's clip-bound lane on the same
  CC number (or pitch bend) — only clip-bound automation can collide
  with it. Each latch stores one process-wide epoch
  (`EffectControl::override_epoch`, `TrackHandle::controller_override`)
  that the audio callback alone advances at a loop wrap, a Stop reset
  and a fresh Play, so every override ends in O(1) without the audio
  thread visiting a control. The Mixer's automation ring dims while its
  knob is overridden.
- **Plugin-side changes are caught, not lost** (`plans/W`/`X`, extended
  to VST3 by `plans/20260920.Vst3Gui.md`): a parameter moved *inside* a
  hosted plugin's own native GUI — CLAP's `clap.gui` window, a
  context-menu action; VST3's own `IPlugView` editor — is read back on
  the GUI thread by `SlimphonicApp::poll_plugin_params` (`app_tracks.rs`,
  once per frame from `update()`), adopted into the shared
  `EffectControl.value` and reported as a last-touched-parameter touch,
  so automation binding and the DAW's own panels follow it. Cheap by
  construction: a small round-robin budget of reads 20 times a second
  (on a clock, not per frame: frames follow the display, up to 240 Hz;
  smaller while playing). A read goes through the plugin's main-thread
  half (`clap_host::ClapMainThread`, `vst3_host::Vst3Gui`), never an
  audio mutex. What the plugin reports itself jumps the queue, both
  formats: CLAP's `CLAP_EVENT_PARAM_VALUE` output events
  (`clap_host::out_events_try_push`, which carries the instance's
  `PluginReadouts` as its context) and VST3's output parameter changes
  (`ParamChangesObj::for_output`, preallocated, one queue and point per
  param) queue that param's id in a small wait-free ring
  (`PluginReadouts::param_changed`), and `NativeGui::next_dirty_param`
  (`plugin_readouts::DirtyParamCursor`) reads just those params first;
  only a full ring sets the per-instance dirty bit, a full pass (256
  reads per frame in total). For CLAP the audio thread records only the
  id and the value is read on the main thread; a VST3 controller never
  sees the processor's output, so the audio half also keeps the last
  value per param (`vst3_host::ProcessorOutput`), which `Vst3Gui` adopts
  by the rule below, records as delivered (never sent back to the
  processor) and hands the controller. The warm-up block's report (JUCE
  reports its values in its first block) is where the controls start, no
  override latched. A read-only param (a meter) is adopted but never
  counts as a touch. The subtle rule behind adoption
  (`param_mirror::adopt_plugin_param_value`, CLAP's live value and
  VST3's processor output alike): the live value is compared
  against what the plugin *last applied* (`ParamMirror::delivered`,
  shared by both halves), never against `EffectControl.value`, so a
  knob drag or automation write the audio thread hasn't processed yet
  is never overwritten; the adoption is a compare-exchange, since the
  audio half runs concurrently. Delivery itself is one shared piece,
  `param_mirror::ParamMirror` (the param atomics plus `delivered`),
  used by the CLAP and VST3 audio halves alike: a block queues every
  pending value (`queue_pending`) and records it as delivered only once
  `process`/`flush` has applied it (`commit`); a CLAP block that
  returns `CLAP_PROCESS_ERROR` commits nothing (`discard`), so its
  values go out again next block. A read in between,
  which still sees the plugin's old value, declines rather than
  adopting it and latching the override. A VST3 read with no processor
  output waiting comes off the controller (`Vst3Gui::live_param_value`),
  whether or not a view is open, and the controller never sees what
  the processor is sent, so VST3's own rule
  (`vst3_host::reconcile_with_controller`) compares against the host's
  controller mirror (`last_synced`, plus `controller_seen` for what the
  controller reported back) and pushes a host write the controller
  hasn't had yet to it instead; `Vst3Gui` shares the audio half's
  `ParamMirror` only for the processor-output adoption. A project save first makes pending values reach the plugin through
  `param_mirror::ParamDeliveryGate` (request/ack, same 50 ms timeout; the
  audio half acknowledges from `process`, or without a call when the plugin
  is bypassed or inactive), CLAP and VST3 alike.
  LADSPA has no GUI at all, so nothing to poll.
- **Clip-bound** (`midi_clip::MidiAutomationLane`): a MIDI clip's own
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
there, the files a plugin's state names included: `plugin_files.rs`) +
`plugins/` (each plugin's saved state) + `midi/` (one real `.mid` file per
MIDI clip, with a tempo and a time-signature meta event). A file a
plugin's state names (a Drum Kit pad's sample) is mapped while the plugin
saves or loads its state, LV2 `state:mapPath` style: a save
(`ProjectFiles::saving`, around the whole `save_project`) copies a file
from outside the project into `samples/` (`project::copy_into_samples`)
and the state stores `samples/<name>`, relative, so the folder can move;
an open (`ProjectFiles::opening`) turns a relative name back into the
file in that folder; outside both (undo, presets) paths stay absolute. A
missing file is a warning (`save_project`'s `Ok(Some(issues))`, the
status line), never a failed save; its path is kept. A samples cleanup
keeps them (`ProjectFiles::listing`, every plugin's state saved once
just to list the files). The plugin reaches the mapping from inside its
`clap.state` through this host's `com.slimphonic.state-paths` extension
(`clap_abi::ClapHostStatePaths`, `clap_plugin_support::abstract_state_path`/
`absolute_state_path`, "as is" without it): the bundled Drum Kit uses it.
The Sampler needs none (its file is the host's `sample_path`, sent as raw
PCM), and VST3 has no such mechanism. Positions are stored in engine beats
(quarters), so a meter change never moves anything; the time signature is
checked on load (`TimeSignature::is_supported`, else 4/4 with a warning).
The loop range (`loop_range`, `null` without one; whether it is on isn't
saved) is validated like one made on the ruler (`LoopRange::new`): one
that isn't finite, starts before 0, ends at or before its start or is
too short is dropped with a warning.
The on-disk
schema (`TrackData`, `MidiInstanceData`, `InstrumentData`, ...) is
hand-written and explicitly field-mapped to/from the runtime session
structs in `save_project`/`open_project` — not a `#[derive]` straight on
`Track`/`MidiClip` — so the runtime shape can evolve independently of
the on-disk one. No backward-compatibility obligation applies to this
schema pre-1.0 (see "Established conventions" below) — a field is
required, not `#[serde(default)]`-guarded, unless there's a real reason
for it to be optional. Each track saves its `id`, `parent_id` and
`linked_to`, and every cross-reference (routes, automation targets,
sidechain sources) names a track by id; an effect slot is still saved
by its position in the chain. On load a track keeps its saved id unless
this session already used it or another track in the file took it
first (then it gets a fresh one and references follow through a map);
a broken hierarchy or a routing loop is reported and repaired. A plugin,
effect or instrument, is one `PluginData` (its `PluginSourceData`,
tagged by `format`, the display name, the parameter values and a
`state_path`): its `SavedPluginState` goes in `plugins/` as
`track_<id>.clapstate`/`.vst3state` or `effect_<slot id>.…`, and on load a
state the plugin takes wins over `params`, a refused one is a warning.

## UI layout

Five-region `eframe` layout. These are the agreed names for each
region — use them consistently in code comments, commit messages, and
conversation, not ad hoc descriptions like "the left panel":

- **Top menu** (`TopBottomPanel::top`, id `"top_bar"`, `ui/top_bar.rs`)
  — full width. Global transport (Play/Pause, Stop, Record), tempo, time
  signature, project name, and the **Audio** settings popup (Sample
  Rate / Buffer — moved off the bar itself and into one button's popup
  so they don't crowd it; the master clip's own oversampling factor,
  a third control that used to live here too, is no longer user-
  facing — `audio::default_oversampling_factor` alone decides it now,
  keyed off the project's sample rate). Play/Pause (and Space) pauses
  in place and plays on from there; Stop, always enabled, returns the
  playhead to the start position (a second Stop, to the song start) and
  silences everything (`stop_all`: the clip preview, a MIDI device's held
  notes, and `AudioEngine::panic`, which at the next block resets every
  instrument with CC 120/123 on all 16 channels and resets every effect,
  Master's too; LADSPA has no reset).
- **Status bar** (`TopBottomPanel::top`, id `"feedback_row"`) — full
  width, 22px, directly below the Top menu. Transient feedback only:
  load/connect errors, live drag-and-drop status. Not a right-click
  menu — that's a separate, unrelated concept (context menus on tracks/
  clips).
- **Browser** (`SidePanel::left`, id `"file_browser"`, `ui/
  file_browser.rs`) — fixed width, always visible. A "Browser" heading
  (no separator) over five tabs on `widgets::tab_strip` (touching, one
  shared border between neighbours; the top of the strip level with the
  Tracks pane's separator line): Samples, Instruments (its "Discovered" grouped by
  `PluginCategory`, "Native" flat), Effects (grouped by CLAP category; a filter flattens
  both), Clips (every droppable library
  clip, grouped `MIDI`, `MIDI generators` (the Schrittmacher template,
  then the user's generator clips, each with the ▦ glyph) and
  `Automation`) and Web (`ui/web_tab.rs`: the plugin
  catalogue, editor's picks first, "Show all" for the rest, a state
  label per row; free closed-source entries carry a small "closed source" badge and, under
  "Show all", sit in their own "Free (closed source)" group after the open-source ones). The Samples tab opens with a `Project` section (the
  project's sample clips, or "no project samples yet") above the filter
  box, then the libraries. `BROWSER_MIN_WIDTH` is measured, not guessed: the fit test
  (`tabs.rs`) checks the last tab's right edge fits at that width.
  Web rows whose plugin is installed drag onto a track like Instruments/
  Effects rows do (`web_tab.rs`). Both tabs draw through one path: `PluginSection { title,
  plugins, grouped }` per section, `Grouping { labels, group_of }` per tab (Effects: CLAP
  category, both sections; Instruments: `plugin_prefs::PluginPrefs::category_of`, Discovered
  only), `PluginListCtx` for the shared arguments, header ids salted per tab; the UI only
  calls the resolver. The Instruments and Effects tabs list "Native" (a plugin loaded from a
  bundled plugin's own directory, `AnyPluginInfo::is_bundled`, never by its "Slim " name),
  "Discovered"
  and then a third header, **"Hidden"**, collapsed by default (a plain label while a query is
  typed, so matches show): plugins the user hid or the Editor's list hides, still draggable,
  then the library files the scan could not load (`SlimphonicApp::unloadable_plugins`), in
  both tabs since a file that failed says nothing of what it holds: greyed (a disabled ui),
  "⚠ <file name>", never selectable, draggable or in the keyboard order, the format and
  the reason on hover (`draw_unloadable_rows`; a quarantined web install too, beside its
  Web-tab status).
  Every plugin row there has a right-click menu: Hide (Unhide on a hidden one), a Category
  submenu on a non-bundled instrument (every category, the current one checked, and "Use
  default (<label>)" while the user's own choice is set; a deferred `PluginRowActions`
  action like Hide), plus Uninstall when the Web tab installed it (`WebCatalog::record_for_path`); the Manual/Website/Support
  links left these tabs. "Browse for more" belongs to the Effects tab alone (its Left/Right
  folder keys too). The pickers list `visible_plugins`; `plugin_facts` and a track already
  using a hidden plugin read the raw scan. A row's "Details…", or a double-click on an installed
  entry, opens the inspector (`ui/web_inspector.rs`) as its own OS
  viewport, placed through `WindowPlacements` under a per-entry key
  (`web_inspector::placement_key`).
- **Tracks** (`CentralPanel`, `ui/tracks.rs`) — the track list, top to
  bottom, one row per `Track` regardless of `TrackKind` (see "Core
  data-model patterns" above). Per row, left to right: a gutter holding
  the hierarchy's indentation (`ui/tracks/indent.rs`: one narrow dark
  bar per level of `track_hierarchy::depth`, `INDENT_BAR_WIDTH` wide,
  lit in the parent's selected-row colour; nothing else in the row
  moves, and the drag's insertion line starts where the landing depth's
  bars end; there is no reorder handle, a track drags by its background,
  name or an empty lane spot), two small
  knobs side by side, Pan then Input gain (Instrument, and a Recording
  track with an input; every pan knob reads -100 % .. +100 %; the input stage, `audio::input_stage_gains`, the
  Mixer's `pan_law` normalized to unity at the center), name (a button —
  clicking opens whatever picker/editor/rename that kind's name button
  means, per `draw_track_name_button`), mute/solo (not on Automation),
  then the timeline lane. Deliberately not called "Sequencer."
  Above the rows, the ruler (`ui/timeline.rs`'s `draw_ruler`, returning a
  `RulerOutput` the pane applies after its row loop): a click sets the
  start position and moves the playhead there, unsnapped (no drag-scrub);
  a drag on an empty spot creates the song's loop range (`RangeCreate`,
  snapped, Alt free; a drag that ends under the clips' minimum is a
  click), on its edge resizes it and on its body moves it, through the
  lanes' own clip code (`classify_press`, `apply_resize`,
  `LoopRange::moved_to`, the edge grab zones and resize cursor); a
  right-click on it removes it; a middle-drag pans. Each gesture is one
  undo step. The range is a band in the ruler with edge lines and handles
  (pinned with an arrow off-screen, `pinned_handle`, shared with the
  piano roll's loop handles) and a faint tint across every lane, after
  the grid and before the clips, all in `theme::loop_range_colors()`,
  derived from the palette's `playhead`.
  A row has one of three visuals, `track_selection::row_visual`:
  Default, Highlighted (dimmed background, name pill unlit) and Selected
  (dimmed background, pill in the bright accent). A Group is Highlighted
  when a member is selected and it is not itself; the Mixer no longer
  tints rows by selection. A Group is coloured by its name like every
  other kind (swatches override), and its disclosure triangle shows only
  while it holds tracks. A selected row shows two small round buttons
  (`widgets::round_step_button`), + above -, that step the selection's
  height; Collapsed is the ordinary row drawn 3 px high (background,
  bars, lane with its scale, clips as slivers; no knobs, pill or
  buttons) with no Mixer cable to or from it. A Bus or Group without
  its own lane has a transparent lane area, so the row tint shows. A
  Group holding an Instrument track at any depth
  (`track_hierarchy::accepts_midi_clips`, the one predicate every MIDI-clip
  site asks, never `TrackKind::Instrument`) has a MIDI lane behaving as
  an Instrument lane (double-click creates and opens the piano roll,
  Del, Ctrl+drag, trims, Browser drop); `publish_midi_notes` expands its
  clips onto every instrument below, so the engine is unchanged, and the
  clip audition (`app_clip_preview.rs`) and the piano roll's keys play
  all of them (the track dropdown lists "Group X (n instruments)").
  Removing the last instrument hides the lane but keeps the clips.
  A generator clip's lane box shows ▦ before its name; a double-click
  opens the generator's editor, never the piano roll.
- **Mixer** (`SidePanel::right`, id `"mixer"`, `ui/mixer.rs`) — fixed
  width, always visible. One row per track, vertically aligned with the
  Tracks region's rows: both panes place every row from the one layout
  pass, `track_layout::compute` (each track's `HeightState`, sizes from
  `settings::TrackLayoutConfig`), computed once per frame into
  `SlimphonicApp::track_layout`; no drawing code works out a row's y
  itself. This is why an Automation track still reserves a same-height
  empty mixer row rather than being skipped outright. Pan/
  volume knobs, a routing endpoint for cable-based routing to Master or
  a bus, and (per `plans/D.Automation.md` section 5) a ring around a
  knob currently targeted by an Automation track.
- **Filters & Effects** (`TopBottomPanel::bottom`, id `"bottom_panel"`,
  `ui/effects_ui.rs`) — empty by default. When a track or Master is
  selected, shows its effect chain (LADSPA/CLAP slots, either format
  through the same `EffectChain`) plus a read-only summary of its
  current routing. Routing *management* (pulling/dropping cables) lives
  entirely in the Mixer pane; this pane only displays the result. An
  effect dragged onto the row lands where a vertical line in the
  drop-highlight colour shows (`effect_drop_index`): in a gap or the left
  40 % of a slot, before it; over the rest of a slot, after it; past the
  last slot, appended (`add_effect_to_chain_at`; the "+" picker appends).
  Every reference to a slot names its `EffectSlot::id`, so an insert or
  reorder retargets nothing; only the project file stores positions,
  taken at save time. The pane returns its adds, removals and finished
  reorder drags (`ChainEdits`) for the app to apply as undo steps. A
  slot's header promotes a control named "Mix" (else "Output") to a
  small unlabelled knob at its top right with Bypass (egui's radio
  button, filled while active) left of it
  (`header_knob_index`, `draw_header_controls`; the same `EffectControl`
  as the body's copy, so both move together; the generic list drops
  its copy). A plugin with its own bypass parameter (CLAP `IS_BYPASS`,
  VST3 `kIsBypass`, not read-only; `EffectSlot::own_bypass`) has that
  parameter as the slot's Bypass (Bram, 2026-10-13): a click is a user
  edit of it, the plugin keeps being processed and bypasses itself
  (latency still counted, tails ring out), and its own GUI or automation
  moving it moves the radio; it stays an automation target. Any other
  plugin is bypassed dry (`EffectSlot::passes_dry`: not called, its
  latency dropped). `is_bypassed`/`set_bypassed` read and write
  whichever applies. A middle-drag pans the row; it reads the scroll area's
  real persisted id (StyleGuideAndTips section 20). A slot whose plugin
  offers a `clap.mini-curve-display/3` curve gets a full-width strip
  (`MINI_CURVE_STRIP_HEIGHT`, 29 pt) and a separator between its header
  and its knobs (`widgets::effect_slot_curve_strip`, the one call in
  `draw_effect_chain_ui`); the slot keeps its fixed height, the knob list
  gives up the room. Without a curve the slot is unchanged. An active
  slot's header underline and curve are in the track's accent; a
  bypassed slot's underline is plain and its curve, knob arcs and text
  grey (`slot_look`).
- **Plugin wrapper window** (`ui/effects_ui.rs`, instrument and effect
  editors alike): a bar of tabs at `TAB_STRIP_HEIGHT` (the selected tab
  drawn in front of its neighbours, no separator before the buttons,
  glyphs from `icons`) on the panes' grey (`theme::wrapper_bar_fill`,
  `pane_fill` in `config/palette.json`, the one colour for both) from
  the window's top edge down to the tabs' baseline, which runs edge to
  edge (`wrapper_tab_strip` on `tab_strip_styled`); the tabs are filled
  with the window's background (the open one's label in the accent), bar
  labels are plain light grey (`bar_text`), buttons keep their own frames. Then the panel. An editor window stays open until a click in the
  Tracks pane, Escape or another editor opening (`app_tracks.rs`'s
  editor policy; the host grabs only Space and the letter keys from a docked native GUI, so Escape typed into it reaches the plugin
  alone and not us). Both
  wrappers take their tabs from `wrapper_first_tab`:
  "Native" (the plugin's own GUI) or "Slimphonic" (a bundled plugin's
  panel), then "Generic"; Generic alone for a plugin with neither. A plugin whose GUI is a window of its own that can't be embedded (`NativeGui::external_window`: CLAP `clap.gui` floating-only on X11; an LV2 external UI next) gets a "❐ Plugin window" button on the bar instead (`external_window_button`): it opens and closes that window and shows it open while it is, the plugin closing it itself (CLAP `gui.closed`; `was_destroyed` is destroyed by the host) turning it off; while open the window comes and goes with its wrapper (`hide_editor` hides it, reopening the editor shows it) and is serviced like an embedded GUI. None of the CLAPs installed here (2026-10-16) is floating-only (`live_gui_apis_of_installed_plugins` lists them); the fake plugin's `clap.gui` is. The
  effect wrapper's bar has the promoted Mix knob but no Bypass (that is
  the slot's, in the Filters & Effects pane). Every Generic tab is one
  `draw_generic_panel`: the facts line (`ui/plugin_facts.rs`: format,
  version, licence; vendor and path on hover; bundled ids are MIT, the
  rest from the catalogue entry whose ids include the plugin) with Test
  Note at its right for instruments, a separator, then each parameter as
  a row (name left, a fixed slider+value column flush right, so the
  rails line up) grouped under its module header, driven by the
  parameter's flags, nothing matched by name, so the wrapper looks the
  same whatever it wraps. A value shows as the plugin's own text when it
  gives one and a typed value is read by the plugin (`NativeGui::
  param_text`/`param_value_from_text`, CLAP or VST3, through the row's
  `PluginRow`); a stepped row steps by `ControlMeta::step_size` (whole
  numbers for CLAP, 1/n of 0..1 for a VST3 `stepCount` n). Plain on purpose: all its text in
  `theme::plain_text_color`, only the slider handles in the accent. Sizing:
  `wrapper_window_size(content)` (content + bar + 2x `CENTRAL_PANEL_MARGIN`)
  for both the first open and a plugin's own later resize
  (`wrapper_size_for_native`), capped at `MAX_WRAPPER_SCREEN_SHARE` (90 %)
  of the monitor; a resizable plugin is asked for the capped size
  through `set_size`.

Knobs have no native widget — hand-drawn with `egui::Painter`
(`ui/widgets/`), driven by drag or scroll-to-adjust; double-click
enters an exact value.

## Where things live (`crates/`, `plugins/`, and the rest of `src/`)

The `app_*.rs` split above and the five UI regions below cover the
session-model/GUI core, but a lot of this codebase's own weight lives
in two directories neither section names: `crates/` (shared DSP and
plugin plumbing, 29 of them) and `plugins/` (the bundled CLAP plugins
themselves, 16 of them). Both follow the same convention — small, focused, one concern
per crate/plugin, not one big shared DSP or plugin-template blob — so
"where's the compressor's gain-reduction math" and "where's the
compressor's own CLAP plumbing" are two different, smaller places to
look, not one large file.

**`crates/`** — pure DSP/data (plus the CLAP ABI and the plugin-side
plumbing on top of it), no `egui`, each independently `cargo test`-able:
- `alloc_counter` — test-only (a dev-dependency of the app and the
  bundled plugins): the counting `#[global_allocator]` (allocations,
  frees and reallocs, per thread) that lets a test prove a hot path
  neither allocates nor frees; never linked into a real build.
- `audio_decode` — `AudioFileDecoder` (packet-at-a-time decode, as
  stereo or as decoded), `decode_audio_file` (whole file, stereo) and
  `decode_mono_or_stereo` (keeps mono mono; the Sampler's and Drum Kit's
  sample loads), with the foreign-input rules written once: a truncated
  tail keeps what decoded, a bad packet is skipped, no audio is an error.
- `biquad` — RBJ-cookbook filters (the Parametric EQ's own core, plus
  every other plugin's Tone/DC-block stage). `eq_curve_db` is the one
  summed EQ response (each band's sections built once, then evaluated
  per point; equal bit for bit to summing `eq_band_response_db`): the
  EQ panel's curve and the EQ plugin's mini curve both call it.
- `chaos_osc` — the Triadic Synth's chaos oscillators (`AnyChaos`, by
  value, no allocation; five since Bram's picks: Rössler, Duffing, Lorenz,
  Hénon, Logistic) and its one waveform list, `waveform::WAVEFORMS`: each
  entry's `OscWave` (`Basic(BasicWave)` or `Chaos(Kind)`) and name, in
  Bram's order (Sine, Triangle, Block, Saw, Saw-Block, the five
  generators, Noise); its `Family` names the Freedom control ("Skew",
  "Freedom", "Slope") and says which oscillators reach it (the basic five
  every one, the rest Osc 1 and 2; the five come first, checked at compile
  time, so a Waveform value is the same index everywhere). The plugin's
  params and dispatch and the panel's scrollbar, hover and display all
  read it (`waveforms`, `names`, `waveform_at`, `DEFAULT_WAVE`), and
  `Kind::ALL`/`Kind::name` derive from it: never list waveforms anywhere
  else. Calibration is `prepare()`'s alone: it returns
  the `&'static Calibrations` every `AnyChaos::new` needs, so no
  generator can calibrate where it is made (the Triadic Synth calls it in
  `activate`; the panel's scope on first use; about 135 ms, power-saver).
  It also stores each generator's starts on its attractor: 256 points
  spread over a flow's 2000-orbit calibration run (7.38 orbits apart), 256
  map states each with the 16-point table its iterates filled, and
  Duffing's 32 per drive level at nine levels over the freedom range (four
  runs from random points, each settled 48 cycles). A note starts from a
  seed-chosen one (Duffing's at the level nearest its freedom, so
  `AnyChaos::new` takes the freedom), nudged by 1e-6, a map at a random
  point of its cycle: every note differs (Bram), is tuned from its first
  cycle (the first three cycles read as any later three,
  `every_generator_is_tuned_from_its_first_cycles`) and costs about
  0.1 µs (`examples/new_cost.rs`; the per-note Duffing settle it replaced
  cost 77 µs alone, 22 in a chord). Also the six basic waveforms
  (`basic::BasicWave`) with their skew (`basic.rs`, `waveform_sample`,
  `Skew` for an oscillator's block);
  their phase wraps use a truncating floor, not `%` (an `fmod` call),
  and give the same bits (tested against the `%` version). Noise's
  freedom is its spectral slope, 1/f^(2m) in power (`NoiseSlope`: white
  at 0, bit for bit the old noise; pink at 0.5; brown at 1): first-order
  shelves two octaves apart from 20 Hz up to the sample rate (six at
  48 kHz), each zero at its pole times 4^m, behind a 5 Hz DC block,
  levelled to the white noise's loudness (Bram: white, pink and brown
  equally loud) by its K-weighted level (`loudness::KWeighting`, ITU-R
  BS.1770's weighting, chosen over A, which discounts bass far more than
  the ear does at playing level, and 468, made for hiss), integrated when
  m or the rate changes; measured within 0.06 dB/octave of the target and
  0.1 dB of white's K-weighted level (44.1-96 kHz; pink's RMS is then
  2.6 dB above white's, brown's 9), about 1.3 skewed saws' CPU (nothing
  at m = 0). It needs a `NoiseState` per stream, so an oscillator's block
  settings are a `Shape` (skew plus slope), the one code the synth and
  the panel's noise display both play. The crate's top doc comment is
  the one place for each generator's equations, tuning, Freedom law (with
  numbers), level, starts, step sizes and escape guards. In short: the
  flows (Rössler, Lorenz) are tuned by phase-time integration (the
  model advanced each sample by the time its rotation plane needs to turn
  2π·f0/fs, the leftover angle fed back; no section PLL), Freedom blending
  their speed toward the calibrated mean (its factor refreshed every 4
  samples) and their output toward raw X/Y; the maps (Hénon, logistic)
  are 16-point per-cycle breakpoint waves, fresh iterates
  replacing points faster as Freedom rises; Duffing is not a flow but
  driven at the note, Freedom raising the drive. A non-finite Freedom is
  ignored; an escape guard reseeds from a stored start and crossfades
  over 2 ms. All tuned within a cent at Freedom 0 up to 1760 Hz (tests);
  `examples/cpu.rs` and `examples/wildness.rs` measure cost and
  wildness. The app links it too (built optimized in dev): the Triadic
  Synth panel's scopes animate the same generators.
- `clap_abi` / `vst3_abi` — the raw, hand-transcribed C/COM ABI structs
  both hosts (`clap_host.rs`/`vst3_host.rs`) *and* every bundled Rust
  CLAP plugin build against — one shared, byte-for-byte-correct
  source of truth for the wire format, not copied per plugin.
- `clap_plugin_support` — what every bundled Rust plugin builds on,
  one layer above `clap_abi`: `Instance<Shared, AudioState>` (the
  object behind `plugin_data`, with the one `Sync` argument for the
  shared/audio split), `MainThreadCell` for main-thread-only state,
  `ParamSpec` + `PluginParams` (a whole `clap.params` from one
  description per parameter), the magic/version/f64-per-param state
  format, the stream and C-string helpers, the null-safe host calls
  (`request_callback`/`Instance::request_callback`, `host_extension`,
  `abstract_state_path`/`absolute_state_path` for a state that names
  files),
  and `single_plugin_entry!` (descriptor, factory, `clap_entry`), all
  inside `clap_abi::ffi_guard`. See `StyleGuideAndTips.md` section 11.
- `clap_test_host` — test-only (a dev-dependency of the bundled
  plugins and the app): a minimal in-process CLAP host that drives a
  plugin through its real C ABI, plus the shared concurrency test
  (`process` on one thread while another saves/loads state and reads
  params and latency). It offers `clap.voice-info` and
  `clap.mini-curve-display/3` host side, counting their `changed` calls
  (and any made off the main thread). The Rust plugins run it in-crate; the app's
  `clap_host/concurrency_tests.rs` runs it on every committed `.clap`
  as the host loads it.
- `compressor` / `dynamics_core` — `compressor` is an older, small
  bus-compressor core; `dynamics_core` is the newer shared core behind
  the three real Dynamics plugins (Gate, Compressor, Limiter) — check
  which one a given plugin actually depends on before assuming.
- `crossover` — the Linkwitz-Riley 4th-order two-band split
  (`Lr4Crossover`, `StereoLr4` for a pair sharing one frequency; 0.006 dB
  flat when the bands are summed, retunable mid-stream with its state
  kept). Only the Transient Shaper uses it so far; anything that wants to
  process two bands separately and sum them without a seam should.
- `curve` — the free-draw point+tension curve model automation and the
  Wummsgeber envelope shape are both built from.
- `delay_line` — the circular-buffer/fractional-delay primitive behind
  the Delay plugin's own taps *and* the Reverb's FDN tank.
- `dither` — TPDF dither, used by the Limiter's optional Dither toggle.
- `envelope` — the one AHDSR amplitude envelope (`Envelope`,
  `AdsrParams`, the tension curve `envelope_curve`) every bundled
  instrument plays: the Triadic Synth directly, the Sampler and Drum Kit
  through `resampling`'s voices (which re-export it); the Sampler's
  drawn curve (`ui/widgets/waveform.rs`'s `envelope_curve_points`) mirrors it. A
  note-off before Sustain releases to the lower of the release curve
  and the curve the held note would have followed, so a tap never rings
  longer or louder than holding the key. A new instrument uses this.
- `fft` — hand-rolled radix-2 FFT (the Parametric EQ's spectrum analyzer,
  the Recorder's spectrogram view).
- `idf` / `sfz` — importers for two third-party drum-kit/instrument
  formats (MusE `.idf`, SFZ) the Drum Kit importer reads.
- `mix_law` — the one shared dry/wet mixing curve.
- `physmod_core` — the Luthier's physical-modelling string DSP and its
  parameter table (`physmod_core::params`), its canvas geometry
  (`physmod_core::canvas`: the cabinet outlines in Size units, bridge
  points, hole layouts, polar mic placement with the inside / close /
  far distance travel, signed distance to the outline) and its mics
  (`mics.rs`: one or two, each mode heard by its nearness to the mic).
  The app links it too, so the Luthier panel's canvas draws the same
  geometry and ids the plugin computes with. Also here: the Harp body
  template (Shape 4, `bridge.rs`/`body`), the mechanics layer's own mic
  send, the damper's pad relief, strings 2-3 stored as offsets from the
  main row, phantom partials and the tension-modulation glide (the
  string engine); the residual FIR is a partitioned FFT convolution
  (`residual.rs`, on `crates/fft`).
- `resampling` — pitch-ratio/playback-rate core behind the Sampler's
  own voice architecture.
- `rt_handoff` — wait-free handoff to the audio thread with no
  allocation or deallocation there: `Mailbox<T>` (owned values in, the
  replaced ones handed back to be freed elsewhere), `SpscRing` (the
  `f32` sample ring the input capture and preview streams use) and
  `BoundedMpsc<T: Copy, N>` (pushes from any thread, a full queue drops
  and counts; `plugin_log.rs`'s queue is built on it).
- `sample_asset` — `SampleAsset` plus its non-destructive edit list
  (trim/gain/fade/loop-points) — what the Sampler/Recorder/wave editor
  UI all actually edit.
- `transient_core` — the Transient Shaper's DSP (`TransientShaper`,
  `ShaperParams`, the pieces in `blocks`). The input is split by
  `crossover`; each band's mono level is a one-pole RMS read every `HOP`
  (8) samples in dB, and two follower pairs on that log level give an
  attack (fast over slow) and a sustain (a held peak over a tracking
  level), both dB differences, so the result does not depend on how loud
  the input is. A 1 dB deadband absorbs bass ripple and a floor fades
  the shaping out below about -85 dB; Detail bends the attack rise (small
  hits count for more, bounded slope at zero); two Curve knobs bend the
  attack and sustain gains inside their caps (`bend`). The gain goes to
  the bands as a per-hop linear ramp, applied to bands delayed by a fixed
  1.5 ms lookahead (`clap.latency`), so a boost lands on the peak and a cut
  catches the leading edge; Link subtracts a 300 ms average of the applied
  gain so loudness stays near unity. `set_params` recomputes per field
  (`per_field_param_changes_match_full_recomputation`). `drum_punch` is
  the one-knob mapping over the same engine (`DrumPunch`, 0.5 neutral,
  fixed drum settings): the Drum Kit's bus "Transients" knob, after
  Glue and before Warmth, with its 72-sample latency reported.
- `warmth` — the one-knob, level-matched Warmth stage (the Drum Kit's
  bus; meant for any synth that wants one): biased-tanh saturation
  normalized to unity small-signal gain, a blended treble shelf, ADAA
  on the nonlinear residual only, and a slow, stereo-linked,
  loudness-weighted level follower (no pumping: dry and wet energies
  decay together between hits), so the knob stays within 1 dB of the
  dry loudness on pink noise and drums. Amount 0 is a bit-identical
  bypass. To reuse it: own a `warmth::Warmth` in the plugin's audio
  state, `set_sample_rate` at activate, `reset` in `reset`, and call
  `process_stereo`/`process_mono(.., amount 0..1)` once per block (it
  smooths the amount itself); draw the param with `ui/widgets/`'s
  `warmth_knob` (label, 0-100 % of the control's range, hover help).
- `xorshift` — the one public seeded RNG (`XorShift64Star`, a zero seed
  replaced), for anything a test must pin or a randomize button needs;
  `physmod_core` and `dither` still carry private ones.
- `wav_writer` — float WAV output: `write_wav_f32` (one shot) and
  `WavFile`, the crash-safe streaming writer (header re-flushed
  periodically) the take writer and the Recorder plugin record through.
- `waveshaping` — the Saturation plugin's own ADAA/oversampled curve
  library (hard clip, soft clip, tanh, tube, diode, bitcrusher,
  custom-curve).
- `wummsgeber_core` — the Wummsgeber ducker/shaper's own DSP, shared
  the same "core crate + thin CLAP wrapper" shape as `dynamics_core`.

**`plugins/`** — one Cargo project per bundled CLAP plugin, all Rust
(the host and plugins build against `crates/clap_abi`; the header-only
CLAP SDK vendored unmodified in `third_party/clap` is the reference
that crate was transcribed from, and nothing compiles against it),
each building a `.clap` binary that's *committed to the repo*, not built as part of the main `cargo build` — see any one
plugin's own `Cargo.toml` doc comment for that convention (rebuild
into `X.clap.tmp` and `mv` it over `X.clap`, never `cp` onto it: a
running app has the old one mmap'd and dies with SIGBUS):
`slimphonic_compressor`, `_delay`, `_drumkit`, `_gate`, `_limiter`,
`_luthier`, `_parametric_eq`, `_recorder`, `_reverb`, `_sampler`,
`_saturation`, `_transient_shaper`, `_triadic_synth`, `_wummsgeber` (all effects except
Drum Kit, Luthier, Sampler and Triadic Synth), and
`_portable_gain` (an experimental effect that carries its own native
`clap.gui` rather than using a Slimphonic-side panel — see "beyond the
five regions" below for why it has no `_ui.rs` file unlike the
others). `slimphonic_test_probe` is a test fixture, not a product: it
records what a host sends it and the lifecycle calls it gets, asks for a restart on a param edge, sits outside every scan root and out of
the install script. Every one builds on `crates/clap_plugin_support` for its
CLAP plumbing, so its own `lib.rs` holds only its DSP, its parameter
table and whatever extensions are its own.

**`src/midi_generator.rs`** and **`midi_generator/schrittmacher.rs`** —
the generator primitive (`Generator`, `GeneratorKind`, `Phase`,
`GeneratorEdit`/`GestureEdge`; `render` is a pure function of the
parameters and the bar length) and its first kind: 8 rows of 16 steps,
time in ticks at 24 per beat, the cycle the lcm of the rows' lengths
capped at 16 bars, Pulse and Gate modes, per-row offset, the solo/mute
law and the row operations (nudge, invert, randomize). The editor is
`ui/generator_ui.rs` (dispatch by kind, `GeneratorPanelCtx`, the
window's measured size, the history-driven undo) over
`ui/schrittmacher_ui.rs` (the panel: three bars and eight rows; the
preset shim files presets under the pseudo plugin id `com.slimphonic.
generator.schrittmacher`, `.schrittmacher` files in `assets/presets/
schrittmacher/`) and `ui/widgets/step_row.rs`, the reusable step-sequencer row (velocity per
cell, any length) with `ui/widgets/note_selector.rs`'s two-box note picker
(`widgets::note_selector`, over a note range).
`project.rs`'s `GeneratorData` is the hand-mapped schema (rates, modes
and phase as strings, steps as 16-character strings), validated into
`LoadWarnings`.

**`src/ui/` beyond the five regions**: one file per bundled plugin's
own GUI panel — `compressor_ui.rs`, `delay_ui.rs`, `drumkit_ui.rs`,
`gate_ui.rs`, `limiter_ui.rs`, `luthier_ui.rs` (with `luthier_ui/`: the
top-view `canvas.rs`, its gestures in `top_view.rs`, the string
`ruler.rs`), `parametric_eq_ui.rs`,
`recorder_ui.rs`, `reverb_ui.rs`, `sampler_ui.rs`, `saturation_ui.rs`,
`transient_shaper_ui.rs` (a scrolling scope over four panes: Shape, Release,
Bands, Out; the scope is `widgets::dynamics::dynamics_scroll_scope`, which
draws the audio tap's pre/post peaks over two seconds and the plugin's own
applied gain from the gain-trace ring on `PluginReadouts`, 256 blocks of one
packed atomic each), `triadic_synth_ui.rs` (with `triadic_synth_ui/scope.rs`: what
an oscillator's display shows, a basic waveform's or Noise's still
`StaticTrace` and the live `ChaosScope`), `wummsgeber_ui.rs` — each dispatched by plugin
id through `effects::BundledEffectKind` (`EffectSlot::bundled_kind`)
and `effects_ui::BundledInstrumentKind` (a hosted third-party plugin,
or `slimphonic_portable_gain`, falls back to a generic slider panel
instead of getting one of these). Plus `list_click.rs` (per-item
double-click for list rows and lanes, and the long-press rename),
`automation_ui.rs` (the automation-lane editor, not a plugin panel)
and `timeline.rs` (the shared waveform/timeline-view widget the
Sampler/Recorder waveform editors and the track lanes are all built
from), and `window_placement.rs` (where every editor window opens:
halfway between the opening click and the Tracks pane's lane area, on
screen, or where the user last moved it this session; one
`WindowPlacements` on `SlimphonicApp`, keyed per track instrument,
effect slot, piano roll and automation clip; the open plugin editor stays
above the main window while the app has the focus, `editor_window_level`,
and stacks normally while another application does or a `confirm_modal`
dialog shows), `widgets/` (the shared
widgets, by kind: `knob`, `panes`, `popups`, `buttons`, `waveform`,
`dynamics`, `pill_scrollbar` (`control_pill_scrollbar`: a param-bound
scrollbar, a pill in a black gutter, horizontal or vertical, stepped or
continuous, editing through `commit_control_edit` like a knob, so it
latches automation and is one param-undo step per gesture; not
`timeline::draw_span_scrollbar`, which pans a view), `xy_scope` (the
flat, rounded black scope screen, `PhosphorRing`'s fixed ring of points
drawn as an XY trace fading with age, and a plain one-cycle trace), and
`inline_rename`, the one in-place rename field every renamable thing
uses), `icons.rs` (every glyph the UI draws as a named
`&str` constant; two tests: each renders under `fonts::font_definitions()`,
and no other file in `src/ui` spells one as a literal; plus
`paint_metronome`, the top bar's painted click toggle, pendulum in the
accent when on), `plugin_facts.rs` (the wrapper's facts line), `src/fonts.rs`
(font definitions, `context()`, the breathing-room values), and `panel_probe.rs` (what a plugin panel
measures itself with: its `probe_controls`, a probe `EffectSlot`,
`measure_once`; each effect panel's `probe_controls` is tested against
the real bundled plugin).

**The engine's own files** (`audio.rs` is the mixer; the rest sit in
`audio/`): `track_handle.rs` (`TrackHandle`, the per-track state both
threads share), `track_graph.rs` (the track list and every connection,
published to the audio thread as one value), `schedule.rs` (placed notes
as the audio thread sees them, and the per-block note scheduling),
`dropouts.rs` (the dropout counters), `metronome.rs` (the master bus's
click and where it falls: once per beat unit of the denominator, eighths
in 6/8 and 7/8, the bar's first accented; every click of a block, before
and after a loop wrap, each side in its own song time, so a range starting
between beats clicks at its next beat, not at the wrap; the count-in is
one true bar) and `preview.rs` (the Browser's sample-audition voice and its
streamed preview). **The Tracks pane's** `ui/tracks.rs` is split into
`ui/tracks/row.rs` (one row: background, header, lane, whole-row drop
checks, over a `RowCtx`), `actions.rs` (the deferred actions the row
loop records and applies after it) and `reorder.rs` (the reorder drag's
drop slot and the drop itself). **Shared widgets** beyond the knob:
`widgets/tabs.rs` (the notebook `tab_strip`), `control_widgets.rs`
(widgets bound to one plugin param: choice pills, on/off pills and
buttons, a combo, a checkbox) and `param_curve.rs` (a free-drawn curve
stored as plugin params, the Saturation's Custom curve and the
Wummsgeber's shape). `span_edit.rs` is the time-span editing clips and
piano-roll notes share (snap a beat to the grid, the shortest span,
moving one edge with the other fixed). Its `SnapGrid` (division, meter,
offset) is the one snap rule: the nearest of the grid lines and the bar
lines (beat-unit lines only where they are grid lines), so in 7/8 on a
division of 1 or 3 the 3.5 bar line catches, while every meter whose bars
are grid lines (all /4, 6/8, 12/8) snaps bit for bit as a plain grid; an
edge may stop on such a bar line closer than one division
(`min_length_from`/`min_length_to`). Frames: song beats on the Tracks
pane (`SlimphonicApp::snap_grid`), clip content beats in the piano roll
(notes, quantize, loop markers), a placed automation clip's points in its
lane's frame seen from its content 0 (`ui::tracks::automation_point_snap`),
4/4 in the automation clip editor. `computer_keyboard.rs` the
scale-locked computer-keyboard-as-MIDI mapping (pure lookup, driven
from `main.rs::update()`).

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
picks; 10 entries free closed source), synced from the catalogue repo (see "Established conventions").
`ui/web_tab.rs` draws the rows and applies their actions through
`WebCatalog`; `ui/web_inspector.rs` is the inspector. `SLIMPHONIC_PROBE`
is the second child mode beside `SLIMPHONIC_SMOKE`.

**The rest of `src/`** not named above: `effects.rs` (the `Effect`
trait/`EffectChain` every LADSPA/CLAP/VST3 effect slot is hosted
through) and `instrument.rs` (the matching `Instrument` trait) are the
two core plugin-hosting abstractions everything else in this list
implements — start there for "how does a hosted effect/instrument
actually plug in" questions. An `EffectControl`'s range and default
live in a shared `ControlRange` (read through `min()`/`max()`/
`default()`), so they can change after load and every clone sees it:
`LadspaEffect::reactivate` rescales `HINT_SAMPLE_RATE` ports this way.
It also carries the knob's taper (`taper.rs`: linear, log, ADSR time),
declared by the panel that draws the knob and seeded at plugin load, so
automation moves the *knob* (0-100 % of its travel, several tracks
summing in travel), never the raw value.
Smaller, single-purpose modules:
`plugin_source.rs` (`PluginSource`, `SavedPluginState`, `Instantiated`:
which plugin a slot holds, its saved state, and loading it with that
state, the one place the app's load/save/undo paths reach a format; see
"Plugin hosting"),
`plugin_files.rs` (`ProjectFiles`: the files a plugin's state names, copied
into the project on save and mapped back on open; see "Project file
format"),
`plugin_format.rs` (`PluginFormat`, the `FORMATS` registry, `ScannedPlugin`/`AnyPluginInfo`,
`scan_all_plugins`; see "Plugin hosting"),
`plugin_key.rs` (`PluginKey { format, id }`: `clap:<id>`, `vst3:<hex>` or
`ladspa:<UniqueID>`, the one parser/printer (each id rule a `FormatSpec`'s) and
`AnyPluginInfo::key()`, what the visibility settings and the catalogue's hidden list name a
plugin by; also the one VST3 class-id hex function),
`plugin_prefs.rs` (`PluginPrefs`, the one per-plugin preference store `WebCatalog::prefs`
holds: visibility, `hidden_by`/`partition_hidden`/`set_hidden`, and `category_of`/
`set_category`, all saved through one `settings::save_plugin_prefs` (`hidden_plugins`,
`unhidden_plugins`, `plugin_categories`); every map
is looked up by the plugin's own key, then its `FormatAliases` alias, so a setting on a VST3
row holds once its CLAP is listed), `plugin_category.rs` (`PluginCategory`, the
Instruments tab's ten groups; `from_metadata` over CLAP features and VST3
sub-categories; `resolve`: override, curated row, metadata, Other; pure, resolved per frame),
`plugin_lifecycle.rs` (`PluginLifecycle`, the inactive/active/processing flags and the audio half's one gate `may_call_plugin`; CLAP and VST3 both ask it before `process`, a flush or `reset`, so a plugin a refused reactivation left inactive is passed dry or silent),
`plugin_restart.rs` (`RestartHandshake<H>`, the suspend handshake both formats' restarts run on: `audio_gate` first on every audio-half path, `run` the main-thread driver with the stand-in take-over; `RestartLimiter` with `admit_or_report`; each format brings only its cycle, see "Audio engine"),
`time_signature.rs` (the meter: engine beats are quarter notes everywhere,
and `quarters_per_bar(num, den)` = `num * 4 / den` is the one rule for a
bar's length, 6/8 = 3, 7/8 = 3.5, 2/2 = 4; `beat_unit_quarters` the beat
unit, `TimeSignature` both halves as one value (`SlimphonicApp::time_sig`/
`bar_beats`), `grid_lines` every timeline's bar, beat-unit and snap lines;
the grid, snapping (`span_edit::SnapGrid`, bars always in it), loop, song
length, bar snapping, clip and generator lengths,
metronome, `.mid` export and both plugin transports all go through it),
`transport_fields.rs` (`TransportInfo::musical_fields`: bar number/start, loop range, flags, playhead samples and frame clock for one block, the one source CLAP's transport event and VST3's process context read; allocation-free),
`param_mirror.rs` (`ParamMirror`, the per-block param delivery both
plugin hosts share; see "Automation" above), `plugin_callback_guard.rs` (`ThreadGate`: the main-thread check for a host callback, one static non-allocating warning per callback; `CallbackGuard`, the owned rule a VST3 host object carries, with `log_once`; `guarded` adding `ffi_guard`, accepting or refusing an off-thread call (`OffMainThread`); `OnceSet`; used by the CLAP and VST3 run-loop callbacks and every VST3 host object), `plugin_library.rs` (every
plugin library is opened through it, bound eagerly; CLAP and VST3 never
unload one; `bundle_binaries` is the one answer to "the binary inside a
`*.clap`/`*.vst3` bundle directory", the bundle root then
`Contents/x86_64-linux/`, for both scans, the install probe and "is it
loaded"; `lock_module_entry`, the one process-wide, reentrant module entry lock every format takes around entering a library, creating an instance and tearing one down (CLAP `destroy`, VST3 `terminate`, LADSPA `cleanup`; never around an editor view; the JUCE message-thread lesson, `live_surge_xt_{vst3,clap}_load_racing_the_last_drop_never_hangs`, and `lifecycle_tests::creates_and_destroys_on_several_threads_never_overlap`); `PerLibrary<T>`, what a format makes once per library under that lock: CLAP `init` + factory (`clap_host::open_library`), VST3 `ModuleEntry` + factory + host context (`module::open_module`), an LV2 library's descriptors next; `note_kept_open`/`is_kept_open`, "is it loaded" for CLAP and VST3 alike), `plugin_run_loop.rs` (`RunLoop`, the timers and fds a hosted
plugin hooks into, both formats; see "Plugin hosting" above), `fd_waker.rs`
(the process-wide thread that wakes the GUI for a ready fd),
`atomic_value.rs` (`AtomicF32`, the GUI-writes/audio-reads convention
in "Audio engine" above), `audio_backend/` (the `AudioBackend`/
`AudioStream`/`Process` seam, `DuplexBlock`, `FrameClock`; `cpal_pulse.rs`
with its libpulse input capture in `cpal_pulse/pulse_input.rs`, and the
test-only `fake.rs`; a backend delivers inputs either in the block or
through per-device captures, `InputDelivery`; `FrameTiming` places a
stream's frames on the wall clock), `audio_input.rs` (a Sample
track's external input: the `AudioInputBackend`/`InputCapture` traits;
`DeviceRegistry`/`CaptureDevice`, one capture thread per device whose
blocks feed a `DeviceTap` per bound track, so tracks on one interface
are sample-aligned by construction; and `CaptureCore`, a tap's rings,
loss counters and take window, a range of the device's input frames
cut from a short history: take audio that overflows the take ring is
written as silence, so a take never shortens; whole frames only; its
monitor ring is read through `monitor_rate::MonitorReader`, a cubic at
a rate a PI controller on the ring's level steers, so a drifting input
monitors without the starve/discard clicks, and a locked one, inside
the controller's deadband, bit for bit at ratio 1) —
`crates/`-style DSP-adjacent code, but small
enough to stay a plain `src/` module; the model/UI glue is `app_inputs.
rs`/`ui/audio_input_ui.rs`, which also reconnects an input whose rate
no longer matches the engine's), `take_writer.rs` (the writer thread a running
take drains its capture into, through `wav_writer::WavFile` like the
Recorder plugin; a
failed write ends the take at once with its error, and the final
`fsync` runs on that thread, never the GUI's; a take's length once its
stop is known caps the file, which can otherwise hold frames captured
while the stop was being resolved), `take_timing.rs` (where
a take starts and stops: the callback's transport stamps, and mapping an
output frame to the input frame a device captured while it was heard),
`clock_drift.rs` (each stream's actual rate: a `DriftEstimator` per
stream thread fits frames against the wall clock, robust to jitter,
outliers and xruns, published through `FrameTiming`; the output from
its heard times, a capture from its read times' lower envelope, since
libpulse's reported capture latency is a sawtooth that wanders; a
capture's frame 0 is that line less `CaptureLatency`, the reported
latency net of each read's lateness averaged over a sliding two
minutes, its first 20 s dropped, so devices' takes start together),
`take_drift.rs` (clock-drift correction for takes on the fallback: one
`DeviceTakeMap` per device with takes running moves the stop by the
drift measured between start and stop, and the writer then resamples
the file onto the output's clock, a Kaiser-windowed sinc, about -100 dB
to 20 kHz; a device not clearly drifting, at least 8 frames and a
significant rate the same way, is cut exactly as before),
`loop_range.rs` (the song's loop range, a `PlacedClip` with no content,
`has_content_bounds` false, plus `RangeCreate` and the start position's
pure rules, `TransportStart`), `clip_placement.rs` (the shared `Placement`/
`PlacedClip` every placed clip embeds, plus the pure trim/extend math),
`edit_history.rs` (the per-editor undo/redo history the piano roll,
automation editor and plugin editor windows share; `param_undo.rs` is
the plugin windows' parameter layer on it), `lock.rs` (`LockIgnorePoison`, and
`AudioMutex`, the audio half's lock; see "Audio engine" above),
`published.rs` (`Published<T>`, the GUI-to-audio handoff described
under "Audio engine" above; the track list and every route between
tracks go out as one `audio::TrackGraph`, so a routing edit reaches the
audio thread whole: routes are staged on each `TrackHandle` and
published by `AudioEngine::commit_routes` or a track-list edit),
`track_hierarchy.rs` (the track hierarchy from `Track::parent_id`
alone: depth/children/subtree, `check_invariants`, `repair`, the
subtree-aware block drag, and in `track_hierarchy/edits.rs` the drop
slot under the pointer and the drop/group/ungroup edits worked out
before anything changes; `TrackKind::accepts_child` is the kind
rule), `track_selection.rs` (the multi-selection by id),
`routing_graph.rs` (the routing loop check, the reroute a deleted
Bus leaves behind, and the routes a Group membership change leads to),
`load_safety.rs` (`LoadWarnings`/`load_guarded`, the two primitives
every foreign-content load path now uses — see "Established
conventions" below), `live_events.rs` (the MIDI/GUI-to-audio event
ring), `plugin_readouts.rs` (lock-free per-plugin meter readouts),
`metering.rs` (peak/LUFS/dB(A) measurement + VU-meter ballistics),
`midi.rs` (device I/O via `midir`, separate from
`midi_file.rs`'s on-disk `.mid` round-trip; its port lists leave out
this process's own ports), `midi_sync.rs` + `midi_sync/` (MIDI clock
follow and send: the least-squares tempo estimator and display
hysteresis, the follow connection, the audio-thread `ClockGenerator`
that puts each 24-ppqn tick on its exact frame into a wait-free ring (at
a loop wrap a Song Position Pointer for the range start and a Continue;
SPP counts sixteenths, so a range start off that grid resumes at the next
sixteenth),
and the sender thread that sends it when that frame is heard; Ableton
Link deliberately not offered, it needs the C++ library), `name_color.rs` (track/
clip color-coding), `settings.rs` (the on-disk app-settings file —
last MIDI port, etc. — separate from `project.rs`'s per-project one),
`audio_role.rs` (`run_as_audio_role`: a plugin's `[audio-thread]` call
made on a helper thread while nothing processes that plugin, such as at
load, at teardown or with no stream), `rt_priority.rs` (real-time
scheduling for every thread that renders
audio — the callback thread, the `clap.thread-pool` workers, the input
capture thread — plus the FTZ/DAZ denormal mode they all set),
`theme.rs` (the OKLCH color palette), `thread_pool.rs` (the host
side of `clap.thread-pool`, see "Audio engine" above for why its
workers are raised to the same real-time priority the callback thread
itself uses), and `waveform_overview.rs` (the off-thread, fixed-density
per-channel waveform overview behind a placed sample clip's own drawing
in `ui/tracks.rs` — ordinary thread priority, never touches app state
directly; see the Design notes' `20260919.WaveformLodAndInlineAutomation`
entry below).

## Design notes (`plans/`, local only)

The plans are gitignored, so this is the record of what they decided.
Letters are chronological. **Done** (`plans/done/`):

- **A. Additive/Triadic Synth overhaul** — the bundled synth became a
  real 3-oscillator instrument: per-osc unison, FM/AM/RM cross-mod, a
  filter, one LFO. The filter's own envelope was later dropped for a
  per-voice cutoff fade-in/fade-out (a time and a bipolar amount each,
  swept geometrically in Hz). Written in C at first; ported to Rust on
  `crates/clap_plugin_support` on 2026-09-26, bit-identical output
  (`clap_host/bench.rs`'s `ab_triadic_synth`, which compares any old
  build against the current one). Since then its events land on their
  own frame (the block renders up to each one) and `reset` restores the
  start-up state, like every other bundled instrument. Unison reworked
  2026-10-11 after an A/B with Vital: up to 7 voices, random start
  phases per note (seeded, reset by `reset`), a detune that bunches
  toward the centre (`dsp::unison_voice`, Vital's curve, close to the
  JP-8000's), detuned voices at +/- Width on alternating sides, defaults
  40 cents and Width 100 (Vital's); a modulated stack gives every voice
  its own detuned modulator(s), so FM/AM stay harmonic, and a stacked
  source modulates as its one-voice self. One voice is bit-identical to
  before; `unison_diag.rs` holds the by-hand measurements. Since
  2026-10-16 (Bram, a listening build; no backward compatibility, the
  factory presets to be regenerated): unison is Osc 3's alone (Osc 1 and
  2's unison params are gone, ids renumbered), every oscillator has a
  Freedom param, and the Waveform values index `chaos_osc::waveform`'s
  one list (T5, Bram's picks and order): Sine, Triangle, Block, Saw (the
  default), Saw-Block on all three, then on Osc 1 and 2 Rössler, Duffing,
  Lorenz, Hénon, Logistic and Noise last (Chua and the Standard map were
  dropped). A chaos generator is one per voice, X left and Y right, Pan a
  balance, feeding cross-mod with its mid; Freedom is its tuned-to-free
  blend, and a basic waveform's skew (0 bit-identical). FM into a chaos
  target is pitch-neutral (Bram): the exponential bend, which averages
  sharp (+33 cents at Amount 0.2, +200 at 0.5 under a sine), is divided
  by I0(c·ln 2), its exact mean under a full-scale sine, then by what two
  20 ms one-poles measure is left (any other modulator, DC included), so
  the average pitch stays within ±5 cents of the note at any Amount
  (`fm_into_a_chaos_target_keeps_the_note_s_pitch`, measured within 1.5).
  The plugin's source is `params.rs` (ids, `PARAM_SPECS`, what a Waveform
  value plays, what a Filter Type value selects), `comb.rs` (the combs),
  `voice.rs` (note-on/off, stealing, the chaos lifecycle),
  `render.rs` (`BlockSettings` once per block, then per voice
  `Voice::render` over `oscillators`, which hands each to
  `chaos_osc_sample` or `basic_osc_sample`) and `lib.rs` (the audio
  state, the CLAP glue). The factory presets were remade for this synth on
  2026-10-16 (see "20260922. Preset management"). The panel (C3): per
  oscillator a display block as tall as the Unison column, the same
  geometry in all three panes (`osc_block_side`, measured): a flat black
  scope screen, the Waveform as a stepped pill scrollbar under it (11
  entries on Osc 1 and 2, five on Osc 3; hover names the entry under the
  pointer; a double-click resets it to Saw) and Freedom/skew as a
  continuous one on its right (0 at the bottom, a double-click resets to
  0); the waveform buttons, the combo and the Freedom knob are gone.
  A chaos generator is drawn live (`triadic_synth_ui/scope.rs`'s
  `ChaosScope`): the panel runs its own `chaos_osc` generator at A3 and
  48 kHz, slowed to 3 cycles a second, every third sample into a
  288-point phosphor ring (about four cycles) drawn as segments that fade
  with age; it advances only while drawn in the focused editor window (by
  wall time, at most 0.1 s a step) and asks for frames at about 30 fps
  only then (Bram: an editor is an immediate viewport, so its repaints
  are the whole app's); unfocused it holds its last frame. The panes'
  shared sizes are measured once per panel (`panel_layout`). A basic waveform
  is one still cycle with its skew, Noise a still stretch with its slope
  (the bar reads "Slope" for Noise: white, pink at 50 %, brown at 100 %,
  in the synth as on the screen).
  Measured (release, power-saver): the open, focused panel 0.38-0.40 ms a
  frame with two chaos displays, 0.33 with none (`bench_triadic_panel_frame`).
  The combs (2026-10-17, `plans/20261017.TriadicComb.md`, Bram: a comb
  that cleans up chaos): Filter Type 4-7 are C1 (positive feedback over a
  period: every harmonic), C1 twice, C2 (negative feedback over half a
  period: the odd harmonics) and C2 twice, one stepped param since only
  one filter runs at a time; the panel's C1 and C2 buttons sit after
  Off/LP/HP/BP and each cycles off, once (lit as selected), twice (bright,
  almost white, a dark label; `widgets::control_cycle_pill`, `PillLit`).
  `comb.rs`: per voice and channel a 10 Hz DC block, the input times
  (1 − g), the read through a 4-point Lagrange interpolator and the
  linear-phase damping FIR [a, 1 − 2a, a] (one sample, subtracted), a soft
  clip (transparent to 4, never past 8), lines preallocated at `activate`
  (`CombLines`, 2 MiB at 48 kHz); the delay follows the note times the
  first oscillator heard (its Coarse and Fine) with bend and vibrato,
  never what a chaos generator or FM does, slewed 3 ms; a loop under 3
  samples is a whole (C1) or odd (C2) multiple. Resonance is the decay:
  60 dB in N = 2·350^(R/100) periods, capped at 4 s, g ≤ 0.995, the
  damping's loss at the fundamental made up so T60 is exact (measured
  within 0.4 %, -6 % where the ceiling bites). Filter Mix (new, 0-100 %,
  100) is dry to filtered for every type; LP/HP/BP at 100 are bit for bit
  what they were. On a comb the filter's Fade In/Out move that blend
  instead of the cutoff (`dsp::MixFade`): an offset of semitones/48 on the
  Mix, left drier, so Fade In -48 starts the note dry (a crisp attack)
  while the comb builds up, Fade Out -48 lets the unfiltered sound back in
  on release, +48 under a Mix below 100 lets the comb ring the release
  out; linear in time. After the comb, the LP as in LP mode (Cutoff,
  Keytrack, LFO), Q fixed at 0.707 since Resonance is the comb's. A switch
  to or from a comb fades the old filter out and the new one in (5 ms
  each on an S-curve, the new one settling 2 ms unheard first), once to
  twice crossfades over 10 ms with the second comb joining warm (its line
  a copy of the first's), a cold comb's input fades in over 5 ms, and
  Filter Mix slews through two 5 ms one-poles: no click
  (`comb_changes_do_not_click`, a curvature detector that does see a
  0.01 step). Measured: in tune within 2 cents for harmonics 1-8 from C1
  to C7 below a third of the rate at 44.1/48/96 kHz (worst 1.98), 3 above
  (C7's 8th at 44.1 kHz, the interpolator's phase near Nyquist); C2's even
  harmonics at least 20 dB down below a quarter of the rate from R 50
  (15 dB at C7's 6th, 12.5 kHz); on every chaos generator at Freedom 1 the
  harmonics rise over the rest by 18-36 dB at R 75 once, 37-64 twice; a
  saw passes C1 within 0.5 dB. Cost (power-saver, 16 voices, 256 frames):
  a saw through C1 or C2 about 395 µs against 296 through LP, 448 twice
  (`bench_triadic_synth_voices`); every non-comb `ab_triadic_synth`
  scenario 0 differing samples against the build before.
  Per-frame work is done per frame, not per voice-frame: the vibrato and
  filter-LFO ratios fill buffers beside the LFO's, both SVF channels
  share one coefficient set, and a landed cutoff fade is evaluated once a
  block; bit-identical to before. `bench_triadic_synth_voices` prices 16
  voices from C3 and C6 (and note-on bursts) against a baseline: the
  heaviest basic patch (Osc 3 unison 7 fed by stacked FM, all skewed)
  is about 36 % of a 256-frame block in power-saver. Voices (review
  T4, Bram: a Voices param, no per-voice cost budget): a "Voices" param
  (1-16, default 16, the panel's "max voices" knob under the LFO) caps
  how many sound; a note past it steals the quietest released voice,
  else the oldest held one, and the stolen voice fades out over 3 ms
  (`STEAL_FADE_SECS`) in its own slot (32 slots for 16 voices) while
  the new note starts on its frame, so a steal never clicks; lowering
  Voices fades the excess out the same way. A key struck again while
  its note is held fades that note (one held voice per key; note-off is
  by key), a released one rings on. `clap.voice-info` reports Voices of
  16 and calls `changed` from `on_main_thread` when it moves.
- **B. Tweaks 2026-09-09** — Solo buttons, grid options, piano-roll
  copy/paste, generic envelope widgets, the Tracks-pane scrollbar.
- **F. Parametric EQ** — 7 bands on `crates/biquad`, coefficient
  smoothing, sample-accurate param events, 2x oversampling near
  Nyquist, and a spectrum analyzer. Its Linear Phase FFT mode, an
  Input Gain and the ±24 dB range were dropped on 2026-09-18 (Standard
  IIR + auto 2x only, ±16 dB): at 512-2048 taps the FIR resolved low
  bands worse than the biquads, for latency and pre-ringing. Since
  2026-09-27 each filter type has its own Q range on a log knob
  (`biquad::eq_q_range`: pass 0.5-6 resonant, shelves 0.4-2, bells 0.1-18),
  slopes are true Butterworth cascades (-3 dB at the handle), the drawn
  curve comes from the exact sections the audio uses
  (`eq_band_response_db`), and the heatmap always shows Post. Since
  2026-10-02 the analyzer draws 1/24-octave band power (tones read their
  true level, pink noise reads flat, tilt 1.5 dB/oct) with its long and
  short FFTs cross-faded over 300-800 Hz: a hard switch at 250 Hz drew a
  seam there (`parametric_eq_ui/analyzer_tests.rs`). Since 2026-10-12
  the plugin offers its total response (bands plus Output Gain) as a
  static `clap.mini-curve-display/3` gain-response curve
  (`plugins/slimphonic_parametric_eq/src/mini_curve.rs`), computed with
  the panel's own `biquad::eq_curve_db` on the host's axes, so its
  effect slot shows the EQ's shape; a band moving in `process`, a
  `params.flush` or a state load asks for `on_main_thread` once, which
  tells the host `changed` while it looks. A bypassed or muted slot is
  not processed, but every block hands its plugin the pending param
  changes (CLAP `params.flush`, VST3 a zero-sample `process`;
  `Effect::deliver_pending_params`), so its state and curve follow.
- **G. Better Sampler** — `crates/resampling` (voices, cubic/sinc
  interpolation, AHDSR with the same tension curve as the Triadic
  Synth's) and
  `crates/sample_asset` (non-destructive edits, loop points, crossfade),
  the Rust Sampler plugin, and the shared waveform editor widgets.
- **I. Recorder + wave editor** — the Recorder effect (transparent
  pass-through, crash-safe WAV writer thread, punch in/out, retroactive
  "Capture"), hitpoint slicing, a spectrogram. Comping and elastic
  time/pitch were explicitly scoped out.
- **K. Reverb** — an 8-line Householder FDN with in-loop damping,
  modulation, early reflections and shimmer; chosen over a 2-line plate
  for echo density.
- **M. VST3 review** — `crates/vst3_abi` + `vst3_host.rs` (single
  process, same-or-split controller, one stereo bus, notes and pitch
  bend; no GUI or state persistence then; both shipped since, see
  "20260920. VST3 GUI" below).
- **N. Drum Kit** — 16 pads, choke groups, a Glue/Transients/Warmth
  bus, SFZ/IDF
  import. One sample per pad, no velocity layers. Since 2026-10-01 the
  Warmth is `crates/warmth` (level-matched; the old `saturation::warm`
  got up to +13 dB louder on pink noise). Since 2026-10-11 every pad has
  its own AHDSR (`crates/envelope`, eight params per pad appended after
  the rest), applied only with that pad's automatable "Envelope" switch
  on (one more param per pad, appended; state version 5, older versions
  load with it off). Off, the default, the pad plays the fixed envelope
  it always had, whatever the knobs say (proved bit for bit against the
  old voice and the old binary); on, Attack/Hold/Decay/Sustain shape a
  one-shot and Release acts with "Note-off stops sample" on (0 cuts at
  once, as off does); choke groups still cut. Param events land on their
  own frame. The panel: pads 10 % larger (61.6 px), the panes as tall as
  the grid; Pad Settings has volume/pan/tune as one row of labelled
  knobs, then the Envelope checkbox and the envelope through the shared
  `draw_adsr_knob_cluster`, inside `add_enabled_ui` so the knobs stay in
  place but greyed and inert while it is off; the top button reads "Browse for sample N";
  pad numbers in the panes' label grey; the window is measured from a
  layout pass (`drumkit_ui::measure_panel_size`). Also since 2026-10-11
  the bus runs Glue, then Transients (`transient_core::DrumPunch`, one
  automatable param appended last, stored 0-100 with 50 neutral and drawn as a centred knob reading -100 % .. +100 %; state version 6,
  version 5 loads it neutral; landing on its own frame), then Warmth
  (Warmth used to run before Glue). Transients always runs, so the kit
  reports its 72-sample lookahead through `clap.latency`; at 50 % it is
  the old output through the LR4 all-pass at 150 Hz, delayed (no level
  change; a kick's first 10 ms read 0.5 dB lower, its peak 0.75 dB, as
  the low band's phase turns). The voice tests check the pads with the
  bus left out (a test-only `voices_only`), and the default-envelope test
  also the whole output, bit for bit, against the old voice through a
  neutral `DrumPunch`. Cost: about 5.5 µs per 256-frame block.
- **O. Dynamics** — `crates/dynamics_core` shared by Gate (with a
  hysteresis/hold state machine), Compressor (auto release) and Limiter
  (true peak, lookahead, dither); shared transfer-curve graph and
  gain-reduction meter widgets; `com.slimphonic.dynamics.meter`.
- **R. Saturation** — `crates/waveshaping` (five ADAA-antialiased
  curves, bitcrusher, 2x/4x oversampling). Custom is the last Character:
  a free-drawn curve (2-16 points with a tension per segment, stored as
  params like the Wummsgeber shape, `waveshaping::sanitize_custom_curve`)
  edited with `automation_ui::edit_curve_points`, baked into the ADAA
  lookup tables when it changes.
- **S. main.rs refactor** — the `SlimphonicApp` impl split by domain into
  the `app_*.rs` files listed above; a pure file move.
- **V. Mid-stream changes** — a plugin's latency change now re-runs
  compensation, and note scheduling remembers the tempo it was
  scheduled at.
- **D. Automation** — the design behind `parameters.rs`/`automation.rs`:
  one `ParameterId` for every automatable value, summed-then-clipped
  targets, the user's input wins over automation (now for the rest of
  the pass, not just the drag), and two never-merged
  binding mechanisms (track-bound vs clip-bound).
- **P. Sidechain** — real sidechain routing for CLAP effects (a tap, not
  a route; a deletion warning). Since 2026-10-02 the source is a
  "Sidechain:" dropdown in the effect editor's bar (no Routing tab),
  listing only the tracks routed into that track at any gain (the Mixer's
  "Sidechain to this track" is a gain-0 route); a source whose cable is
  removed stays selected, marked "(not routed)". A VST3 effect's aux
  input takes it too since 2026-10-13 (`bus_layout.rs`). Deferred:
  Master-chain sidechain (no dropdown on Master).
- **Q. Wummsgeber** — single band, Sync and Audio trigger. The shape is
  a free-drawn level curve (2-16 points), stored as plain params ("Shape
  Points" plus a Time/Level/Tension triple per slot) and edited on the
  cycle view with the automation clip editor's own gesture function
  (`automation_ui::edit_curve_points`, both ends time-pinned and sharing
  one level: `sanitize_shape` and the `linked_end_values` rule, so the
  wrap never clicks); it replaced the Attack/Hold/Release/Curve knobs.
  Ten curated shapes (`wummsgeber_core::PRESETS`, the first the default)
  sit on a thumbnail strip above it, and one Mix knob (0 to -40 dB,
  stored as a positive amount) sets how deep level 0 ducks. In Audio
  mode a played-out cycle holds unity until the next hit, and the cycle
  view draws the sidechain behind the output (`SpectrumTap::
  with_sidechain`). Deferred: multiband.
- **T./U. Threading review** — the checklist and the audit; every
  finding fixed except the process-wide VST3 library dedupe (harmless).
- **Y. Mixer Volume/Pan as plugin parameters** — the addressing change
  shipped (`ParameterOwner::TrackStrip`).
- **Z. Architecture review 2026-09-17** — best-practice research plus a
  code review; everything in its work order shipped in v0.5.0, the
  TriadicSynth rebuild followed on 2026-09-19 once `clap.h` was
  vendored, and CI (`.github/workflows/ci.yml`: the before-commit
  ritual minus the smoke run, for the app, every `crates/*` and every
  `plugins/*` on its own) the same day.
- **20260918. Rename to Slimphonic** — done in three commits (strings
  and docs; crate/directory names; `com.slimphonic.*` ids and the
  settings dir), tagged v0.6.0. Bundled plugin display names are
  "Slim X"; the host trims that prefix for track/slot labels.
- **W./X. Plugin parameter sync** — shipped in v0.7.0 as the budgeted
  main-thread poll plus dirty-flag priority path described under
  "Automation" above (X's Strategy 3 folded into W; Strategy 1 — acting
  on the event payload itself on the audio thread — and 2 rejected).
  VST3 polling followed with the VST3 GUI, its priority path with V7.
- **20260919. Recording track (audio input)** — a track can bind one
  external input (`audio_input.rs`'s `AudioInputBackend`/`InputCapture`
  traits, a libpulse backend — introspection + `Simple` record streams,
  no bindgen): same lane, same placed-clip behavior as a Samples track,
  plus live monitoring mixed into `mix_callback` and, armed, a take
  written by `take_writer.rs` and placed as an ordinary sample clip on
  Stop, at the song position its first frame was heard at (frame-
  stamped since 2026-10-02, see the JACK entry). Default name "Record";
  "Record now" always starts the transport; while a take runs the song
  doesn't loop. Desktop/application audio (a step 6 the plan documents but
  doesn't build) is still open; the live waveform and loss reporting
  shipped since (see the JACK entry under Open).
- **20260919.RecordingTrackSplit** — `TrackKind::Recording` split out
  from `TrackKind::Sample` into its own kind, instead of a Sample track
  that grows recording controls once an input happens to be bound. The
  earlier shape read as one confusing track type to users (a single
  "+ Sample / Recording track" menu item; every Sample track defaulted
  to the name "Record" whether or not it was ever going to record).
  `TrackKind::supports_sample_clips()` is the one predicate every
  sample-clip-related call site (lane hit-testing, drag/drop, the
  hidden Sampler, project-load/undo instrument-kind restore, ...) is
  written against instead of comparing to `TrackKind::Sample` directly
  — that's what makes Recording a structural superset of Samples rather
  than a second place to remember to update. A plain Samples track has
  no input gain knob and no recording UI at all; `app_inputs.rs`'s
  connect/arm/take machinery, and `ui/tracks.rs`'s name-button input
  dialog, are gated on `TrackKind::Recording` specifically.
- **20260919.WaveformLodAndInlineAutomation** — two independent pieces.
  Part A: the Tracks-pane sample-clip waveform became a fixed-density,
  per-channel overview (`waveform_overview.rs`'s `WaveformOverview`, 256
  buckets/sec, coarsened instead of exceeding a 1M-bucket cap) computed
  off the GUI thread by a small worker shaped like `sample_preview.rs`'s
  `PreviewDecoder`, and drawn per pixel column (`ui/tracks.rs`'s
  `columns_for`-based `draw_waveform_columns`/`draw_clip_waveform`:
  min/max-merged when zoomed out, each bucket repeated across its own
  span when zoomed in — no interpolation either way) instead of the old
  fixed 200-point mono overview that combed apart past ~200px. Stereo
  draws as a shared centre line, left rectified up and right rectified
  down; mono stays a symmetric envelope. The three synchronous decodes it
  replaced (drop, project open, a finished take) are gone: a take's
  overview is instead folded live by `take_writer.rs` as it writes,
  block by block, which also gives a growing take a real live waveform
  in place of the old level bar. Part B: a placed automation clip's lane
  box is now editable in place — an interior point's tiny 3px hit zones
  (`LANE_POINT_HIT_RADIUS`/`LANE_LINE_HIT_DISTANCE`, deliberately far
  tighter than the editor's own) win a press ahead of the existing edge/
  body gestures, drag to move (never the first or last point — that stays
  the existing edge-drag's job), double-click near the curve to add one,
  right-click one to delete it; every other double-click still opens the
  full editor, the deliberate escape hatch for anything the tight zones
  make awkward. The three mutations (`insert_point`/`move_point`/
  `delete_point`) and their shared hit tests (`interior_point_near`,
  `curve_distance`, both closure-mapped like `segment_screen_points`)
  live in `ui/automation_ui.rs`, `pub(crate)` so `ui/tracks.rs`'s lane
  code and the editor's own `handle_point_and_curve_interaction` call the
  same functions rather than each having its own copy; the lane's own
  coordinate mapping (`ui/tracks.rs`'s `AutomationLaneMap`) and gesture
  priority (`classify_automation_press`, evaluated before the generic,
  kind-agnostic `classify_press`) stay lane-local. A lane edit is applied
  through the deferred-action pattern every other lane mutation in this
  file already uses (`StyleGuideAndTips.md` section 16) and pushes both
  the app undo stack and the edited clip's own editor history, so an open
  editor on the same clip undoes it in order; because the lane redraws
  every placement from the library each frame, editing a point from one
  placement is visibly live on every other placement of the same clip
  with no extra code. Part C (2026-09-20): a segment's tension is now
  bendable from the lane too, dragging the curve itself (priority 3,
  between the edge and the plain body drag), sharing `automation_ui::
  bend_segment` with the editor so both reach the same fixed bug: the
  bend direction now follows the mouse on screen — dragging up always
  bows the curve up and down always bows it down — whichever way the
  segment itself rises or falls, instead of the old fixed tension sign
  that only read right for a rising segment. The clip's own first and
  last point are also draggable from the lane now (value only — time
  stays the edge drag's job, since a last-point time-drag would
  otherwise resize the library clip itself). Part D (2026-09-20): the
  piano roll's own clip-bound automation lane (Pitch Bend/Mod Wheel/CC,
  the "Vel" pane's other modes) now reuses Parts B/C's rendering and
  point/segment editing verbatim instead of its old, separate opaque-box-
  plus-16-sample-preview drawing and whole-instance-drag-only
  interaction. `ui/tracks.rs`'s `AutomationLaneMap`, `automation_instance_
  rect`/`_at`, `classify_automation_double_click`, and `AutomationPointEdit`
  are now `pub(crate)`, and its former inline box/curve drawing is its own
  `draw_automation_instances` function, called from both `draw_lane` and
  `piano_roll.rs`'s `draw_panel`; every variant of `AutomationPointEdit`
  only ever names a library `clip_id`, never a track, so the exact same
  `SlimphonicApp` apply methods (`app_automation.rs`) handle an edit from
  either lane. `AutomationLaneMap` is driven purely by whatever `egui::
  Rect` it's given (never a fixed row height), confirmed
  by `ui/tracks.rs`'s `automation_lane_tests` round-tripping it at a
  much taller rect, not just assumed — which is what let the piano roll
  give its own lane real room: `AUTOMATION_LANE_HEIGHT` (200px) replaces
  `VELOCITY_LANE_HEIGHT` (64px, still used for Velocity itself) whenever
  `active_automation_target` is set, borrowed from the note grid's own
  share of the window. Only edge-resize (still not built, as before) and
  the whole-instance move stay lane-specific — a single clip-bound lane
  has no cross-track/Ctrl-duplicate concept, so that drag stays its own
  plain move-within-the-lane rather than reusing the Tracks-pane's.
- **20260920. Browser-pane filter/search fixes** — two, both reported
  live. One shared `browser_filter: String` field became `ui::
  BrowserFilters` (one string per `LeftTab` — Samples/Instruments/
  Effects/Clips), so switching tabs mid-search no longer carries an
  unrelated query over. Separately, the Samples tab's search only ever
  covered libraries the user had left manually expanded: each library's
  whole section is drawn inside an `egui::CollapsingHeader::show(..)`,
  whose body closure simply never runs while collapsed — sub-folder
  search already correctly bypassed *their* own expand state (`draw_
  sample_library_body`'s own `search_active` branch never reads/writes
  `expanded: HashSet<PathBuf>`, so it was always genuinely a non-issue
  one level down), but a collapsed library was skipped outright, one
  level up. Fixed the same way: while a query is active, `draw_file_
  browser` skips the `CollapsingHeader` entirely for every library
  (a plain heading instead) rather than forcing it open — never reading
  *or writing* its persisted open/closed memory, so it's exactly as the
  user left it once the query clears, with nothing to secretly save and
  restore.
- **20260920. Piano roll interaction fixes** — three, all reported live.
  A click on empty grid space with an active selection briefly only
  cleared it; since 2026-09-24 one click both clears it and places a
  note (requested live: the two-step version felt slow).
  Resizing the piano roll's own pop-out window no longer restretches the
  timeline (fewer/more beats fitting per pixel on every resize) — `ui::
  preserve_zoom_across_resize` rescales `visible_bars` to hold a
  constant beats-per-pixel zoom instead, called from `draw_panel` right
  before `TimelineView::new`; the Tracks pane's own equivalent field
  (`SlimphonicApp::tracks_visible_bars`) has the identical latent issue
  but wasn't wired up, since only the piano roll (an independently
  resized OS window) was actually reported. The velocity lane's scroll
  wheel (previously not handled at all) now nudges by one step per notch
  the same way a knob does (`ui/widgets/knob.rs`'s own `raw_scroll_delta`-
  while-hovered convention), but which note(s) it reaches depends on
  selection state (`velocity_scroll_targets`, a pure function per this
  file's own `notes_selected_last` precedent for testability): hovering
  a *selected* note's bar moves the whole selection together; hovering
  an unselected one while a selection is active is a no-op; with no
  selection, only the hovered note(s) move.
- **20260920. Drum Kit Browser-pane sample loading, generalized** — a
  "Browse for sample…" button (`ui/file_browser.rs`'s `draw_sample_
  picker`, reused by the existing per-pad "Load Sample…" dialog too,
  both on the same configured library roots/format filter instead of
  each walking the filesystem on their own), plus real drag-and-drop
  from a Browser-pane sample row onto a Drum Kit pad, generalized to
  *any* open instrument editor's own window (CLAP or VST3, bundled or
  third-party). A plugin editor is its own OS viewport, so a drop
  crosses a real window boundary; the app's own `SlimphonicApp::
  dragging` (`DragPayload::Wav`) can't just be read from a target
  viewport's own `ctx.input()` — confirmed live, after three earlier
  wrong theories (WindowLevel spam, a hover-triggered `AlwaysOnTop`
  stealing the initial click, and a real-but-insufficient editor-
  window-repositioned-every-frame bug) failed to explain a drag that
  wouldn't even *start*, that the actual blocker was two independent
  things: (1) `eframe`'s own repaint scheduling — with a second OS
  viewport open and competing for the winit event loop's wake cadence,
  the root window wasn't repainting on every mouse-motion event during
  a held-button gesture, so `egui`'s drag-threshold detection (which
  needs several separate frames of accumulated motion) never saw the
  movement and the gesture always resolved as a plain click; fixed with
  an unconditional `if ctx.input(|i| i.pointer.any_down()) { ctx.
  request_repaint(); }` in `main.rs::update()`. (2) Once dragging did
  start, a target viewport's own pointer state turned out to be
  fundamentally unusable for resolving the drop anyway: X11's implicit
  pointer grab keeps every subsequent motion/release event routed to
  the *originating* window (the Browser pane's) for the whole gesture,
  so a Drum Kit window that never saw the original press stayed frozen
  at whatever `hover_pos()`/`primary_down()` held before the drag began
  — an earlier `!primary_down()`-based "resolved" check read that
  permanent freeze as an instant, spurious drop. Fixed with `effects_
  ui::AppDrag`: the ROOT window computes the drag's global screen
  position and release state itself (`root_global_cursor_pos`/`root_
  drag_released`, the only side that actually receives the events) and
  hands both down, translated into each open editor's own local
  coordinates, every frame — a target window never trusts its own
  pointer state for this. (`main.rs::update()` also had to stop
  clearing `self.dragging` *before* `draw_instrument_windows` ran on
  the release frame — a plain ordering bug that silently ate the very
  last step, the actual drop, even after both bugs above were fixed.)

  Generalized beyond Drum Kit on request: `AppDrag` (`effects_ui.rs`)
  is computed once per open instrument editor, not gated to one plugin
  id, and `WindowLevel::AlwaysOnTop`-while-dragging (keyed per viewport,
  not one shared id) already applied to every editor. Every editor
  *other* than Drum Kit resolves a landed drop (app-internal or a real
  OS file drop alike) through `SlimphonicApp::load_wav_as_sampler` —
  the same function a same-window drop onto the track's own Tracks-pane
  lane already goes through (`clap.state` if the loaded plugin accepts
  it, a fresh Sampler if the track is empty, a friendly message
  otherwise) — so this needed no per-plugin-format code at all; it's
  the same call regardless of CLAP or VST3, bundled or third-party.
  Deliberately still out of scope, and not achievable without it: true
  drop delivery *into* a hosted third-party plugin's own native GUI
  content (e.g. dropping a sample directly onto Vital's own on-screen
  drop zone) — that would need this app acting as a genuine X11 XDND
  drag *source*, which doesn't exist anywhere in this dependency stack
  on Linux (`winit::WindowBuilder::with_drag_and_drop` is a Windows-only
  no-op here, confirmed by grepping `winit`'s own source). A hosted
  plugin's editor still gets the same window-level treatment and ghost
  visual, but a drop on it is only ever resolved by this host via `load_
  wav_as_sampler`, same as any other editor — never handed to the
  plugin's own GUI directly.

  Two more fixes, both reported live once the core mechanism worked:
  the drag ghost used to render in a Drum Kit (or any) editor from the
  moment a Browser-pane drag started, well before the cursor had
  actually reached that window (`AppDrag::local_pos` is known, and
  non-`None`, from the first frame — it only needs both windows' outer
  rects, not real proximity) — now gated on the translated position
  actually falling inside that viewport's own `screen_rect()`. And a
  pad's own "drop here" highlight only ever lit up for the app's own
  precisely-tracked drag, never a real OS file drag: X11's XDND gives
  no position at all, at any point in the gesture (confirmed against
  winit's own X11 event processor: `XdndPosition` fires on every real
  move but carries no coordinates, and `XdndDrop` carries none either;
  `egui::HoveredFile`/`DroppedFile` have no position field to receive
  one if it existed), so per-pad precision was never actually possible
  for an OS drag, only accidentally sometimes-right by reading a stale
  position. `DragState::precise` distinguishes the two: the app's own
  drag targets whichever pad the pointer is geometrically over, as
  before; an OS drag now honestly targets whichever pad is already
  selected (the same one "Browse for sample…" already loads onto)
  rather than pretending at per-pixel accuracy it can't have.

  Two more real bugs, found via live diagnostics after the above still
  landed on the wrong pad (or no pad at all) despite `precise` reading
  `true` throughout the hover:
  - `root_global_cursor_pos` (ROOT's own `hover_pos()`, translated to
    screen space) reliably went `None` on the *exact* release frame,
    even though it tracked correctly across every frame leading up to
    it: the X11 implicit grab that lets ROOT track a drag across the
    window boundary ends the instant the button is released, and the
    window manager can immediately report the cursor as having left
    ROOT's own window right then. Fixed by caching the last known-good
    position every frame it's available and falling back to it exactly
    when released but the fresh value has just gone missing.
  - Even once resolved, a drop consistently landed one pad-row too high
    whenever released in roughly the top half of a pad (never the
    bottom half) — a vertical offset just under one pad's height.
    Root cause: the position translation used `ViewportInfo::
    outer_rect` for both windows, which egui's own doc comment defines
    as "the content rectangle *plus decoration chrome*" (the window
    manager's title bar) — while `hover_pos()` and every widget rect
    (a pad's own included) are measured relative to the *content* area
    alone (`inner_rect`). Fixed by switching both sides of the
    translation to `inner_rect`; the unrelated, pre-existing use of
    `outer_rect` for centering a *newly opened* editor window was left
    alone, since positioning a window via `with_position` legitimately
    wants its own outer/window-manager position.
- **20260924. Untrusted input hardening** — grew out of two adversarial
  reviews (a CPU-hot-path pass, and a follow-up chapter on untrusted
  input this app had never specifically looked at), reframed from a
  security/exploitation lens — doesn't fit a local, single-user,
  non-networked app — to reliability: no process isolation exists, so
  a panic anywhere while loading foreign content used to kill the
  whole process, and several load paths silently returned an empty or
  degenerate result on a real failure with no `status_message` at all.
  `load_safety.rs`'s two primitives (see "Established conventions"
  below) now back every foreign-content entry point: `midi_file.rs`'s
  event parser replaced raw slice indexing with a bounds-checked
  private `Cursor`, so a truncated `.mid` file stops cleanly and
  reports why instead of panicking; `crates/sfz`/`crates/idf`'s
  `parse_file` return `Result` instead of silently yielding an empty
  kit on an unreadable file, and the Drum Kit importer reports
  category-level warnings ("one or more regions had no sample
  assigned", ...) rather than per-entry tracking, by explicit request;
  `crates/sample_asset` gained one canonical `safe_frame_count` (the
  original "channels == 0 panics" claim behind this step was disproven
  while implementing it — every call site already clamped); and
  `open_project` threads one shared `LoadWarnings` through the whole
  load — previously each bad MIDI clip overwrote the previous one's
  `status_message`, and a successful load's own "Project ready."
  overwrote all of it again one layer up — validating every by-id and
  by-position cross-reference (MIDI/sample/automation instances,
  automation targets, route targets, sidechain sources) instead of
  silently constructing a dangling one. `plans/done/20260924.
  UntrustedInputHardening.md` has the full design and findings.
- **2026-PluginLayout (+ 20260921.PluginLayoutReview)** — the
  plugin-panel accent restyle: accent-lined panes with measured titles
  (`widgets::titled_pane`), accent passed explicitly rather than through
  repurposed `Visuals` fields, and the "measure, don't guess" layout
  technique now in `StyleGuideAndTips.md` section 2.
- **20260924. Audio real-time hardening** — real-time priority that
  actually works (rtkit, PipeWire's data loop), every plugin split into
  an audio half and a main-thread half so no GUI action but a
  structural swap can make the audio thread miss a lock, `rt_handoff`
  (`Mailbox`, `SpscRing`), dropout counters, smoke mode, a warm-up block
  after activate, and headless Vital tests; see "Audio engine" above.
  Still open, on the user's side only: the manual Vital session (Phase
  6 B+C), live acceptance on a balanced/performance power profile, and
  the parked idle-xrun experiment.
- **20260925. Feedback Roel** — a tester's list, all shipped 2026-09-27:
  smaller edge grab zones, Ctrl+Shift+S / Alt+S snap toggle, Del/
  Backspace for clips and notes, colour overrides (8x8 swatches; clips
  from the Browser, every track kind from its name button; right-click
  on a placed clip still removes it), Sampler AHDSR on and root C4,
  immediate preset loading, the docked native plugin GUI, Recording
  track disarm/feedback warning/mic label, piano-roll playable keys and
  silent group drags, Space plays the song, automation that moves the
  knob (`taper.rs`), the hidden-scrollbar effect pane, Saturation and
  Parametric EQ reworks, undo that keeps unchanged instruments, and
  MIDI clip loopStart/loopEnd (`midi_clip::content_segments`, shared by
  playback and drawing).
- **L. CLAP extensions review** — built from it: latency/PDC, tail
  (queried, but nothing consumes it and no bundled plugin implements it),
  note-ports (a `RESCAN_ALL` restarts the plugin), audio-ports and
  audio-ports-config host side (2026-10-12: every rescan flag; `NAMES`
  live, the rest through a real `request_restart`, `clap_host/
  restart.rs`; a port list change can add or drop the sidechain input
  and the slot follows), preset-load, undo, context-menu, thread-pool,
  thread-check, posix-fd-support (2026-10-12, with one run loop for both
  formats and the fd waker; Firefly Synth 2's editor needed it), the host
  side of state (`mark_dirty`, 2026-10-12: a change in a plugin's own
  window that no param shows is unsaved work), log
  (errors/warnings to the status bar,
  `plugin_log.rs`, lock-free from the audio thread), track-info (plus
  VST3's `IInfoListener`: name and colour), voice-info (a "voices" line
  heading an Instrument track's name-button right-click menu; the
  Sampler and the Triadic Synth report it) and param-indication (automation state
  and colour, no `set_mapping`); `clap_host/live_host_ext_tests.rs` checks
  them against Surge XT and Vital. Deliberately not built: `render` (no
  offline export yet), multi-I/O `audio-ports-config` (one stereo in/out
  per slot is an architecture assumption), `remote-controls` and
  param-indication `set_mapping` (no hardware controller support),
  surround/ambisonic (stereo by design), and the drafts transport-control
  and triggers (nothing needs them). mini-curve-display/3 shipped on
  2026-10-12 (`plans/20261012.ClapHostRound2.md` R6, R7): the curve
  strip in the effect slot, the Slim Parametric EQ its first plugin.
  Since 2026-10-09 (`plans/20261009.ClapCompleteness.md`): per-port
  audio buffers, a test probe plugin (`plugins/slimphonic_test_probe`),
  the full transport fields and the record flag, the note port index,
  gesture begin/end by edge detection, `IS_LIVE`, parameter metadata
  (flags, module, value text) in the generic panel and the target list,
  `clap_host_params`, descriptor metadata and category grouping in the
  Browser, `set_scale` (X11 sizes stay physical pixels; the wrapper
  divides by the scale once) and the plugin's global context menu on the
  wrapper bar's right-click. Deferred: MPE, note expressions and
  `PARAM_MOD` (a data-model project), aux outputs, a `clap.tail`
  consumer and preset discovery.
- **C. Audio quality** — shipped: float output (no master dither),
  automatic master oversampling, the start-up sample-rate choice, the
  CPU-load light and the elastic Mixer cables. Decided 2026-09-27: no
  generic routing-cable widget yet (the cables stay in `ui/mixer.rs`
  until automation routing needs them), no central routing from-to
  matrix (routes stay on `Track::route_targets` and the sidechain taps),
  external sync is its own feature (MIDI clock from the BPM field's
  right-click menu), and the Clip/Note shared base moved to the
  structure-refactor plan.
- **20260926. Structure refactor** — Parts A and B all merged (B5, the
  `clap_host` split, included; the last leftover, physmod_core's
  allocator test, `a9526a3`), and section C's Clip/Note shared base
  shipped as `clip_placement::Placement`/`PlacedClip` (`39b0106`; see
  "Core data-model patterns").
- **20261002. Adversarial review of everything since 2026-09-26** — a
  209-commit range reviewed per `AdversarialReviewGuide.md` (three
  read-only reviewers; the UI-widget-reuse hunt was the special request);
  all 25 units of its work order shipped by 2026-10-02 (master `9bb8c9f`):
  the CLAP param-adoption race, the MIDI clock tempo estimator's crash
  path, a seek at the wrong tempo, double-click/long-press through the
  shared `list_click` helpers, NaN and size guards on untrusted input, and
  the panel-section consolidation (`ParamCurve`, the shared dynamics
  sections, `InlineRename`, `BrowseDialog`). Left as is by choice:
  `decode_mono_or_stereo` taking its channel count from the last packet.
- **20261010. MIDI generators / Schrittmacher** — Bram's ask: things that
  drag, place, trim, audition, save and undo like a MIDI clip but whose
  notes come from an algorithm, and a first one copied from Bitwig's
  Stepwise, named Schrittmacher. Decision: a generator is a `MidiClip`
  with a brain (`generator: Option<Generator>`, the rendered notes a
  cache), not a fourth clip kind: that would have meant about 60 match
  sites in ten files and a parallel instance list every lane function
  must learn, for something a MIDI instance already does. Bram's calls:
  a per-clip phase toggle (clip start or song bars), no "Convert to
  MIDI clip", a fixed 8 rows, a rate list from 1/32 to Bar with
  triplets, a preset bar (Init, Four-on-the-floor, Waterfall), a drop
  that places without opening the editor, edges that drag like any
  clip's, and the name picked from ten candidates. Natural length: the
  smallest multiple of the cycle that is at least one bar and a whole
  number of beats, so a clip never ends mid-loop. Left out on purpose:
  parameter automation, MIDI channels, groove, other generator kinds and
  probability. Review: a reviewer's 22 findings went into the plan, a
  Sonnet dry run said "no" on the undo path and the plan was fixed, and
  a one-shot G1 test build then said "yes". The Samples tab's Project
  section (G0) shipped with it. Round 2 (2026-10-10, play-test): a step
  holds its own velocity (0 = off; a click cycles off, the row's default,
  127 = the accent; right-click clears, a vertical drag sets one cell,
  colour is a pure law of velocity and default), a dropped Schrittmacher
  follows the DAW's root and scale (`Schrittmacher::init_for`, bottom row =
  root; `init()` stays the Drum Kit pads), the note is a two-box selector
  limited to C0..B8, and the Accent knob and MIDI-channels switch are gone.
- **20261011. Slim Transient Shaper** — Bram's ask: FL's simplicity with
  two bands, Couture's level independence, a threshold-free detector,
  enhance and dampen, a Transpire-style non-linearity, a simple way to
  shape the release curve, large knobs for the key functions; CPU first
  class ("90 % of the function at 50 % of the load"). Research verdicts:
  SPL's differential envelope (two envelopes, the gap is the control; no
  thresholds), Couture's level independence (a two-band program-dependent
  RMS detector, about 14 ms of latency so the action is aligned with the
  event) and FL's shapes (Sharp/Medium/Soft attack and release) all
  settle on the same detector; done on the log level it is a ratio, level
  independent by construction. Trades: detection at hop 8 rather than per
  sample, no oversampling (the per-hop ramp keeps the control signal
  band-limited), a fixed 1.5 ms lookahead rather than a knob, two bands
  rather than three. Two reviews reshaped v1: a hop-8 boxcar RMS rippled
  on bass (a one-pole RMS per band, a deadband), no lookahead put the
  boost after the peak, sustain boosted silence (the floor), Detail had
  an infinite slope at zero (bounded form), the gain stepped per hop (a
  ramp), and there was no release time or shape (Release plus two
  bipolar Curve knobs). Measured: the crossover sums flat to 0.006 dB,
  the shaper costs 22 ns per stereo frame, the plugin 6.7 µs per 256-frame
  block still against the Compressor's 12.3 in the same bench run. The
  moving figure (27-30 µs) is the DSP of non-default settings (Drive's
  Warmth, Clip, Detail and the curves' `powf`), not the parameter path:
  a per-field `set_params` costs 0.06 µs and moved it from 29.5 to 27.0.
  Left out on purpose: a third band, M/S, a sidechain input, Pump, and a
  dry/wet on the high band (FL's Split Balance). Factory presets are not
  built because effects have no preset bar yet (only the instruments and
  the Schrittmacher draw one); `Init`, `Snare snap`, `Kick tighten`,
  `Room tamer`, `Detail lift` and `Soft rounder` are specified in the
  plan. `transient_core::drum_punch` is the Drum Kit's "Transients" knob
  (see "N. Drum Kit"). Since 2026-10-11 (Bram's interface feedback) the controls are
  named by what they do and sit in three label-left panes, Detect / Shape / Out: Transient gain
  (was Attack), Tail gain (Sustain), Sensitivity (Detail), Transient length (Speed, now a 2..30 ms
  knob), Tail length (Release), Bite/Round and Drop/Fade (the curves), Low band freq (Split), Low
  band share (Low), Auto level (Link), Ceiling (Clip).
- **20261012. CLAP host round 2** (`plans/20261012.ClapHostRound2.md`,
  two reviews folded in) — R0 (no `flush` on an inactive plugin,
  `destroy` after a failed `init`/`activate`), R5 (an unoffered host
  extension logged once per instance), R4 (draft-id aliases both ways),
  R1 (`posix-fd-support`, `plugin_run_loop.rs`, `fd_waker.rs`, Firefly
  Synth 2), R2 (`mark_dirty`, effect slots in the dirty check), R6/R7
  (mini-curve-display, the EQ's curve) and R3, all 2026-10-12. R3: a
  real `request_restart` as a suspend handshake rather than a placeholder
  swap under the structural lock (that would have held a render lock
  around `activate`); Bram chose "right away, also while playing" over
  deferring to Stop. Live-checked on Vital, Surge XT and Odin 2 while
  rendering (`live_host_ext_restart_while_rendering`). Left out: the
  plugin side of `audio-ports-config` (this host never selects a
  configuration). The handshake and its driver moved to
  `plugin_restart.rs` (E3) when VST3's `restartComponent` got its own
  cycle on it (V5, `plans/20261013.Vst3HostCompleteness.md`).
- **20261012. Instrument categories** — Bram's ask: cluster synths like effects, reliably
  and scalably. CLAP features and VST3 sub-categories only tell the role (drums, sampler, a
  bare synth) and are sometimes wrong (Aeolus, an organ, says "virtual analog"), so the method
  comes from curation: the catalogue's top-level `categories` list, generated by the refresh
  tool from a per-entry `formats.clap.categories` map in each overlay (VST3-only entries:
  `formats.vst3.categories`) plus `categories.json` (the bundled Slim instruments), checked
  for coverage of every instrument id (a `both` entry's through its committed probe output,
  `probes/<catalog_id>.json`). Ten mutually exclusive groups, in order: Subtractive and
  Virtual Analog, Wavetable, FM, Additive and spectral, Physical modelling, Keys and organs,
  Samplers, Drums, Modular (hosts too), Other. The first rule that fits wins: one instrument
  family (Drums, Keys) whatever the engine; recordings (Samplers); a patchable environment
  or host (Modular); the primary synthesis method; else Other (a bare "synthesizer" too,
  and a synth with no dominant method). Resolution: the user's override, the
  curated row (own key, then the alias), the metadata (`plugin_category::from_metadata`;
  VST3 sub-categories through `IPluginFactory2`, `Vst3PluginInfo::sub_categories`), Other.
  The user's override (K-C3): the row menu's Category submenu, saved as settings
  `plugin_categories` under the key of the row it was made on; "Use default" clears both of
  the plugin's keys. A VST3 class is an instrument by its "Instrument" sub-category (V10,
  2026-10-16), not by having an event input. The
  pickers stay flat. `web_try_again` and every other rescan go through `rescan_plugins`,
  which updates the Web tab's scanned ids.
- **20261015. Musically correct time signatures** — Bram: "do a correct 6/8 and
  7/8". Until then a bar was `time_sig_num` quarters whatever the denominator
  (6/8 played as six quarters). Now `time_signature::quarters_per_bar` is the
  single rule (`num * 4 / den`), routed through every bar: the Tracks grid and
  ruler, the piano roll and the waveform tempo grids, loop and song length,
  bar snapping, MIDI clip and Schrittmacher lengths (a `Bar` step is a true
  bar; the natural length counts whole beat units of the meter it was rendered
  in, `MidiClip::generator_meter`), the metronome and count-in, `.mid` export
  (now with an `FF 58` time signature) and the CLAP/VST3 bar fields. Choices:
  the metronome clicks every beat unit (eighths in 6/8 and 7/8, no
  dotted-quarter grouping), accent on each bar's first; the grid draws bar
  lines at true bars, beat lines at the beat unit, and the snap grid stays
  "1/N of a quarter", with the bar lines always part of it since 2026-10-16
  (`span_edit::SnapGrid`); tempo stays quarters per minute. The Top menu offers 2/4,
  3/4, 4/4, 5/4, 6/8, 7/8 and 12/8. MIDI clock and Song Position are quarter-
  based by spec and unchanged; automation clips keep their own 4/4 editor
  grid. 4/4 (and every /4 meter) is unchanged.
- **20260920. VST3 GUI** — native `IPlugView` embedding (X11 XEmbed only):
  `Vst3Gui` owns the controller, the view and every GUI-hosting host
  object (`IHostApplication`, `IMessage`/`IAttributeList`,
  `IComponentHandler`+`IComponentHandler2`, a combined `IPlugFrame`+
  `Linux::IRunLoop`), with real reference counting; a split pair is
  connected through `IConnectionPoint`. `plugin_gui::NativeGui` makes the
  wrapper/companion-window machinery format-agnostic (CLAP's
  `ClapMainThread` implements it too; `ui/effects_ui.rs`'s
  `NativeGuiAccess` reaches either). Parameters mirror both ways
  (`Vst3Gui::pump`), `poll_plugin_params` covers VST3 off the controller
  with no audio lock, and component and controller state round-trip
  through `Vst3SavedState`. Everything it left open shipped with the
  VST3 host-completeness plan below; still not built: keyboard forwarding
  into the view and `IContextMenu`.
- **20261013. VST3 host completeness** (`plans/20261013.Vst3HostCompleteness.md`
  plus its adversarial review, binding) — the VST3 host brought to the
  spec and to what JUCE, VSTGUI and u-he plugins expect, in 19 merged
  units. V0 (hotfix): `setupProcessing` before `setActive` (JUCE prepares
  inside `setActive`, so Surge ran at 44.1 kHz; A4 479 -> 440 Hz).
  Extractions shared with CLAP: E1 the callback guard
  (`plugin_callback_guard.rs`, `CallbackGuard`; CLAP's `host_ext` on it
  since 2026-10-16), E2 `rt_handoff::BoundedMpsc`, E3 the restart
  handshake (`plugin_restart.rs`), E4 the lifecycle gate
  (`plugin_lifecycle.rs`), E5 the dirty-param cursor, E6 state-load
  suppression on `PluginReadouts`, E7 the param-delivery gate, E8
  `transport_fields.rs`. V1 thread-safe, guarded host callbacks; V2 the
  fake VST3 plugin, the spec's bring-up order with checked results
  (`Bringup::fail`), teardown order, controls starting at real values;
  V3 `ProcessContext` every block and the zero-sample flush; V4 bus
  layout (`bus_layout.rs`, sidechain on the aux input); V5 every
  `restartComponent` flag on the suspend handshake; V6 MIDI through the
  `IMidiMapping` table, channels, release velocity, `kIsLive`; V7 output
  parameter changes on the priority path; V8 parameter presentation (step
  counts, lists, units, value text) and the plugin's own bypass; V9 the
  editor (content scale, resize rules, focus); V10 scan by sub-category,
  `moduleinfo.json`, `ModuleEntry` once, `$VST3_PATH`. Bram's answers:
  a `kIsBypass` param is the slot's Bypass (dry bypass only without
  one); `kReloadComponent` reloads in place with its state through the
  restart path; `performEdit` off the main thread is accepted with one
  warning; JUCE's "MIDI CC" proxy params are hidden; editors get the
  display scale; instrument vs effect by the `Instrument` sub-category.
  Follow-ups of 2026-10-16: the live state round trip is exact for Surge
  XT (the 1-2 % that "differed" were the test reading a controller the
  host had never synced; what remains are params Surge owns itself, its
  FX slots and three discrete params with no `stepCount`, listed in
  `plugin_owned_param`), a refused saved state is a project open's
  `LoadWarnings` line, `systemTime` is filled. Left: event output buses
  off; an instrument's extra outputs not mixed; sidechain only on bus 1
  `kAux`; `activateBus(false)` results ignored; channel aftertouch (no
  source); the MIDI-map drop and refused-id counters not shown; a
  restart's warm-up report latches like a plugin edit; an instrument's
  bypass param unused; `Compatibility` (`Vst3PluginInfo::replaces`)
  unused; JUCE editors open at the display scale times their own Xft.dpi
  scale (Surge 2.25x at 1.5; CLAP's `set_scale` the same); live checks of
  RipplerX, Geonkick and Graillon 3 once installed (the round trip test
  is now strict for every plugin it finds).
- **20261016. Loop range on the timeline** — Bram's ask: select a part of
  the Tracks timeline that snaps to the grid and repeats, and have Space in
  the piano roll play that piece rather than seek to the clip. His answers:
  a drag on the ruler creates the range, its edges resize and its body
  moves it, a right-click removes it (no context menu, no Loop button, no
  Ctrl+L; `enabled` stays in the model, always on); every gesture is one
  app undo step and the range is saved, the start position is neither. A
  ruler click sets the **start position** (unsnapped) and moves the
  playhead; a range edit sets it to the range start (and the playhead
  while not playing); Play plays from the playhead, Pause keeps both, the
  first Stop returns to the start position and a second to 0
  (`loop_range::TransportStart`). Where it wraps: before the range end the
  song plays into it and jumps to its start; at or past it, on to the song
  end, then to the range start. A review made that a latch
  (`RoutingScratch::wrap_to_range`, set on every wrap, re-decided only on a
  seek, Play, a range change or when recording stops; `schedule::
  wrap_plan`), since a block ending exactly on the range end otherwise
  played on to the song end. Notes and sample clips spanning the range
  start are chased each pass. While a take runs the song never wraps (the
  recording flag raised before Play), and plugins see the loop inactive.
  Snapping: the bar lines are always in the grid (`span_edit::SnapGrid`),
  for every site, so a 7/8 range snaps to 3.5 on a quarter grid. Built on
  the clip primitive (Bram): the range is a `PlacedClip` the lanes' hit
  testing, press classification, resize and move run on, generalised by
  `has_content_bounds`; only creation is its own. The editors' Space
  (piano roll, generator, automation clip editor) plays from the range
  start when there is one, the start position untouched; the piano roll
  draws the song playhead mapped into the clip (`app_midi::
  song_to_content_beat`). Colour: derived from the palette's `playhead`
  (`theme::loop_range_colors`: edges in it, band 30 %, lane tint 7 %).
  Left out: a Loop on/off button and loop recording (takes per pass).
- `CLAUDE-scaffolding-era.md` — the original CLAUDE.md, kept for history.

**Open:**

- **20260925. Luthier** — the physically modelled string instrument
  (plan `20260925.Luthier.md`; phases 0-4 merged). Phase 5 + the canvas
  part of 6 built on one branch (plan 29, Bram's five recommendations):
  placed mics (one, or a pair to left and right; Omni / Cardioid with
  proximity; plan 9's zone law on the true signed distance; only the
  difference between the mics delays a channel, no latency; the Init a
  close cardioid pair at the phase-1 loudness), the top-view canvas
  (drag mics, aim handles, rattles, sympathetic strings, the exciter;
  palette, context menu, Delete, snapping, an info line), the string
  ruler, an inspector following the canvas's selection, the panel laid
  out wide (980 x 532 pt, 1167 x 729 with Workshop), and four mic
  setups. Every position is a param (no canvas extension, no layout
  mailbox). A fourth Shape, Grand (a concert grand's ribbed board from
  49 Hz, no air mode, the wing outline on the canvas), carries the lid
  as a body property: `body::radiation_toward` gives the mic stage a
  level and a high shelf toward each point (open side brighter, the
  spine side shaded, closed darker all round), so a pair either side
  of an open Grand differs ~11 dB at 1-4 kHz. Since Bram's play tests
  (2026-10-05..07): a voice budget of 35 % of the period with a
  degradation ladder before stealing (2nd polarisation, then unison) and
  hammered notes strung 1/2/n by key; the hammer's push kept off the board
  (`engine::strike_relief`) and treble heads held light
  (`instrument::hammer_mass_cap`); Brightness voices the hammer felt; open
  boards radiate as acceleration under 500 Hz; `body::level_norm` keeps
  level steady over Size/Thickness; the mic distance law is weak
  (`mics::DISTANCE_EXP`); a split bow (elasto-plastic in the bass,
  table bow in the treble on High) with a Bow attack param; bowed notes
  heard with their velocity (`NoteSpec::heard`); Unison detune; at most 4
  rattles. Six factory presets in `assets/presets/luthier/` (tracked; all
  of `assets/presets/` is), each carrying the plugin's whole state, built
  by `crates/physmod_core/tests/factory_presets.rs` (re-run it, never
  hand-edit the files; `tests/voicing.rs` `diag_survey` measures a preset
  key by key). Open: the violin's low strings a little dark (the
  elasto-plastic bow's bristle corner), MPE (phase 7), a symmetric pair's
  width on the other Shapes (near mono today: each mode is heard at one
  antinode; a multipole radiation model is the proposed next step).
  Since 2026-10-08 (review campaign, `plans/20261007.LuthierReview.md`):
  fixed the radiation shelf (radiativity on the strings' directs), a real
  hammer speed, the damper (soft landing, push kept off the board), the
  note-off/steal bugs (a plain note-off answers one note-on, a note steals
  at most one voice), NOTE_END (one CLAP note-end per note), T60 following
  pitch, locking unisons, the Harp Shape, phantom partials and the tension
  glide; CPU work (body retune and early-outs, a partitioned-FFT residual
  FIR; opt-level 3 and a running guard sum measured and declined) and a
  halved test run (120 s to 61 s). Still open: Old Upright unison nulls,
  the Eco finger, piano levels under the knee, the Init hammer compass
  above MIDI 72, and a user-adjustable glide.

- **20260927. JACK and recording robustness** — steps 1, 2 and the
  fallback's S1+S2 built. An audit
  found the recording monitor path as safe as playback, but takes not
  sample-aligned across tracks, lost input shortening takes, losses and
  writer failures unreported, and one full interface stream per track.
  Decision (Bram, revised 2026-10-02): JACK (served by `pipewire-jack`)
  becomes the primary backend for playback and recording, one duplex
  callback behind an `AudioBackend` trait, the engine (`mix_callback`
  and below) unchanged; the cpal output + libpulse capture stays as a
  permanent fallback when no JACK server answers, so its fixes are
  permanent too. Built (step 1, the fallback's quick wins): writer
  health (a failed write stops the take at once, keeps and places what
  was written, says why; a track then waits for Stop or disarm before
  retrying; takes finish and `fsync` off the GUI thread; a new take
  clears leftover ring audio), reconnecting inputs after a rate change
  (a take's header uses its capture's rate), and silence-fill with loss
  reporting (dropout counters `take_audio_lost`/`monitor_overflows`/
  `monitor_starved` in the CPU popup and smoke line, a status-bar line
  during a take, the track tooltip; a muted track's monitor is drained,
  not left to overflow). Step 2 built: the `audio_backend` trait with
  cpal/libpulse as its first implementation, a fake backend for tests,
  and the engine's `FrameClock`. S1+S2 built for the fallback (Bram:
  takes recorded together must be perfectly synced): one capture per
  device shared by its tracks, and frame-stamped takes (`take_timing.rs`:
  a take's start and stop map from the callback's transport stamps to
  an exact device frame through one delta per device, from both sides'
  `FrameTiming` plus a per-device record offset, `settings.rs`'s
  `input_record_offsets_us`, no UI yet), so takes armed together start
  and stop on the same frame and sit on the grid; proven end to end in
  `app_inputs/alignment_tests.rs`, live by `pulse_input.rs`'s ignored
  `live_two_tracks_on_one_source_record_sample_identical_takes`, and by
  hand with `take_writer/compare.rs` (M4 loopback). S7 built for the
  fallback: clock drift measured per device against the output
  (`clock_drift.rs`; live on this laptop under PipeWire, the MOTU M4 is
  locked to the output but the onboard input runs +58 ppm, 35 ms per 10
  minutes; `clock_drift/live_tests.rs`'s ignored `live_input_drift`, and
  the Audio popup's "Input clocks" row), takes on a drifting device
  stopped by the measured drift and resampled onto the output's clock
  after Stop (`take_drift.rs`; two devices at +100/-80 ppm stay within a
  sample over 10 minutes, `alignment_tests.rs`), and the monitor rate-
  steered (`monitor_rate.rs`). Takes on different devices start
  together (`clock_drift::CaptureLatency`; live, M4 vs onboard: their
  capture times moved 4-5 ms apart under the old 160 ms average, now
  about 0.3 ms once a device has been connected two minutes, 1-2 ms in
  its second half minute, no better than before in its first 30 s;
  `clock_drift/live_tests.rs`'s ignored
  `live_capture_offset`). Next: the JACK backend, JACK inputs.
  Windows/macOS later behind the same trait.
- **20260927. External sync** — MIDI clock follow and send shipped (the
  BPM field's right-click menu, `midi_sync/`, `app_midi_sync.rs`; manual
  test recipe in `MidiSyncTesting.md`). Ableton Link: decided 2026-10-01
  to build it as an optional, Link-enabled build (Link is GPLv2+ or a
  commercial licence; Slimphonic stays MIT, only a Link build becomes
  GPL), then put on hold by Bram pending that licence question.
- **20261009. Visual tweaks** — Bram's eye checks of 2026-10-09/10 as
  units V1-V10 and W1-W16 (all merged; each unit's eye checks are in
  `TestsBramStillNeedsToDo.md`). Decisions: the face stays DejaVu Sans
  Condensed (he first asked for more glyphs, which made DejaVu a
  fallback; then he liked the tight look and asked for room around it
  instead, the two-space rule); icon picks are `ui/icons.rs` (∿ sample,
  ⚙ effect, ⟲/⟳ undo/redo also in the top bar, ▣ drum kit,
  ▾/▸ folds; 🥁 and 🎛 were missing from the fonts); the metronome is
  painted, not a glyph; Vital is a generic `manual-link` entry, not a
  special case; a Group with an instrument gets a lane and plays on
  every instrument below, and behaves as an Instrument lane there;
  a collapsed track is its ordinary row at 3 px, not a coloured line;
  the Triadic Synth's filter fades are in semitones (-48..+48). Live
  MIDI and the computer keyboard aimed at a Group play every instrument
  below it (`SlimphonicApp::live_input_targets`), and clips a Group keeps
  after its last instrument left still count for the song length.
- **20260922. Preset management** — built for the Triadic Synth, Luthier
  and Drum Kit (`presets.rs`, one JSON file per preset, the Load dialog
  that loads on selection, the Init / Load / arrows / Save bar in
  `ui/preset_ui.rs`; `PresetFile.state` carries a plugin's whole
  `clap.state` where `preset_carries_state`). Factory presets live in
  `assets/presets/<plugin>/`, tracked in git; a preset's params are
  written sorted by name (`PresetFile`'s `serialize_sorted`), so a re-save
  diffs only what changed. The Triadic Synth's set (2026-10-16, a starter
  set for Bram to tweak or replace by ear; flat, no subfolders, so the
  arrows step through all of it) is generated by `src/presets/
  triadic_factory.rs` (`write_triadic_factory_presets`, ignored, with
  `SLIMPHONIC_PRESETS_OUT`/`SLIMPHONIC_PRESETS_WAV`): each preset by param
  name over the plugin's own defaults, every param written, waveforms by
  `OscWave` (never a number). Init (the defaults, which the Init button
  resets to without the file), Warm Pad, Saw Lead, Sub Bass, Bright Pluck,
  FM Bell, Skewed Triangle Bass, Pulse Keys (skewed blocks), Rössler Pad,
  Duffing Bass, Lorenz Growl (C1), Tamed Hénon (C2 twice), Cleaned Chaos
  (C1 twice), Chaos FM Lead (pitch-neutral FM into Rössler), Wind (pink and
  brown noise, band-pass fades), Comb String (C1, Fade In -48), Hollow Reed
  (C2). Its tests read the committed files, not the list: every one names
  every param, loads with nothing to report (`preset_ui`), and renders a
  phrase (C3, E3, G3, C4, then the chord) through the real `.clap` finite,
  peaking at most -1 dBFS, its loudest 400 ms within 12 dB under Init's
  (-13.1 dBFS; the set sits at -17.6 to -20.3). The Sampler has no presets
  (Bram's decision). Open: factory Drum Kit presets, a Presets tab.
- **20261004. Test-suite review** — every test timed and assessed; the
  speed and cleanup work shipped on 2026-10-08 (`Tests: ...` commits up to
  `d409910`: the `fft` crate built optimized in dev, the monitor-drift
  tests shortened with a control that can fail, `MixHarness` keeping one
  scratch across blocks, UI sweeps on the real layout, stress runs
  bounded by work, a whole-`process` allocation test for every bundled
  effect, the missing-plugin "skipping" tests failing instead, ~20
  redundant tests gone) and the physmod_core suite halved (Luthier D8).
  Still open: the 72 s recording-alignment test (`app_inputs/
  alignment_tests.rs`: shorter simulated time at a larger ppm, the long
  one `#[ignore]`d), the Luthier panel id test, and the Sampler's param
  changes landing on their own frame (the test is committed `#[ignore]`d:
  it applies `PARAM_VALUE` at block start; the Drum Kit's land on their
  frame since 2026-10-11).
- **20261007. Grouping and flexible track height** — Step 1 shipped
  (2026-10-08, master `3583b64`): multi-select with Shift/Ctrl and a block
  drag, persisted track ids and a hierarchy (`track_hierarchy.rs`, `app_
  grouping.rs`), the Group Track with Ctrl+G/Ctrl+Shift+G and the reroute
  dialog, delay compensation per Bus/Group sum, Linked Automation Tracks,
  indentation bars. Step 2 (flexible track height) shipped (2026-10-08):
  each track is Collapsed (a thin line, its clips marked), Standard or
  Expanded (Hidden exists, unused), placed by one layout pass
  (`track_layout::compute`, read by the Tracks pane and the Mixer alike;
  `settings::TrackLayoutConfig`); +/- buttons on selected rows step the
  whole selection, a Linked Automation Track follows its parent. A Group's
  disclosure triangle folds it: its members store their heights and draw
  Collapsed (`track_layout::fold_changes`, also run on every hierarchy
  edit, so a track dropped in or out folds or unfolds); Ctrl+0 unfolds
  everything and puts every track at Standard. All of it saved and
  undoable, one step per action.
- **20261013. Format-neutral plumbing, then LV2** (`plans/20261013.Lv2Host.md`
  plus its binding adversarial review) — chapter 1, making a new plugin
  format cheap: E9, then F1 (one format registry: `PluginKey`, scan roots,
  the catalogue `Format`, the probe, the Browser), F2 (a format-neutral
  entry lock), F3 (external-window editors), F4 (unloadable plugins
  greyed), F5 (plugin files copied into the project). Chapter 2 (LV2
  itself, L0-L9) waits for a gate: Ildaeil hosting the finish-line plugins
  first. Gate result (2026-10-16, `plans/20261016.IldaeilGate.md`):
  partly. Inside Ildaeil 1.3 the Guitarix, GxPlugins, x42 and AVLDrums
  plugins sound, keep state and dock their editors, but Ildaeil exposes no
  parameters (no automation), its plugin list is empty here without the
  system `carla` package (and always for instruments: 1.3 drops plugins
  without an audio input), Zyn's editor stays black and Yoshimi crashes the
  app on teardown. Decided (Bram, 2026-10-16): chapter 2 is not built; LV2
  plugins are used inside Ildaeil ("no need to automate LV2 plugins").
  No system Carla needed (Bram chose this over installing `carla`): Ildaeil's
  binaries get their bundle directory from `clap_entry.init` instead of their
  own file (`clap_host/library.rs`'s `init_path`, a named exception to the
  spec), so Ildaeil uses the Carla tools its `Ildaeil.clap/` folder ships,
  which a Web-tab install places whole; `clap_host/ildaeil_tests.rs`'s
  ignored `ildaeil_uses_its_own_carla_tools` checks it on the gate's
  unpacked copy (its own binary path, 247 LV2 plugins listed by its
  `carla-discovery-native`, no `/usr/lib/carla`). The instrument list stays
  empty in 1.3 whatever the path. E9 shipped (2026-10-16): `plugin_source.rs` (see "Plugin
  hosting"); the project schema's per-format `InstrumentData`/
  `EffectSlotData` variants became one `PluginData` with a tagged
  `PluginSourceData`. Choices: restoring stays part of loading (not a
  `NativeGui::restore_state`), since VST3 restores inside its bring-up; a
  state the plugin takes now wins over the saved params for VST3 as it
  did for CLAP (VST3 used to apply the params on top), and a refused
  CLAP state is now reported as VST3's was. F1 shipped (2026-10-16):
  `plugin_format.rs` (see "Plugin hosting"); the catalogue's `Format`
  became the registry's `PluginFormat` (records still say "Clap"/"Vst3").
  Choices: `AnyPluginInfo` became a trait object rather than an enum
  with one dispatch arm, so a format's scan record answers for itself;
  `PluginKey` became a struct of format and canonical id; the facts line
  takes name and vendor from the scan, then the catalogue (a VST3 now
  shows its class name); the probe child still picks the format by
  extension. F4 shipped (2026-10-16): every format's scan also returns the
  files it could not load, listed greyed under the Browser's "Hidden" with
  the reason on hover (see "UI layout"). Choices: both tabs list them (a
  failed file says nothing of what it holds); a quarantined web install is
  listed there too, with the Web tab's Try again named in its reason; the
  scans no longer log a skipped file (the Browser says it); a separate
  list beside `available_plugins`, not an `AnyPluginInfo` variant, so no
  picker, drop or key path has to filter it out. F5 shipped (2026-10-16):
  the files a plugin's state names are copied into the project on save
  and named relative to it (`plugin_files.rs`, see "Project file format").
  Choices: the hook is a scope the plugin's own state save and load call
  into (LV2's `state:mapPath` shape), not a rewrite of a saved
  `SavedPluginState`, since only the plugin can read its state; CLAP gets
  it through this host's own `com.slimphonic.state-paths` extension, so
  only the bundled Drum Kit uses it (its binary rebuilt); the Sampler
  needed nothing (its file is the host's `sample_path`, sent as raw PCM);
  the live plugin keeps naming the original path, so a later save copies
  again only if the file changed (`copy_into_samples` compares contents)
  and the session remembers each copy (`SlimphonicApp::
  plugin_file_copies`): once the original is deleted, a save names the
  copy and a samples cleanup keeps it; a file inside the project keeps its relative name even while
  missing. Known gap: renaming a sample file or folder in the Browser
  updates `sample_path` and the library clips but not a Drum Kit pad
  pointing at it. **Chapter 1 is complete**; chapter 2 (LV2) waits for
  its Ildaeil gate, and its L5 maps `state:mapPath` onto
  `plugin_files::abstract_path`/`absolute_path`.
- **E./H. Collaboration** — research only: shared-folder sync with
  ULIDs, per-unit files, advisory lock files and conflict prompts. No
  code.
- **20261009. Web plugin catalogue** — the Browser's Web tab: a curated
  catalogue of free plugins, installed into the user's own
  `~/.clap`/`~/.vst3` on their behalf (no root). **We link, never
  redistribute**: every entry names its licence (and source, when open) and points at
  the upstream release asset; an entry we may not fetch (Vital: download
  needs an account and the licence forbids redistribution; Vitalium: no
  binary release, distro packages only) is the generic `manual-link`
  kind, one "open the page" button plus a distro hint. Decisions (Bram,
  2026-10-09): editor's picks first with a "Show all" toggle; CLAP only
  when an archive holds both formats, VST3 only for VST3-only plugins
  (Geonkick, RipplerX, FILT-R, the ZL plugins); Cardinal (1.1 GB, a
  confirm step above 200 MB) and Shortcircuit XT (experimental) listed
  with warnings; LSP listed, installs through `7z`; the CLAP scan reads
  `*.clap/` bundle directories (Cardinal, Ildaeil); no runtime refresh
  in v1; the data lives in a separate public repo,
  `github.com/bramvandriel/slimphonic-catalog` (`linux.json`, the
  per-plugin `overlay/`, a dated Open Audio Stack snapshot in `oas/`,
  `tools/catalog_refresh.py`), seeded from the CC0 Open Audio Stack
  registry. Safety, in one paragraph: the download is killed past its
  declared size, the sha256 is checked before anything is read, the
  archive is listed first and only matched members are extracted (a
  64x expansion cap, a 100 000-member cap), no symlinks survive, every
  hit is loaded in a child process (`SLIMPHONIC_PROBE`) before it
  reaches the plugin folder, a crash while loading in-process leaves a
  quarantine marker, a path the entry did not record is never replaced,
  and files move by rename (a mapped library is never overwritten).
  GitHub now redirects release assets to `release-assets.
  githubusercontent.com`, allowed beside `objects.`. Deferred: C13, a
  minisign-signed runtime refresh from the catalogue repo (needs
  Bram's key); sending the corrections in the repo's `upstream/` to
  Open Audio Stack (no PRs yet, the token cannot fork); Windows/macOS
  manifests; root installs through PackageKit. Known quirks: DPF-Plugins'
  three plugins share MVerb's id; Six Sines' and Shortcircuit XT's VST3
  crash in the probe, so only their CLAP is listed; the "installed by
  your system" refusal depends on the ids the probe recorded (present
  for all 32 entries now; 43 entries since 2026-10-10: K1 added eleven
  from awesome-linux-clap-list, SpectMorph is experimental, and the OAS
  registry is stale on Actuate and Floe, which are on the upstream list; 45 since 2026-10-11: Sunset Circuits, and The Usual Suspects as a `manual-link` since it needs ROMs from the user's own hardware; Firefly Synth 2 added 2026-10-12 once this host offered `clap.posix-fd-support` (its editor calls it without checking; its binary sits in `Contents/x86_64-linux/` of the `.clap` bundle). Four visibility tiers since 2026-10-10 (`plans/20261010.PluginTiers.md`): Editor's pick,
Default, Hidden by user (`settings.json` `hidden_plugins`) and Hidden by the Editor (the
catalogue's top-level `hidden` list, generated from `hidden.json` in the catalogue repo:
30 LADSPA plugins from caps and TAP at first); the user's `unhidden_plugins` overrides an
Editor hide. Listing only, via `PluginPrefs::hidden_by`/`visible_plugins`/`partition_hidden`.
Added the same evening: a `manual-link` entry
  whose ids are scanned is `EntryStatus::InstalledByUser` (shows the
  version, no Open button; Vital), and the label for a plugin from the
  system's folders reads "system-installed". Any installed entry drags
  from its Web row (`begin_plugin_drag`, CLAP preferred; the row drags
  the first scanned plugin); an entry with several plugins (Surge XT,
  Dragonfly, DPF, LSP) shows one draggable chip per plugin under its
  selected row, not in the inspector, because a drag cannot start in a
  secondary OS viewport (X11 grab). A glob hit that is a bundle
  directory (`ProM.clap/`) is extracted by its directory member alone
  (`archive::extract_members`; its thousands of inner files, some with
  `[ ]` in their names, are still inspected by `safe_members` and
  checked after extraction) instead of by file names the tool would
  refuse as wildcards. The probe re-executes `/proc/self/exe`
  (`web_catalog/probe.rs`), not `current_exe()`, which reads "(deleted)"
  once a rebuild replaces the running binary and made a live install
  fail. **Free closed source (2026-10-12, Bram):** the open-source-only rule is replaced by
  this policy: free closed-source plugins (freeware, donationware) may be listed, marked by
  `license.kind` `free-closed-source` (no `source`), shown with a "closed source" badge in
  the picks and in their own "Free (closed source)" group under "Show all", the inspector
  saying "Free, closed source; downloaded from <vendor> (<host>)". One-click install only
  where the vendor offers a direct download (`install.kind` `vendor-download`, the same
  pipeline and checks), else `manual-link`; vendor hosts are exact names in
  `VENDOR_ASSET_HOSTS` (GitHub's in `GITHUB_ASSET_HOSTS`, each kind held to its own list)
  (`tal-software.com`, `dl.u-he.com` and the hosts its
  downloads redirect to, `uhe-dl.b-cdn.net` and `u-he.com`; `www.auburnsounds.com`). The first batch: TAL's free
  set (NoiseMaker, Filter-2, Reverb-4, Chorus-LX, Vocoder, Bitcrusher; unversioned URLs, so
  `rolling_tag`), MT Power DrumKit 2 (VST3, donationware with a nag screen, so not a pick)
  and u-he's Triple Cheese, Zebralette 3 and Podolski (picks; Triple Cheese and Podolski
  ship no CLAP on Linux, so their VST3 goes in). u-he's tarballs hold the library inside a
  data folder and an `install.sh` that copies to `~/.u-he/<Name>` and symlinks the library
  into the plugin folders: `InstallTo::UHeData` does the copy itself, never the script,
  never a link. The u-he plugins also exposed three VST3 host bugs, fixed with them: the
  scan initialised a component with a null host context, the warm-up block passed null
  parameter and event lists and every block a null `inputs` when no input bus is counted,
  and `Event` was 56 bytes where the SDK's is 48, so `getEvent` overran the plugin's own
  event (crash on the first note). Flechtwerk stays out (Bram). MT Power DrumKit 2
  was removed on 2026-10-17 (silent in every headless check and in the app, Bram), and its
  host `cdn1.resources.manda-audio.com` with it. Graillon 3 (Auburn Sounds' free edition, 2026-10-12, not a pick): a direct,
  versioned zip from `www.auburnsounds.com`; its CLAP is an effect (`audio-effect`,
  `pitch-correction`); its VST3 has an event input but, since V10 classifies by
  sub-category, should list under Effects too (not installed here to check); its MIDI-driven correction waits for MIDI into effects.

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
- **Before every commit:** `cargo build --quiet`, `cargo test --quiet`,
  `cargo clippy --quiet --all-targets`, and a runtime smoke test
  (`SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release --quiet > FILE
  2>&1`, redirected to a file rather than piped through another command
  — piping alongside `timeout` has silently dropped buffered stdout in
  practice; build the release binary first so the 30 s aren't spent
  compiling: 15 s of play leaves the rest for cargo, the plugin scan
  and the shutdown, which 20 s did not always cover). Smoke mode
  (`app_smoke.rs`) plays a built-in song for
  `SLIMPHONIC_SMOKE_SECS` (default 15), prints one `[smoke]` line with
  the dropout counters, and closes through the normal exit path, which
  prints `[smoke] shutdown done`. All four clean before considering a
  change done. A change to DSP or the audio path also gets the offline
  benchmarks: `cargo test --release bench_ -- --ignored --nocapture
  --test-threads=1` (`clap_host/bench.rs`, each bundled plugin through
  the host; `audio.rs`'s `bench_mix_callback`). Old vs new must run in
  one process, interleaved: set `SLIMPHONIC_BENCH_BASELINE=<dir of the
  old .clap files>` (plus `SLIMPHONIC_BENCH_COMPARE=1` to bit-compare
  outputs). This laptop's clocks swing 3× between separate runs with the
  power profile, so separate runs don't compare; note the profile
  (`powerprofilesctl get`) with the numbers. CI (`.github/workflows/ci.yml`) reruns the
  first three with `RUSTFLAGS=-D warnings` plus `cargo fmt --check`, for
  the app and for each `crates/*` and `plugins/*` project separately —
  so a crate's own tests must keep compiling even when only the app
  uses it (the sample_asset tests had silently rotted that way).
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
  genuine internal bug. See the Design notes' `20260924.
  UntrustedInputHardening` entry below for the full reasoning and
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
