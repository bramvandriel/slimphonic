# VST3 host (`vst3_host.rs`, `vst3_host/`, `crates/vst3_abi`)

Loaded when a file under `src/vst3_host/` is read; `vst3_host.rs` itself
sits at `src/`, so read this file before editing it too. Format-neutral
hosting (the source and registry layers, restarts, parameter sync, the
shared modules, diagnosing a segfault) is in `docs/plugin-hosting.md`; the
shared run loop and fd waker are described with CLAP in
`src/clap_host/CLAUDE.md`.

## Map

| File | Owns |
|---|---|
| `vst3_host.rs` | The VST3 host's root: `Vst3Effect` and `Vst3Instrument` over the COM ABI in `crates/vst3_abi`, declares the submodules. |
| `vst3_host/bus_layout.rs` | The VST3 bus model: `BusPlan` (`negotiate`, `activate_buses`) and preallocated `BusBuffers` handed to every `process`; the samples cross by `plugin_channels.rs`'s rule. |
| `vst3_host/bus_tests.rs` | Test-only: the bus model against the fake plugin with configurable buses. |
| `vst3_host/editor_tests.rs` | Test-only: the editor view's size, display scale, focus and keys against the fake plugin's view. |
| `vst3_host/effect_notes_tests.rs` | Test-only: notes into a VST3 effect with an event input and back out of one loaded as a MIDI effect, against the fake plugin; the ignored bus-layout printer for a real `.vst3`. |
| `vst3_host/effect.rs` | `Vst3Effect`, the audio half of a hosted VST3 effect, and `instantiate_as` (`effects::EffectRole`: audio or MIDI effect). |
| `vst3_host/fake_plugin.rs` | Test-only: a VST3 plugin written in the test (combined or split, call log, failure injection), loaded via `load_from_factory`. |
| `vst3_host/gui.rs` | `Vst3Gui`, the main-thread half: controller, view, and VST3's param adoption rule (`reconcile_with_controller`). |
| `vst3_host/host_object_tests.rs` | Test-only: every host-implemented COM object exercised through its real vtable, with no plugin installed. |
| `vst3_host/host_objects.rs` | The GUI-hosting host objects: `IHostApplication`, `IMessage`, `IAttributeList`, `IComponentHandler(2)`, `IPlugFrame`, `IRunLoop`. |
| `vst3_host/instrument.rs` | `Vst3Instrument`, the audio half of a hosted VST3 instrument, and `instantiate_instrument`. |
| `vst3_host/lifecycle_tests.rs` | Test-only: a plugin that is not processing is never called from the audio thread, whatever refused it. |
| `vst3_host/key_map.rs` | A key as `IPlugView::onKeyDown`/`onKeyUp` take it: character, `VirtualKeyCodes`, `KeyModifier` (`vst3_key`). |
| `vst3_host/load.rs` | `load_vst3`: the COM bring-up that `instantiate` and `instantiate_instrument` share (`LoadedVst3`, `Vst3Parts`). |
| `vst3_host/midi_map.rs` | `MidiMap`: the `IMidiMapping` table, and hiding the parameters it names that nobody should see (JUCE's MIDI CC proxies). |
| `vst3_host/midi_tests.rs` | Test-only: CC and pitch bend as parameter points, note channel, release velocity, `kIsLive`, queue bounds, hidden proxies. |
| `vst3_host/module.rs` | `Vst3Module`: opening a module once per process, the one way scan, probe and every load reach a factory. |
| `vst3_host/module_info.rs` | A bundle's `moduleinfo.json` (capped, JSON5 dialect) read instead of loading the module: `plugins_in_bundle`, `strip_json5`. |
| `vst3_host/output_param_tests.rs` | Test-only: the processor's output parameter changes reach the main thread, are adopted, and never sent back. |
| `vst3_host/param_info.rs` | How a VST3 parameter is presented: `control_meta`, `UnitNames`, and value text both ways from the controller. |
| `vst3_host/param_presentation_tests.rs` | Test-only: step counts, lists, units, program changes, value text and the slot's Bypass against the fake plugin. |
| `vst3_host/plugin_core.rs` | `Vst3Core`, the instance both halves share, its saved state (`Vst3SavedState`) and the audio-role `setProcessing`. |
| `vst3_host/preset_file.rs` | A `.vstpreset` file read as untrusted input (`read_preset_file`): header, chunk list, the `Comp` and `Cont` chunks as a `Vst3SavedState`, the class id it was made for; capped at 128 MiB, every offset checked, every refusal a short reason. |
| `vst3_host/preset_file_tests.rs` | Test-only: the reader on hand-built valid and hostile files (truncated, overflowing, negative, huge counts, noise; `vstpreset` builds one), and a preset handed to `Vst3Gui::load_file` against the fake plugin. |
| `vst3_host/process_objects.rs` | The host objects `process()` gets: parameter changes, the input event list and a MIDI effect's output one (`NoteOutListObj`), the note mapping both ways (`QueuedNote`), the in-memory state stream, the `ProcessContext`. |
| `vst3_host/restart.rs` | `restartComponent`, every flag, on the shared suspend handshake (`Vst3RestartHandoff`, `CycleResult`). |
| `vst3_host/restart_tests.rs` | Test-only: `restartComponent` against the fake plugin, with no stream and through the engine; live against Surge XT. |
| `vst3_host/scan.rs` | Bundle search paths (`scan_roots`), the scan, `Vst3PluginInfo` and the instrument rule (`is_instrument_class`). |
| `vst3_host/sleep.rs` | Letting a VST3 plugin sleep: the hint from `getTailSamples` (`sleep_hint`) and the audio half's `AudioSleep` over `plugin_sleep::SleepTracker`. |
| `vst3_host/sleep_tests.rs` | Test-only: when a VST3 plugin sleeps and what wakes it, against the fake plugin's voice and tail. |
| `vst3_host/transport_tests.rs` | Test-only: the `ProcessContext` every block carries, and the zero-sample flush for a plugin that is not processed. |
| `crates/vst3_abi/` | The hand-transcribed VST3 COM/vtable ABI the host needs: interfaces, `TUid`, `TResult`, with layout tests. |

- **VST3** (`vst3_host.rs`, split into `vst3_host/`: `scan`, `load`,
  `plugin_core`, `process_objects`, `host_objects`, `gui`, `effect`,
  `instrument`, `bus_layout`, `restart`, `midi_map`, `param_info`, `key_map`, `module`,
  `module_info`, `sleep`; `crates/vst3_abi`) (tests: `fake_plugin.rs`, an in-process fake VST3 plugin, combined or split, with a call log, failure injection, refcounts kept in its state, configurable buses (an event output echoing its input notes, `echo_times`), latency and tail, a one-shot voice played from each note-on's frame, restart requests from any thread or `process`, `IMidiMapping`, `IUnitInfo`, per-param step counts, flags and units, value text both ways, and an editor view (`IPlugView` with content-scale support, resizable or not, size constraints, a `resizeView` from inside `onSize`, keys consumed or not), loaded through `load_from_factory`, the seam under `load_vst3`; `crates/vst3_abi` has the `size_of`/`offset_of` layout tests) — a genuinely separate
  wrapper from `clap_host.rs` (COM/vtable ABI has nothing in common
  with CLAP's plain C structs), sharing only the `Effect`/`Instrument`
  trait line above it, the param delivery (`param_mirror.rs`, which walks
  params only while its dirty flag is raised) and the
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
  asks stereo in/out (mono in if declared mono), the samples crossing by
  the shared channel rule (`plugin_channels.rs`; `docs/plugin-hosting.md`,
  "Audio ports and channels"), main in/out, an aux second input (fed from the slot's
  sidechain source like CLAP's port) and event input 0 are activated,
  event output 0 too for a MIDI effect only, the rest switched off, and `process` gets a preallocated real buffer
  for every declared bus (inactive inputs silent and flagged, outputs
  scratch). Scan (`vst3_host/scan.rs`): `$VST3_PATH` (colon-separated) before
  `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3` and the multiarch folder; a
  bundle with a `moduleinfo.json` is listed from it without loading anything
  (`module_info.rs`: JSON5 trailing commas and comments stripped outside strings,
  1 MB cap, sub-categories as an array, Compatibility kept in `Vst3PluginInfo::
  replaces` for a later remap (only tests read it); an unusable file is a `LoadWarnings` line on stderr and
  the module is loaded instead), any other is loaded, names and sub-categories from
  `PClassInfoW` (`IPluginFactory3`) else `PClassInfo2`. Only "Audio Module Class"
  classes are listed (a controller class may also say "Instrument"), and a class is an
  instrument when its sub-categories hold the "Instrument" token
  (`is_instrument_class`; Bram 2026-10-13), the event-input probe only for a class with
  none, so an effect with a MIDI input lists under Effects. Modules (`module.rs`, the
  one opener for scan, probe and load): the module opened once per process
  (`plugin_library::PerLibrary`): `ModuleEntry`, `GetPluginFactory`, then `IPluginFactory3::setHostContext` with a
  host application kept for the process; as the process ends `exit_modules` releases the factory and
  calls `ModuleExit`/`ExitDll` for every module with no instance left (static destructors free shared
  resources too late); never unloaded. The web catalogue's probe always loads (`plugins_in_file`). Bring-up
  (`load_from_factory`) follows the spec's order: component and
  controller `initialize`, the component handler installed and a split
  pair connected, then state (inside `PluginReadouts::
  while_host_loads_state`: a saved one component, controller
  `setComponentState`, controller `setState`, one function,
  `Vst3SavedState::restore_into`, also behind `NativeGui::load_state` and a dropped `.vstpreset` (`Vst3Gui::load_file`: `preset_file.rs` reads it, its class id must be the plugin's own, case apart; the load is a state load plus `note_user_state_load`): an
  undo into a kept instance calls it on the main thread with no restart
  cycle, as hosts do for a preset load; a fresh plugin synced from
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
  `IPlugInterfaceSupport`, and, once the instance's GUI half exists, `Linux::IRunLoop` with the
  frame's own run loop (`link_run_loop`, undone first in `Vst3Gui`'s drop): the spec puts it
  on the frame, but Plogue's sforzando asks its host context and otherwise runs timers of its
  own ("No host context to create timers" in its log); not advertised by
  `isPlugInterfaceSupported`. Creating a component/controller and
  tearing one down (`Vst3Core`'s and `Vst3Gui`'s `Drop`) both run under
  `plugin_library::lock_module_entry` (shared by every format), the spec's one-UI-thread rule made structural: a
  JUCE plugin whose last instance drops on one thread while another
  thread's `createInstance` starts spins in `MessageManagerLock` forever
  (`live_surge_xt_vst3_load_racing_the_last_drop_never_hangs`); editor
  views stay outside it (an attached JUCE view makes its thread JUCE's
  message thread). Native GUI embedding (`IPlugView`, X11
  XEmbed or an `HWND` by `gui::platform_type`; its `Linux::IRunLoop` is the shared `plugin_run_loop.rs`,
  woken by `fd_waker.rs`, with no fd poll interval, refusing a call
  from any thread but the loading one as CLAP's `[main-thread]`
  callbacks do, and released with the `Vst3Gui`, handlers and fd
  watches included) through `Vst3Gui`, the editor sized like CLAP's
  (`gui.rs`, `host_objects::ViewSizing`): `setContentScaleFactor` (the
  wrapper's scale pill choice, Auto = `pixels_per_point`; `docs/plugin-hosting.md`,
  "Native GUI scale") before `getSize` and on a change (sizes stay physical pixels; a
  hosted JUCE editor on Linux starts at 1.0 and follows only this factor,
  as its CLAP follows `set_scale`: Surge XT opens 2396x1493 at 1.5 on a
  144-dpi display, 1597x995 at 1.0, the rest being Surge's own first-run
  auto zoom), `canResize` deciding whether the wrapper
  resizes it (`checkSizeConstraint`, then `onSize` only for a changed size,
  never before `attached`; a size chosen before it, or a `resizeView` granted
  before or during `attached` (`ViewSizing::on_size_owed`; a fixed-size JUCE
  editor such as RipplerX asks on the scale and from inside `attached`, and
  lays its content out only on `onSize`), goes out once right after), a
  `resizeView` granted on the main thread with one `onSize` and recorded for
  the wrapper, refused from inside the host's own `onSize`, and `onFocus` on a
  change of the wrapper's focus (`NativeGui::set_focus`; hidden counts as
  unfocused), and every key the wrapper grabbed from the view offered to an
  attached view first (`NativeGui::key_event`: `onKeyDown` for a press,
  `onKeyUp` for a release, mapped by `key_map.rs`, Ctrl as `kCommandKey`; a
  press answered `kResultTrue` is the plugin's, the DAW never acts on it; JUCE
  never consumes, VSTGUI and iPlug2 do); the
  VST3 half of `plugin_gui::NativeGui`
  — the same trait a CLAP plugin's `clap.gui` state now also
  implements, so the wrapper window/companion-window machinery above
  it is fully format-agnostic (`plans/20260920.Vst3Gui.md`).
  Parameters mirror both ways between the editor and this app's own
  panels; what the processor reports in its output parameter changes
  is adopted on the poll's priority path and never sent back
  (`ProcessorOutput`, see `docs/plugin-hosting.md`, "Parameter sync"). A parameter is presented from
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

- **Sleep** (`sleep.rs`; the shared rules and the whole story in
  `docs/plugin-hosting.md`, "Sleeping plugins"): the audio half stops
  calling `process` once the hint and the measured quiet allow it, and
  calls it again on a note or CC point, a param change, input or sidechain
  above `QUIET_PEAK`, or a transport change. The hint comes from
  `getTailSamples`, read in `Vst3Core::warm_up` (so at load, reactivation
  and every restart cycle): `kInfiniteTail` never sleeps, an effect's finite
  tail is a `Tail`, and `kNoTail` and every instrument wait for
  `QUIET_SECONDS` of quiet input and output; a held note or a declared event
  output never sleeps. Sleeping never calls `setProcessing(false)` (JUCE
  resets there), so the lifecycle gate doesn't see it; the output silence
  flags stay unread (JUCE never sets them).

## 12. Hand-rolling a COM/vtable ABI (VST3) — from `src/vst3_host.rs`

A genuinely different class of FFI risk from CLAP's plain C structs
(section 11 above), from building and validating a first-pass VST3
host against a real, independently-compiled third-party plugin (Surge
XT Effects).

- **A wrong vtable *method order* is a silent memory-safety bug, not a
  compile error or an obvious crash.** Every interface struct in
  `crates/vst3_abi` had to be transcribed field-for-field, in exact
  declaration order (base-class methods first), from the real headers —
  never recalled from memory. This mattered in practice: `IAudioProcessor`
  inherits `FUnknown` *directly* (no `initialize`/`terminate` slots),
  while `IComponent`/`IEditController` both inherit `IPluginBase`
  first — mixing those two shapes up would have been a wrong-vtable-
  slot call that might not even crash immediately, just quietly invoke
  the wrong method.
- **A GUID/UID construction macro can have more than one byte layout,
  and picking the wrong one fails *silently*, not loudly.** VST3's own
  `INLINE_UID` macro byte-swaps its first 8 bytes on Windows (`COM_
  COMPATIBLE == 1`) but not anywhere else (confirmed by reading `
  fplatform.h` itself, not assumed) — using the wrong one doesn't crash,
  it just makes every single `queryInterface` call return "not
  supported" for an interface that's actually right there. When a
  spec defines its own ID/hash construction with a platform-conditional
  macro, fetch the *actual conditional*, not just one branch of it.
- **Verify against a real, independently-built binary the moment one's
  available, not just your own test fixtures.** `crates/clap_abi` was
  originally verified against Vital/Surge XT too, but this session's
  VST3 pass leaned on it from the very first line of code — checking
  `/usr/lib/vst3` for an installed plugin *before* writing any FFI
  code, specifically so the ABI transcription had something to fail
  loudly against immediately rather than accumulating untested surface
  area. It found a real thing no header-reading alone would have: Surge
  XT Effects genuinely splits `IComponent`/`IEditController` into two
  separate classes (`getControllerClassId` returns a real, distinct,
  non-null id) — a case the VST3 planning note had flagged as "probably
  rare, scope out for v1," but which the very first real plugin tested
  against turned out to need.
  Don't defer real-plugin testing until "the implementation feels
  done" — run it as soon as there's enough to instantiate anything.
- **When a real plugin returns an unexpected value, keep pulling the
  thread with cheap diagnostics before assuming the host is wrong.**
  Surge XT Effects initially reported zero parameters even after the
  split-controller fix. Rather than guess, temporary `eprintln!`
  diagnostics (removed once the question was answered — see the next
  point) traced it step by step: `getControllerClassId` succeeds ->
  `createInstance` on that class succeeds -> `initialize` succeeds ->
  `getParameterCount` is *still* 0 -> after wiring `IComponent::
  getState`/`IEditController::setComponentState` (a real, spec'd
  activation step some plugins need before their own parameter list
  populates), `setComponentState` itself returns `kNotImplemented` for
  this specific plugin. That's a plugin-specific quirk, not a host bug
  — but the only way to *know* that, rather than assume the ABI
  transcription was wrong, was to keep instrumenting one layer deeper
  each time instead of stopping at the first unexplained zero.
- **Debug `eprintln!` added during a live investigation gets removed
  once it's answered its own question — but only from a non-real-time
  path.** All the diagnostics above lived in `instantiate()` (a one-
  time, main-thread setup call, not `process()`) — real-time-safety
  (section 11's own "never log unconditionally from the audio
  callback" rule) didn't apply to them, but ordinary code-cleanliness
  still did once they'd done their job.
- **A COM object's `queryInterface` already returns a correctly-
  adjusted pointer — the host never needs to reason about how the
  plugin's own class combined multiple interfaces internally.** This
  is *why* one plain `#[repr(C)]` struct per interface is enough here,
  without needing real C++ multiple-inheritance/vtable-thunk modeling:
  each interface the plugin implements is queried independently and
  handed back already-adjusted. The reverse (interfaces *this host*
  implements — `IBStream`/`IParameterChanges`/`IParamValueQueue`) is
  even simpler: authored fresh in Rust, so there's no reason to ever
  give one Rust object more than one vtable in the first place.
- **A host-implemented "helper" object passed transiently into one
  plugin call (never retained past it, per spec convention) doesn't
  need real COM reference counting.** `IBStream`/`IParameterChanges`/
  `IParamValueQueue` all stub `add_ref`/`release` to a constant `1` —
  their lifetime is owned directly by ordinary Rust ownership
  (`Box`/local variables) for the duration of one call, not by the
  refcount protocol real long-lived interface pointers need.
- **A struct the host writes into the plugin's memory must be exactly the
  header's size, union included.** `IEventList::getEvent` copies a whole
  `Event` into one the plugin allocated. `Event`'s union was modelled as 32
  bytes where the SDK's largest member (`NoteExpressionTextEvent`) makes it
  24, so every note overran the plugin's event by 8 bytes: Surge XT shrugged
  it off, u-he's synths crashed on their first note (2026-10-12). Size such
  a union from its largest member as the header declares it, and pin the
  total with a `size_of`/`offset_of` test (`event_matches_the_header`).
- **"Optional" in the spec is not "may be null" in practice.** Pointers the
  SDK calls optional (`processData.inputs` with no input bus counted, the
  parameter and event lists, `initialize`'s host context) are dereferenced
  unchecked by real plugins (u-he's). Pass an empty object or a silent bus
  instead of null, as mainstream hosts do, and do the same in every call
  path, not only the hot one (the scan's `initialize` and the warm-up
  block were the ones still passing null).

- **Notes into an effect.** A `Vst3Effect` whose event input bus is active
  (`BusPlan::event_in_on`, `has_event_in`; the slot's `has_note_port`)
  receives `Effect::set_notes` as note-on/off in an `EventListObj` (the
  instrument's type) instead of the empty list, clamped to the block and
  sorted by the slot's `NoteInput`; CCs, pitch bend and expressions are not
  sent (no controller map). A note wakes a sleeping plugin and a held one
  keeps it awake. Format-neutral part: `docs/plugin-hosting.md`, "Notes
  into an effect".
- **Notes out of a MIDI effect.** Loaded as a MIDI effect (`instantiate_as` with
  `EffectRole::Midi`, `BusKind::MidiEffect`; the MIDI chain's load sets it), a plugin may
  have no audio output (the buffer is then left as it was) and its event output 0 is
  switched on (`BusPlan::event_out_on`, `has_note_output`); an instrument or audio effect
  keeps event output off and `outputEvents` null. `process` hands such a plugin a
  `NoteOutListObj` whose `add_event` turns bus-0 note-ons and note-offs into `TapEvent`s
  (`QueuedNote::from_event`, `to_tap`: the input mapping's inverse, offsets clamped to the
  block, never live) in a preallocated `NoteList`, cleared at each `process` and read by
  `Effect::take_notes`; a full list counts what it drops. The list belongs to the role, fixed
  at load, so a restart keeps it; the warm-up and the zero-sample flush pass a discarding
  one. `prints_the_bus_layout_of_the_vst3_named_by_the_environment` (ignored) prints a real
  plugin's buses: `SLIMPHONIC_VST3_LAYOUT=<.vst3> cargo test prints_the_bus_layout -- --ignored --nocapture`.

## Testing

- The fake plugin: `fake_plugin.rs`; `lifecycle_tests.rs::fake_instrument` builds an instrument on it. One `*_tests.rs` per concern (`bus_tests`, `editor_tests`, `midi_tests`, `restart_tests`, `sleep_tests`, `transport_tests`); extend the matching one.
- `docs/recipes.md`, `docs/guards.md`.
