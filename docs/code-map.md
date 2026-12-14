# Code map: `src/`

One row per file directly in `src/` and one per subdirectory. "Owns" is the
concept, in at most about 20 words, taken from the file's own `//!` doc
comment and its public items. "Area" is the document to read before changing it.

## Files

| File | Owns | Area |
|---|---|---|
| `app_automation.rs` | Automation clip/instance lifecycle (track-bound and clip-bound), the LFO-macher's clips (creating one, `refresh_generated_automation` setting the render tempo, `grow_instances_to_minimum`, `apply_lfo_edits`) and resolving both into the audio thread's flattened shapes each frame. | `docs/session-model.md` |
| `app_command_line.rs` | The command line: `--safe-mode <folder>`, `--version`, `--self-test` (the rest is left for eframe). | `docs/session-model.md` |
| `app_command_line_tests.rs` | Test-only: the parsing, safe mode's open, save and end, the self-test run. | `docs/session-model.md` |
| `app_self_test.rs` | `--self-test`: isolates the process in a temporary home, loads every bundled plugin, renders the smoke song offline on a headless engine, prints `[self-test]` lines. | `docs/session-model.md` |
| `app_sections.rs` | The song's sections in the session: add at a beat, rename, move or resize through the clamp, colour, remove, select; each one undo step. | `docs/session-model.md` |
| `app_sections/` | Tests for those actions: undo and redo, the dangling selection, selecting against clips, save and reopen, a bad file. | `docs/session-model.md` |
| `app_session_marker.rs` | The session marker (a file per running window naming its project): written on a home change, removed on a clean quit, reopens a crashed session's project, the crash-loop guard, the same-folder refusal. | `docs/session-model.md` |
| `app_locks.rs` | Locks in the app: `take_listed_pieces` writes the pieces the last look listed into this installation's lock file before they are saved, `free_my_locks` frees them on leaving the song. | `docs/session-model.md` |
| `app_edit_gate_tests.rs` | Test-only: a Lane another holds refuses its edits with the holder's name, a frozen lane still says Unfreeze, the holder table follows the lock files. | `docs/session-model.md` |
| `app_locks_tests.rs` | Test-only: the first edit takes before the save, leaving frees, only a saved song's writer takes. | `docs/session-model.md` |
| `app_pieces_watch.rs` | The piece watch: `look_at_pieces` finds which pieces of the song an edit changed, writing no file; `watch_pieces` (from the 0.25 s poll and before every save into the song's own folder) is that look, then the locks (`app_locks.rs`); `rebaseline_pieces`. | `docs/session-model.md` |
| `app_pieces_watch_tests.rs` | Test-only: each edit lists exactly its pieces, automation and the piano roll's tab list nothing, a save is not an edit, a render and an unsaved or read-only song are not looked at, the clip cache, the retract rule. | `docs/session-model.md` |
| `app_presence.rs` | Presence in the app: the people file's write and heartbeat, the 5 s look at the folder, read-only while another session has the song open (the refusals at the write funnels), Open anyway. | `docs/session-model.md` |
| `app_presence_tests.rs` | Test-only: two windows of one computer: read-only open, a dead window's file, the refusals, Save As, Open anyway. | `docs/session-model.md` |
| `app_session_marker_tests.rs` | Test-only: the session marker's reopen, guard and refusal. | `docs/session-model.md` |
| `app_busy.rs` | The busy job slot's runner (`run_busy_jobs`, one `match` over `BusyJob`): the slow GUI-thread operations queued by their entry points run one frame later, behind the busy cursor. The slot is `app_state/busy.rs`. | `docs/session-model.md` |
| `app_busy_tests.rs` | Test-only: the busy job slot through whole app frames (the cursor, one frame later, order, save then quit or open). | `docs/session-model.md` |
| `app_autosave.rs` | The autosave scheduler (`autosave_tick`, what blocks it, the take-start hook); the tiers themselves are `save_project` in `app_project_io.rs`. | `docs/session-model.md` |
| `app_versions.rs` | Versions on disk (opened, manual, timed; ten kept; kept = named by Save Version, never pruned) and File > Versions…. | `docs/session-model.md` |
| `app_versions_tests.rs` | Test-only: the version kinds, keep rules and Revert. | `docs/session-model.md` |
| `app_save_undo_tests.rs` | Test-only: Save As of an unsaved project clears undo, a regular save survives undo, a missing sample source costs a warning. | `docs/session-model.md` |
| `app_tempo_row.rs` | The tempo row in the session: `project_map()` (the row compiled around the start tempo, cached) and `played_map()` (flat at a followed clock's tempo), `placed_tempo_row`, `refresh_tempo_row` and the placement rule (`clip_fits`, `place_clip`). | `docs/session-model.md` |
| `app_tempo_menu.rs` | What the tempo field's menu and the start-tempo triangle do: Tap (`tap_tempo`), the field's stopped/playing value and start-tempo edit, and the restretch question of start-tempo edits only. | `docs/session-model.md` |
| `app_state.rs` | The `SlimphonicApp` state groups (`app_state/`): `Takes`, `ComputerKeys`, `Renames`, `Dialogs`, `PerfReadouts`, `PlayHelpers`, `SaveState`, `TracksView`, `UndoState` and `TrackView` (inside `Track`) so far, one struct per concern. | `docs/session-model.md` |
| `app_bake.rs` | Bake audio, session side: the track menu's Bake entries, the connections a bake would cut (`bake_casualties_of`; a bake confirms and cleans up), the swap of a track's sound for a sample clip in one undo step. Renders through `app_freeze.rs`'s run. | `docs/session-model.md` |
| `app_bus_hardware.rs` | A Bus that stands for hardware (External Hardware plan): `BusHardware` (kind Output or Input, signal Audio or MIDI, a `PortPick`) on `Track::hardware`, the port lists the Bus window offers (`PortLists`, `lacks` says a saved port is gone), `apply_bus_action` (one undo step, a new kind or signal clears the port), the take track (`ensure_child_track`, `sync_take_tracks`), the hardware rope (`connect_hardware_rope`, the applied latency), Measure latency, the project record (`hardware_to_data`, `hardware_from_data`) and the publish to the engine (`sync_hardware_buses`: extra outputs, note senders, the Input Bus binding, returns). | `docs/session-model.md` |
| `app_bus_hardware/tests.rs` | Test-only: `app_bus_hardware.rs` on the fake backend: the Bus window actions and undo, input knobs, the hardware rope, the `Loopback` rig and Measure latency, send and take tracks. | `docs/session-model.md` |
| `app_clip_audio.rs` | The clip player's feed: decodes the samples Sample and Recording tracks place (on a worker, at the device rate) and, once a frame, publishes each track's `ClipSchedule` built from `clip_mix`. A stretched clip plays the render for its (sample, ratio), the nearest earlier one until the new one lands. | `docs/session-model.md` |
| `app_clip_preview.rs` | The standalone clip-audition transport (Ctrl+Space): previewing a MIDI clip independent of the song transport; its `start_notes`/`release_ended`/`release_all` are shared with clip play. | `docs/session-model.md` |
| `app_clip_play.rs` | Clip play: Space in a piano roll loops the clip's play range, the song where the placement plays it and the clip's own notes where it does not. | `docs/session-model.md` |
| `app_clips.rs` | Clip-placement operations shared by every kind, generic over `PlacedClip`: move, remove, finish a Ctrl+drag duplicate, place a new clip (`place_clip`); the clip multi-selection (`clip_selection`), the set edits (move, copy-drag, Ctrl+D, delete, split, quantize, the Left/Right nudges) and the clip clipboard. | `docs/session-model.md` |
| `app_eraser.rs` | The right-drag eraser: one sweep removes the placed clips, interior automation points and Mixer cables it crosses as one undo step, counted in the Status bar; a right-click is a stroke of length zero. | `docs/session-model.md` |
| `app_export.rs` | Export's session side: the offline render's state, advanced for `ui/export_ui.rs`; the engine half is `audio::render`. | `docs/session-model.md` |
| `app_follow.rs` | Follow playhead (Off, Page jump, Smooth scroll: the Tracks pane's scroll while playing) and the count-in choices; both per project, set from the Play button's right-click menu. | `docs/session-model.md` |
| `app_freeze.rs` | Freeze, session side: a track plays a rendered file instead of its plugins; the menu actions, the modal render with its edit generation, the decoded-buffer cache undo reads, republish after a tempo or rate change, the project file block and its validation on load. Engine halves: `audio::track_render`, `audio::frozen`. | `docs/session-model.md` |
| `app_groovebox_song.rs` | The Groovebox song pattern: a Groovebox track with no MIDI (own lane or a Group above) plays its selected slot looped from beat 0 to the end of the song's last bar, as a pseudo clip and instance the playback and the lane both read; `publish_midi_notes` hands it over, export and freeze read the same published notes. | `docs/session-model.md` |
| `app_groovebox_song_tests.rs` | Test-only: the song pattern's end, its MIDI test, slot switch, Play interplay and freeze. | `docs/session-model.md` |
| `app_groovebox_play.rs` | Groovebox Play: Space in a Groovebox window loops the song over one pattern from the bar under the playhead, the pattern sounding there as temporary MIDI beside the track's clips; a slot picked while playing waits for the wrap. | `docs/session-model.md` |
| `app_groovebox.rs` | The Slim Groovebox pattern on its track: kept in step with the instrument, edits as undo steps, rows added and removed (the last one empties its pad, undone with the plugin state), rows grown to filled pads each frame. | `docs/session-model.md` |
| `app_grouping.rs` | Group Tracks on the session model: group, ungroup, dissolve, hierarchy-aware track drop, Add Automation. | `docs/session-model.md` |
| `app_ab.rs` | The A/B switch's session side: the listened Reference (`AbState`, runtime only), `set_ab` its one writer, the Backquote key, `settle_ab`. Tests in `app_ab_tests.rs`. | `docs/session-model.md` |
| `app_ab_tests.rs` | Test-only: the A/B switch's key, fallbacks to the song, and that it is never saved or an undo step. | `docs/session-model.md` |
| `app_meter_bridge.rs` | Slim Meter Bridge's session side: `add_reference_track` (the Add menu and the drop line: the track plus a Bridge at the end of Master's chain, one undo step), `settle_meter_bridges` once a frame (a following Bridge's followed reference is `AbState::last`; every Bridge's pair tap is drained into its readings). Tests in `app_meter_bridge_tests.rs`. | `docs/session-model.md` |
| `app_meter_bridge_tests.rs` | Test-only: "Add reference track" and the Bridge (one undo step, a full chain, one Bridge only), Follow through the engine's picks, what is saved of it. | `docs/session-model.md` |
| `meter_bridge.rs` | What a Slim Meter Bridge slot keeps (`EffectSlot::bridge`): the saved Follow flag, the runtime followed reference, and the readings the per-frame drain of its `StereoPair` tap fills (the Tonal balance spectra, analysed only while its panel is shown). | `docs/plugin-hosting.md` |
| `meter_bridge/stereo.rs` | The Stereo accumulator, kept only while the panel is shown: per side and band (Low below 120 Hz, Mid to 2 kHz, High) the width (side over mid plus side energy, 3 s of tenth-second buckets, from `crossover::Lr4Split3` on mid and side) and the shared `Correlation`. | `docs/plugin-hosting.md` |
| `meter_bridge/dynamics.rs` | The Loudness and dynamics accumulator, counted always: per side a `loudness::LoudnessMeter` plus per tenth-second the true peak and the below-120 Hz peak and energy (PSR, low-end crest over 3 s), the integrated and range read off the meter's histograms at every reading, a tap gap marking "incomplete". | `docs/plugin-hosting.md` |
| `meter_bridge/readings_tests.rs` | Test-only: mono and anti-phase width and correlation, the same file on both sides, integrated, range and true peak against `LoudnessMeter` on the whole file, PLR, PSR, the low-end crest, the range's dash, Reset, a stop and a gap, loudness counted with the window closed, the bounded and allocation-free drain. | `docs/plugin-hosting.md` |
| `meter_bridge/tonal.rs` | The Tonal balance accumulator: per side (song, reference) a mono mix of the pair tap, one `BandAnalysis` per 8192-frame hop (at most four hops per drain), the hops of the last 3 s averaged as power into 31 third-octave and 121 twelfth-octave bands (centred on 10^(k/10) and 10^(k/40) Hz, 20 Hz - 20 kHz), read in dB as measured. | `docs/plugin-hosting.md` |
| `meter_bridge/tonal_tests.rs` | Test-only: identical sides, a 1 kHz tone at both resolutions, no level matching and the Difference's sign, Reset, nothing analysed while not shown, the bounded work per drain. | `docs/plugin-hosting.md` |
| `actions.rs` | The main window's shortcut table (`ROWS`: `Action`, settings id, F1 group and name, default chords), `Chord` and its text form, the `Keymap` with the `settings.json` overrides, `pressed(ctx, Action)`, the generated F1 list. | `docs/session-model.md` |
| `actions/tests.rs` | Test-only: tests for those: the text round trip, the table's order, the overrides entry by entry. | `docs/session-model.md` |
| `app_keys.rs` | The main window's DAW-wide keys, fixed in every control scheme, and the F1 shortcuts list (`FIXED_KEYS`), including the Left/Right clip nudges; Ctrl+C/X/V live in `ui/tracks.rs` beside Ctrl+D, `split_selected_clips_at_playhead` and `quantize_selected_clips_start` in `app_clips.rs`. | `docs/session-model.md` |
| `app_inputs.rs` | Model glue for a Recording track's external input: connect, async open, and each take's life from armed to placed. | `docs/session-model.md` |
| `app_midi.rs` | MIDI clip/instance lifecycle: create, import, rename, clone, delete, place, move, remove; the piano roll opener carries the instance the editor maps through. | `docs/session-model.md` |
| `app_midi_links.rs` | Controller links on the session: a hardware CC bound to a parameter, drained per frame into knob moves, plus the Latch recorder. | `docs/session-model.md` |
| `app_midi_record.rs` | MIDI recording, GUI side: captured live events become per-track takes that Stop turns into library clips in one undo step. | `docs/session-model.md` |
| `app_link_sync.rs` | Ableton Link, session side: `set_link_enabled` (exclusive with Follow MIDI clock, remembered), `poll_link_sync` (the session's tempo into `external_bpm`, the GUI's own tick when no callback runs), `steer_link` (the shared phase lock's input), the quantized launch of Play with peers, Start Stop Sync, `write_own_tempo` (the user's tempo to the session), quit teardown. | `docs/session-model.md` |
| `app_link_sync_tests.rs` | Tests for it on the fake backend and `FakeLink`; the submodules `app_link_sync_tests/lock.rs`, `lock/launch.rs` and `lock/start_stop.rs` run the lock, the launch and Start Stop Sync on simulated clocks. | `docs/session-model.md` |
| `app_listen.rs` | The Listen tool's song transport: a held press on a Tracks lane plays from the grid line at or left of it, the release stops and puts the playhead and start position back; refusals and the per-frame end check (`Listening`, `start_listening`, `update_listening`). | `docs/session-model.md` |
| `app_listen_tests.rs` | Tests for it on the fake backend: a press playing from its beat and its end restoring playhead and start position (Stop twice still lands on 0), the refusals with their Status lines, every end trigger and a transport command that wins. | `docs/session-model.md` |
| `app_midi_sync.rs` | Session side of external MIDI clock sync: switching modes and applying a followed clock through the transport paths. | `docs/session-model.md` |
| `app_online_libraries.rs` | Online libraries, app side: the web child's process and pipes, the data folder's lock, the window's 15-minute clock, Status bar notices, unpacking downloaded packs. | `src/online_libraries/CLAUDE.md` |
| `app_plugin_host.rs` | Per-frame host services for hosted plugins: main-thread callbacks, ready run-loop fds, the `clap.log` drain, track naming. | `docs/session-model.md` |
| `app_project_io.rs` | Project new/open/save plus the sample-folder housekeeping that runs on save. | `docs/session-model.md` |
| `app_routing.rs` | Routing edits on the session: adding a connection through the cycle check, and deleting tracks that Buses/Groups still use. | `docs/session-model.md` |
| `app_samples.rs` | Sample clip/instance lifecycle (the library tempo from ACID or the estimate, clip stretch) and the Sampler loading paths (smpl root, ACID root or detected pitch, each placed in A3..F5 by whole octaves with `fold_root` on load and Detect but never on a hand-set root or a project load, fine tune, loop and tempo applied once from `wav_meta`). | `docs/session-model.md` |
| `app_slice_kit.rs` | Send to Drum Kit, app side: the slice files written on a worker (`slice_export.rs`, the job on the Sampler's `TrackView::kit_send`), then one undo step: a Drum Kit track right under the Sampler's, a pad per slice with its gain and pitch, the slice clip on the pad keys. | `docs/session-model.md` |
| `app_smoke.rs` | Smoke-play mode (`SLIMPHONIC_SMOKE=1`): builds a tiny song, plays it, prints the dropout counters, closes normally. | `docs/session-model.md` |
| `editor_window.rs` | The `EditorWindow` enum: what the one-open editor policy opens and what window placement keys by. | `docs/session-model.md` |
| `app_tracks.rs` | Track and instrument/plugin lifecycle: add/remove/reorder, load instruments and effects, editor GUI lifecycle. | `docs/session-model.md` |
| `app_transport.rs` | The main song transport: play/pause, stop, audio-callback watchdog, the output-link check (`check_output_links`) and Reconnect audio, song and loop length helpers; `push_song_loop` pushes the Tracks range, or clip play's span while it runs. | `docs/session-model.md` |
| `app_undo.rs` | App-level undo/redo: snapshot types and the snapshot, push and restore machinery; a Sampler's slice table as app steps (`edit_slice_table`, `apply_slice_action`). | `docs/session-model.md` |
| `app_web_catalog.rs` | The plugin catalogue's session model: catalogue, install jobs per entry, entry status, install records in settings. | `src/web_catalog/CLAUDE.md` |
| `atomic_value.rs` | `AtomicF32`: lock-free f32 storage shared between the GUI and the audio callback. | `src/audio/CLAUDE.md` |
| `audio_input.rs` | Backend-agnostic half of audio input capture for a Recording track's external input. | `src/audio_input/CLAUDE.md` |
| `audio_role.rs` | `run_as_audio_role`: runs a plugin's audio-thread-only calls off the main thread when no audio thread processes it. | `docs/plugin-hosting.md` |
| `audio.rs` | The audio engine: `AudioEngine`, `EngineProcess`, `mix_callback`, the shared transport atomics and the gain laws; the block's phases live in `src/audio/`. | `src/audio/CLAUDE.md` |
| `automation_override.rs` | The automation-override epoch: a user-touched parameter is left alone by automation for the rest of the pass. | `docs/session-model.md` |
| `automation.rs` | Automation data model and evaluation: library clips (drawn, or generated by an LFO with a render cache), instances, and the placed shapes the audio thread reads, with the overlap crossfade. | `docs/session-model.md` |
| `clap_host.rs` | The hand-rolled CLAP host: `ClapEffect` and `ClapInstrument`, the host callbacks and extensions. | `src/clap_host/CLAUDE.md` |
| `clip_mix.rs` | `resolve_clips`: what each clip on a Sample or Recording track plays, pure (audible span, auto and manual fades with their crossfade law, edge declick, covered clips) plus the `weights_at` top-down walk; the Tracks lane draws from it and the engine plays from it. `ClipStretch` (Off, ToTempo, a ratio) and `STRETCH_RATIO_RANGE` live here; a stretched clip's source length is the stretched one. | `docs/session-model.md` |
| `clip_placement.rs` | `Placement` and the `PlacedClip` trait: the one shape every placed clip shares for move, trim, hit-test, persist; a resize drag's state carries a minimum length. | `docs/session-model.md` |
| `clip_time.rs` | `ClipTime`: where a MIDI clip's beats sit in the song through one placement (the editor's, else the earliest): the audible first pass (the whole placement when it repeats its content: a generator or a looped clip placed longer) and the clip-beat/song-beat maps. | `docs/session-model.md` |
| `clock_drift.rs` | Clock drift measurement between the output and each capture device (the cpal and libpulse path; a JACK input is on the output's clock and has none). | `src/audio_input/CLAUDE.md` |
| `controls.rs` | The control scheme: the five choices (precision, copy and selection modifiers, right-click action, rename gesture) with presets and self-repairing rules; the one query API every gesture decision asks (`snap`, `click_mods`, `copy_drag`, `rmb_on_item`, `eraser`, `rename_click`, `describe`); `controls::current()`. | `docs/session-model.md` |
| `computer_keyboard.rs` | The scale-locked computer-keyboard-as-MIDI mapping: pure lookup from physical key to note. | `docs/session-model.md` |
| `data_housekeeping.rs` | What the app tidies in its own data folder on close: `RETIRED_DATA_DIRS` / `remove_retired_dirs` (folders an older version made), and the staged downloads' pruning. | `docs/session-model.md` |
| `data_housekeeping_tests.rs` | Test-only: retired folders and the pruning, in temp folders. | `docs/session-model.md` |
| `decoded_audio.rs` | `DecodedAudioCache` (decoded, device-rate buffers, keyed and tagged by rate) shared by the frozen and clip players, and `ClipDecodeWorker`, which decodes a library sample off the GUI thread and renders each (sample, ratio) of a stretched clip from the file (`stretch_offline`). | `docs/session-model.md` |
| `headless_frame.rs` | The one headless egui frame (`run_frame`) every test and self-measuring panel runs through, so an egui upgrade edits one function. | `src/ui/CLAUDE.md` |
| `edit_history.rs` | A per-editor undo/redo history over whole-state snapshots, shared by the piano roll and the automation editor; a plugin window's two undo lanes (`UndoLanes`, `take_window_step`: knob edits and app steps in one order). | `docs/session-model.md` |
| `versioned.rs` | `Versioned<T>`: a value whose `&mut` access bumps a process-unique generation, so a per-frame pass compares one integer to know it changed (`MidiClip::notes`). | `docs/session-model.md` |
| `effects.rs` | The format-neutral insert-effect chain (`Effect`, `EffectChain`, `EffectSlot`, `EffectControl`, `SlotSource`/`SlotInput`: a slot's sidechain and MIDI sources) for LADSPA, CLAP and VST3. | `docs/plugin-hosting.md` |
| `effects/spectrum_tap_tests.rs` | Test-only: the pre, post and sidechain spectrum taps read back aligned. | `docs/plugin-hosting.md` |
| `effects/sidechain_tests.rs` | Test-only: missed-lock reporting, latency sums and the sidechain slice reaching a processor. | `docs/plugin-hosting.md` |
| `effects/automation_taper_tests.rs` | Test-only: log and linear control tapers under automation. | `docs/plugin-hosting.md` |
| `effects/user_edit_tests.rs` | Test-only: `apply_user_edit` latching and touch recording. | `docs/plugin-hosting.md` |
| `effects/bundled_effect_kind_tests.rs` | Test-only: bundled effect kinds round-trip through their plugin ids. | `docs/plugin-hosting.md` |
| `effects/chain_mirror_tests.rs` | Test-only: the GUI mirror agrees with the audio list; no chain lock held while closures or drops run. | `docs/plugin-hosting.md` |
| `effects/control_flags_tests.rs` | Test-only: CLAP parameter flags map one to one. | `docs/plugin-hosting.md` |
| `effects/chain_power_tests.rs` | Test-only: a chain that is off passes the buffer untouched and resets slots on turning on. | `docs/plugin-hosting.md` |
| `effects/rebased_tests.rs` | Test-only: a drag on a heard picture rebases the written value. | `docs/plugin-hosting.md` |
| `effects/stable_id_tests.rs` | Test-only: a control found by its stable id. | `docs/plugin-hosting.md` |
| `embedded_gui.rs` | Embeds a hosted plugin's native X11 GUI (CLAP or VST3) into a borderless companion window. | `src/clap_host/CLAUDE.md` |
| `env_switch.rs` | Every boolean `SLIMPHONIC_*` switch, one value table: `parse`/`read` (on unless an off spelling: `JACK_AUTO_RECONNECT`, `REALTIME`, `INHIBIT`) and `parse_off_by_default`/`read_off_by_default` (`SMOKE`, the debug switches), called once per run. | `docs/session-model.md` |
| `env_switch/tests.rs` | Test-only: the two value tables. | `docs/session-model.md` |
| `export_pipeline.rs` | Export's post stage: the render's temporary float master turned into the chosen files (WAV via `wav_writer`, the rest via `sndfile`). | `docs/session-model.md` |
| `fd_waker.rs` | One process-wide thread that wakes the GUI when a watched fd (companion X11 connection, plugin run-loop fd) is ready. | `docs/plugin-hosting.md` |
| `gui_wake.rs` | `wake()`, the one way any thread (the audio thread and workers included) asks the idle GUI for a frame: an atomic and a doorbell ring, a `gui-wake` thread repaints once per 50 ms at most; started from the app's set-up. | `src/audio/CLAUDE.md` |
| `file_kind.rs` | What kind of file a path names by its extension (`FileKind::of`), each kind's extensions and its name in a sentence (`described`), and the one case-insensitive match (`has_extension`). | `docs/session-model.md` |
| `file_kind/tests.rs` | Test-only: every kind's extensions in any case, no extension in two tables, what is Other, a kind described with its extensions. | `docs/session-model.md` |
| `fonts.rs` | The app's fonts: DejaVu Sans Condensed and DejaVu Sans Mono for code, nothing else. | `src/ui/CLAUDE.md` |
| `hardware_latency.rs` | Measuring a hardware pair's round trip: the five-ping plan, the click, the median / instability / nothing rule and the replies read off the take or the MIDI tap. Pure; the engine writes the pings, `app_bus_hardware.rs` runs the measurement. | `docs/session-model.md` |
| `instrument.rs` | The format-neutral `Instrument` trait (notes, `note_expression_at`, CC) and `TransportInfo`, the per-block transport state. | `docs/plugin-hosting.md` |
| `key_set.rs` | `KeySet`: a `Copy` (channel, key) bit set, 16 x 128, for held notes (`plugin_sleep::HeldNotes`, `midi/note_sender.rs`); `AtomicKeySet`, the same as atomics with an `any` flag, for the MIDI stage's `StageKeys`. | `src/audio/CLAUDE.md` |
| `key_set/tests.rs` | Test-only: `KeySet`'s masking, clearing and drain order, and `AtomicKeySet`'s. | `src/audio/CLAUDE.md` |
| `ladspa.rs` | The hand-rolled LADSPA host (effects only): scanning and instantiating as an `Effect`. | `docs/plugin-hosting.md` |
| `live_events.rs` | Wait-free delivery of live note/controller events from the MIDI thread and GUI to the audio thread, incl. `NoteOffVelocity` and `NoteExpression` for a clip audition. | `src/audio/CLAUDE.md` |
| `load_safety.rs` | `LoadWarnings` and `load_guarded`: safe loading of foreign or untrusted content. | `docs/session-model.md` |
| `time_audit.rs` | Test-only: `song_time_is_converted_only_in_time_rs`, no tempo arithmetic anywhere in `src/` outside `time.rs` (a float 60 counts outside the engine only next to tempo, bpm or beat) (marker `// not song time: <why>`), and `the_tempo_range_is_written_once_in_time_rs`, no second tempo range literal (marker `// not a tempo bound: <why>`). | `src/audio/CLAUDE.md` |
| `lock_discipline_tests.rs` | Test-only: proves the GUI never takes an audio lock and structural edits hold one only for a pointer swap. | `src/audio/CLAUDE.md` |
| `lock.rs` | Poison-tolerant `Mutex` access and `AudioMutex` (`try_lock_audio` / `lock_structural`). | `src/audio/CLAUDE.md` |
| `sections.rs` | Named song sections: spans on the shared placement, never overlapping; the create span, the neighbour clamp `clamp_edit`, the load rule `keep_usable`. | `docs/session-model.md` |
| `sections/` | Tests for the section rules. | `docs/session-model.md` |
| `loop_range.rs` | The song's loop range: a content-free placed clip on the timeline, and where Play starts. | `docs/session-model.md` |
| `main.rs` | Type definitions (`SlimphonicApp`, `Track`, `TrackKind`, ...) and the top-level `eframe::App::ui` glue. | `docs/session-model.md` |
| `metering.rs` | Allocation-free level metering: peak/RMS dBFS, A-weighted RMS, `LevelMeter` (short-term LUFS, dB(A), peak: the Master's and each capture's), VU ballistics. | `src/audio/CLAUDE.md` |
| `metering/level_meter_tests.rs` | Test-only: `LevelMeter` against BS.1770 tones, the 3 s window, no allocation. | `src/audio/CLAUDE.md` |
| `link_sync.rs` | Ableton Link: `Link`, the safe owner of one `ableton::Link` session on Linux (create, then the `LinkSession` seam), and the off-Linux stub whose `new` fails (`UNAVAILABLE`; `build.rs` compiles the C++ shim on Linux only). The callback calls `LinkAudio`; the app side is `app_link_sync.rs`. | `docs/session-model.md` |
| `link_sync/ffi.rs` | Hand-written declarations of the shim's C API (Linux). | `docs/session-model.md` |
| `link_sync/shim.cpp` | The only C++ in the app: a C face over plain `ableton::Link`, one audio tick and one application tick that apply a request and read the session, every entry `noexcept` and catching everything. Audited in `third_party/ableton_link/README.md`. | `src/audio/CLAUDE.md` |
| `link_sync/seam.rs` | The `LinkSession` trait (enable, Start Stop Sync, peers, the audio and application ticks) and the plain `Request`, `Stamp`, `LinkError` that cross it, on every platform. | `docs/session-model.md` |
| `link_sync/audio.rs` | The Link audio half: `LinkAudio` (one tick per callback behind the `Published` session handle, the owner claim, request atomics with an epoch echoed in the stamp on a `SeqCell`). | `docs/session-model.md` |
| `link_sync/fake.rs` | Test-only `FakeLink`: a deterministic session the test drives (clock with ppm drift, peers, peer tempo and start/stop). | `docs/session-model.md` |
| `link_sync/fake_tests.rs` | Test-only: the fake's semantics, the stub's message, one scenario run on the fake and the real shim. | `docs/session-model.md` |
| `link_sync/audio_tests.rs` | Test-only: the audio half against the fake (stamp, epoch, claim, retire handshake, no allocation, clock gap). | `docs/session-model.md` |
| `link_sync/tests.rs` | Test-only: the shim over a real Link offline (tempo times time, start and stop, 20 create/destroy, the caught exception) and the ignored two-instance discovery test. | `docs/session-model.md` |
| `lane_owner.rs` | `LaneOwner` (a track, one clip-bound automation lane of a MIDI clip, or the tempo row): who owns a lane of clip instances; the drag payload, the move/remove/duplicate helpers and `all_automation_instances()` / `instances_mut(owner)` go through it. A drag never crosses owner kinds (`drag_may_cross_to`). | `docs/session-model.md` |
| `midi_clip.rs` | A MIDI clip's data model: `MidiClip`, `MidiNote` (with release velocity and per-note expressions), clip-bound automation lanes, per-clip view state, the editor's runtime fields (placement, play range, playhead; not saved), the clip's performance settings and `skips_midi_effects` as fields (`midi_performance.rs` owns them). | `docs/session-model.md` |
| `midi_file.rs` | A minimal Standard MIDI File codec (Type 0) for round-tripping clips as real `.mid` files; the note-off carries the release velocity; `order_key` is the loader's note order. A note's own tuning and pressure go as MPE (configuration message, member channels, bend and channel pressure before each note-on), written only when some note has one. | `docs/session-model.md` |
| `midi_generator.rs` | MIDI generators: clip content computed from a small parameter set, with rendered notes as a cache; also the Browser's `GeneratorTemplate` (Schrittmacher or LFO-macher) and its target. | `src/midi_generator/CLAUDE.md` |
| `midi_performance.rs` | How a MIDI clip's written notes are played: `Performance` (master switch kept on, seed, each pass, one block per section in the order Arp, Chance, Velocity, Strum, Flam, Humanize, each with `is_neutral()`: off is a value), its value ranges, and `perform` with its shared parts: the seeded per-note draw keyed on content (`Dice`), the edge rule for moved notes (`Edges::place`), the one chord grouping (`chords`), Protect root's flags (`root_flags`, cached in `RootCache`), the played view's `PlayedNotes`. Pure, carried with the clip's content and saved in its library entry. | `docs/session-model.md` |
| `midi_performance/tests.rs` | Test-only: `perform`'s sections: Velocity (the formula, the 1..=127 clamp, the centre), Humanize (repeatable draws, seeds, bounds and edges, what rerolls a note, each pass, expression shifts), the chord grouping, Strum, Flam (grace notes and Humanize), Chance (rates, Skew, Protect root, chords named once) and the Arp (steps, held tones, Range, added notes); the played view's notes. | `docs/session-model.md` |
| `midi.rs` | `MidiManager`: several MIDI input devices via `midir` with hotplug, the computer keyboard as device 1, and the linked-CC divert. | `docs/session-model.md` |
| `midi_links.rs` | Controller links, the pure half: absolute or relative CC reading, percent per message, the last-moved CC tracker. | `docs/session-model.md` |
| `midi_sync.rs` | External tempo/transport sync over MIDI clock: internal, follow, and send modes. | `docs/session-model.md` |
| `natural_order.rs` | Names in reading order (`natural_cmp`, `sort_paths`): digit runs as numbers, letters without case; every list of files and clips the Browser shows. | `src/ui/CLAUDE.md` |
| `polled_cache.rs` | `PolledCache<V>`: values read from files or folders, kept until a 4 s sweep (only the entries used since the last one) sees a watched path's mtime move; the Samples listings, the file picker, the preset arrows, `settings.json` and the File menu's recent list all read through it; the app's own writes `invalidate`. `read_dir_entries` is the one folder listing every browser and picker reads through, hidden entries (`platform::fs::is_hidden`) left out. | `src/ui/CLAUDE.md` |
| `polled_cache/tests.rs` | Test-only: what a sweep stats, read-once, several watched files. | `src/ui/CLAUDE.md` |
| `names.rs` | Names a user gives things and the file names made of them: `file_stem` (a display name as a file stem every OS accepts: separators and forbidden characters to `_`, no leading dots, device names prefixed), `safe_file_name` under it, `unique_name` (a free file name), `make_unique_name` (a free display name). Takes, bakes, export files, `.mid` files, samples and library folders are named through it. | `docs/session-model.md` |
| `names/tests.rs` | Test-only: the stem rule's table (each forbidden character, dots, device names, empty, long, other scripts) and the free names. | `docs/session-model.md` |
| `name_color.rs` | A stable OKLCH color derived purely from a name, so a clip's color matches everywhere. | `docs/session-model.md` |
| `note_input.rs` | `NoteInput`: an effect slot's delay queue that puts the notes of its MIDI source on the slot's own clock, and the held notes it ends on a break. | `src/audio/CLAUDE.md` |
| `note_log.rs` | `TapEvent` and the `RecordingSink` decorator: the per-block log of the notes a track sends, for effects that take its MIDI. | `src/audio/CLAUDE.md` |
| `note_queue.rs` | The one admission rule of every note queue: `EventClass`, `class_of_midi`/`class_of_tap`, `admit_with` (the capacity and the room kept for releases as arguments) and `admit`, with `HELD_NOTE_SLOTS`, `NOTE_RESERVE` and what ends sound. | `src/audio/CLAUDE.md` |
| `one_shot.rs` | Off-GUI work that survives a panic: `OneShot` (a job that runs once, polled by the GUI, a panic or dead thread reads as `Lost`) and `WorkerThread` (the spawn, check and send shell of a long-lived decode worker its owner respawns). | `docs/session-model.md` |
| `oversampling.rs` | Oversampled hard clipping for the master bus (2/4/8x up/down through `waveshaping::HalfbandStage`). | `src/audio/CLAUDE.md` |
| `parameters.rs` | Uniform discovery, addressing and read/write of every automatable value (`PluginParam`, `list_parameters`); the touch history `RecentTouches`. | `docs/plugin-hosting.md` |
| `param_mirror.rs` | The host's side of a hosted plugin's parameters, shared by CLAP and VST3: host value, applied value, per-block delivery. | `docs/plugin-hosting.md` |
| `param_undo.rs` | Undo that comes with the control: the edit scope, the per-window history, the gesture rule. | `docs/session-model.md` |
| `piano_roll.rs` | The MIDI clip editor window: ghost clips, the shortcut table, F1 help, the two toolbar rows (name, instrument, undo/redo; the Piano / Scale tabs, modes, the Performance toggle) and the window width that follows the pane (edit operations and the performance pane in `piano_roll/`). | `src/ui/CLAUDE.md` |
| `plugin_callback_guard.rs` | The guard for format-neutral host callbacks: main-thread check with a once-only warning, plus `ffi_guard` panic catch. | `docs/plugin-hosting.md` |
| `plugin_category.rs` | What kind of instrument a plugin is, for the Browser's Instruments tab groups; pure resolution order. | `docs/plugin-hosting.md` |
| `plugin_file_drop.rs` | Files dropped on a plugin's window: the one rule (`drop_use`: a sample only for an instrument that takes samples, `takes_dropped_samples`; our own preset for the plugin's panel (`DropUse::OurPreset`) loaded through its preset bar; anything else handed to the plugin through `NativeGui::load_file`), the Status bar lines and one window-undo step per load. | `docs/plugin-hosting.md` |
| `plugin_file_drop/tests.rs` | Test-only: the drop rule, the Status lines, samples on an empty slot and the Sampler; the ignored probe of which installed CLAP plugins load a dropped file. | `docs/plugin-hosting.md` |
| `plugin_files.rs` | Maps files a plugin's saved state names (e.g. Drum Kit samples) between their place and the project folder. | `docs/plugin-hosting.md` |
| `plugin_format.rs` | The plugin-format registry: one `FormatSpec` per format and `ScannedPlugin`. | `docs/plugin-hosting.md` |
| `plugin_gui.rs` | `NativeGui`: the format-agnostic native-GUI trait implemented by CLAP and VST3. | `docs/plugin-hosting.md` |
| `plugin_host.rs` | `PluginHost`: the main-thread half and its calls (restart, offline render, state save, latency, GUI-support cache) that `EffectSlot` and `TrackHandle` each own once. | `docs/plugin-hosting.md` |
| `plugin_channels.rs` | The one channel rule between the track's interleaved stream and a plugin port (`stream_to_port`, `port_to_stream`), shared by CLAP, LADSPA and VST3. | `docs/plugin-hosting.md` |
| `plugin_channels_tests.rs` | Test-only: the channel rule row by row, and an ignored benchmark against the loops it replaced. | `docs/plugin-hosting.md` |
| `plugin_host_tests.rs` | Test-only: an effect slot and an instrument track save, restart and close through one host; the shared helpers that host a committed bundled `.clap` as an effect slot (`bundled_slot`, `through`, `half_rise`, `precise_zuiver`). | `docs/plugin-hosting.md` |
| `plugin_key.rs` | `PluginKey`: a plugin's stable identity across formats and install paths (`clap:`, `vst3:`, `ladspa:`). | `docs/plugin-hosting.md` |
| `plugin_library.rs` | Opening a plugin's shared library for every format, with the module-entry lock. | `docs/plugin-hosting.md` |
| `plugin_lifecycle.rs` | The format-neutral lifecycle gate: inactive, active, processing, and whether the audio thread may call in. | `docs/plugin-hosting.md` |
| `plugin_log.rs` | `clap.log`: a lock-free, preallocated queue for messages a hosted plugin logs through the host; the newest ERROR per plugin name (`remember_error`, `last_error_of`) for a panel's failure line. | `docs/plugin-hosting.md` |
| `correlation.rs` | `Correlation`: left against right over about 300 ms from blocks of samples (value -1..1, `active`, `SILENCE_ENERGY`); the Stereo Imager and the Meter Bridge read it, `ui/widgets/correlation.rs` draws it. | `docs/plugin-hosting.md` |
| `correlation/tests.rs` | Test-only: mono, antiphase and silence. | `docs/plugin-hosting.md` |
| `crash_record.rs` | The crash record's reader and attribution: names the plugin library, bundled plugin or own code the last run died in (Status line and log), and turns a third-party culprit's Crash protection (sandbox) on. | `docs/plugin-hosting.md` |
| `app_log.rs` | The app log: stderr (still on the terminal) and plugins' stdout chatter also go to `~/.cache/slimphonic/slimphonic.log` in the GUI run, 2 MB per file with one rotated `.1`, so a crash leaves a trace. | `docs/plugin-hosting.md` |
| `plugin_prefs.rs` | Every per-plugin Browser preference (hidden, category override) keyed by `PluginKey` with format aliasing. | `docs/plugin-hosting.md` |
| `plugin_readouts.rs` | Lock-free readouts a hosted plugin publishes for the GUI (gain reduction, sampler playhead, Luthier readouts). | `src/audio/CLAUDE.md` |
| `plugin_restart.rs` | A plugin's restart, format-neutral: suspend handshake, main-thread driver, restart-loop limiter. | `docs/plugin-hosting.md` |
| `plugin_run_loop.rs` | The run loop a hosted plugin hooks timers and fds into, shared by CLAP and VST3. | `docs/plugin-hosting.md` |
| `plugin_sleep.rs` | When a hosted plugin may sleep: the audio half stops calling `process` while the plugin needs nothing; `HeldNotes`, shared with `note_input.rs`. | `docs/plugin-hosting.md` |
| `plugin_source.rs` | `PluginSource` and `SavedPluginState`: a loaded plugin's identity and saved state, whatever its format; `Instantiated` carries its GUI half and `PluginFacts`. | `docs/plugin-hosting.md` |
| `platform/` | The one place OS calls live: `platform/rt` holds the Linux real-time primitives (rtkit, `SCHED_FIFO`, `RLIMIT_RTTIME`, `RtOutcome`, the PipeWire loop lookup; it imports nothing from `rt_priority`) with a stub for other systems; `platform/clock.rs` the monotonic `now_ns`, `platform/cpu.rs` the performance-core count, `platform/pressure.rs` the CPU pressure reading, `platform/stdout.rs` the stdout/stderr pipe and local time, `platform/suspend.rs` the suspend inhibitor held while the app plays, records or exports, `mod.rs` the per-platform graph constants (`WAKE_P99_NS`, `GRAPH_TARGET_SHARE`, `PSI_BACKOFF_AVG10`); a test keeps them out of the audio and pool code. | `src/audio/CLAUDE.md` |
| `plugin_sandbox/` | Crash-isolated plugin hosting: the host child, the shared block (rings, jobs, doorbells), the effect proxy and its `SandboxedGui`, the socket link, and the benchmark. | `docs/plugin-hosting.md` |
| `presets.rs` | Preset persistence: one JSON file per preset, name-keyed params, shared by every bundled instrument. | `docs/plugin-hosting.md` |
| `midi_take.rs` | A MIDI take: what one track's recorder collects between its first note-on and Stop, and the pure rules around it, the record Strength's move (`RecordQuantize`) among them. | `docs/session-model.md` |
| `missing_plugin.rs` | `MissingPlugin`: a plugin that was not found or failed to start, kept in its slot with its saved params and state; a missing instrument is silent, a missing effect passes audio through. | `docs/plugin-hosting.md` |
| `app_missing.rs` | What the user does with a missing plugin: Retry (also the rescan's automatic retry), Locate, Install, Replace with its confirm, Remove; each one undo step. Restart for a sandboxed plugin whose child died. UI in `ui/missing_plugin_ui.rs`. | `docs/plugin-hosting.md` |
| `collab.rs` | Collaboration: what the song in memory means whoever holds which piece; the routing resolver (`collab/resolve.rs`), the piece watch's state (`collab/piece_watch.rs`) and the lock rule (`collab/locks.rs`). | `docs/session-model.md` |
| `project.rs` | The on-disk project format: `song.json` and the piece files, `samples/`, `midi/`; per-note expressions as `NoteExpressionData`. | `docs/session-model.md` |
| `published.rs` | `Published<T>`: GUI-built values handed to the audio thread through a mailbox, with no shared lock. | `src/audio/CLAUDE.md` |
| `routing_graph.rs` | The routing graph's one cycle check and the reroute a deleted Bus leaves behind. | `docs/session-model.md` |
| `app_rt_raise.rs` | The "Increase DAW priority" button's logic: the Stop retry glue, the fixed `pkexec` script that raises RealtimeKit's per-user thread limits, the background job polled each frame. | `src/audio/CLAUDE.md` |
| `rt_priority.rs` | Real-time status bookkeeping (`RtRole`, `RtStatus`), the audio-thread and PipeWire raises that record into it, and the per-thread denormal (FTZ/DAZ) mode; the OS calls are in `platform/rt`. | `src/audio/CLAUDE.md` |
| `sample_preview.rs` | Off-thread decoding for the Samples tab's preview, so arrow keys never wait on decode. | `docs/session-model.md` |
| `selection.rs` | The generic `IdSelection<Id>`: ids in click order, an anchor, and the four click rules shared with `track_selection::ClickMods`; used by the clip selection. | `docs/session-model.md` |
| `settings.rs` | App-level settings persisted across restarts, independent of any project. | `docs/session-model.md` |
| `slice_export.rs` | A Sampler's slices as WAV files in the project's samples folder for Send to Drum Kit: decoded by the app, the Sampler's edits applied, unstretched, reversed where set, the slice fades baked in, named `<sample stem> slice NN.wav` through `project::free_sample_path`; run on a `OneShot` worker. | `docs/session-model.md` |
| `slice_export/tests.rs` | Test-only: the frames, reverse, fades, channels, names and suffixes, skipped slices and the clean-up after a failed write. | `docs/session-model.md` |
| `sndfile.rs` | The system libsndfile, dlopened: Export's FLAC, MP3 and Ogg encoder; the only file that names it. | `docs/session-model.md` |
| `song_swing.rs` | The song's swing as the GUI last published it, the one store its readers off the GUI thread share: the audio callback (Grid assist, once per block) and the `com.slimphonic.swing` CLAP extension; withheld in a sandbox child. | `src/audio/CLAUDE.md` |
| `spectrum.rs` | The spectrum analysis the Parametric EQ and the Meter Bridge read: `BandAnalysis::new(samples, n, sample_rate)` runs a short and a long FFT, `power_at` / `level_db_at(freq)` read the band around a frequency and `power_between(lo, hi)` any band, the two cross-faded; silence reads -120 dB. No columns, tilt or drawing. | `docs/plugin-hosting.md` |
| `spectrum/tests.rs` | Test-only: a tone's peak, the silence floor, too few samples. | `docs/plugin-hosting.md` |
| `swing.rs` | The project's swing: the warp of song beats applied to the notes handed to the engine, and its inverse for recorded notes. | `docs/session-model.md` |
| `grid_assist.rs` | Grid assist's one rule, pure: the song-grid step holding a beat (`SnapGrid`'s lines, through `span_edit::lines_around`), its four zones (target and hold) and a recorded note's move by Strength; the live hold and the record quantize both call it. | `docs/session-model.md` |
| `grid_assist/tests.rs` | Test-only: every zone edge, every grid of `GRID_OPTIONS` in four meters against `span_edit::snap`, the short step beside a 7/8 bar line, Strength 0/50/100 %, no allocation. | `docs/session-model.md` |
| `span_edit.rs` | Time-span editing shared by clips and piano-roll notes: grid snapping, minimum length, moving one edge. | `docs/session-model.md` |
| `take_drift.rs` | Drift correction for takes on the cpal and libpulse path (a JACK input is on the output's clock and has none), and the phase lock's trim folded into the same pass (`TrimTrack`, `DriftCorrection::with_trim`: a take recorded under Ableton Link or Follow MIDI clock is stretched to the project time it covers). | `src/audio_input/CLAUDE.md` |
| `take_timing.rs` | Frame-stamped take timing: exact start and stop frames on the capture device's own clock. | `src/audio_input/CLAUDE.md` |
| `tempo_estimate.rs` | A sample's likely bar count and tempo from its length, the song tempo and the meter (the Sampler info strip, the Sampler's Sample Tempo and a clip's library tempo when the file has no ACID tempo). | `src/ui/CLAUDE.md` |
| `tempo_tap.rs` | Tap tempo, pure: the median of the last eight intervals from the fourth tap, to 0.1 BPM inside `TEMPO_RANGE`; a gap over two seconds starts over. | `src/ui/CLAUDE.md` |
| `tempo_map.rs` | The tempo map: beats to seconds and back along a piecewise-linear tempo (closed forms, one binary search, hinted lookups), `SongClock` (the map at a sample rate with a block's hints, what the audio thread converts through), and the error-bounded cut of curve pieces into at most 1024 segments. Pure; the engine reads it, the tempo row builds it (`automation/tempo.rs`). | `src/audio/CLAUDE.md` |
| `tempo_map/tests.rs` | Test-only: the map against a numeric sum, round trips, hinted == unhinted, flat == `time.rs`, the cut's exactness and bound. | `src/audio/CLAUDE.md` |
| `time.rs` | Song time: the one place beats, seconds, frames and tempos convert into each other (engine, GUI and app; `f32` wrappers for drawing), and the one rounding rule (positions half down, lengths edge differences). | `src/audio/CLAUDE.md` |
| `take_writer.rs` | The take writer: turns a Recording track's input into a WAV in the project's `samples/` while live. | `src/audio_input/CLAUDE.md` |
| `taper.rs` | How a parameter's knob travel maps onto its value (shared by knobs, automation, new clips). | `docs/plugin-hosting.md` |
| `texts.rs` | Every hover text, one built-in `config/texts/en.json` looked up by dotted key (`text`, `fill` for `{name}` placeholders); guards in `texts/tests.rs`. | `src/ui/CLAUDE.md` |
| `texts/tests.rs` | Test-only: the guards of the text file: shape and width, every key named and every text used, `fill` names match placeholders. | `src/ui/CLAUDE.md` |
| `theme.rs` | The central color palette from `config/palette.json` and the two `egui::Visuals` builders. | `src/ui/CLAUDE.md` |
| `thread_pool.rs` | A small fixed-size worker pool: the host side of `clap.thread-pool` and the mixer's task-graph runner; workers join the stream's `WorkerContext` and only real-time ones are invited to graphs. | `docs/plugin-hosting.md` |
| `time_signature.rs` | The meter, and the one place a time signature becomes a length. | `docs/session-model.md` |
| `track_hierarchy.rs` | The track hierarchy derived from `parent_id`, and the invariants every edit keeps; pure functions. | `docs/session-model.md` |
| `track_layout.rs` | Track heights and the one per-frame layout pass shared by the Tracks pane and the Mixer. | `docs/session-model.md` |
| `track_selection.rs` | Tracks pane and Mixer selection and its pure rules (click, range, toggle, reorder block). | `docs/session-model.md` |
| `transport_fields.rs` | The musical transport fields a plugin wants each block, worked out once for CLAP and VST3. | `docs/plugin-hosting.md` |
| `vst3_host.rs` | The hand-rolled VST3 host: `Vst3Effect` and `Vst3Instrument` over the COM ABI. | `src/vst3_host/CLAUDE.md` |
| `waveform_overview.rs` | A fixed-density per-channel waveform overview computed once per sample, off the GUI thread. | `docs/session-model.md` |

## Subdirectories

Submodules of the same-named file in the table above, unless noted.

| Directory | Owns | Area |
|---|---|---|
| `app_grouping/` | Tests for grouping and linked automation (`app_grouping.rs`). | `docs/session-model.md` |
| `parameters/` | Test-only: what a Reference track offers as automation or link targets (`parameters.rs`). | `docs/plugin-hosting.md` |
| `app_automation/` | Tests for generated (LFO-macher) automation clips, target identity and the fixtures that aim a lane or a link (`app_automation.rs`). | `docs/session-model.md` |
| `app_tempo_row/` | Tests for the tempo row's session model (`app_tempo_row.rs`). | `docs/session-model.md` |
| `app_tempo_menu/` | Tests for the tempo menu through real top-bar input: Tap, the field, the Show tempo row toggle. | `docs/session-model.md` |
| `app_inputs/` | Tests for take alignment (`app_inputs.rs`). | `docs/session-model.md` |
| `app_midi/` | Print (`print.rs`) and the tests for clip destinations, generators, device claims and Print (`app_midi.rs`). | `docs/session-model.md` |
| `app_project_io/` | Tests for project bypass handling and a Bus's hardware (`app_project_io.rs`). | `docs/session-model.md` |
| `app_samples/` | Tests for sample playback (`app_samples.rs`). | `docs/session-model.md` |
| `app_tracks/` | Tests for the editor-window policy, hidden editors and parameter rescans (`app_tracks.rs`). | `docs/session-model.md` |
| `app_undo/` | Tests for effect-chain undo (`app_undo.rs`). | `docs/session-model.md` |
| `app_web_catalog/` | Tests for the plugin catalogue's session model (`app_web_catalog.rs`). | `src/web_catalog/CLAUDE.md` |
| `audio/` | Audio engine internals: track handles, scheduling, track graph, metronome, preview, dropout counters, test signals, tests. | `src/audio/CLAUDE.md` |
| `automation/` | The LFO-macher's pure model and renderer (`lfo.rs`) and the overlap crossfade (`blend.rs`), submodules of `automation.rs`. | `src/midi_generator/CLAUDE.md` |
| `audio_backend/` | The `AudioBackend` trait, its two Linux backends (cpal with libpulse inputs, and JACK in `jack/`), `AutoBackend` that picks between them (`auto.rs`), the worker context, the offline stream and the fake backend for tests. | `src/audio/CLAUDE.md` |
| `audio_input/` | Capture internals: capture core, device capture, monitor-rate handling. | `src/audio_input/CLAUDE.md` |
| `clap_host/` | CLAP host internals: effect, instrument, params, GUI, restart, sleep, scan, host extensions, tests. | `src/clap_host/CLAUDE.md` |
| `export_pipeline/` | Tests for the export post stage (`export_pipeline.rs`). | `docs/session-model.md` |
| `clock_drift/` | Tests for clock drift measurement (`clock_drift.rs`). | `src/audio_input/CLAUDE.md` |
| `midi/` | The MIDI device registry (inputs and outputs, one id rule), `note_sender.rs` (MIDI out: notes, CCs and program changes to a port by stable id), held-note table and live-event routing (`midi.rs`). | `docs/session-model.md` |
| `midi_generator/` | The Schrittmacher step-sequencer generator. | `src/midi_generator/CLAUDE.md` |
| `midi_sync/` | MIDI clock tempo measurement, follow, send and clock-out (`midi_sync.rs`). | `docs/session-model.md` |
| `piano_roll/` | Piano-roll note edit operations, the performance panel's pane, the played view, the pitch axis (Piano and Scale tabs) and the Scale tab's lock (`piano_roll.rs`). | `src/ui/CLAUDE.md` |
| `take_drift/` | Tests for take drift correction (`take_drift.rs`). | `src/audio_input/CLAUDE.md` |
| `take_writer/` | Take comparison helpers (`take_writer.rs`). | `src/audio_input/CLAUDE.md` |
| `track_hierarchy/` | Hierarchy edit operations (`track_hierarchy.rs`). | `docs/session-model.md` |
| `ui/` | The GUI: one file per panel, widgets, plugin panels. | `src/ui/CLAUDE.md` |
| `vst3_host/` | VST3 host internals: module loading, effect, instrument, buses, MIDI map, GUI, restart, scan, tests. | `src/vst3_host/CLAUDE.md` |
| `web_catalog/` | The Web plugin catalogue: manifest, download, archive, install, probe, worker, tools. | `src/web_catalog/CLAUDE.md` |

## Tools outside `src/`

| Path | Owns | Area |
|---|---|---|
| `tools/install_clap_plugins.sh` | Builds every bundled plugin and links it into `~/.clap`. | `plugins/CLAUDE.md` |
| `tools/clap_gui_probe/` | A standalone probe that embeds a third-party plugin's `clap.gui` window, to examine a misbehaving editor. | `src/clap_host/CLAUDE.md` |
| `tools/piano_set_builder/` | Offline, never shipped, not built by CI, outside the app's workspace (it pulls in `vorbis_rs`): `cargo run --release -- --source <dir> --out <dir> [--layers 3\|4\|5] [--length short\|medium\|long] [--codec vorbis:q6\|vorbis:q8\|flac\|wav] [--root-step N] [--borrow-noises <grand set>] [--noise-source <source dir>]` cuts a Slim Piano sound set from a source named in `sources.json` and writes its `manifest.json` through `piano_core::manifest`. The grand (an SFZ): `select.rs` picks the layers from the SFZ's velocity map, `cut.rs` aligns and cuts, `loops.rs` finds a loop for every tonal note, `tail.rs` splices the softest layer's noisy tail, `measure.rs` fits the decay and reads the tuning, `noises.rs` cuts the release and pedal noises, `encode.rs` writes Vorbis or WAV, `piano_core::balance` writes the layer measurements; the electric: `mda.rs` reads mda's data; the upright (`kind: named`, no SFZ): the note files, their velocity ranges and the noise folders are data in `sources.json` (`select::scan_named`, `noises::regions_from_files`), the Meta Piano's notes with `--noise-source` the Knight upright's key-release and pedal noises, voiced by `release_db` / `pedal_db` and a tuning override where the measuring is known off; `texts.rs` writes each set's `README`, `LICENSE` and `CREDITS.txt` from `texts/<set>/`. `--out` inside the repository needs `--allow-in-repo`. | `crates/CLAUDE.md` (`piano_core`), `plugins/CLAUDE.md` |
| `tools/sfz_corpus/`, `tools/web_sounds_probe/` | Fetching a corpus of SFZ files to try `crates/sfz` on; a throwaway WebKitGTK probe of the online libraries' sites. | `crates/CLAUDE.md`, `src/online_libraries/CLAUDE.md` |
