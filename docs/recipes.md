# Recipes: "how do I ..." in one line

Names were checked against the code on 2026-11-01; `grep -rn "fn <name>" src` finds the current home.
Guards that can trip a change: `docs/guards.md`.

## Tests

- Report a save/load warning: `plugin_files::warn(message)` (`src/plugin_files.rs`).
- Isolate settings (`settings.json`) in a test: `settings::with_temp_config_home(|| ...)` (`src/settings.rs`).
- Run the engine in a test: `audio_backend::fake` (`FakeDriver::pump`, `pump_blocks`, `output`); see `src/audio/bus_routing_tests/graph_fixture.rs` for graph rigs and `src/audio/test_signal.rs` for test signals.
- Build an instrument slot with a private `InstrumentHandle`: tests inside `src/main.rs` (it is private there), e.g. `last_touched_parameter_tests`, with a `fake_instrument`.
- A fake CLAP plugin: `clap_host/fake_plugin.rs` (`fake_instrument`, `fake_effect`, `FakeState`, `SeenNoteEvent` records the notes it received; with `clap.preset-load/2` in `answers` it loads a file of `preset_extension` as `preset`, refuses others, calls `on_error` with `preset_error`, records `preset_calls`).
- Drop files on a plugin's window in a test: `RawInput::dropped_files` through real frames (`ui/effects_ui/file_drop_tests.rs`, `drop_on`), or `SlimphonicApp::drop_files_on_plugin_window` directly.
- A fake VST3 plugin: `vst3_host/fake_plugin.rs`, `vst3_host/lifecycle_tests.rs::fake_instrument`.
- Read a track's published notes: `TrackHandle::published_curved_notes()` (`src/audio/track_handle.rs`).
- Drive a track's live event queue: `TrackHandle::drain_live_events` (`src/audio/track_handle.rs`).
- A live event on a known frame in the mix harness: `live_events.push_at(event, 1, source)` lands on the next block's frame 0, `push_at(event, u64::MAX, source)` on its last frame (not in the harness's first block, which has no block before it to time against); `push`/`push_from` stamp the wall clock, so their offset varies (`press_first`/`press_last`, `src/audio/bus_routing_tests/live_hold_tests.rs`).
- The live hold with a fixed rule instead of the grid: `live_events::set_test_hold(Some(rule))` for blocks built on this thread (reset it in a `Drop`, as `live_hold_tests.rs`'s `Rule`), `HoldRule::test(rule)` for one `BlockCapture`; with the real grid, `grid_rig(division)`, `key_at` and `notes_over` in the same file.
- A render in the mix harness: `harness.render.enter_with_taps(&[], 64)` (`src/audio/render.rs`).
- A take track in a test: `TrackHandle::set_drain_monitor(true)` (its input stage drops the live audio input).
- Put a MIDI effect on a track in a test: engine side `track.midi_effects.edit(|s| s.push(transposer(12)))` with `transposer` from `src/audio/bus_routing_tests/midi_stage_tests.rs` (the fake CLAP plugin echoing every note transposed: `FakeState::note_output`, `echo_notes`, `echo_transpose`); app side `add_effect_to_chain_at(&handle.midi_effects, &plugin, None)` and `EffectChainId::TrackMidi(id)` (`src/app_tracks/midi_effects_chain_tests.rs`).
- Build a MIDI take: `MidiTake::start(...)`, then `close_open_notes(end)` (`src/midi_take.rs`).
- Hold a note from a UI key or strip: `step_strip_key` (`src/app_clip_preview.rs`).
- A viewport's commands (`ViewportCommand`) in a test: egui reports them under `ViewportId::ROOT`.
- Prove no allocation on a hot path: `crates/alloc_counter` (see `src/audio/bus_routing_tests/cost_log_tests.rs`).
- Drive a bundled `.clap` through its C ABI: `crates/clap_test_host`; the awkward-spec fixture is `plugins/slimphonic_test_probe`.
- Hear a change quickly in an optimised build: `cargo run --profile fast` (`Cargo.toml`'s `[profile.fast]`: no LTO, incremental; about 10 s after a one-file change, against about 380 s for `--release`). Benchmarks and the smoke run use `release`.
- A benchmark's power profile: name it in `SLIMPHONIC_BENCH_PROFILE=$(powerprofilesctl get)`; baseline compare: `SLIMPHONIC_BENCH_BASELINE`, `SLIMPHONIC_BENCH_COMPARE=1` (`CLAUDE.md`, "Established conventions").
- A dependency's before/after: `scripts/ritual.sh deps <unit>` (network; binary size, tree lines, duplicates, OSV advisories, licences, diffed with the last `target/live/deps-*.txt`); `cargo test --release bench_gui_frame -- --ignored --nocapture` (app, `central_panel_smoke_tests/gui_frame_bench.rs`) and, from `crates/audio_decode`, `cargo test --release bench_decode_fixtures -- --ignored --nocapture`; decode goldens `testdata/decode_golden/` (`SLIMPHONIC_UPDATE_GOLDEN=1 cargo test golden` there).
- The plugin sandbox's pipeline numbers: `cargo test --release bench_sandbox -- --ignored --nocapture --test-threads=1` (`plugin_sandbox/bench.rs`), alone, with `powerprofilesctl get` noted; the loaded row raises real-time priority through `rt_priority::allow_realtime_in_this_test_run`.
- The take-cut and JACK-feed benchmarks, same shape as the bench above (release, in one process,
  old and new interleaved): `cargo test --release bench_capture_catch_up -- --ignored --nocapture`
  (`audio_input/capture_core/bench.rs`) and `cargo test --release bench_jack_capture_feed --
  --ignored --nocapture --test-threads=1` (`audio_backend/jack/bench.rs`). Both print the worst
  single call, the number that matters on a callback. The cause log (`SLIMPHONIC_COST_LOG`) is unchanged.
- Test what a clip plays: the song's notes come from `instance_performed_notes` (`main.rs`; `performed_expanded` before placing, `clip_alone_notes` for clip play and the audition); `perform` alone through `perform_over`/`played` in `src/midi_performance/tests.rs`, the published notes through Print's `Rig` and `published` in `src/app_midi/print_tests.rs`, the pane through real frames in `src/piano_roll/performance_pane_tests.rs`.
- A real Sampler window in a test: `slicer_tests.rs`' `Rig` (`src/ui/sampler_ui/slicer_tests.rs`): a new app's Sampler track, `load_wav_as_sampler` with a temporary WAV written by `wav_writer::write_wav_f32` (removed by its `Drop`), the editor shown and drawn through real frames.
- Read or edit a Sampler's slice table from the app: `TrackHandle::sampler_slice_table`, `sampler_slices`, `sampler_onsets` (None while being found); edit through `SlimphonicApp::edit_slice_table(track_id, GestureEdge, |table| ..)` (`src/app_undo.rs`; `Begin` then `Continue` for a drag, one undo step).
- Land a Sampler derive build deterministically in a plugin test: `offer_requested_build` (`plugins/slimphonic_sampler/src/mirror_tests.rs`) builds what `process` last asked for and offers it, so it installs at the next block whatever the worker's speed.
- Sampler plugin tests that create plugins take the `SERIAL` lock (`handoff_tests.rs`: `SERIAL.lock().unwrap_or_else(|e| e.into_inner())`), as they count live swaps.
- The Slicer's listening files: `SLIMPHONIC_SLICER_BREAK=<wav> cargo test --quiet slicer_listening -- --ignored` in `plugins/slimphonic_sampler` (`slice_listen_tests.rs`; a synthesised break without the variable), written to `~/.cache/slimphonic/live/slicer-listen/`.
- A test must remove every file it creates: put the cleanup in a `Drop` on the rig (`web_catalog/tools_tests.rs` shows it).
- Measure a hardware pair's latency in a test: the `Loopback` rig in `app_bus_hardware.rs`'s tests (fake backend, a delayed copy of the Output Bus's slot fed back to the Input Bus; `a_loopback_on_the_fake_backend_measures_its_delay_exactly`).

## Code

- Read a boolean `SLIMPHONIC_*` switch: `env_switch::read` (on unless an off spelling) or `read_off_by_default` (`src/env_switch.rs`, which lists every switch); a value-carrying variable is read where it is used. A source audit fails a hand-rolled read.
- Ask whether an action made an undo step, or take its steps back when it turned out to do nothing: `let mark = app.undo_mark()`, then `made_step_since(mark)` / `retract_to(mark)` (`src/app_undo.rs`), never the stack's length.
- Delay a dry path by the plugin's latency: `waveshaping::LatencyDelay` (`crates/waveshaping`, fixed at the offline length); for a short, changing delay the Saturation's `AlignDelay` (`plugins/slimphonic_saturation/src/dsp.rs`).
- What kind of file is this: `FileKind::of(path)` (`src/file_kind.rs`); list a kind's extensions: `FileKind::extensions`; a plugin's preset file: `presets::is_preset_file`.
- Start an external program: only through `web_catalog::tools` (`web_catalog/tools.rs`).
- Add a widget the button audit accepts: build it on `widgets::pill_core`; a deliberate stock widget gets `// not a pill: <why>`.
- A new source file's Map row: the Map table of the `CLAUDE.md` in its directory (`docs/code-map.md` for files directly in `src/`); `docs_map_tests` fails without it.
- Make a bundled plugin emit notes: `clap_plugin_support::note_out` (`impl PluginNotePorts` with `INPUTS`/`OUTPUTS` tables, `Instance::note_ports_ext()` as its `clap.note-ports`, `push_note_on`/`push_note_off` at a frame in `process`); a MIDI effect also declares the `note-effect` feature. `plugins/slimphonic_arpeggiatore/src/lib.rs` does all of it.
- Rebuild a `.clap`: `scripts/ritual.sh rebuild-clap <plugin>` (writes `plugins/<crate>/<host triple>/`). A bundled `.clap` path in code: `plugin_library::bundled_clap(crate_dir, file)`.
- Regenerate a plugin's contract golden: `SLIMPHONIC_UPDATE_GOLDEN=1 cargo test clap_contract` after rebuilding its `.clap` (`src/clap_host/contract_tests.rs`, goldens in `testdata/clap_contract/`).
- Put an OS call anywhere near the audio path: behind `src/platform/`.
- A symbol or icon glyph: `ui::icons`, never a literal.
- Add a hardware output slot: slots are handed out in `app_bus_hardware.rs`'s `publish_audio_outputs` from `HardwareBuses::next_slot` (never reused) and asked of the stream with `AudioStream::set_extra_outputs`; the engine writes a slot in `audio/hardware_bus.rs`, the fake backend reads it back with `FakeDriver::extra_output(slot)`.
- Add a section to the performance panel: its struct, ranges, `is_neutral`, `hash_into` and its place in `perform`'s order in `src/midi_performance.rs` (every carrier takes `Performance` whole); its `*Data`, `performance_to_data` and the clamped `performance_from_data` in `src/project.rs`; its row in `section_rows` (`src/piano_roll/performance_pane.rs`); its tests in `src/midi_performance/tests.rs`.
- Add a Bus window action: a `BusAction` variant (`ui/bus_window.rs`), its arm in `apply_bus_action` (`app_bus_hardware.rs`; a hardware change is one undo step through `push_app_undo` then `publish_hardware`), and the widget that emits it.
- Retire a data folder the app no longer uses: add its name to `RETIRED_DATA_DIRS` (`src/data_housekeeping.rs`) in the commit that deletes its code; `remove_retired_dirs` removes it from `settings::data_dir()` on close, and an entry stays at least a release.
- Find the unsaved projects' hidden folders: `settings::unsaved_root()` (`~/.local/state/slimphonic/unsaved/<yyyymmdd-hhmmss>-<pid>`); Open Recent lists each that holds a `project.json`.
- Force a version: a Manual save (Ctrl+S) writes a `-manual` one; a test calls `save_project(SaveTier::Manual)` (`app_versions_tests.rs`'s `opened_project` rig), `revert_to(&version)` brings one back.
- Read the session marker: `cat ~/.local/state/slimphonic/sessions/<pid>.json` (project folder, pid, start time, boot id, stage, takes); it is live only while pid, start time and boot id match a running process (`app_state/session_marker.rs`).
- Rescue a project whose plugin crashes on load: `slimphonic --safe-mode <folder>` (`app_command_line.rs`); every plugin stays a kept-but-missing slot until the next File > Open.
- A headless egui frame (test or self-measuring panel): `headless_frame::run_frame(&ctx, input, |ui| ..)` (the closure gets the root `Ui`, `ui.ctx()` the context), never `ctx.run` directly. A test that shows a viewport calls `headless_frame::draw_viewports_in_the_frame(&ctx)` first: an embedded one is an invisible, content-sized `Window`.
- Find what stalled a frame, a save or a job: `grep -E "slow (frame|save|job)" ~/.cache/slimphonic/slimphonic.log` (`app_state/frame_trace.rs`): a frame over 200 ms names its passes over 5 ms (autosave, plugins, midi hotplug, midi sync, audio link, pre-draw, top menu, browser, mixer, effects pane, tracks, instrument windows, piano roll windows, automation editors, bus window, dialogs, effect windows, draw), the plugins' own GUI service as "native gui" (counted inside the window passes), and after `;` the one instrument or effect window that took 100 ms or more ("slowest window: effect window Reverb on Bass"); a save over 100 ms its tier, the files written into `samples/` and the files only checked (with the MB read); a job over 200 ms (`slow job kit import`, `sampler load`, `pad file drop`) its name and what it worked on (`app_state::log_slow_job`).
- See why a file dropped on a plugin's docked window did nothing: run with `SLIMPHONIC_GUI_DEBUG=1` and read the `[gui] xdnd:` lines (relay window, proxy set and cleared, the window tree and its XDND-aware windows, each forwarded message, the outcome, any error that turned the relay off); `SLIMPHONIC_XDND_RELAY=0` switches the relay off and gives back winit's own handling (`embedded_gui/xdnd_io.rs`).
- A test that crashes a child process on purpose (a re-executed test binary, a test plugin's Crash trigger): call `platform::process::no_core_dumps()` first in the child's entry, or systemd-coredump writes a 0.9 MB dump per crash. `RLIMIT_CORE` 0 does not stop it (a piped `core_pattern` ignores the limit); `PR_SET_DUMPABLE` 0 does. `a_child_crashed_on_purpose_leaves_no_core_dump` (`crash_record/child_tests.rs`) checks the entries.
