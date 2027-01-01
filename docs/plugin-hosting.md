# Plugin hosting (format-neutral)

What the plugin formats share. Read it before working on any host;
the format files are `src/clap_host/CLAUDE.md` (CLAP, the primary format)
and `src/vst3_host/CLAUDE.md` (VST3); LADSPA is small enough to sit here.
The audio-half/main-thread-half split, `Published`, `AudioMutex` and the
other real-time rules are in the root `CLAUDE.md`, "Architecture".

## Map

| File | Owns |
|---|---|
| `audio_role.rs` | `run_as_audio_role`: runs a plugin's audio-thread call off the main thread when no audio thread processes it. |
| `automation_override.rs` | The automation-override epoch: a user-touched parameter is left alone by automation for the rest of a pass. |
| `effects.rs` | Format-agnostic insert-effect chain (`MAX_CHAIN_LEN`), `Effect` slots, `BundledEffectKind`, sidechain source. |
| `fd_waker.rs` | One process-wide epoll thread waking the GUI when a watched plugin or GUI fd is ready. |
| `instrument.rs` | `Instrument` trait and `TransportInfo`: the per-block interface every hosted instrument is rendered through. |
| `ladspa.rs` | LADSPA host: `scan_plugins`, `LadspaPluginInfo`, instantiate as an `effects::Effect`. |
| `param_mirror.rs` | `ParamMirror`: host-side parameter values and per-block delivery shared by the CLAP and VST3 audio halves. |
| `parameters.rs` | `Parameter`, `ParameterOwner`, `ParameterId`: one way to discover and address every automatable value. |
| `parameters/reference_tests.rs` | Test-only: a Reference track's fader and output pan are not automation or link targets; its input Gain and Pan are. |
| `plugin_callback_guard.rs` | `ThreadGate`, `OnceSet`: main-thread check with a once-only warning, and the panic catch, for host callbacks. |
| `plugin_category.rs` | `PluginCategory`: instrument kind for the Browser's groups; override, catalogue row, metadata, in that order. |
| `plugin_channels.rs` | `stream_to_port`, `port_to_stream`: the one channel rule between the track's interleaved stream and a plugin port, for CLAP, LADSPA and VST3, a main input, a sidechain and a main output ("Audio ports and channels" below). |
| `plugin_channels_tests.rs` | Test-only: the channel rule row by row, and an ignored benchmark against the per-format loops it replaced. |
| `plugin_files.rs` | `ProjectFiles`: maps files a plugin's state names between their place and the project folder. |
| `plugin_format.rs` | `PluginFormat`, `FormatSpec`: the format registry the format-neutral code reads instead of naming a format. |
| `plugin_gui.rs` | `NativeGui` trait: the format-agnostic native-GUI surface, `RestartContext`, `RestartReport`, `FileLoad` (what a plugin made of a file handed to it, `load_file`). |
| `plugin_host.rs` | `PluginHost`: the main-thread half and its calls, owned by `EffectSlot` and `TrackHandle`. |
| `plugin_host_tests.rs` | Test-only: an effect slot and an instrument track through one host. |
| `plugin_key.rs` | `PluginKey`: the one stable plugin identity (`clap:`, `vst3:`, `ladspa:`), parsed and printed. |
| `plugin_library.rs` | Opening a plugin's shared library eagerly, never unloading CLAP/VST3, and the module entry lock. |
| `plugin_lifecycle.rs` | `PluginLifecycle`: the inactive/active/processing gate for whether the audio thread may call the plugin. |
| `plugin_log.rs` | `LogQueue`, `LogReporter`: lock-free queue for messages a plugin logs through the host from `process()`; WARNING and worse go to stderr, DEBUG and INFO (e.g. an interface a plugin asked for and did not get, also our own "asked for host extension ..., not offered" line) only with `SLIMPHONIC_PLUGIN_DEBUG=1` (`plugin_debug`); `remember_error`/`last_error_of` keep each plugin's newest ERROR by display name (any later INFO from it forgets it) for a panel to show, as the Slim Piano's does for missing sounds. |
| `app_log.rs` | In the normal GUI run, stderr (kept on the terminal too: status lines, plugin failures, a panic's message with file and line) and stdout (plugins' chatter from their C code, inherited by child processes) go to `~/.cache/slimphonic/slimphonic.log` through pipes and two drain threads. `RotatingLog` caps a file at 2 MB and moves it to `slimphonic.log.1` before a write would pass it (4 MB at most); a start appends under a session header. The smoke run keeps both streams on the terminal, `SLIMPHONIC_PLUGIN_DEBUG=1` keeps stdout there. |
| `app_log/tests.rs` | Test-only: the cap and rotation, the terminal copy, and the redirect and a caught panic reaching the file, in a child process. |
| `crash_record.rs` | The crash record's reader: at start-up each `~/.cache/slimphonic/crashes/<pid>.crash` left by `platform::signals::install_crash_recorder` is parsed (untrusted: sizes clamped), attributed from its copy of `/proc/self/maps` (own code, a bundled or scanned plugin, or another file; the instruction pointer first, else the first non-system code word on the stack as "probably"), reported in the Status line and on stderr (the log), and deleted. A third-party culprit ("probably" included) gets Crash protection (sandbox) for every keyed plugin in its file (`Verdict::protect`, before the session's plugins load); LADSPA has no key and is only reported. |
| `crash_record/tests.rs` | Test-only: attribution on synthetic records (exit records' skip past libc's exit path included), the Status wording, truncated or garbage files, and which verdicts turn the sandbox pref on (one plugin, a file of several, "probably", none for bundled, own, unknown or LADSPA; in the app rig the next load of the crashed plugin is sandboxed). |
| `crash_record/child_tests.rs` | Test-only: the recorder in real crashing child processes (null write, abort, a fault inside the bundled Gate and inside a third-party copy of it, whose record turns the copy's sandbox pref on, SIGKILL), the exit hook in each run state (`exit` mid-run, its status, from a second thread under a held lock, while closing, after the end) and the handler's and exit hook's zero-allocation proofs. |
| `crash_record/windows_child_tests.rs` | Test-only: the Windows recorder in child processes: a handled fault leaves no record, the null read after it does and still kills; so does a corrupted heap. |
| `plugin_prefs.rs` | `PluginPrefs`, `HiddenBy`: per-plugin hide and category preferences, looked up across format aliases. |
| `plugin_readouts.rs` | `PluginReadouts`: lock-free readouts a plugin publishes for the GUI (also listed in `src/audio/CLAUDE.md`). |
| `plugin_restart.rs` | Format-neutral plugin restart: suspend handshake, main-thread driver, restart-loop limiter. |
| `plugin_run_loop.rs` | The run loop plugins hook timers and fds into, shared by CLAP timer/fd support and VST3 `IRunLoop`. |
| `plugin_sleep.rs` | `SleepTracker`, `SleepHint`: when the audio half may stop calling a quiet plugin's `process`. |
| `plugin_source.rs` | `PluginSource`, `SavedPluginState`, `Instantiated` (the plugin, its controls, its `native_gui` and its `PluginFacts`), `detach_effect`/`detach_instrument` (the only downcasts of a freshly loaded plugin): a loaded plugin's identity, saved state and facts, any format. |
| `plugin_source/facts_tests.rs` | Test-only: `detach_effect`/`detach_instrument` against the fake CLAP plugins and the bundled Gate. |
| `plugin_sandbox/mod.rs` | Crash-isolated hosting ("Sandbox" below): `hosting_for` (where a plugin runs: the user's `PluginPrefs::sandboxed`, never for a bundled plugin, `Policy::IncludeBundled` for tests), `instantiate_effect` and `instantiate_instrument` (the app's one effect load and one instrument load: in-process or through the proxy), the host child's entry (`SLIMPHONIC_PLUGIN_HOST`, dispatched in `main` beside the other child modes) and `Host`, which creates the shared block, starts the child, sends it requests and once a second looks at it (`check`: a dead child, or one stuck with work pending, which it kills). |
| `plugin_sandbox/wire.rs` | The `#[repr(C)]` block the app and the child share: input, sidechain and output rings, the rings of notes (`WireEvent`, with its `live` flag) and parameter values (`WireParam`) going in and of the plugin's own edits (`WireEdit`), notes (`WireNote`: a `WireEvent` and its output frame) and readouts (`WireReadouts`: the dynamics meter and the process-failed and asleep flags after a job, stamped with its last frame) coming back, all one `Ring` type, the child's count of dropped events and `ChildFacts` (the plugin's latency, ports and restart count with the last report, one packed word); job descriptors (flags, the transport copy, the notes' and values' ranges), the done words, two doorbells, the app's `dead` word; `post` (with a `Replay`), `read_output`, `take_edit`, `wait_done`, `wait_done_end`, `mark_dead`, `take_notes`, `take_readouts`, `dropped_events`, `facts` (app), `next_job`, `read_input`, `read_sidechain`, `read_events`, `read_params`, `write_output`, `finish`, `push_edits`, `push_note`, `push_readouts`, `add_dropped_events`, `publish_facts`, `heartbeat` (child). |
| `plugin_sandbox/link.rs` | The socket's messages, length-prefixed JSON, each request numbered and its reply repeating the number: `Request::Instantiate(Load)` (its `PluginKind`: effect or instrument) / `Reply::Instantiated(Loaded)`, `SaveState { after }` / `State`, `Controls` / `Controls`, `RenderOffline` / `RenderSwitched`, `LoadState { after, state }` / `StateLoaded` (every control's value after the load), `LoadFile { after, path }` / `FileLoaded` (what the plugin made of a dropped file, and after a load the values), `ParamText` / `Text`, `ValueFromText` / `Value`, `Ping` / `Pong`, `TrackInfo` and `MaySleep` (no reply; `link::TrackInfo`, the track's name, colour and role), `Gui(GuiCall)` (the window's rows: `Supported`, `Create`, `Embed`, `SetSize` answered by `GuiSupported`, `GuiCreated` (`GuiCreated`: the size, `can_resize`, the scale fallback), `GuiEmbedded`, `GuiSize`; `Show`, `Focus`, `Destroy` with no reply; Windows: `OwnWindow`, answered by `GuiCreated`, and `KeyGrab`), and `NoteNames`, `GuiResize`, `GuiClosed`, `GuiKey` and `StateDirty`, which the child sends unasked, numbered `UNASKED`; `ControlSpec` (a control's name, value, range, default, module, flags and steps; `apply_to` re-declares a control); `send`, `recv`. |
| `plugin_sandbox/proxy.rs` | `Pipeline`, what both proxies run: walks the controls (`ParamMirror::queue_pending`, every stamped one again: `for_each_heard`) and posts each call with its values, transport, notes and sidechain, plays the output `D` frames late (`D` grows to a longer call; offline it waits for the child), voids what is in flight at a reset or after a skipped stretch, posts values alone in a job of no frames for a skipped slot or a save with no stream, maps a stream that is not stereo onto the wire's stereo, plays its input once the block is dead, keeps the notes the plugin sent with the frames it played (`take_output_events`), shows the readouts of the last job it played in the slot's `PluginReadouts` and counts the events refused (`take_dropped_events`). `SandboxedEffect` (the effect the chain holds for a sandboxed plugin) and `SandboxedInstrument` (the instrument a track holds: its event calls queued as the in-process instrument admits them, silence posted as its input, the output added at the call's gains, silent when void or dead) wrap it. `ParamLink`: what both halves know of the parameters (what was last posted, when, and what the child's controls hold); `Shared`: the delay, the losses and the slot's readouts. The load's `PluginFacts` come from the block's `ChildFacts` (ports, latency plus `D`) and the reply (preset load); the context menu is never offered. `proxy::instantiate_effect` and `instantiate_instrument` start a child and load the plugin in it as that kind. |
| `plugin_sandbox/gui.rs` | `SandboxedGui`: the slot's `NativeGui` for a sandboxed plugin, owning the child; adopts the plugin's own edits by the in-process rules unless the app sent the control a value since, re-declares the controls after a rescan or a restart, reports the plugin's latency (as the child publishes it) plus `D`, its note input, and once each restart the child ran (`service_restart`, owed through `ATTENTION_RESTART`), forwards the render-mode switch (with the restart it needed), sends the track's info on a change without waiting, waits for parameter delivery and saves through the child with the last good state as the fallback, loads a state through it (the app's controls take the values it reports), asks it for value texts once per value (`ParamTextCache`), answers the preset bar's Init state and the note names from what the load and the child sent, drives the plugin's window in the child (`ChildWindow`: `supported` asked once, `create` and `set_size` asked only for a new scale or size, `show`, `hide`, the focus and `destroy` sent on a change, the size the plugin asks for and its closing as the child sent them); its `tick` runs `Host::check` and `Host::poll` (what the child sent unasked, the ping of a child not responding) and sends the "May be put to sleep" choice on a change, and `take_child_news` hands the losses and a failure to the per-frame pass. |
| `plugin_sandbox/child.rs` | The child's life: map the block received on fd 0, host the plugin as the request's kind (`Plugin`: an effect or an instrument), run the job loop on an audio thread (each job writes the app's values into the controls, then is replayed on the hosted plugin as the app called it: an effect's `set_transport`, `set_notes`, `process_with_sidechain`, an instrument's event calls and `render`, waiting while the main thread holds the plugin's lock; the notes the plugin sends go back stamped with their frame, `notes_to_app`; an echo with a set spin while nothing is hosted), after each job the plugin's readouts go back; serve requests on the main thread (a render-mode switch runs the restart it asks for before answering; a state load waits for the jobs posted before it and counts the controls' new values as the app's; the track's info and the sleep choice are answered with nothing) and between them run the plugin's main-thread chores, restarts included (`Kept::restart`, the job loop's finished jobs as the heartbeat), report what it moved itself (`SharedControls::report`), serve the plugin's window (`Kept::serve_gui`) and pump it (`Kept::pump_gui`: every tick while it shows, the tick then 16 ms; every 250 ms hidden), sending a size it asks for and its closing unasked, send the note names when the plugin changed them (`Kept::changed_note_names`) and `StateDirty` when its state-change count moved (`Kept::changed_state`) and publish the latency, ports and restart reports (`ChildFacts`); leave when the socket closes. |
| `plugin_sandbox/child_tests.rs` | Test-only: the child's job loop in this process: a job that finds the hosted effect locked waits for it and delivers its values and notes; the fake CLAP instrument's echoed notes reach a `SandboxedInstrument` on the same block on their own frame, `D` late; a track-info request reaches the hosted plugin and is not answered; a Drum Kit's note names go with its load and once more after it renames a pad. |
| `plugin_sandbox/frame_tests.rs` | Test-only: what the app reads from a sandboxed plugin every frame: the probe's sidechain and note ports give the wrapper bar both pickers (the app on the fake backend, `failure_tests::Rig`); the track's info goes to the child once per change; a Parametric EQ restart in the child reports its latency plus `D` once, re-declares the app's controls and plays bit for bit as in-process across it; a Compressor's meter reads as in-process one call (`D`) late, with no allocation or wait; a child main thread asleep for 3 s costs no frame, is not killed, and the audio stays exact. |
| `plugin_sandbox/gui_tests.rs` | Test-only: a sandboxed plugin's window against the fake CLAP plugin with a window, hosted in the child in place of a library at `FAKE_GUI_PATH` (`fake_with_gui`; `Request::FakeGui` has it ask for a size, close its window, and report its calls): each row crosses with its arguments and its answer is kept for the wrapper's every-frame calls, `embed` gives the plugin the app's X11 window, a resize and a close reach the app once; a `create` the child leaves unanswered falls back in 2 s with no companion window; the 60 s hidden-window rule destroys the window in the child; a file handed to the plugin (`load_file`) is loaded or refused in the child. |
| `plugin_sandbox/sync_tests.rs` | Test-only: what the app waits for or is sent unasked: a third-party Drum Kit's note names in the piano roll's key column through the app's frames, as in-process, and replaced after another state loads; the probe's value text in the Generic tab and a typed text setting the value; a child main thread asleep: the first text request falls back after about 2 s, later ones and a save at once, the wrapper bar says "not responding", the ping clears it, nothing is killed; the "May be put to sleep" choice reaching the child (a sleeping Saturation woken and kept awake). The preset bar's sandboxed test is `ui/preset_ui.rs`'s. |
| `plugin_sandbox/instrument_tests.rs` | Test-only: a sandboxed Triadic Synth against in-process: a note starts on its own frame `D` late; mid-call events match a call split at their frames; notes on ragged offsets, an expression, a live controller and pitch bends across a tempo ramp, a seek and loop wraps in calls of 64/256/37/256/200 are bit for bit the in-process output `D` late; a note-on stalled across its note-off is silent one block after the child recovers; no allocation or wait over 1,000 blocks of notes, and silence with the child gone. |
| `plugin_sandbox/tests.rs` | Test-only: doorbell, block, note-event round trip, echo, `PDEATHSIG` and `kill` tests; the child half is `host_child_entry`; the ignored `bench_sandbox` and `bench_smoke_song_sandboxed`. |
| `plugin_sandbox/crash_protection_tests.rs` | Test-only: the Generic tab's "Crash protection (sandbox)" checkbox on a third-party copy of the probe, in real frames: unticking and ticking reload that slot out of and into its child (same slot id, state and open editor kept, no undo step, the Status line, the pref in the settings file, the facts line's ", sandboxed") while a second instance is untouched; a bundled or LADSPA plugin has no row (`app_tracks::sandbox_row_of`). |
| `plugin_sandbox/engine_tests.rs` | Test-only: a sandboxed Saturation, and a sandboxed Triadic Synth playing notes, in the engine on the fake backend against in-process: delay compensation keeps each sample-aligned with an in-process track (freewheeling, so exact), an Export (and the effect's Freeze, the slot switched offline with the restart that asks for, as Export runs it) comes out bit for bit the same, a child killed before a render fails it by name in about 2 s, one that crashes in an Export fails it at the next check, graph workers 0 to 3 render it as the serial mix. |
| `plugin_sandbox/failure_tests.rs` | Test-only: the probe's Crash, Hang and Stall in its child: a crash plays the input at the same latency and is named at the next check; a sandboxed synth whose child is killed goes silent, wears ⚠ on its name pill, refuses Freeze and restarts from its wrapper bar; a hang is killed 2 to 3 s after its last finished job; a stall counts its late frames, then plays exactly again; in the app a crash shows in the slot and the wrapper bar, stops adding to the dropout counters once flagged, refuses Freeze and Bake, and Restart brings the plugin back, sandboxed, from its last good state; a child killed in the middle of a project save leaves the previous state bytes in the project and in the undo entry of the effect's removal. |
| `plugin_sandbox/midi_effect_tests.rs` | Test-only: MIDI effects in a host child (the fake CLAP plugin as a transposer, with no audio or no note output, restarting; the echoing VST3 fake): notes back one `D` late, the VST3 event output following the chain's role, live flags, a full list counted without allocating, a stall or a dead child ending the held note, a restart keeping the note output, and in the engine a track behind a sandboxed transposer sample-aligned with one behind it in-process. |
| `plugin_sandbox/param_tests.rs` | Test-only: a sandboxed plugin's parameters against in-process: Absolute and Add lane automation (a steady offset, its end on the same block, a knob turned under a lane that ends at no offset) and a knob moved between calls, exact shifted by `D`; the probe's own edit adopted, an edit older than a value sent since declined, a gestured edit of an adjusted control becoming the base, a rescan re-declaring the controls; a save right after an edit, with no stream, and with the child stopped (the last good state in about 2 s, then not responding until a ping comes back); no allocation or wait with values moving both ways; a full parameter ring skipping. |
| `plugin_sandbox/proxy_tests.rs` | Test-only: sandboxed plugins against the in-process ones, shifted by `D` (Saturation at 64, 256 and ragged calls, a three-channel and a one-channel stream, un-bypass or unmute, unfreeze and Stop playing nothing from before the gap; Wummsgeber across tempo changes, a seek and loop wraps; a Compressor keyed by a sidechain; the Triadic Synth playing `set_notes`), no allocation or wait over 1,000 blocks with all of it flowing, a full ring of notes skipping, a note-on whose note-off fell in refused calls silent one block after the stopped child runs again, no allocation or wait across that gap (`StoppedChild`: a SIGSTOPped child), the controls and latency of the reply, `D` growing once with one gap, not counted. |
| `plugin_sandbox/bench.rs` | Test-only: the `[sandbox-bench]` rows (parent call, child overhead, doorbell, spawn, misses, loaded); run alone with `cargo test --release bench_sandbox -- --ignored --nocapture --test-threads=1`. `smoke_song`: the smoke song with 16 bundled effects sandboxed, pumped at real-time pace in 256-frame blocks, prints `sandbox_late_frames` (`bench_smoke_song_sandboxed`). |
| `presets.rs` | `PresetFile`, preset extensions and categories: one JSON file per preset, name-keyed parameters. |
| `taper.rs` | `Taper`: maps a knob's 0..1 travel onto a parameter's native value. |
| `thread_pool.rs` | `ThreadPool`: fixed worker pool behind CLAP `thread-pool`. |
| `thread_pool/hand_out.rs` | The task-graph hand-out state machine of `run_dag` (claim word, ready arrays), free of OS thread calls so `loom` can run it. |
| `thread_pool/loom_model.rs` | Test-only: a `loom` model of the hand-out over every interleaving; ignored, run under `--cfg loom`. |
| `app_missing.rs` | What the user does with a missing plugin: Rescan and reload, Locate, Install, Replace, Remove, each one undo step; and Restart for a sandboxed plugin whose child died (`reload_effect`). |
| `app_missing/tests.rs` | Test-only: those actions on a project whose plugins sit at paths that hold nothing. |

## The formats and the layers above and below them

- **LADSPA** (`ladspa.rs`) — effects only (the format has no note/MIDI
  concept), plugged into the same `effects::Effect`/`EffectChain`
  abstraction a CLAP effect uses, so the chain itself never needs to
  know which format backs a given slot.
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
  line). The load also hands over what the app would otherwise ask the
  concrete plugin type: `Instantiated::native_gui` (its main-thread
  half) and `Instantiated::facts` (`PluginFacts`: readouts, sidechain and
  note port, file loading (three routes bring a file to the plugin: egui's own drop on the wrapper, which the
  wrapper's checks handle; the XDND relay (`embedded_gui/xdnd_io.rs`) for a drop on the docked native GUI, which
  reaches an XDND-aware plugin itself or, over the bar or a plugin with no XDND, joins the egui path (on Windows
  OLE does this for an Explorer drop, and `embedded_gui/ole_offer.rs` drops a Browser file on the plugin's window); and the
  Generic tab's "Load preset file..."; `loads_files`: `clap.preset-load`, reached by a file dropped on the
  plugin's window through `NativeGui::loads_files`/`load_file` and `plugin_file_drop`; a file is
  offered only when a provider of the plugin's CLAP preset discovery declares its extension and
  names this plugin in the file, else `FileLoad::NotOffered` with the reason; the factory is
  looked up and a provider first run at the first drop, never at load:
  `clap_host/preset_discovery.rs`; a VST3 plugin takes a `.vstpreset` made for its own class: `vst3_host/preset_file.rs` reads it, `Vst3Gui::load_file` checks the class id and applies it as a state; the Generic tab's "Load preset file..." hands a picked file to the same path as a drop; the window's undo keeps `SavedPluginState::encode` bytes and puts them back through `NativeGui::decode_state` + `load_state`, one path for both formats), context menu), taken by `detach_effect`/
  `detach_instrument` where the format is known; `EffectSlot::from_parts`
  and `TrackHandle::install_instrument` take them, and nothing above
  `plugin_source.rs` downcasts a plugin (`EffectSlot::new`/
  `set_instrument` are the same for a test double). Adoption of a plugin's own param change is `NativeGui::
  adopt_param_value` too. So the app's load, save and undo paths
  (`app_tracks::load_instrument_onto_track`/`load_effect`,
  `app_project_io::source_to_data`/`read_saved_state`, `app_undo`'s
  `SlotSnap::Plugin`) never branch on the format: a new format adds a
  variant to `PluginSource`/`SavedPluginState` with its arms in
  `plugin_source.rs`, its `NativeGui` impl and its `PluginSourceData`
  mapping (`app_project_io::source_from_data`/`source_to_data`).
- **One format registry below the session** (`plugin_format.rs`):
  `formats(Os)` (`current_formats()` for this build), a table of one `FormatSpec` per format (LADSPA off Windows and macOS: absent there, decision 3; CLAP,
  VST3: scan order, and preference order where a plugin comes in two),
  holds what the format-neutral code differs on: the label, the
  `PluginKey` prefix and id rule, scan roots and scan, `plugins_in_file`,
  the bundle binary's
  extension, the facts-line note, whether the plugin has its own GUI (the
  param poll) and, for a catalogue format, a `CatalogueSpec` (the entry's
  ids and globs, the install folder, "loaded", the probe's extensions and
  libraries, staging a data folder's `.so`). A scanned plugin is
  `AnyPluginInfo`, an `Arc<dyn ScannedPlugin>` each host module
  implements for its scan record (path, in-file id, key id, name, vendor,
  version, `HostedKind` (instrument, effect or MIDI effect), bundled, `PluginSource`, hover, features or
  sub-categories, Effects-tab group). `PluginKey`, the scan, the Browser,
  `plugin_facts`, the instrument categories, the catalogue
  (`web_catalog/format.rs`), the archive's plugin names and the probe
  child read these and never name a format. A scan returns a
  `PluginScan`: the plugins plus every library file it could not load
  (`UnloadablePlugin`: format, path, reason; each host's
  `scan_libraries` gathers them as `plugin_library::LibraryScan`'s
  `FailedLibrary`: the loader's error, no entry symbol, a refused init, a
  `.vst3` bundle without a Linux binary, or a quarantined library (web install: Try again; the user's own: Rescan; a missing slot's Rescan and reload checks either),
  `ScanSafety::load`'s `QUARANTINED_REASON`). No load takes a quarantined library into the app
  either (`hosting_of` refuses, the slot keeps a placeholder); sandboxed it loads.
  A new format adds a
  `PluginFormat` variant, its `FormatSpec`, a `ScannedPlugin` impl, its
  `plugin_source.rs` arms (above) and, for the catalogue, a manifest
  field. What still branches: `FormatAliases::alias` (the manifest pairs
  CLAP and VST3 by schema) and the slot constructors that take the
  main-thread half out of a fresh plugin (`EffectSlot::new`,
  `TrackHandle::set_instrument`).

### Audio ports and channels

A plugin's main input, its sidechain (CLAP: the first non-main input; VST3: an aux bus 1) and
its main output meet the track's interleaved stream through one rule, `plugin_channels.rs`,
whatever the format:

| Port | Into the plugin | Out of the plugin |
|---|---|---|
| 1 channel | the mean of stream channels 0 and 1 | to every stream channel |
| 2 or more | channel c from stream channel c; a mono stream feeds 0 and 1; channels the stream lacks are silent | channel c to stream channel c; a mono stream gets the mean of 0 and 1, and so does every stream channel the port lacks |

The mean is over channels 0 and 1 only, so a mono port hears what a stereo one does and the
sandbox's stereo wire carries all of it. An instrument's output is added to the stream
through `add_port_to_stream` instead (left and right times the track's two gains, a mono port
as both, so it follows the pan, the rest of the stream the mean). Each format keeps its own port model: CLAP hands
`process` a buffer for every declared port, `channel_count` as declared (`PortBuffers`, the main
port the one flagged `CLAP_AUDIO_PORT_IS_MAIN`, `port_type` unread: the count is what sizes the
buffers), `constant_mask` 0 on every input and the plugin's on its outputs ignored (the header
makes reading it optional: a constant channel is still filled); VST3 negotiates mono or stereo
buses and keeps its silence flags (`bus_layout.rs`); LADSPA's audio ports are all main. Neither
host asks a plugin for another layout (`clap.audio-ports-config`,
`clap.configurable-audio-ports`): a mono-only plugin runs mono by the rule above.

### Note expressions and release velocity

`Instrument::note_expression_at` (default no-op) carries a placed note's
per-note pan, tuning and pressure to the instrument right after
`note_on_at`, same frame offset and note id. The CLAP host sends
`CLAP_EVENT_NOTE_EXPRESSION` (`CLAP_NOTE_EXPRESSION_PAN` with
`(pan + 1) / 2`, `TUNING` in semitones, `PRESSURE` 0..1), `note_id` -1 like
its note-ons, only on a CLAP-dialect note port (a MIDI-dialect port drops
them). `note_off_at`'s velocity is now the note's release velocity
(`/ 127`; 64 by default) for a placed note or audition, where 0 was sent
before; a live key's note-off still sends 0.
An instrument's queues hold `NOTE_BLOCK_CAPACITY` events plus room for every release
(`note_queue::admit`: a note-off, choke or sustain off still gets in when the block is
full; a refused event is counted). VST3 and
LADSPA ignore expressions. Model and persistence: `docs/session-model.md`,
"Per-note expressions".

### Notes into an effect

An effect with a note port (CLAP) or an active event input (VST3) can take
the notes of another track (`docs/session-model.md`, "Cables carry MIDI").
`Effect::set_notes(&[TapEvent])` is a pre-call like `set_transport`, once per
block before `process` and only for a slot with a MIDI source or notes to
end; no other trait method changed. The slot's `NoteInput` (`note_input.rs`)
delays the source's notes by **the slot's own `slot_late`**, the number the
chain also shifts `set_transport` by and aligns the sidechain to, through a
preallocated cross-block queue (`NOTE_DELAY_CAPACITY` 4096), so audio,
sidechain and notes coincide in the same frame however long the chains are
(the acceptance test is `note_alignment_tests`). Anything that breaks the
line between song and slot (Stop, seek, panic, a source or latency change,
a bypass, a muted, unlistened or unrouted source) empties the queue and the
next call to the plugin begins with note-offs for what it holds (`HeldNotes`;
a dry-bypassed slot is not called, so they wait for its next call). Overflow
of the queue or the block's list drops and counts `midi_events_dropped`.
CLAP: `clap_host/note_events.rs` holds the note, expression and raw-MIDI
conversions the instrument and the effect share; the effect pushes the
notes with its params, before the sleep decision, so a note wakes a sleeping
plugin, and a plugin holding a note does not sleep on a quiet input. VST3:
notes go through the instrument's `EventListObj`; CC, pitch bend and
expressions are not sent to a VST3 effect (it has no controller map).
LADSPA: nothing.

An effect takes notes from the source selected in its MIDI-in list only: another track (a rope
into the owner) or "This track" (the owner's own log, `docs/session-model.md`, "Cables carry MIDI"),
so live keys reach it while the transport is stopped as they reach the track's instruments: through
the track's note log, once. Live keys never go to an effect directly. A dry-frozen track with a
latent MIDI chain delivers its own notes late to an effect, the same gap a frozen routed source has.

The bundled Zuiver also reports through `com.slimphonic.zuiver.readouts` (`ClapZuiverReadouts`:
voiced, heard and output Hz (the pitch moved to, for the audio heard now), held and latched pitch-class masks, 12 linger shares): the host polls
it after each `process`, next to the dynamics meter, into `PluginReadouts::zuiver`
(`ZuiverReadout`, written field by field). A sandboxed Zuiver does not exist (a bundled plugin is
never sandboxed). It answers `CONTINUE_IF_NOT_QUIET` while idle (no key held, no linger, no latch
in a playing song) so the host's sleep rule may rest it; a note wakes it as for any effect.

A plugin's own modulation (`com.slimphonic.param.motion`, the Triadic Synth's LFOs) is polled after
each instrument `process` into `EffectControl::motion`, a second stamped slot beside the heard value
that only drawing reads (`shown_value`): never sent, saved, undone or read back. Effects and
sandboxed plugins are not polled.

### Kinds

A plugin is an instrument, an audio effect or a MIDI effect (`plugin_format::HostedKind`; the
manifest's `PluginKind` and the sandbox link's are other enums). The scan gives
`ScannedPlugin::kind`: CLAP `note-effect` wins over `instrument`; a VST3 is an instrument by
its sub-categories, else an effect (it has no MIDI effect class); LADSPA is always an effect.
Everything that lists, drags, drops, picks or replaces a plugin asks
`PluginPrefs::kind_of` instead: the catalogue's curated kind (a `midi-effect` entry's ids in
each format, `curated_kinds`; a test checks every entry), then the scan's. The user cannot
change it (Bram, 2026-12-21). A MIDI effect is never accepted as an instrument or an
audio effect, nor the other way round.

### Notes out of an effect (MIDI effects)

A track's MIDI effects chain (`TrackHandle::midi_effects`, the engine side in
`docs/audio-engine.md`, "The MIDI effects stage") is an ordinary `EffectChain` whose role is
`effects::EffectRole::Midi`; the role is the chain's, handed to the format's load. Its slots have
no sidechain and no MIDI source, may have no audio output (the buffer is left as it was), and
load kept awake. A MIDI effect's audio output is not heard: the stage's silent scratch takes it
and drops it. Its parameters are automation targets like an audio slot's, read where its notes
are (behind the MIDI slots before it, `slot_input_latency`). After each `process` the stage calls `Effect::take_notes(&mut NoteList)`: the
notes that call sent, with their offsets, into a preallocated list; `has_note_output` says
whether there can be any, and a slot without one passes its input through.
- **CLAP:** `clap.note-ports` is asked for outputs too; `out_events_try_push` reads a per-call
  `OutputContext` (readouts plus the slot's list), and an `IS_LIVE` flag on an out event keeps
  the note live (`src/clap_host/CLAUDE.md`, "Notes out of an effect").
- **VST3:** for the Midi role only, event output bus 0 is switched on and `outputEvents` is a
  `NoteOutListObj`; its notes are never live. An instrument or audio effect keeps event output
  off (`src/vst3_host/CLAUDE.md`).
- **Sandbox:** the load request carries the `EffectRole` and the child sends `take_notes` back
  over the wire, `D` late with the audio ("Sandbox", "Notes out", below).
- **LADSPA:** no notes.

## Slim Meter Bridge (a bundled kind with a pair tap)

`BundledEffectKind::MeterBridge`, found by plugin id (`com.slimphonic.meter_bridge`), panel
`ui/meter_bridge_ui.rs` in the ordinary wrapper window. The plugin passes its main input through and
has a second stereo input, "Compare with", declared as a sidechain port, so the existing sidechain
picker appears on its wrapper bar. Its slot gets a `TapLayout::StereoPair` tap (lanes: main L/R,
second L/R; `docs/audio-engine.md`, "The pair tap"), read by `SpectrumTap::read_pair_since(cursor,
&mut PairSlice)`, which fills reused vectors with the frames after a stamp and puts the stamp to
ask from next in `newest_stamp`; the per-frame drain is `MeterBridge::drain` (`meter_bridge.rs`),
called from `settle_meter_bridges`. `EffectSlot::bridge` exists for this kind only: the saved Follow
flag, the followed reference (runtime) and the readings, which live on the GUI side only: the Tonal
balance spectra and the Stereo readings (analysed only while the panel is shown, `meter_bridge/tonal.rs`,
`stereo.rs`) and the loudness and dynamics figures (`dynamics.rs`: counted every frame the slot exists, one
`loudness::LoudnessMeter` per side; `ui-layout.md` defines each number). A drain reads only the frames after its
cursor, at most the tap's history after a stall, and a gap between cursor and returned frames marks the integrated
figures "incomplete since Reset". The picker for such a slot reads "Follow:
<name>" or "Follow"; picking a row fixes it, a right-click returns to Follow (one `EffectStep::
BridgePick`, which undoes the pick and the flag together). The routing resolves
`EffectSlot::sidechain_pick`, the followed track while following, else the saved pick, so the engine
sees an ordinary sidechain pick.

## Restarts

- **`PluginHost` (`plugin_host.rs`) is the GUI-side host an effect slot and an
  instrument track each own once**: the `NativeGui` main-thread half, the
  GUI-support cache, and the restart, offline-render, state-save and latency calls.
  The audio half stays with its owner behind its `AudioMutex`; a restart or a
  save takes that mutex as a parameter, so the host is not generic over it.
  What a restart stores (the slot's sidechain and note-port flags, a track's
  latency) stays on the owner (`plugin_host::settled` reads the report).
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
  latency does once they pause), one status line per such episode; the
  last refused request is owed: the per-frame pass (`NativeGui::
  raise_owed_restart`, `RestartLimiter::owed`; in a sandbox the child's
  own `tick`) restarts the plugin once it has been quiet; a
  successful restart says "<plugin> restarted." in the status bar, at
  most every 2 s (`RESTART_NOTICE_INTERVAL`); a refused activate
  leaves it inactive, never called from the audio thread, with a
  status line. The limiter (`RestartLimiter::admit_or_report`), the
  notice and the counter are the same for both formats.

## Missing plugins

An installed plugin is never missing: before an open, undo or redo loads a saved plugin whose
path does not hold it, `installed_source` (`app_missing.rs`) swaps in the scanned copy with the
same format and id (LADSPA: file name and index, when only one fits).

A plugin that is not found or fails to start is kept, not dropped
(`missing_plugin.rs`). Created on a project load and an undo or redo restore by the one
`install_snapshot` (an open builds its snapshot from the pieces, `app_project_io/snap_build.rs`;
the pending loads and `restore_chain` are there); an effect is loaded by the one
`load_restored_effect` in both (safe mode, one-core plugins; the `LoadHow` the caller gives:
an open writes the saved values over the state, an undo only without a usable state). What
failed comes back as `InstallProblem`s: an open writes them as load warnings
(`warn_install_problems`; a missing plugin only to stderr, save in safe mode: the open lists
those in `ui/missing_plugins_dialog.rs`), an undo, redo or Retry as a Status line (`say_install_problem`); a user's own pick
or a "Reload plugin" that fails still just says so. An instrument is
`InstrumentSlot::Missing { plugin, sample_path }` (silent; `handle()` is `None`,
so a site that means "a plugin is here" matches it explicitly); an effect is an
`EffectSlot` with `missing: Some(..)`, built by `EffectSlot::new_missing`
(`NoopEffect`, no controls, latency 0: audio passes through). Both save from the
`MissingPlugin` (the state blob byte for byte) and undo
captures `missing.saved`. Automation targets and controller links on it stay
(`resolve_target` does not look at the controls) and write nothing
(`control_of` finds no control). Freeze, Refreeze and Bake are refused
(`refuse_for_missing_plugin`, which also refuses a sandboxed effect whose
child died: "Reverb crashed"); a frozen track keeps playing its file.

## Render mode (Export's "High-quality render")

`app_export::prepare_render` switches every hosted plugin to offline mode
before an Export render and `restore_after_render` back after it (CLAP
`clap.render`, VST3 `kOffline` through the restart cycle; a CLAP plugin
with `has_hard_realtime_requirement` stays real time and the render is
paced at 1x). A plugin that changes its latency for the render asks for a
restart; both switches then service pending restarts at once
(`finish_pending_restarts`, the per-frame pass looped for up to
`RESTART_WAIT`, 1 s), so delay compensation and the Export trim see the
render-time latency. One still restarting is named in the Export footer
(after: the Status bar) and the render goes on. Our own plugins opt in
with `clap_plugin_support::render` (`Instance::render_ext`,
`RenderMode::is_offline` read at activation, a restart asked when the mode
changes while active): Saturation runs 4x instead of 2x, Drum Kit's Warmth, the Transient Shaper's Drive and Clip and the Delay's
feedback clip 2x (`waveshaping::OfflineOversampler2x`, 63 taps, 31
samples); the rule is in `plugins/CLAUDE.md`.

## Sleeping plugins

A plugin that says it needn't be processed is left asleep until
something new arrives for it (Bram, 2026-10-17; VST3 too since
2026-10-18). `plugin_sleep.rs` holds the format-neutral
rules (`SleepTracker`, pure, tested on its own): `Continue` never sleeps;
`Sleep` sleeps once the block's input is quiet (an effect's audio, an
instrument's notes and MIDI); `ContinueIfNotQuiet` once input and output
were quiet, a peak at or under `QUIET_PEAK` (-120 dBFS), for
`QUIET_SECONDS` (1.0 s, for every format) in a row; `Tail(n)` once the input has been quiet
for `n` frames and the output is quiet this block (an infinite tail
never; `TAIL` from a plugin without `clap.tail` counts as
`ContinueIfNotQuiet`). Whatever the hint, a plugin stays awake
`QUIET_SECONDS` after it was woken or made, so a param ramp or a knob drag
on an idle plugin costs one stop and start per window, not per block, and
short glides settle; every wake starts the quiet count over. An
instrument holding a note (`HeldNotes`: note-ons not yet followed by their
note-off, emptied by a choke, a reset or CC 120/123) never sleeps on
`ContinueIfNotQuiet` or `Tail`, since a held note may be silent a while
and nothing would wake it; an explicit `Sleep` is the plugin's word. The
audio half measures
the block only when the status needs it, so a plugin that always
continues costs no scan. `PluginLifecycle` keeps an asleep plugin
"processing" for the gate, with its own `asleep` flag: `sleep_here`/
`wake_here` call the format's stop and start on the audio thread, and
every other stop (a restart's suspend, a reactivation, the drop) skips
the format's call for a plugin already stopped that way. A refused wake
shuts the gate as a refused reactivation does. `PluginReadouts::is_asleep`
is what the CPU popup shows as "sleeping", only for a plugin the engine
would process (not on a muted track or a slot bypassed dry, where the flag
is stale). `steady_time` counts on through a sleep, not through a mute or
a dry bypass (the plugin isn't called then), so a plugin catching up on a
sleep from it (`SleepGap`) doesn't catch up on those. CLAP's side: `clap_host/
sleep.rs`, in `src/clap_host/CLAUDE.md`.

Silence sleep (2026-10-24, the Six Sines investigation): a CLAP *instrument*
answering plain `CONTINUE` is treated as `ContinueIfNotQuiet` while its block
carried no event at all (no note, MIDI, parameter change) and no note is held, so
a plugin that renders ~100 us of silence per block forever (Six Sines) sleeps after
`QUIET_SECONDS` of silence and wakes on the usual events. This departs from the
CLAP contract, where `CONTINUE` means "keep going": a free-running state (an LFO,
a drone, a self-oscillating filter) does not advance while the plugin sleeps and
starts over at the wake. The per-plugin "May be put to sleep" switch
(`keep_awake`) is the escape hatch. Effects keep the plugin's own status. The
sleeping instrument no longer pays the per-block parameter scan: see the
mirror's dirty flag, below.

The host does not offer the draft `clap.scratch-memory` (dropped 2026-10-29).
`clap.thread-check`'s `is_audio_thread` is true only inside `lock::as_audio_thread` (the
callback, graph workers, the audio-role thread, a thread-pool task, a GUI-thread restart
stand-in), never on a plugin's own threads. Every host
callback the plugin makes that the GUI may care about (`request_flush`,
`request_callback`, `request_restart`, `params.rescan`, `request_process`) is
counted in `PluginReadouts::host_calls` (relaxed `fetch_add`, any thread); the
wrapper's facts line turns the counts into per-second rates once a second, shown
only while any is non-zero ("host calls/s: flush 0, callback 2, ...").

VST3 (`vst3_host/sleep.rs`) has no process status, so the hint comes from
`IAudioProcessor::getTailSamples`, read on the main thread at every
(re)activation and restart cycle (`Vst3Core::tail_samples`):
`kInfiniteTail` is `Continue`; an effect's finite tail n > 0 is `Tail(n)`;
`kNoTail`, and every instrument whatever its tail, `ContinueIfNotQuiet`.
JUCE answers `kNoTail` for its default tail of 0 seconds, synths with a
release included, and never sets output silence flags, so the measured
quiet decides; the output `silenceFlags` stay unread. A held note and a
declared event output bus (its events would stop too; the host switches event
output on only for a MIDI effects chain's slot, which is kept awake anyway) keep it `Continue`. Sleeping is only skipping
`process`: never `setProcessing(false)`, which JUCE answers with a
`reset()`, so the lifecycle's `asleep` flag is CLAP's alone and the audio
half keeps its own. It wakes for a note or a CC/pitch-bend point, a param
change, an effect's input or sidechain above `QUIET_PEAK`, and a transport
change (play, record, tempo, meter); VST3 has no `request_process` or
flush request. Asleep, an effect outputs silence and an instrument adds
nothing; a zero-sample param flush (bypass, save) still reaches it.

The wrapper's Generic tab has a per-plugin-type "May be put to sleep when
silent" checkbox (`PluginPrefs::may_sleep`, default on, saved at once under
the plugin's key as `plugin_never_sleep`). Off, the instance's
`PluginReadouts::keep_awake` is set (`set_may_sleep`, also at load from the
prefs); both hosts' `after_block` then hand `may_sleep_after` a `Continue`
hint (one relaxed load per block) and a plugin already asleep wakes in its
next block.

## Parameter sync: plugin-side changes

Part of the automation design (`docs/session-model.md`, "Automation"):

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
  values go out again next block.
  `queue_pending` walks the params only after taking the mirror's dirty
  flag, so a block with nothing written costs one swap. The flag lives
  inside the controls' `AtomicF32` (`attach_dirty`, done by
  `ParamMirror::with_gestures`): `set`, `swap` and a successful
  `compare_exchange` raise it, as does a gesture edge
  (`EffectControl::set_user_controlled`) and `discard`, so no writer
  (knob, panel, link, automation, undo, preset) has a duty to remember it.
  A value that comes FROM the plugin does not raise it (`resync`,
  `set_delivered`, `set_unmarked`, `compare_exchange_unmarked` in
  adoption). A walk also runs every `FULL_SCAN_INTERVAL_BLOCKS` (128)
  blocks regardless: a net under a writer that bypasses the atomic, not a
  licence to. A read in between,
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

## Native GUI scale

A plugin's own GUI is created at a scale: Auto, the default, is the
wrapper window's display scale (`pixels_per_point`); the wrapper bar's
scale pill (`effects_ui::gui_scale_pill`, every tab of a plugin with a native GUI) offers 100,
125 and 150 % instead, remembered per plugin as an app setting
(`PluginPrefs::gui_scale`, `plugin_gui_scales` in the settings file, never
the project). The scale goes to CLAP `set_scale` and VST3
`setContentScaleFactor` at creation; sizes stay physical pixels, so the
wrapper still converts them with its own scale. A pick destroys the GUI and
creates it again after the recreate cooldown, not a live rescale: plugins
answer a live scale unevenly (a JUCE editor lays out only on the host's
`onSize`, DPF applies `set_scale` late). A hosted JUCE editor on Linux
follows only the host's scale, so plain JUCE plugins (RipplerX) want Auto;
Surge XT adds its own first-run auto zoom on top of ours, so it opens too
big at 1.5 on Auto: 100 % is the choice for it.

A plugin that declines the scale (CLAP `set_scale` answers false; a VST3
view without `IPlugViewContentScaleSupport`) but can resize is sized
instead: at creation, natural size times the scale goes through the same
`adjust_size`/`set_size` (`checkSizeConstraint`/`onSize`) rule as any resize
and the applied size is the one reported (`scale_fallback_applied`; the scale
pill's hover says so). One that can neither stays at 1x; a fixed-size CLAP GUI
is never sent `set_size` (Odin 2 aborts on it). Floating CLAP windows are
not sized by the host, so they get no fallback.

A fresh native GUI is docked and mapped (the companion window) before the plugin's
`set_parent`: baseview reads its ancestors' mapped state once, at window creation, and a
companion mapped afterwards can be missed, so the plugin never draws. A re-show maps a frame after the re-dock for the same reason.

## Keys in a native GUI

A docked GUI's companion window grabs keys from it, over X11 or with a message hook on Windows (`embedded_gui::KeyGrab`):
Ctrl+Space always (the transport); bare Space and the letters, which
play notes (a digit is the plugin's), unless the wrapper's keyboard pill is selected ("typing here", in
instrument and effect wrappers alike), remembered per plugin (`PluginPrefs::keys_to_plugin`,
`plugin_keys_to_plugin` in the settings file, never the project); an effect's grabbed letters
play the focus track, as the computer keyboard does in the main window. A grabbed key is
offered to the plugin first (`NativeGui::key_event`: VST3 `onKeyDown`/`onKeyUp`, CLAP has
no key API) and the DAW acts only on a press the plugin did not consume (`KeyRouter`).

## The hosting abstractions and modules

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

- `plugin_source.rs` (`PluginSource`, `SavedPluginState`, `Instantiated`:
  which plugin a slot holds, its saved state, and loading it with that state,
  the one place the app's load/save/undo paths reach a format; see "The formats" above)
- `plugin_format.rs` (`PluginFormat`, the `FORMATS` registry,
  `ScannedPlugin`/`AnyPluginInfo`, `scan_all_plugins`; see "The formats" above)
- `plugin_key.rs` (`PluginKey { format, id }`: `clap:<id>`, `vst3:<hex>` or
  `ladspa:<UniqueID>`, the one parser/printer (each id rule a `FormatSpec`'s)
  and `AnyPluginInfo::key()`, what the visibility settings and the catalogue's
  hidden list name a plugin by; also the one VST3 class-id hex function)
- `plugin_prefs.rs` (`PluginPrefs`, the one per-plugin preference store
  `WebCatalog::prefs` holds: visibility,
  `hidden_by`/`partition_hidden`/`set_hidden`, and
  `category_of`/`set_category`, and the native-GUI scale
  `gui_scale`/`set_gui_scale` (see "Native GUI scale"), and the wrapper's
  keyboard pill `keys_to_plugin`/`set_keys_to_plugin`, all saved through one
  `settings::save_plugin_prefs` (`hidden_plugins`, `unhidden_plugins`,
  `plugin_categories`, `plugin_gui_scales`, `plugin_keys_to_plugin`); every map is looked up by the plugin's own key, then
  its `FormatAliases` alias, so a setting on a VST3 row holds once its CLAP is
  listed)
- `plugin_category.rs` (`PluginCategory`, the Instruments tab's ten groups;
  `from_metadata` over CLAP features and VST3 sub-categories; `resolve`:
  override, curated row, metadata, Other; pure, resolved per frame)
- `plugin_lifecycle.rs` (`PluginLifecycle`, the inactive/active/processing
  flags and the audio half's one gate `may_call_plugin`; CLAP and VST3 both
  ask it before `process`, a flush or `reset`, so a plugin a refused
  reactivation left inactive is passed dry or silent; plus `asleep`, see
  "Sleeping plugins")
- `plugin_sleep.rs` (`SleepTracker`, `SleepHint`, `TransportKey`: when a
  plugin may sleep and what in the transport wakes it; see "Sleeping
  plugins")
- `plugin_restart.rs` (`RestartHandshake<H>`, the suspend handshake both
  formats' restarts run on: `audio_gate` first on every audio-half path, `run`
  the main-thread driver with the stand-in take-over; `RestartLimiter` with
  `admit_or_report`; each format brings only its cycle, see "Restarts" above)
- `transport_fields.rs` (`TransportInfo::musical_fields`: bar number/start,
  loop range, flags, playhead samples and frame clock for one block, the one
  source CLAP's transport event and VST3's process context read;
  allocation-free)
- `param_mirror.rs` (`ParamMirror`, the per-block param delivery both plugin
  hosts share; see "Parameter sync" above)
- `plugin_callback_guard.rs` (`ThreadGate`: the main-thread check for a host
  callback, one static non-allocating warning per callback; `CallbackGuard`,
  the owned rule a VST3 host object carries, with `log_once`; `guarded` adding
  `ffi_guard`, accepting or refusing an off-thread call (`OffMainThread`);
  `OnceSet`; used by the CLAP and VST3 run-loop callbacks and every VST3 host
  object)
- `plugin_library.rs` (every plugin library is opened through it, bound
  eagerly; CLAP and VST3 never unload one; `plugins_under` is the folder walk of both
  scans: a root and its plain subfolders three deep, following no link to a folder and
  walking no bundle; `bundle_binaries` is the one answer
  to "the binary inside a `*.clap`/`*.vst3` bundle directory", the bundle root
  then the per-OS folder of `bundle_binary` (Linux `Contents/x86_64-linux/`, the one table of that fact), for both scans, the install probe and "is it
  loaded"; `lock_module_entry`, the one process-wide, reentrant module entry
  lock every format takes around entering a library, creating an instance and
  tearing one down (CLAP `destroy`, VST3 `terminate`, LADSPA `cleanup`; never
  around an editor view; the JUCE message-thread lesson,
  `live_surge_xt_{vst3,clap}_load_racing_the_last_drop_never_hangs`, and
  `lifecycle_tests::creates_and_destroys_on_several_threads_never_overlap`);
  `PerLibrary<T>`, what a format makes once per library under that lock: CLAP
  `init` + factory (`clap_host::open_library`), VST3 `ModuleEntry` + factory +
  host context (`module::open_module`), an LV2 library's descriptors next;
  `note_kept_open`/`is_kept_open`, "is it loaded" for CLAP and VST3 alike;
  `ScanCache`, a format's scan kept for the process, and between runs for CLAP and VST3:
  `KnownLibraries` saves the plugins each opened library held in
  `settings::state_dir()/plugin-scan-{clap,vst3}.json`. Every start walks the folders and opens
  only a file whose path, modified time or size differs (for a bundle the binary inside, not the
  folder, and not its `moduleinfo.json`). A failure is not remembered, since its cause can lie
  outside the file (a missing system library): that file is tried again at every scan. Accepted
  limits, until the Rescan pill: a file replaced by one of the same size and modified time is not
  noticed, and a listing that depends on things outside the file (a shell or bridge whose set of
  plugins grows) stays as saved. Derived data: a missing, damaged or other build's file (it
  carries the executable's own time and size, so every relink of the app is one full scan) is a
  full scan, a damaged one logged. The Rescan pill in Manage plugins deletes it and opens
  everything (`Rescan::Everything`); every other rescan (an install, "Try again", "Rescan and
  reload") opens what a start would. A quarantined library is never answered from it.
  One log line per scan: "plugin scan: N files, M opened")
- `plugin_run_loop.rs` (`RunLoop`, the timers and fds a hosted plugin hooks
  into, both formats; see `src/clap_host/CLAUDE.md`)
- `fd_waker.rs` (the process-wide thread that wakes the GUI for a ready fd)
- `audio_role.rs` (`run_as_audio_role`: a plugin's `[audio-thread]` call made
  on a helper thread while nothing processes that plugin, such as at load, at
  teardown or with no stream)
- `thread_pool.rs` (the host side of `clap.thread-pool`, see the root `CLAUDE.md`, "Architecture", for why its workers are raised to the same real-time priority the
  callback thread itself uses; the same workers run the mixer's parallel track
  graph, `src/audio/CLAUDE.md`, "The parallel track graph". A plugin's
  `request_exec` outside a graph run wakes the workers for its job as before;
  during one it runs its tasks inline on the calling thread, which CLAP allows)
- **Keep on one core**: a plugin that assumes one audio thread or keeps
  thread-locals renders on the callback thread only, never on a graph worker:
  the built-in `app_tracks::KEEP_ON_ONE_CORE` (empty so far; add one only with a
  note on what breaks) or the user's checkbox on the wrapper's Generic tab, saved
  per plugin (`PluginPrefs::keeps_on_one_core`, settings key
  `plugin_keep_on_one_core`).
- **Sandbox**: `PluginPrefs::sandboxed`, settings key `plugin_sandboxed`, off by default, per
  plugin like Keep on one core; `plugin_sandbox::hosting_for` reads it. The user turns it on
  with the Generic tab's "Crash protection (sandbox)" checkbox (third-party plugins only),
  which saves the pref and reloads that one slot (`apply_crash_protection_pick`); other
  instances switch at their next load. A crash the next start attributes to a third-party
  plugin turns it on too (§13, the crash record). What it does: "Sandbox" below.

## Sandbox

A plugin the user sends out of process (the pref above; never a bundled plugin, which tests
alone force out with `Policy::IncludeBundled`) runs in a host child of its own: our binary
under `SLIMPHONIC_PLUGIN_HOST`, killed and reaped when its proxy drops, and killed by the
kernel when the GUI thread that spawned it ends. The plan is `plans/20261112.PluginSandbox.md`.

- **Load.** `app_tracks::instantiate_effect_slot` and `try_load_instrument_onto_track`, the
  funnels for adding, reloading, undo and project load, ask `hosting_for` (`hosting_of`) and
  call `plugin_sandbox::instantiate_effect` / `instantiate_instrument`. The sandboxed arm starts
  a child and sends `Request::Instantiate` (the kind, source, sample rate, most frames per call,
  channels, the encoded state); the child runs the same `PluginSource::instantiate_effect` (or
  `_instrument`) on its main thread, publishes the plugin's latency, sidechain port and note
  input in the block (`ChildFacts`, below) and answers with every control's declaration
  (`ControlSpec`), whether it loads presets and whether the state was refused. The slot's
  `PluginFacts` are those: its pickers follow the ports as in-process; the plugin's context
  menu is never offered (Bram, 2026-11-12: dropped under the sandbox).
- **Audio.** `SandboxedEffect::process_with_sidechain` copies the call's input into the shared
  input ring at ring position `w` (the sidechain, when there is one, into the sidechain ring
  beside it), rings the doorbell, and plays the output ring's `[w - D, w - D + n)`
  as far as the child has finished it. `D` starts at the stream's block size (requested, else
  observed, else 1024). It only grows: a call longer than `D` (a JACK quantum changed live) sets
  `D` to its length for the proxy's life and plays its input (not counted: the stream changed, not the child). Frames below `void_until` and frames not back in
  time keep the input in place; the first `D`, the frames in flight at a `reset()` (also
  sent as the next job's reset flag: a Stop's panic pass and the start of every render, so a
  Stop cuts what is in flight rather than playing it out, as the in-process reset cuts a tail;
  `reactivate`, a sample-rate change, does the same) and after a `deliver_pending_params()` (a
  slot skipped for a bypass, a disabled chain, a mute or a freeze, so un-doing any of them
  never plays audio from before the gap), and a call the full rings refused are void. The audio half allocates, locks and waits on
  nothing, except in a block with no deadline (below). A stream that is not stereo (cpal opens another channel count when the device offers
  no stereo format) is mapped onto the wire's stereo as `plugin_channels` maps it onto a
  stereo port: channels 0 and 1 in (0 twice when mono), left and right back to them and their
  mean to the rest, or to a mono stream.
- **Exactness.** Each job carries what the chain handed the effect before the call, and the
  child replays it in the in-process order: `set_transport` (the slot's delayed copy, a
  `#[repr(C)]` `TransportInfo` in the descriptor), `set_notes` (the events, as plain
  `WireEvent`s, in the ring of notes, a range per job), then `process_with_sidechain`, one call
  of the same frames. A mid-call loop wrap or tempo segment needs nothing more: it reaches a
  plugin inside the transport (loop range, `tempo_inc`) and the events' offsets. So the output
  is the in-process output `D` frames late, bit for bit, at any call size. A ring of notes
  without room for a call's events (`IN_EVENTS`, four blocks' worth) takes the full-ring path:
  nothing posted, counted as a skipped call, its frames and notes void. A refused call (either
  ring) flags the next job that goes through `JOB_DISCONTINUITY`: the child resets the plugin and
  sends a note-off, at the job's first frame, for every note it holds (a `HeldNotes` the child
  keeps from the notes it replays, as `ClapEffect` keeps its own), so a note-off lost in the gap
  leaves no note hanging. Values need no snapshot: a refused walk's values stay pending, so that
  job carries every one that moved, and a reset keeps a plugin's values; nothing in-process keeps
  an effect's controller or pitch-bend state, so none is re-sent. A job posted but finished late
  is no gap: its notes reach the plugin, only its audio plays as input.
- **Instruments.** `SandboxedInstrument` runs the same `Pipeline`: its event calls
  (`note_on_at`, `note_off_at`, `note_expression_at`, `control_change_at`, `pitch_bend_at`, with
  their offsets, channels and `live` flags) are queued as `WireEvent`s under the in-process
  instrument's admission rule (`note_queue::admit`, refusals counted), and `render` posts them
  with the transport and silence as the call's input; the child replays them in order
  (`TapEvent::replay`) and renders at unity into that silence, and the proxy adds what came back
  `D` frames later into the track at the call's gains, mapped as `ClapInstrument` maps stereo onto
  the stream. Void frames, and every frame once the child is dead, add silence. `reset` drops the
  queued events but note-offs, as in-process, then voids; the child's instrument ends its own
  notes in its reset, and after a gap the child also ends every note it holds (`HeldNotes`).
  `take_dropped_events`, which the audio thread calls after `render`, adds the proxy's refusals to
  the child's count (`Wire::dropped_events`: the hosted instrument's own and note-out overflow).
  `param_cells` are the app's controls' cells, so automation writes the values the walk sends.
  The track's instrument latency is `SandboxedGui`'s L + D, so delay compensation lines the track
  up. A sample (the bundled Sampler's, never sandboxed outside tests) is not forwarded.
- **Notes out.** An effect's notes go back from its own `Effect::take_notes` after each call
  (a CLAP note output port, a VST3 MIDI effect's event output: the load request carries the
  slot's `EffectRole`, so the child loads a VST3 plugin on a MIDI chain with event output 0 on);
  an instrument's through the `PluginReadouts::note_out` sink the child sets at the load
  (`notes_to_app`: every CLAP `out_events` note and MIDI event, `tap_of_output_event`). Either
  way each goes into the ring of notes coming back, stamped with its output frame (the call's
  first frame plus its offset), live only when the plugin flagged it (`IS_LIVE`; VST3 never).
  The proxy, after reading a call's output, takes the notes with frames before what it played
  back; one with a void or late frame is dropped with its audio, the rest wait, offset into
  that call, for `Pipeline::take_output_events`: `D` frames after the input that made them, as
  the audio, so the slot's latency (L + D) compensates them too. `SandboxedEffect::take_notes`
  hands them to a MIDI effects chain and `has_note_output` is the child's `ChildFacts`
  (published at the load and after each restart). A note handed back and still held is ended
  (a note-off at the first lost frame) when frames come back void or late, since its off may
  have gone with them; a dead child's first call ends them at frame 0 and passes that call's
  notes through, and from then on the slot has no note output, so the chain passes notes
  through until Restart builds a new instance. A sandboxed note effect hears no song swing
  (`withhold_song_swing`).
- **Latency and offline.** The slot's latency is the plugin's own plus `D`
  (`SandboxedGui::query_latency`; a grown `D` republishes through `latency_if_due`), so delay
  compensation lines a sandboxed effect up exactly as any latent plugin, and Export, Freeze and
  Bake trim it off as they trim any latency. In a block with no deadline
  (`TransportInfo::offline`: a render, or JACK freewheel) the proxy waits on the result bell
  until the child has finished every frame it reads (`wait_done_end`), so a render is exact; a
  child silent for 2 s leaves those frames as input and names the plugin to the render thread
  (`audio::note_stalled_plugin`), whose sink fails the render: "Saturation stopped answering."
  Every render starts with a reset, which voids what was in flight. Export's mode switch
  (`set_render_offline`) is forwarded (`Request::RenderOffline`); a plugin that asks for a
  restart for the new mode is restarted in the child before it answers, as Export runs pending
  restarts in-process (`finish_pending_restarts`), and the switch hands that report back
  (`RenderSwitch::restart`), so the slot has the offline latency plus `D` before the render. A `D`
  that grows inside a render (a render block longer than any live call the proxy saw) moves the
  output after the trims were read.
- **Parameters in.** Each call the proxy walks the controls as an in-process audio half does
  (`ParamMirror::queue_pending` over the slot's controls, `delivered` meaning "last posted") and
  posts what moved in the job, a range of the ring of parameter values: a value, a heard value
  or a gesture edge. A heard value (an Add or Multiply lane's) goes out in every job whose block
  the lane stamps, moved or not (`ParamMirror::for_each_heard`), with the control's own value
  when that moved meanwhile (`ParamLink::child_values`), and the child stamps it with the job's
  block serial: the child's stamps are the app's, block for block, so its `is_adjusted` rules
  hold and a lane's end (deleted, a Stop, a missed lock) falls back to the same value on the
  same block. The child writes them into its own controls
  before replaying the job, and the hosted effect's own `ParamMirror`, the only one facing the
  plugin, delivers them sample-accurately: the plugin hears a value on the same call as
  in-process. A job that finds the hosted effect locked (the load's swap, a render-mode switch
  taking the plugin over) waits for it rather than lose its values and notes. A slot that skips `process` posts the values alone in a job of no frames
  (`JOB_FLUSH_ONLY`, `deliver_pending_params` in the child), and so does `flush_params_offline`,
  which then waits for it. A ring without room takes the full-ring path; the walk's values stay
  pending (`ParamMirror::discard`).
- **Edits out.** Between requests (every 20 ms) the child's main thread does for the plugin
  what the app's per-frame pass does in-process (`service_attention`, `tick`, a CLAP params
  rescan, `adopt_plugin_edits`, the dirty params' `adopt_param_value` and a slow sweep), against
  its own controls; then every control whose value or gesture moved without the app sending it
  is reported in the edit ring, tagged with the newest job applied. `SandboxedGui`, the slot's
  `NativeGui`, drains it in `adopt_plugin_edits`: an edit tagged older than a value the app sent
  that control since is dropped (the app's write wins); a gesture edge moves the control's
  (`set_user_controlled`); a value on a control an automation adjusts becomes its base
  (`adopt_plugin_edit`); any other value waits for the poll's `adopt_param_value`, which adopts
  it by `adopt_plugin_param_value` against what was last posted. So the wrapper, automation
  touches and the poll treat a sandboxed plugin's edit as an in-process one; a CLAP plugin's own
  gestures, as in-process, only mark its value events, and no plugin-GUI edit is an app undo
  step (`param_undo.rs`). After a rescan or a restart the child reports `EDIT_CONTROLS` and the
  app asks for the controls again (`Request::Controls`) and re-declares each in place
  (`ControlSpec::apply_to`). The list itself never changes, as in-process: a CLAP plugin's ids
  are fixed while it is active, and a VST3 whose count moved is reloaded with the list kept.
- **Main-thread rows and restarts.** Nothing the app asks every frame waits on the child's main
  thread, so one busy in the plugin's GUI code for seconds costs the app no frame (and is not
  killed: the hang check watches the jobs, which its audio thread keeps finishing). `pump`,
  `service_attention` and the plugin's own `tick` are the child's; the child's main thread
  publishes what the app reads in one packed word of the block (`ChildFacts`, `publish_facts`):
  the plugin's latency (at the load, after every `latency_if_due` that changed it, a render
  switch and a restart), its sidechain port and note input (`has_note_input`), and the restarts
  it ran with the last one's report. A restart runs in the child as in-process
  (`Kept::restart`: `NativeGui::service_restart` through `RestartHandshake`, the job loop's
  finished jobs, `Block::heartbeat`, standing in for the callback's heartbeat: while jobs come
  the plugin stops itself at its next job, else the main thread stands in under the lock), so
  meanwhile the effect plays dry and the instrument is silent, `D` late. The app's
  `SandboxedGui::tick` sees the count move and raises `ATTENTION_RESTART` on the slot's
  readouts; the per-frame pass then asks `service_restart`, which hands the report over once
  with the latency the slot keeps (the plugin's plus `D`; a refusal reads as 0 to the slot, and
  the next `latency_if_due` puts `D` back) and counts it in `plugin_restarts` as any restart.
  `set_track_info` (every frame) is sent as `Request::TrackInfo`, with no reply, only when it
  changed (`OwnedTrackInfo::matches`) and only while the socket has room
  (`Channel::writable`: each small unread message takes a whole socket buffer, so a few hundred
  fill it); a child too busy to read is told the newest info on a later frame. The child's own
  half tells the plugin (`clap.track-info`, VST3 `IInfoListener`).
- **Readouts.** After each job with frames the child sends back the hosted plugin's
  `PluginReadouts` a panel reads of any plugin (`WireReadouts`): the dynamics meter (gain
  reduction, input level, makeup) and the process-failed and asleep flags, stamped with the
  job's last frame. The proxy, after reading a call's output, writes the newest one whose frame
  it has played into the slot's readouts: they show `D` late, with the audio they belong to,
  and the slot's gain trace (`push_gain`) follows as in-process. Plain atomics both sides; a
  ring of one record per job (`JOBS`) never fills. The bundled plugins' own readouts (the
  Sampler's playhead, Luthier, the envelope phase) are not carried: a bundled plugin is never
  sandboxed.
- **Saving.** `await_param_delivery` waits, while the callback runs, until a job walked after it
  was posted. `save_state` sends `SaveState { after: posted }`; the child saves once that job is
  done, so the state holds every value the app sent. A reply not back within 2 s, a child that
  dies meanwhile, or a refused or unreadable one gives the last good state, so `save_state`
  never answers `None` for a plugin with state. That cache is the given state at a load (a
  project open, an undo, Restart), else the child's own right after it, then every successful
  save; a project save, an autosave and an undo capture (`EffectSlot::save_state`, all through
  `SandboxedGui::save_state`) each refresh it. A late reply is read past by its number.
- **Requests that wait, and what comes unasked.** The kept CLAP features are `NativeGui`
  methods, so no caller downcasts (`source_audit::clap_downcasts_stay_where_they_are_allowed`):
  `note_names` (the piano roll's key column, `TrackHandle::note_names_cached`), `init_state`,
  `load_state` and `note_user_state_load` (the preset bar, `InstrumentPresetHost`; the app's
  undo of an instrument's state). In the child: the note names go with the load (`Loaded`) and
  again, unasked, whenever `note_names_changed` (a state load, the plugin's `clap.note-name`
  `changed`), read by `Host::poll` each frame; `init_state` is the load's. `load_state` sends
  `LoadState { after: posted }`: the child waits for the jobs posted before, loads, and counts
  every control's new value as the app's (so none comes back as the plugin's edit); the reply
  carries the values, which the app's controls take (`ParamMirror::resync`, as in-process), and
  the plugin's edits from before the load are dropped. `load_file` (a file dropped on the
  window, `plugin_file_drop`) sends `LoadFile { after: posted, path }` the same way: the child
  checks the file against the plugin's preset discovery, hands it to `clap.preset-load` when it is the plugin's own, and answers `FileLoaded` with what it made
  of it and, after a load, the values, taken as `LoadState`'s. A sandboxed plugin's own state change
  (`mark_dirty`, `setDirty`; CLAP and VST3, effects and instruments) marks the project unsaved as
  in-process: the child pushes `StateDirty` unasked, at most once a tick, when its readouts'
  `state_dirty_epoch` moved, and `SandboxedGui::tick` marks the slot's readouts; a mark made
  while the child loaded a state never counted there. `note_user_state_load` marks the slot's
  own readouts dirty, which the unsaved check reads. `param_text` asks once per value
  (`ParamTextCache`), `param_value_from_text` each time. The "May be put to sleep" choice the
  app sets on the slot's readouts goes to the child's on a change (`MaySleep`, no reply). The
  dropped CLAP features find no `ClapMainThread` behind a sandboxed plugin: no indications are
  sent, no context menu is offered (`PluginFacts::context_menu_supported` false, the
  instrument's `with_clap_main_thread` `None`), no voice-info line, no mini curve (zero height),
  no `clap.undo` events.
- **Not responding.** A request unanswered within 2 s gives its fallback (no text, no value,
  the last good state, the switch undone, the controls re-declared later) and leaves the child
  not responding (`Host::request`): every request after answers at once with its fallback, and
  a value text is not cached meanwhile. Each frame's `poll` pings it, one ping out at a time
  and at most one a second; its `Pong` clears it. The wrapper bar shows "⚠ Reverb not
  responding" (`missing_plugin_ui::not_responding_notice`, `NativeGui::not_responding`). The
  child is not killed for it: its audio may be fine, and Reload plugin is the kill.
- **Failure.** Each frame's `tick` on `SandboxedGui` runs `Host::check`, which looks once a
  second (`CHECK_INTERVAL`, on the monotonic clock): a child that has exited (`try_wait`) is
  `Crashed`; one with jobs pending whose `done_seq` has not moved for two checks in a row is
  killed (SIGKILL) and `StoppedResponding`, 2 to 3 s after its last finished job (jobs, not
  `done_end`: a skipped slot's parameter jobs finish without frames). A request
  (load, save, controls, render switch) starts the watch over when it ends, since the child may
  hold its jobs for one. Either failure marks the block dead (`Wire::mark_dead`): every wait on
  the child ends at once, the proxy posts nothing and plays its input, and a render or freewheel
  block names the plugin at once (`note_stalled_plugin`) instead of after 2 s. The slot keeps its
  latency (L + D), `save_state` answers the last good state without asking, and
  `NativeGui::failure` (`PluginHost::failure`) is what the look reads ("⚠ Reverb crashed —" and
  Restart, in the slot and the wrapper bar: `missing_plugin_ui::failed_notice`; for an instrument
  a ⚠ on the track's name pill, whose hover says so, and the notice in its wrapper bar). Restart
  is `MissingAction::Restart`, the wrapper's "Reload plugin" (`reload_effect`,
  `reload_instrument`): same slot id, automation, links and editor, from the last good state,
  back in a child since the pref is unchanged. A crashed instrument is silent, and
  `refuse_for_missing_plugin` refuses Freeze and Bake for it as for a crashed slot. The per-frame
  `service_plugin_callbacks` takes each slot's and each instrument's `take_child_news`: frames played as input
  because the live child was late go into `sandbox_late_frames` and calls not posted into
  `sandbox_skipped_calls` (both in `dropout_total` and the `[smoke]` line; priming, a reset,
  `D` growing and a dead child's slot are not counted, so a crashed slot left alone does not
  bury real losses), and the failure, once, into the Status bar: "Reverb crashed; it
  now plays dry. Restart it from its slot." ("Synth crashed; it is now silent. Restart it from
  its editor window." for an instrument). The probe's fault parameters (Crash, Hang, Stall)
  act only inside a host child; a test child turns its core dumps off.
- **The plugin's window.** It lives in the child, docked in the wrapper as an in-process one:
  the wrapper keeps its companion window, the 60 s hidden-window rule and the recreate cooldown
  unchanged (`ui/effects_ui/native_gui_service.rs`), and `embed` hands the companion's X11 id to
  the child, whose own `NativeGui::embed` parents the plugin's window into it (X11 lets another
  client's window be parented, as the web child's page is). `SandboxedGui` answers the wrapper's
  every-frame rows from `ChildWindow`: `supported` is asked of the child once (lazily, as
  in-process: a VST3 view is made by the question), `create` and `set_size` wait for the child
  (2 s, then not responding) only for a new scale or size, `gui_created`, `can_resize` and the
  scale fallback are the app's, `show`, `hide`, `set_focus` and `destroy` are sent on a change
  without a reply (a `destroy` the full socket refused goes on a later frame, before any new
  `create`). The plugin's timers and fds run in the child: its loop pumps a shown window every
  tick, the tick then `GUI_TICK` (16 ms, the timers' shortest period) instead of 20 ms (on
  Windows every pass, editor or not, also handles the messages for the plugin's windows, and a
  message wakes the loop: `platform/gui_thread.rs`), and a hidden one every 250 ms, as the wrapper services an in-process one; a size the plugin asks for
  (or a fixed window's own new size) and its closing go to the app unasked (`GuiResize`,
  `GuiClosed`), which `take_pending_resize` and `was_closed` hand over once; the app's `pump` is
  a no-op, and the app's idle 100 ms service frame picks them up. Keys reach the plugin's window
  only while it has the X focus (`key_event` stays `false`: the wrapper's key playing and
  shortcuts do not pass through it, Bram 2026-11-12); a floating-only window is not offered
  (`supported` is the embedded API's answer, the Generic tab only).
- **The plugin's window on Windows** sits in a window of the child's own (`EditorWindow`,
  `embedded_gui/windows.rs`; `SandboxedGui::own_window`), with no owner in the app: parented or
  owned across processes, a stuck plugin would freeze the app's input. The wrapper treats it as
  any external window (`external_window`: the "Plugin window" button, no Native tab), open from
  the start (`GuiCall::OwnWindow`), hidden with the wrapper; the user's [X] comes as `GuiClosed`
  and turns the button off. The app sends the key grab on a change (`GuiCall::KeyGrab`), the
  child's key hook offers the plugin each key first, and what is the DAW's comes back unasked
  (`Reply::GuiKey`), handed to the wrapper by `external_window_keys`
  (`native_gui_service::route_editor_keys`). That window in front counts as the app having the
  focus.
- **Not forwarded yet:** a VST3 plugin's output events (the hosts pass no output event list,
  so a sandboxed VST3 sends no notes back), a cleared
  parameter's automation, `cpu_load`, the plugin's own `mark_dirty` (the child's readouts count
  it, the slot's do not), and an instrument's sample.
- **A sample-rate change** voids what is in flight and re-activates the plugin in the child
  (`NativeGui::follow_sample_rate`, `Request::SampleRate`), which also reports its latency at
  the new rate; playback and exports then run it there.

## 13. Diagnosing a live-reported plugin-hosting segfault

From a real, live "Segmentation fault (core dumped)" report (adding
Wummsgeber to a track mid-playback) that static code reading alone
didn't explain — the fix only became clear once a *real* crash was
captured and inspected.

- **The moment a segfault is actually reproducible, get a real stack
  trace before doing anything else — don't reason about it from code
  alone.** `coredumpctl list` then `coredumpctl info <PID>` on Linux
  turns "the app crashed" into an exact frame, thread, and (with debug
  symbols) function name. This found the real mechanism in minutes
  after an earlier round of pure code-reading hadn't.
- **A core dump stays recoverable only until it's overwritten/rotated,
  and rebuilding the binary after the crash makes the *original*
  binary's own debug symbols permanently unrecoverable for that
  specific core** (shows as a function name against `(deleted)` in the
  trace once the old binary is gone). Pull the trace *before* the next
  `cargo build` — not after "just to be safe."
- **`libloading`'s default `dlopen` flags (`RTLD_LAZY | RTLD_LOCAL`,
  used by both `libloading::Library::new()` and
  `libloading::os::unix::Library::new()`) are not safe for a host that
  loads plugin libraries from more than one thread.** Lazy binding
  defers each external symbol's resolution to its *first call*, which
  runs through the dynamic linker's own runtime resolver
  (`_dl_runtime_resolve`) — and that resolver takes the *same*
  process-wide lock an explicit `dlopen`/`dlsym` call uses. If the
  audio thread's own first call into a plugin's code happens to land at
  the same moment the GUI thread is `dlopen`/`dlsym`-ing a *different*,
  newly-added plugin, that's a real, confirmed segfault — not a rare
  theoretical race. Fix: bind everything eagerly at load time
  (`libloading::os::unix::Library::open(Some(path), RTLD_NOW |
  RTLD_LOCAL)`, converted to the cross-platform `libloading::Library`
  via `.map(libloading::Library::from)`), never the lazy default.
- **A plugin format's own spec doc is authoritative on thread-safety —
  read it, don't assume.** CLAP's `entry.h` says outright that
  `entry.init()`/`deinit()` are "forbidden to call simultaneously from
  multiple threads" *and* "forbidden to call simultaneously with any
  other CLAP-related symbol from the DSO," while `get_factory()` and
  the factory's own `create_plugin()` are explicitly `[thread-safe]`.
  Serialize only the genuinely non-thread-safe surface (one narrow
  `Mutex` around the init/deinit-adjacent path), not the whole plugin
  API — over-locking a real-time host risks blocking the audio thread
  for no reason, which section 11's own "audio thread only ever
  `try_lock()`s" rule exists to prevent. Never take that lock from a
  `Drop` impl that might run on the real-time audio thread.
- **Never `dlclose` a plugin once it's been loaded and used.** A
  plugin whose GUI toolkit pulled in a GPU-accelerated driver mid-
  process (confirmed real crash with Vital) can crash on `dlclose`
  long after the plugin itself looks inert. Leak the library handle
  (`ManuallyDrop<Library>`) instead — the memory cost of never
  unloading a `.so`/`.clap` file is trivial next to a hard crash.

- **The crash record names the library for you.** When Slimphonic dies of SIGSEGV, SIGBUS,
  SIGILL, SIGFPE or SIGABRT, the next start says where (`crash_record.rs`; the handler is
  `platform/signals.rs`'s `install_crash_recorder`, installed in the GUI run only, a smoke run included). The
  handler writes `~/.cache/slimphonic/crashes/<pid>.crash`: a header (signal, `si_code`, fault
  address, instruction and stack pointer, thread name), up to 2048 stack words and the text of
  `/proc/self/maps`, and hands the signal on, so the process dies and cores as before. The next
  start prints a Status line ("Slimphonic crashed last time (SIGSEGV) in Vital (Vital.clap
  +0x3a1f20), thread x") and a block in the log, then deletes the record. A fault inside libc is
  named "probably", after the first plugin or own-code word on the stack. The offset is
  file-relative: `addr2line -f -e <the .clap or .so> 0x3a1f20`. Child
  modes and tests leave no record, and neither does a SIGKILL. An `exit` called while the
  app runs (a plugin quitting the process) is recorded too, except in a smoke run: `install_exit_recorder` registers a
  glibc `on_exit` hook that, in the run state `Running` (set at install; `Closing` from
  `on_exit`, `Ended` once `run_native` returned ), writes an exit
  record (`signal` 0, `code` the exit status, the stack from the hook up) through the same
  one-writer, no-allocation path and ends with `_exit(70)`, a crash; in `Closing` it also removes the session marker and ends with `_exit(0)`, so the quit
  stays a quit. The reader skips the stack to the first system-library word (libc's exit path)
  and names the first suspect after it: "Slimphonic was closed last time by an exit call in X
  (file +0x..)", with Crash protection turned on as for a crash.
- **A crash turns Crash protection on** (Bram, 2026-11-12: off by default, on only after a
  plugin took the app down). `new_with` reads the records before `recover_crashed_session` (or
  safe mode) loads any plugin, and the Status line goes up after the recovery notice as before.
  When the culprit, "probably" included (a wrong guess costs that plugin one buffer of latency
  and the user can untick it), is a scanned third-party plugin, every keyed plugin in its file
  (a `.clap` or a VST3 bundle can hold several) gets `set_sandboxed(key, true)`, saved at once,
  so the reopened project loads it in a host child. The line goes on: ". It now runs with Crash
  protection (sandbox); untick it on its Generic tab." ("It and the other plugin(s) in its file
  now run ..." for several), and the log block ends with "crash protection (sandbox) turned on
  for: <keys>". A bundled plugin, our own code, an unknown file or nothing changes no pref; a
  LADSPA file, which has no `PluginKey`, gets ". Crash protection (sandbox) cannot be turned on
  for a LADSPA plugin." A library that crashed during a scan is quarantined, so the next start
  does not scan it: the record names it by its file name, unknown, and changes no pref; the
  quarantine's own sentence follows it in the same Status line ("... crashed Slimphonic while it
  was being scanned; it is skipped; press Rescan ..."). Sandboxing would not have helped there:
  the scan opens in process every library it does not remember: a new or changed one, one that
  failed before, and all of them after the Manage plugins Rescan.


## Testing

- Format-neutral layer: tests sit beside the code (`plugin_source`, `effects.rs` tests, `plugin_lifecycle.rs`, `param_mirror.rs`); per-format fixtures are in `src/clap_host/CLAUDE.md` and `src/vst3_host/CLAUDE.md` (Testing).
- GUI-never-blocks proof: `src/lock_discipline_tests.rs`. Restarts: `clap_host/restart_tests.rs`, `vst3_host/restart_tests.rs`.
- `docs/recipes.md` (fake plugins, live events), `docs/guards.md`.
