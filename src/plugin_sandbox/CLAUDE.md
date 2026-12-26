# Plugin sandbox (`plugin_sandbox/`)

Loaded when a file under `src/plugin_sandbox/` is read. Crash-isolated hosting: a third-party
plugin the user sends out of process runs in a host child (our own binary under
`SLIMPHONIC_PLUGIN_HOST`); the app keeps a proxy (`SandboxedEffect` or `SandboxedInstrument`,
the audio half, both running one `Pipeline`) and `SandboxedGui` (the `NativeGui`, which owns the
child). The output is the in-process output `D`
frames late, bit for bit. **The full mechanism, rule by rule, is `docs/plugin-hosting.md`
"Sandbox"** (Map rows too); read the bullet for what you change. The plan, with what each unit
builds, is `plans/20261112.PluginSandbox.md` ("Units", "Decisions": Bram's must-keeps).

## Invariants (the ones a change breaks first)

- Every word in the shared block (`wire.rs`) has one writer; the reader clamps the other side's
  word and reads no pointers. A child is untrusted: a wild `done_end`, `done_seq` or ring end must
  never make the app copy outside the mapping.
- The proxy's audio half allocates, frees, locks and waits on nothing (a render's bounded
  `wait_done_end` aside). `src/audio/CLAUDE.md` "Real-time rules" bind it.
- `D` only grows. Void frames (below `void_until`) of an effect keep the input in place; an
  instrument's add silence. A note the plugin sends goes with its frame: void or late, it is
  dropped with that frame's audio.
- One request/reply channel (`link.rs`, numbered, 2 s fallback); never a second channel.
- A spawn happens on the GUI thread only (`PR_SET_PDEATHSIG` follows the spawning thread; Windows
  cancels a thread's pending I/O when it exits, which would cut a long channel write short), through
  `web_catalog::tools::spawn_plugin_host`; OS calls stay in `src/platform/`.

## Where the app touches it

- The pref: the Generic tab's checkbox (`apply_crash_protection_pick`), and a crash the next start
  attributes to a third-party plugin (`crash_record.rs` `Verdict::protect`, read in `new_with`
  before the session's plugins load).
- Load: `app_tracks::instantiate_effect_slot` / `try_load_instrument_onto_track` → `hosting_of`
  (`hosting_for`) → `plugin_sandbox::instantiate_effect` / `instantiate_instrument`.
- Per frame, in `main.rs` `update`'s order: `app_tracks.rs` `refresh_latency_caches` (`tick`:
  the check, and `ATTENTION_RESTART` raised on the slot's readouts when the child's restart count
  moved; `latency_if_due` from `ChildFacts`), `app_plugin_host.rs` `service_plugin_callbacks`
  (`count_child_news` for each slot and instrument: the losses, the failure line; then
  `service_restart` and the slot's `follow_restart` / the track's `follow_instrument_restart`),
  `app_tracks.rs` `poll_plugin_params` (edits back through `SandboxedGui`, a re-declaration's
  sync `Request::Controls`) and `app_plugin_host.rs` `sync_plugin_track_info` (`TrackInfo`, no
  reply). None of them may wait on the child's main thread but a re-declaration; `tick` also
  runs `Host::poll` (note names, the window's resize and close and the plugin's `StateDirty` sent unasked, the ping of a
  child not responding) and sends the
  "May be put to sleep" choice.
- Requests that wait (2 s, then "not responding" until a ping answers): a state load (the
  preset bar's `InstrumentPresetHost`, `TrackHandle::load_instrument_state`), value texts (the
  Generic tab), a save, the controls, the render switch. The look is
  `missing_plugin_ui::not_responding_notice` in both wrapper bars.
- Export: `app_export.rs` `switch_plugins_render_mode` / `finish_pending_restarts` (the child
  restarts inside `RenderOffline`; `RenderSwitch::restart` carries it).
- Readouts: the slot's `PluginReadouts` (`Shared::readouts`) are written by the proxy on the audio
  thread; `effects.rs` pushes the gain trace from them after `process`; panels read them as for
  any plugin (`ui/widgets/dynamics.rs`, `effects_ui.rs` `draw_plugin_error`, the CPU popup's
  asleep).
- Render: `audio/render.rs` `RenderSink::block` / `progress.fail`; `audio::note_stalled_plugin`.
- Stop / reactivate: `EffectChain::apply_panic` / `reactivate_all` (`effects.rs`).
- Notes: `HeldNotes`, `push_tap_events` (`clap_host/note_events.rs`), `note_input.rs`,
  `TapEvent::replay` (an instrument's calls in the child). Notes out: an effect's from its
  `Effect::take_notes` in the child (`Hosted::run`), an instrument's from `PluginReadouts::note_out`
  (`out_events_try_push`, `tap_of_output_event`); the proxy's `SandboxedEffect::take_notes` and
  `has_note_output` (`ChildFacts`) serve a MIDI effects chain. The load carries the `EffectRole`.
- The plugin's window: the wrapper's `ui/effects_ui/native_gui_service.rs`
  (`draw_native_gui_or_fallback`, unchanged) calls `SandboxedGui`'s GUI rows every frame; they
  answer from `ChildWindow` and wait on the child only for a new window, scale or size. The 60 s
  rule is `app_tracks.rs` `destroy_long_hidden_editors` → `close_editor` → `destroy`. On Windows
  the window is the child's own (`own_window`), driven by the wrapper bar's
  `external_window_button`, its keys by `route_editor_keys`.
- Saves: `EffectSlot::save_state`, `plugin_host.rs` `save_state`, `app_project_io.rs` `source_to_data`.
- The failure look reuses the missing-plugin UI (`ui/missing_plugin_ui.rs` `failed_notice`,
  `MissingAction::Restart`): the slot, the wrapper bars, an instrument's name pill
  (`ui/tracks/header.rs` `instrument_trouble`); `PluginHost::failure`; Freeze and Bake refuse in
  `app_freeze.rs` `refuse_for_missing_plugin`.

## Known, accepted edge cases (Bram, 2026-11-13: not fixed until they cause real problems)

Each is also a `Known, accepted (2026-11-13):` comment at its site.

- A Show/Hide dropped on a full socket: `Host::tell` (`mod.rs`); callers retry, a lost hide is invisible.
- VST3 note-out is captured only from a MIDI effect (`NoteOutListObj`), sandboxed or not; an
  instrument's or audio effect's goes nowhere: `vst3_host/process_objects.rs` `el_add_event`.
- A restart pending after `RESTART_WAIT` can overlap a render's start: `app_export.rs`
  `finish_pending_restarts`; a stalled plugin fails the export by name.
- A failed native `create` leaves the Native tab empty, in-process too:
  `ui/effects_ui/native_gui_service.rs` `draw_native_gui_or_fallback`.
- A crash in a bundled plugin has no "please report it" line: `crash_record.rs`, the bundled label.

## Testing

- Force a bundled plugin out with `hosting_for(.., Policy::IncludeBundled)`; production never
  sandboxes a bundled plugin.
- Rigs: `proxy_tests.rs` (`pub(super)` helpers: load sandboxed and in-process side by side, run
  ragged calls, compare shifted by `D`), `instrument_tests.rs` (the same for instruments: `play`,
  `pipeline`), `param_tests.rs`, `engine_tests.rs` (`AudioEngine` on `FakeBackend`,
  `FakeDriver::set_freewheeling`; `synth_track`), `failure_tests.rs` (`Rig::new(name)`: the real
  app with a temp copy of the probe; `Rig::with_synth(name)` with a temp copy of the Triadic Synth
  as the instrument; `Rig::with_drum_kit(name)` with a temp copy of the Drum Kit (note names, a
  preset bar whose presets carry the state); `StoppedChild` guard for SIGSTOP/SIGCONT (Windows: `NtSuspendProcess`); `control`
  and `find` are `pub(super)`, `Rig` is `pub(crate)` as `plugin_sandbox::Rig` for the preset bar's
  test in `ui/preset_ui.rs`), `sync_tests.rs` (requests that wait, note names, not responding),
  `frame_tests.rs` (the per-frame rows; `no_stream`, a `RestartContext` for a plugin nothing else
  visits), `child_tests.rs` (`run_job`: one job in the child without its loop; `serve`: one
  request in this process; a `Pipeline` built on a bare `Wire` beside it).
- A window: `gui_tests.rs` hosts the fake CLAP plugin with a window in the child for a source at
  `FAKE_GUI_PATH` (`fake_with_gui`, test-only); `Request::FakeGui` (test-only) has it ask for a
  size or close its window and reports its calls, scales, size calls and parent window. Never let
  a test's wrapper draw a window the child made: `EmbeddedPluginGui::new` opens a real X11
  window on the display.
- A child main thread kept busy: `Request::SleepMainThread(ms)` (test-only, no reply) through
  `Host::tell`; SIGSTOP stops the whole child, the audio thread too.
- Plugins that exercise a path: Wummsgeber (transport, tempo ramp, loop wraps), Compressor
  (sidechain: its hidden "Sidechain" switch is set through a state; its dynamics meter: readouts), Triadic Synth (an
  instrument; loaded as an effect, notes), the fake CLAP plugin (`FakeState::echo_notes`: notes
  out), Saturation (plain audio, Drive/Tone for automation; its render-mode switch asks for a
  restart), Parametric EQ (a band above about 12 kHz goes 2x: latency and a restart from
  `process`), `slimphonic_test_probe` (Self Edit,
  Crash, Hang, Stall: the fault triggers act only inside a host child; a Sidechain input and a
  note input; Restart Trigger, Silent Latency).
- Test children turn their core dumps off (`tests::host_child_entry`). Use
  `waitpid(WUNTRACED)` after a SIGSTOP before relying on the stop.
- Allocation proofs use `crates/alloc_counter` as the existing `*_allocate_*` tests do.
- The benches (ignored, release, alone): `bench_sandbox` (the U0 pipeline rows) and
  `bench_smoke_song_sandboxed` (16 sandboxed effects in the smoke song).
