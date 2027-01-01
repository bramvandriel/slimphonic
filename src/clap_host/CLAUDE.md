# CLAP host (`clap_host.rs`, `clap_host/`)

Loaded when a file under `src/clap_host/` is read. `clap_host.rs` itself
and `embedded_gui.rs` sit at `src/`, so read this file before editing them
too. Format-neutral hosting (the source and registry layers, restarts,
parameter sync, the shared modules, diagnosing a segfault) is in
`docs/plugin-hosting.md`; the bundled plugins' side of CLAP is
`plugins/CLAUDE.md`; the ABI is `crates/clap_abi`.

## Map

| File | Owns |
|---|---|
| `clap_host.rs` | The CLAP host's root: `ClapEffect` and `ClapInstrument` over the ABI in `crates/clap_abi`, declares the submodules. |
| `clap_host/adjusted_edit_tests.rs` | Test-only: a control an Add or Multiply lane adjusts, against the test probe: no poll adopts a heard sample; a gesture edit, a patch load and a state load reach the base. |
| `clap_host/bench.rs` | Test-only, ignored: offline CPU benchmark of each bundled effect, the Triadic Synth and the Sampler through the host. |
| `clap_host/bundled_plugin_tests.rs` | Test-only: each committed bundled plugin hosted through the real CLAP path; a missing `.clap` fails. |
| `clap_host/bundled_sleep_tests.rs` | Test-only: the bundled plugins' process statuses (sleep, tail, continue) through the real host. |
| `clap_host/meter_bridge_tests.rs` | Test-only: the committed Slim Meter Bridge through the host: its second input is a sidechain port, and a live and an offline render pass the audio bit for bit. |
| `clap_host/concurrency_tests.rs` | Test-only: every committed `.clap` loaded from disk runs `clap_test_host`'s `process`-versus-main-thread concurrency test. |
| `clap_host/contract_tests.rs` | Test-only: each bundled plugin's outward contract (descriptor, ports, parameter ids, names, ranges and flags: what a host depends on, no defaults or state bytes) compared with `testdata/clap_contract`. |
| `clap_host/effect.rs` | `ClapEffect`, the audio half of a hosted CLAP effect, and `instantiate`; its ports meet the stream through `plugin_channels.rs` (`docs/plugin-hosting.md`, "Audio ports and channels"). |
| `clap_host/events.rs` | `EventList`: the input event arena a block hands the plugin, and the output event list for `process` and `flush`. |
| `clap_host/ext_id_tests.rs` | Test-only: draft extension ids answered as aliases of stable ones, and looked up under (`query_ext_any`). |
| `clap_host/gui_scale_fallback_tests.rs` | Test-only: a native GUI that declines the host's scale but can resize gets its natural size times the scale; one that cannot is never sent a size. |
| `clap_host/param_cookie_tests.rs` | Test-only: param events carry the plugin's own `clap_param_info.cookie`, never null (Charlatan 3 crashes on a null one). |
| `clap_host/param_sweep_tests.rs` | Test-only, ignored (adversarial reviews only): every parameter of every bundled plugin swept inside `process`; none may ask for a restart or change its latency. |
| `clap_host/note_expression_tests.rs` | Test-only: note expressions and release velocity from the instrument to a CLAP plugin: which events arrive, in which order, on which frame. |
| `clap_host/external_window_tests.rs` | Test-only: a floating-only `clap.gui` gets its own window through `NativeGui`, proven with `fake_plugin`. |
| `clap_host/fake_plugin.rs` | Test-only: a CLAP plugin written in the test (refusals, call counts, fds, dirty state, curves, restarts), made via a fake factory. |
| `clap_host/gui.rs` | `ClapGui`: the `clap.gui` and `clap.timer-support` embedding state shared by effects and instruments. |
| `clap_host/host_ext.rs` | Every `clap_host` callback and host extension this host exposes, and the host-side state they read and write (`com.slimphonic.swing` reads `crate::song_swing`). |
| `clap_host/host_ext/run_loop.rs` | `clap.timer-support` and `clap.posix-fd-support`: the plugin's timers and fds joining its run loop. |
| `clap_host/host_ext/unoffered.rs` | `UnofferedAsks`: host extensions a plugin asked for that this host does not offer, logged once per instance and id. |
| `clap_host/ildaeil_tests.rs` | Test-only: Ildaeil's exception to the init path (`library::init_path`), plus a live check against the real Ildaeil. |
| `clap_host/instrument.rs` | `ClapInstrument`, the audio half of a hosted CLAP instrument, and `instantiate_instrument`. |
| `clap_host/library.rs` | `ClapLibrary`: one opened, initialized `.clap` per file with its factory; `open_library`, `init_path`, `is_loaded`; `deinit_entries`, the `deinit` of each as the process ends (never unloaded). |
| `clap_host/lifecycle_tests.rs` | Test-only: the plugin lifecycle the spec demands even when a plugin refuses a step, with `fake_plugin`. |
| `clap_host/live_host_ext_tests.rs` | Test-only, ignored, live (needs Surge XT and Vital installed): `clap.track-info`, `voice-info`, `param-indication` support. |
| `clap_host/main_thread.rs` | `ClapMainThread`, the main-thread half of a hosted instance: GUI, params, state, latency, presets, context menu. |
| `clap_host/mini_curve.rs` | `clap.mini-curve-display/3`: host hints (`axis_hints`) and `MiniCurve`, the curve a plugin renders for its slot. |
| `clap_host/mini_curve_tests.rs` | Test-only: `clap.mini-curve-display/3`, host side, proven with `fake_plugin`. |
| `clap_host/note_events.rs` | Notes, note expressions and raw MIDI as CLAP input events, shared by the instrument and an effect with a note port (`push_tap_events`). |
| `clap_host/effect_notes_tests.rs` | Test-only: notes into a CLAP effect with a note port, against `fake_plugin`: offsets, wake from sleep, no port, MIDI dialect; and back out of one with a note output (`take_notes`): offsets, taken once, no port, the full list, the param path beside it. |
| `clap_host/params.rs` | CLAP param delivery on `ParamMirror` (`push_param_changes`, `control_meta`) and the rule for adopting the plugin's own changes. |
| `clap_host/plugin_core.rs` | `ClapPluginCore`, one hosted instance shared by both halves: load, activation, warm-up block, state output, context menu. |
| `clap_host/port_channel_tests.rs` | Test-only: mono and stereo ports against the track stream through the real host (`plugin_channels`, the shared rule), with `fake_plugin`. |
| `clap_host/posix_fd_tests.rs` | Test-only: `clap.posix-fd-support`, host side: fds join the run loop, the waker flags the instance, `on_fd` is called. |
| `clap_host/preset_discovery.rs` | CLAP preset discovery (`factory/preset-discovery.h`): `declared_file_types` (the file types each provider declares) and `presets_for` (whether a file holds a preset for this plugin, with its load key), every plugin pointer read defensively and capped; `PresetDiscovery`, a library's factory, looked up and its declarations read at the first drop (never at load or scan), then cached. |
| `clap_host/preset_discovery_tests.rs` | Test-only: the declared types and their caps, which presets a file holds for which plugin, no factory, every provider destroyed, against the fake plugin's factory. |
| `clap_host/restart.rs` | A real `request_restart`: CLAP's cycle on the shared suspend handshake (`RestartHandoff`, `RestartResult`). |
| `clap_host/restart_tests.rs` | Test-only: the restart handshake and audio-ports rescans against the fake plugin, through the engine on the fake backend. |
| `clap_host/sampler_message_tests.rs` | Test-only: a dropped sample's message reaches the committed Sampler (host and plugin agree on its magic); another plugin's state is refused. |
| `clap_host/zuiver_hosting_tests.rs` | Test-only: Zuiver through the real host: its readout extension is polled after each block into `PluginReadouts::zuiver` (heard and target pitch, the held mask). |
| `clap_host/scan.rs` | Plugin search paths (`scan_roots`), the scan and its descriptors (`ClapPluginInfo`, category tables). |
| `clap_host/host_call_tests.rs` | Test-only: the plugin's host callbacks counted in `PluginReadouts::host_calls`. |
| `clap_host/sleep.rs` | `AudioSleep`: maps the process status onto the sleep rules (`stop_processing`, `start_processing`) for the audio halves. |
| `clap_host/sleep_tests.rs` | Test-only: when a plugin sleeps, what wakes it, stop/start pairing, nothing lost, against the fake plugin. |
| `clap_host/song_swing_tests.rs` | Test-only: `com.slimphonic.swing` against `fake_plugin`: the song's swing (`crate::song_swing`) and its next publish read in process, nothing offered where withheld, no allocation. |
| `clap_host/state_dirty_tests.rs` | Test-only: `clap.state`'s `mark_dirty` host side: counted in the dirty epoch, not during host loads or off the main thread. |
| `clap_host/stop_tests.rs` | Test-only: what a Stop's reset sends a hosted synth: every held note's own note-off (fake plugin), and live (ignored) that Firefly Synth 2, Vital and Surge XT go silent. |
| `clap_host/thread_check_tests.rs` | Test-only: `clap.thread-check` host side (which threads count as the audio thread) and that the draft `clap.scratch-memory` is not offered. |
| `clap_host/test_probe_tests.rs` | Test-only: the `slimphonic_test_probe` plugin hosted through the real path (port counts, param metadata, gestures). |
| `clap_host/vital_tests.rs` | Test-only, ignored, live (needs `~/.clap/Vital.clap`, else fails): headless Vital lifecycle and state tests. |
| `embedded_gui.rs` | Embeds a plugin's native GUI (CLAP or VST3) in a borderless companion window (X11 here, Windows in `windows.rs`); `wrapper_app_id`, `wm_class_is`. |
| `embedded_gui/windows.rs` | The Windows companion, a `WS_CHILD` of the wrapper: `remember_wrapper_window` (right after `show_viewport_immediate` returns), `remember_titled_window` (the deferred Online libraries window), docking, owner, focus (`focus_pressed`, `focus_keeper`) and the key hook (`key_hook`, `CompanionKeys`); `EditorWindow`, the desktop window a sandbox child puts its plugin in; `docs/windows-port.md`, "Docked plugin editors on Windows". |
| `embedded_gui/windows_tests.rs` | Test-only: which key messages the Windows hook takes, as one table; where the keyboard focus goes on a mouse press, on lighting the keyboard pill and when the window is active again; a reopened window told from the dying one with its title; where a Browser file may be offered, and a posted one arriving. |
| `embedded_gui/ole_offer.rs` | A Browser file handed to the docked plugin GUI under the pointer (Windows, `offer_path`): `drop_target` (only where the plugin has one, and which kind), an OLE drop (`file_object`, the shell's data object; `DoDragDrop` with the button already up) or, for a window with `WS_EX_ACCEPTFILES`, `post_file` (`WM_DROPFILES`: no reply, so no Status line). |
| `embedded_gui/xdnd_relay.rs` | The pure XDND relay for files dropped on a docked plugin window (Linux): `pick_target`, the `Incoming`/`Outgoing` message model, the `Relay` state machine, `parse_uri_list`; no X calls (`xdnd_io.rs` makes them, `plans/20261117.PluginFileDrops.md` section 2). |
| `embedded_gui/xdnd_io.rs` | The relay's X calls on `EmbeddedPluginGui`'s connection: the relay window R (InputOnly, never mapped, created at the first route), `XdndProxy = R` on the wrapper window W (`route`, `proxy_steps`), ClientMessage and SelectionNotify in, `Outgoing` executed (`send_event`, the window-tree snapshot, `XdndTypeList`, `convert_selection`), the plain-data helpers (`message_parts`, `outgoing_event`, `aware_version`, `type_list_of`, `selection_of`); fails closed (`fail`: proxy off W, relay off for that window for good); `SLIMPHONIC_XDND_RELAY=0` turns it off. |
| `embedded_gui/xdnd_io_tests.rs` | Test-only: the I/O glue without a display (message mapping, property decoding, proxy bookkeeping, the switch, the wrappers' call sites); the X calls themselves have no test. |
| `embedded_gui/xdnd_relay_tests.rs` | Test-only: window picking, message parsing and rewriting, the relay as input -> output sequences, the uri-list table. |
| `plugin_gui.rs` | `NativeGui`: the format-agnostic native-GUI trait that `ClapMainThread` and `Vst3Gui` implement, plus restart and text caches. |
| `crates/clap_abi/` | The raw CLAP C ABI: every `#[repr(C)]` struct and vtable, extension ids and event types, from the 1.2.10 headers. |

- **CLAP** (`clap_host.rs`, split by concern into `clap_host/`:
  `host_ext` (with `host_ext/run_loop` for timers and fds, `host_ext/
  unoffered` for asks this host doesn't answer), `scan`, `events`, `plugin_core`, `library`, `params`,
  `effect`, `instrument`, `main_thread`, `gui`, `restart`, `sleep`) — the primary format;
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
  raw MIDI CC/pitch-bend passthrough, `clap.gui` (`set_scale` gets the wrapper's scale pill choice, Auto being the display scale: `docs/plugin-hosting.md`, "Native GUI scale"; a floating-only GUI as its own window, from the wrapper bar's "Plugin window" button; otherwise embedded via
  `embedded_gui.rs`'s own X11 companion window, reparented into the
  wrapper viewport's X11 window on its first frame, found by the
  unique WM_CLASS every wrapper gets (`embedded_gui::wrapper_app_id`
  via `with_app_id`; a title can't work, winit's X11 `title()` is
  always empty). Docked, the wrapper's visibility alone shows and
  hides the GUI, whatever has focus. The companion is mapped, and the
  plugin embedded, only once docked: after 2 s without the wrapper's
  window it gives up (`Dock::GiveUp`, logged) and the wrapper shows the
  Generic tab with a Status line. Files dragged from the file manager onto the docked GUI: winit marks W `XdndAware`
  and never reads the position, so while the wrapper shows a Native tab docked, the draw sets
  `EmbeddedPluginGui::route_os_drops_to_plugin(true)` (`route_drops`: true from the instrument
  and effect wrappers, false from the Online libraries, whose page would navigate to the file):
  `XdndProxy = R` on W (a proxied message arrives at R with its window field naming W, not R: `relay_takes` accepts both), and `xdnd_io` relays each drag to the XDND-aware window under the
  pointer or, over the bar or a plugin without XDND, takes the `text/uri-list` itself
  (`take_dropped_files`, merged by the wrapper into the files an egui drop brings). `hide()` and
  `Drop` clear the proxy; any X error or odd reply clears it and keeps it off for that window;
  `SLIMPHONIC_XDND_RELAY=0` never sets it; `SLIMPHONIC_GUI_DEBUG=1` prints the relay's messages (`xdnd:`
  lines). `SLIMPHONIC_GUI_DEBUG=1` logs every dock/map/unmap; the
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
  (`axis_hints`: a gain response is 20 Hz-20 kHz, ±18 dB; a time series
  is one window across, 0..1, with linear gain 0..1 suggested for its y,
  which the Wummsgeber's level curve takes), owns the value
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

## 11. Hosting third-party CLAP plugins / real-time audio engine work

From implementing `clap.latency`+PDC, `clap.tail`, `clap.note-ports`,
`clap.thread-pool`, `clap.context-menu`, `clap.preset-load`, and

`clap.preset-load` is host-supported (`load_preset`, `take_preset_result`); it is reached by a
file dropped on the plugin's window, and only for a file the plugin's preset discovery
(`preset_discovery.rs`) says is its own (`load_preset_file`); no wrapper bar offers it.
`clap.undo` in one pass.

- **Fetch the actual C header before writing an FFI struct, every
  time — never write one from memory.** A wrong field order/type here
  is a memory-safety bug, not a logic bug (this module's own top-of-file
  doc comment already says this; it's worth repeating because it's easy
  to feel confident about a "simple" extension's shape and skip the
  fetch). This pass fetched `latency.h`/`tail.h`/`note-ports.h`/
  `thread-pool.h`/`context-menu.h`/`preset-load.h`/`state-context.h`/
  draft `undo.h` from `github.com/free-audio/clap` directly rather than
  relying on recalled shapes, and it mattered: `clap.undo`'s own real
  ABI (`clap_plugin_undo_delta`/`clap_plugin_undo_context`/`clap_host_
  undo`, no plain `clap_plugin_undo_t`) doesn't match what a plausible-
  sounding guess would produce.
- **Note expressions ride right after the note-on.** `Instrument::note_expression_at`
  queues a `QueuedKind::Expression`, sent as `CLAP_EVENT_NOTE_EXPRESSION` at the note-on's
  offset with `note_id` -1 (pan mapped `(pan + 1) / 2` to CLAP's 0..1, tuning in semitones,
  pressure and brightness 0..1); a placed note's mid-note curve points follow at their own
  frames while the note holds its voice (`src/audio/CLAUDE.md`, "Mid-note expression points"),
  and live MPE input arrives flagged `CLAP_EVENT_IS_LIVE`; a MIDI-dialect port drops them. The note-off velocity is the note's release
  velocity / 127 for a placed note or audition (64 default; it used to be 0, and a live key's note-off still is). A placed note queues up to five
  events; the instrument's `pending` and event list are sized `NOTE_EVENT_ROOM`
  (`note_input.rs`: the block capacity plus room for every release, `admit`) plus its params. Tests: `note_expression_tests.rs` against the fake plugin.
- **An effect with a note port** (`ClapEffect::set_notes`, `has_note_port`,
  `note_dialect`; both re-read through the restart handoff) is handed the
  notes of its MIDI source (`docs/plugin-hosting.md`, "Notes into an
  effect"): converted by `note_events.rs` after the params and before the
  sleep decision, its event list sized for them, its `HeldNotes` keeping it
  awake while a note is held.
- **Notes out of an effect** (`Effect::take_notes`, `has_note_output`, re-read through the
  restart handoff with its list): `out_events_try_push`'s `ctx` is an `events::OutputContext`
  built on the stack per `process`/`flush` call, the readouts plus, for an effect whose
  `clap.note-ports` declares an output, the slot's preallocated `note_log::NoteList`. A note
  goes to that list and to `PluginReadouts::note_out` (a sandbox child's sink for an instrument); a full list
  drops and counts (`NoteList::take_dropped`). Every other site passes no list, or
  `OutputContext::discard()`.
- **A plugin that says so sleeps** (`clap_host/sleep.rs`, `AudioSleep`
  in each audio half; the rules are `plugin_sleep.rs`, see
  `docs/plugin-hosting.md`, "Sleeping plugins"). After each block the
  status maps to a `SleepHint` (`TAIL` reads `clap.tail.get`, allowed on
  the audio thread, every such block, and is `ContinueIfNotQuiet` without
  the extension; while the instrument holds a note, `HeldNotes` kept from
  the notes and MIDI it sends, only `SLEEP` counts; an instrument's plain
  `CONTINUE` with an event-free block counts as `CONTINUE_IF_NOT_QUIET`, the
  silence sleep that departs from the contract, see `sleep.rs`'s doc and
  `docs/plugin-hosting.md`); when the rules allow, the audio
  half calls `stop_processing` itself and stops calling `process`: an
  instrument adds nothing, an effect writes silence over its (quiet)
  input, `steady_time` keeps counting. Before every block it records the
  transport (Play/Stop, recording, tempo, meter) and takes
  `ClapHostData::process_requested` (`clap_host.request_process`, an
  atomic flag); asleep, the param events are built as usual and any of
  them, a queued note or MIDI event, `flush_forced`, the request, a
  transport change or (an effect) input or sidechain above -120 dBFS
  wakes it: `start_processing`, then a `reset` that arrived while it slept
  (`AudioSleep::reset` defers it: `[audio-thread & active]` allows it on a
  stopped plugin, but not every plugin expects that), then the block
  itself, so its first event lands on its own frame. With nothing to
  wake it, a save's delivery request is acknowledged at once (nothing was
  pending). A refused `start_processing` shuts the gate. No allocation,
  no lock: `sleep_tests.rs` (the fake plugin) and `bundled_sleep_tests.rs`
  (every bundled `.clap`, and a sleeping Reverb against a never-sleeping
  one) are the proofs; `bench.rs`'s `bench_idle_sleep` prices it.
- **A real-time audio callback must never log unconditionally, even
  for a genuine error.** `process()`'s own `CLAP_PROCESS_ERROR` return
  is recorded (`readouts.set_process_failed`, a plain atomic flag the GUI
  reads) rather than `eprintln!`'d from inside the callback — stdio can
  block/syscall with unpredictable latency, and a plugin returning
  `_ERROR` every block would turn that into a real, audible glitch
  source, not just a log spam annoyance. Track state for a *later*,
  non-real-time consumer to read instead of reacting from the hot path
  itself.
- **Extract graph/topology arithmetic into a pure, directly-testable
  function, same rule as section 8's UI-layout example — it generalizes
  past layout math.** Plugin-delay-compensation's own "propagate each
  track's cumulative latency along the routing graph's topological
  order, then compute per-track compensation from the global max" logic
  (`audio::compute_latency_compensation`) is exactly this: pulled out of
  `mix_callback` (which needs real `TrackHandle`s and can't be unit-
  tested directly) into a plain `fn(&[u32], &[usize], &[Vec<usize>]) ->
  Vec<u32>`, so the graph-propagation logic itself has a fast, direct
  test instead of only being reachable through a full mixer integration
  test.
- **A bug in a primitive can hide until something exercises it at a
  new scale.** `delay_line::DelayLine::read`'s `rem_euclid`-based index
  computation had a real, pre-existing float-precision edge case
  (rounding up to exactly the buffer length at large capacities over a
  long continuous run) that no *delay-effect* test ever ran long/large
  enough to hit — it took the Reverb's own tank (thousands-of-samples
  capacities, whole-second-plus test runs) to surface it. When a shared
  primitive gets a new, larger-scale consumer, don't assume its
  existing test coverage already proves it out at the new scale.
- **A CLAP extension that's bidirectional (a plugin-side struct the
  host queries *and* a host-side struct the host exposes) doesn't
  always need both halves implemented.** `clap.context-menu`'s host-
  side (`clap_host_context_menu`, for a plugin's own native GUI to ask
  the host to pop up something) was deliberately skipped — this host
  only ever needs the plugin-side `populate`/`perform` (building a menu
  *for* the plugin from *our* UI). Implement the direction the actual
  feature needs; naming the skipped half explicitly (in code, not just
  a mental note) is what keeps it from reading as an oversight later.
- **A private (`&self`) function that later needs to call an app-level
  `&mut self` method must collect first, apply after — never restructure
  the loop itself into two-phase busywork.** `draw_effect_windows`/`draw_
  instrument_windows` both changed shape only slightly for `clap.undo`
  wiring: drain each plugin's own pending events into a `Vec` *while*
  iterating (that borrow is narrow and ends with the loop), then apply
  them all in one pass *after* the loop, once the borrow of `self.
  tracks`/`self.audio` has actually ended. Trying to call the `&mut
  self` apply function *inside* the loop is a borrow-checker conflict by
  construction, not a bug to work around some other way.
- **A generously-sized, fixed-capacity buffer beats a dynamically-
  resized one on the audio thread.** Plugin-delay-compensation's own
  per-track delay lines are sized once, generously (`MAX_COMPENSATION_
  SAMPLES`), at `TrackHandle::new` — never resized live, since resizing
  on the audio thread would allocate. A request that exceeds the bound
  gets a stale-but-valid read (`DelayLine::read`'s own clamp) rather
  than a crash or a real-time-unsafe grow.
- **Plugin-originated parameter events: set a bit on the audio thread,
  read the value on the main thread.** `out_events_try_push` runs
  inside `process()`; it doesn't parse the `CLAP_EVENT_PARAM_VALUE`
  payload or touch `EffectControl.value`, it only marks the instance's
  `PluginReadouts::params_dirty`. `SlimphonicApp::poll_plugin_params`
  then calls `clap.params.get_value` (a `[main-thread]` function)
  through the plugin's main-thread half. When adopting the value,
  compare it with what the plugin *last applied* (`ParamMirror::
  delivered`, shared by both halves), not with the shared atomic: the
  atomic may hold a knob drag or automation write the callback hasn't
  delivered yet, and clobbering it loses a user gesture. Adopt by
  compare-exchange on the atomic, then `set_delivered`, or the next
  block sends the old value straight back to the plugin. The audio half
  records a value as delivered only after `process`/`flush` has applied
  it (`ParamMirror::commit`, for CLAP and VST3 alike; the per-block walk
  runs only when a writer raised the mirror's dirty flag, see
  `docs/plugin-hosting.md`): recorded before,
  a read in between sees the plugin's old value, adopts it and latches
  the automation override. VST3 reads the *controller*,
  which never sees what the processor is sent, so its adoption compares
  against the host's own controller mirror (`last_synced`/
  `controller_seen`) and pushes an unsynced host write to the controller
  instead (`vst3_host::reconcile_with_controller`).
- **A main-thread plugin call never takes an audio mutex.** Every
  hosted plugin is split into a main-thread half (`clap_host::
  ClapMainThread`, `vst3_host::Vst3Gui`, behind `native_gui`) and an
  audio half (behind `TrackHandle::instrument`/`EffectSlot::processor`,
  `lock::AudioMutex`). Both formats' specs let main-thread calls
  (`params.get_value`, `state.save/load`, `latency.get`, GUI, timers,
  presets; VST3 `getState`, `getLatencySamples`, controller calls) run
  alongside `process()`, so they go through the main-thread half and
  the audio thread never loses a block to them. `AudioMutex` has only
  `try_lock_audio` (the audio thread, or a stand-in inside
  `lock::as_audio_thread`) and `lock_structural` (a pointer swap on
  add/remove/replace, nothing else); `lock_discipline_tests.rs` holds
  every render lock and proves the GUI paths still finish.
- The bundled-plugin side of this section (a new plugin starts from
  `crates/clap_plugin_support`; data reaches `process()` through a
  `Mailbox`; the host warms every plugin up, so `reset` must restore the
  start-up state) is in `plugins/CLAUDE.md`, under this same number.

  followers, phases, delay lines), without allocating.

**Known Vital behaviours** (`~/.clap/Vital.clap`; Phase 6 of
the real-time hardening plan). None of these is a host bug.
- *First-block allocation* (≈8.4 MB, in `setOversampleAmount` →
  `Delay::setMaxSamples`): covered by the host warm-up above.
  `vital_audio_thread_allocations` asserts that the first real block
  allocates nothing; its test-host section, which has no warm-up, still
  shows the 8.4 MB.
- *Allocations on param events:* each block that carries param value
  events does ≈1-3 `operator new`/`delete` pairs (17 bytes each) in its
  JUCE wrapper (`ClapJuceWrapper::handleParameterChangeEvent` →
  `ValueBridge::setValue`), and so does `params.flush`. The host already
  sends only changed values, so it can't do better. Evidence: the
  "params moving" rows of `vital_audio_thread_allocations`.
- *State drift:* its state embeds the built-in "White Noise" sample,
  which shifts 4 samples later on every load → save cycle, so it
  changes with every project save and reopen; everything else
  round-trips byte for byte. Worth reporting upstream. Tests compare
  states through `mask_vital_samples` (`vital_state_round_trips_into_a_
  fresh_instance`).
- *Silence during `state.load`:* while a state load runs on the main
  thread (≈8 ms), `process()` returns silence instead of rendering.
  Expected plugin behaviour. Evidence: the "blocks while the main thread
  loads state" row of `vital_audio_thread_allocations`.

## Testing

- The fake plugin: `fake_plugin.rs` (`fake_instrument`, `fake_effect`, `FakeState`, `SeenNoteEvent`); the awkward-spec fixture `plugins/slimphonic_test_probe` via `test_probe_tests.rs`. Lifecycle and restarts: `lifecycle_tests.rs`, `restart_tests.rs`, `sleep_tests.rs`.
- Every bundled `.clap`: `bundled_plugin_tests.rs`, `concurrency_tests.rs`; the outward contract: `contract_tests.rs` with goldens (regenerate: `docs/guards.md`).
- New host behaviour gets a `*_tests.rs` file here, declared `#[cfg(test)] mod`, and a Map row.
