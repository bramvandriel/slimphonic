# Session model

The GUI-thread-owned layer between the audio engine and the UI. Tracked,
not loaded automatically: the root `CLAUDE.md` points here for `main.rs`,
the `app_*.rs` files, automation, the project file, undo and the session
modules.

## Map

Paths are relative to `src/`.

### App domains

| File | Owns |
|---|---|
| `app_automation.rs` | Automation clip/instance lifecycle; resolving the track lanes and the MIDI clips' controller curves into the audio thread's shapes each frame. |
| `app_autosave.rs` | The autosave scheduler: `autosave_tick` (polled with the dirty check) asks `AutosaveState::due` and runs `save_project(tier)`; what blocks it; the take-start hook; a failure shown once. |
| `app_clips/cut_tests.rs` | Test-only: the clip cut (`cut_clips`, `ClipInstanceCopy::split_at`): fades, audio kept across a tempo ramp, an LFO-macher cut, the minimum length, drop-shorter, selection. |
| `app_clips/consolidate_sample_tests.rs` | Test-only: Ctrl+J on sample clips: the file equals the clip player's mix over the span, the new clip's place in the stack, undo, a clip inside the span refuses, a stretched clip, a tempo change, a read-only song, no engine, an unsaved song. |
| `app_clips/consolidate_tests.rs` | Test-only: Ctrl+J through the app: the same notes played after a join (gap, trim, loop, overlap, swing and humanise, generator), the plain neutral clip, two tracks in one undo step, a lone or frozen clip. |
| `app_clips/placement_tests.rs` | Test-only: `clip_fits` for every clip kind and lane, and one undo step per Browser drop. |
| `app_automation/generated_tests.rs` | Test-only: a generated (LFO-macher) automation clip through the session model: renders, resolvers, guards, growth, save and load. |
| `app_automation/identity_tests.rs` | Test-only: a saved target or link names its parameter by identity: a reorder keeps it, a changed plugin leaves it waiting, a plugin that comes back or is reloaded finds it again, a deliberate removal drops it, an old position-based file fails to load. |
| `app_automation/aiming_tests.rs` | Test-only: `aim_lane` and `link_on`, which aim a lane or a link as the app's own add does (named, resolved). |
| `app_automation/mode_tests.rs` | Test-only: a lane's clips published one entry per target and mode (only Absolute clips crossfade). |
| `app_tempo_row.rs` | The tempo row in the session: `project_map()` (the row compiled around the start tempo, cached until an input changes) and `played_map()` (the project map, or flat at the clock's tempo while a MIDI clock drives it), `placed_tempo_row`, `refresh_tempo_row` (clock flag, the segment-limit Status line), and the placement rule (`clip_fits`, `place_clip`). |
| `app_tempo_menu.rs` | The tempo menu and the start-tempo triangle in the session: Tap (`tempo_tap.rs`, one undo step per run), `tempo_field_value` (stopped: without adjustments; playing: heard) and the start-tempo edits, which alone ask to restretch. |
| `app_tempo_menu/tests.rs` | Test-only: the menu, Tap and the field through the real top bar. |
| `app_tempo_row/tests.rs` | Test-only: the song map, the placement rule, undo, save and load and a bad file for the tempo row. |
| `app_sections.rs` | The song's sections in the session: add at a beat, rename, set placement through the clamp, colour, remove, select; each one undo step. |
| `app_sections/tests.rs` | Test-only: undo and redo of every action, the dangling selection, save and reopen, a bad file. |
| `sections.rs` | Named song sections: spans on the shared placement, never overlapping; `create_span`, the neighbour clamp `clamp_edit`, the load rule `keep_usable`. |
| `sections/tests.rs` | Test-only: the rules tables. |
| `app_state.rs` | The `SlimphonicApp` state groups, one struct per concern, re-exported from `app_state/`. |
| `app_state/takes.rs` | `Takes`: the recording-take state (audio, MIDI and automation takes, offsets, held-off tracks) and the queries over it (`take_running`, `midi_take_running`, `running_take_notes`, `finish_takes_for_exit`). |
| `app_state/computer_keys.rs` | `ComputerKeys`: the computer keyboard, which always plays notes (layout, held keys, target tracks) and the effect wrapper's held keys. |
| `app_state/routing.rs` | `RoutingView` (`SlimphonicApp::routing`, in a `RefCell` because `stage_routes` has `&self`): the `collab::resolve` result for the song as it is now, refilled from the tracks' routes, parents, slot picks, names and the computed edges (take feeds; hardware ropes are decided in the resolver itself) and re-resolved only when their hash changes; `stage_routes` publishes from it. Memory only. |
| `app_state/routing_tests.rs` | Test-only: the published graph equals the stored routes of a healthy song, one resolve per change of inputs, an in-memory loop is cut before publishing, undo brings the view back. |
| `app_state/renames.rs` | `Renames`: the in-place rename boxes (track, library MIDI clip, Automation row, clip popup and its anchor, sample file, sample library). |
| `app_state/busy.rs` | `Busy`, `BusyJob`, `AfterSave`: the busy job slot, one queue of the operations that block the GUI thread, plus the end-of-pass hook that puts the busy cursor on every viewport while one waits; `app_busy.rs` runs them. |
| `app_state/dialogs.rs` | `Dialogs`: the open popups and dialogs (Audio, Control scheme, shortcuts, MIDI devices, Links), the one question that is open (`app_questions.rs`), the Tracks pane's clip and lane menus and the open Sample editor. |
| `app_state/editor_focus.rs` | `EditorFocus`: the editor window `open_editor` last opened and until when `send_editor_focus` keeps asking for its focus (one retry for every editor kind; a protected plugin's ends at its wrapper's focus). |
| `app_state/editor_pins.rs` | `EditorPins`: the instrument and effect windows the user pinned open (runtime only); `SlimphonicApp::editor_may_close` reads it. |
| `app_state/status_line.rs` | `StatusLine`, `Notice`, `Severity`: the Status bar's one notice (`SlimphonicApp::status`); `info`/`warn`/`error` post it stamped with the frame's `ui_time` (`tick`), an Info goes after `INFO_SECS` (fading over its last `FADE_SECS`), a Warn or Error stays until replaced or clicked away. |
| `app_state/status_line_tests.rs` | Test-only: an Info fades and goes, an Error stays, a newer notice restarts the time. |
| `app_state/perf_readouts.rs` | `PerfReadouts`: the watchdog heartbeat, real-time warning state, restart notice, worker count and the CPU dropdown's averages and memory reading. |
| `app_state/frame_trace.rs` | `FrameTrace`: the GUI frame's marks (what each blocking per-frame pass took) and `slow_frame_line` / `slow_save_line`, the log lines for a frame over 200 ms and a save over 100 ms. |
| `app_state/frame_trace_tests.rs` | Test-only: no line for a fast frame, the marks in order, the lap, the capacity, the line formats. |
| `app_state/performed_notes.rs` | `PerformedNotes`: performed notes kept between frames: each open piano roll's played view (by clip, rebuilt on its `expansion_key`, pass or bar length) and the song build's placement memo (`PlacementBuild`, keyed on instance id and placement + clip hash, holding only the last build's placements). |
| `app_state/play_helpers.rs` | `PlayHelpers`: the DAW-wide Play helpers set in Settings > Play helpers…: Grid assist and the record Strength (0..=1), kept in `settings.json` (`play_grid_assist`, `play_strength`), and Latch, off at every launch and never saved. |
| `app_state/piano_roll_windows.rs` | `PianoRollWindow`: the open piano roll's own state: the notes held there, a key-column key or a Listen press (`hold`, released when it is dropped) and its mode (Edit or Paint; gone when the window closes, so it opens in Edit). |
| `app_state/autosave.rs` | `AutosaveState`, `SaveTier`, `StateOwner`: the pair each tier last wrote, the quiet (5 s) and cap (60 s) timers, `due`, the state files of the last Full or Manual write, the last failure, the revision. |
| `app_session_marker.rs` | The session marker's owner: writes it when the project home changes (open, Save As, New, the first write into the hidden folder), removes it on a clean quit, reopens a crashed session's project at start, refuses a folder another live window has open. |
| `app_presence.rs` | Presence in the app (`project/presence.rs`): this window's people file and its heartbeat, the look at the others' files, `read_only` while another session has the song open, `read_only_refusal` (the one message every write funnel returns), Open anyway. |
| `app_presence_tests.rs` | Test-only: two windows of one computer (shared settings root, the first's marker moved aside as a second process would leave it). |
| `app_session_marker_tests.rs` | Test-only: reopen after a crash, live and stale markers (boot id), the crash-loop guard, the refusal, the lazy folder, the clean quit. |
| `app_versions.rs` | Versions on disk: `write_version` copies the pieces and note files (`piece_files`: `pieces::song_files` without `samples/` and without state files) into `<home>/versions/<yyyymmdd-hhmmss>-<opened|manual|timed>/`, the keep rules (`names_to_prune`), `remove_unused_state` (the one pass that deletes a state file: only when neither the song's pieces nor any version name it), `list_versions`, the hooks `save_project` calls, `revert_to` and the Revert dialog. |
| `app_versions_tests.rs` | Test-only: when each kind is written, the keep rules, Revert, versions of a never-saved song staying behind on its first Save As. |
| `app_save_undo_tests.rs` | Test-only: Save As out of the hidden folder starts a fresh undo history; undo after a regular save still saves; a missing sample source skips one clip with a warning. |
| `app_state/session_marker.rs` | `SessionMarker` (project folder, pid, process start time, boot id, `Stage`, takes), its JSON file in `settings::sessions_dir()` and the liveness test; `SessionMarkerState` in `SaveState`. |
| `app_state/autosave_tests.rs` | Test-only: `due`'s rule (quiet time, cap, playing vs stopped, blocked). |
| `app_state/written_files.rs` | `WrittenFiles`: hashes of the files the last save wrote or the open read, so an unchanged file is not rewritten (memory only; inside `SaveState`). |
| `app_state/sample_files.rs` | `SampleFiles`: the background workers over the library's sample files, the waveform overviews' and the note and chord table's (`sample_analysis.rs`). |
| `app_state/save_state.rs` | `SaveState`: the open project folder, saved revision, dirty flag, window title sent and the quit and New-after-save flags. |
| `app_state/id_counters.rs` | the one id source, `new_id()` (no state, no app handle: effect slots draw from it too). Ids of tracks, library clips, clip instances and effect slots are random, below 2^53, never 0, so two machines adding to one project do not collide; nothing remembers what was handed out. Saved ids load unchanged and nothing is renumbered, so a re-opened project keeps every id and state file name (`clear_previous_project` therefore forgets every piece of state keyed by an id). Placement and effect-slot ids are saved as optional `id` fields (absent: drawn at load, written at the next save; a duplicate saved track id gets a new one and a `LoadWarnings` line, a duplicate placement or slot id a new one). A predicted id (a Ctrl+drag copy) is drawn once, at the press. Tests count from 0 per thread instead (`use_random_ids_on_this_thread` switches to the real source). Default names count names, not ids. |
| `app_state/input_state.rs` | `InputState`: the audio backend name the inputs were last connected on (a change relists the sources and reconnects the bound tracks), and a test-only input backend override. |
| `app_state/undo_state.rs` | `UndoState` (`SlimphonicApp::undo`): the app undo and redo snapshot stacks, the `as_one_undo_step` depth, the plugin-parameter gesture being folded the revision the open gesture left (`gesture_step`: a drag's `Continue` folds into its own step as an edit, or opens one) and the steps' serial behind `UndoMark` (`undo_mark`, `made_step_since`, `retract_to`: whether a step was made since, and taking it back as never made, whatever the history's length). |
| `app_state/tracks_view.rs` | `TracksView`: the Tracks pane's scroll, zoom, follow mode (saved with the project), the shared row layout, the selected clip's rect and `layers_held` (a button or a clip drag holds every track's layer rows). |
| `app_state/tutorial.rs` | `Tutorial`: tutorial mode (on while it holds a camera, never saved, no song touches it): the Mixer's width, the one texture (at most 20 pictures a second), the picture's `Fade` and the one Status line of a camera that failed; also `CameraSystem` (how cameras are listed and opened, faked in tests) and the kept `MicChoice`. |
| `app_state/link_state.rs` | `LinkState`: Ableton Link on or off, the session factory (a test hands in a `FakeLink`), and what the poll remembers between frames: block serial, dropped-stamp log, the align's reference pair (`AlignRefs`), the waiting `Launch` and its progress, Start Stop Sync's wanted and applied state, the echo guard (`announced`, `seen_playing`). |
| `app_state/tempo_row.rs` | `TempoRowState`: the tempo row's instances and height (saved, in undo snapshots), `shown` (saved, not undone), `from_outside` and `external_bpm` (the tempo a MIDI clock or Ableton Link sets), the phase lock's trim and the compiled-map cache. |
| `app_state/sections.rs` | `Sections`: the list (saved, in undo snapshots), the selected one. |
| `app_state/track_view.rs` | `TrackView`: one `Track`'s per-frame GUI state (editor window, embedded native GUI, wrapper tab, held test notes, waveform cache, meter peak holds, the layer rows of a Samples or Recording track's clips and whether they are unfolded); never saved, never in an undo snapshot; `Track.view` is its last field so the native GUI drops after the engine handle. |
| `app_state/hardware_buses.rs` | `HardwareBuses`: the extra-output slots of the Audio Output Buses (never reused), a running `NoteSender` per MIDI Output Bus, the hardware last published and the cached MIDI port list. |
| `app_bus_hardware.rs` | A Bus given hardware (`Track::hardware`: kind, signal, port) in the Bus window (`ui/bus_window.rs`): the types, `PortLists`, `apply_bus_action` (one undo step, in `TrackSnap`), the project record `Sound::hardware` (`BusHardwareData`, absent for a plain Bus; a record on a non-Bus or a port that cannot be right is dropped with a `LoadWarnings` line, a port the hardware no longer offers stays as saved with one line naming the Bus). It also publishes the Buses to the engine: `sync_hardware_buses` (each frame, on a change) gives the stream the Audio Output Buses' extra outputs and starts a `NoteSender` per MIDI Output Bus, and an Input Bus's pick becomes an `AudioInputBinding` (`port_pick_to_input_pick`, `Track::accepts_audio_input`); an Output Bus is refused effects. The Bus window's latency actions (`SetLatencyBase`, `SetLatencyTrim`, `MeasureLatency`) name the Input Bus of the pair: base and trim are written there (typing a base resets the trim; one undo step each, `publish_hardware` after), and the Mixer's rope drop is `connect_hardware_rope` / `disconnect_hardware_rope`. |
| `app_bake.rs` | Bake audio (a track's sound becomes a sample clip): the track menu's entries, the connections a bake would cut (`bake_casualties_of`), the confirm dialog and clean-up, the swap (a new Sample track with a new id replaces an Instrument track, `replace_with_sample_track`) in one undo step; renders through `app_freeze.rs`'s run. |
| `app_clip_audio.rs` | The clip player's feed: worker decodes into `decoded_audio::DecodedAudioCache`, and each frame one `ClipSchedule` per Sample or Recording track from `clip_mix`, published to the engine. A track keeps a key (`clip_schedule_key`) of everything its schedule is built from; an unchanged key skips the build, so a new input to the build joins the key, with a republish test in the file. |
| `app_clip_preview.rs` | The standalone clip-audition transport (`ClipPreview`), independent of the song transport; `clip_alone_notes`, the one builder of a clip's notes played alone (expanded, performed, swung), which clip play shares; `start_placement_preview` plays one placement's song notes once on its own track (Listen). |
| `app_clip_play.rs` | Clip play (`ClipPlay`): Space in a piano roll loops the clip's play range. |
| `app_clips.rs` | Placement operations shared by every clip kind, generic over `PlacedClip`: move, remove, finish a Ctrl+drag duplicate; the clip multi-selection, the set edits and the clip clipboard. Ctrl+J (`consolidate_selected_clips`): per track, the selected clips (two or more) become one new clip over their span, gaps kept: sample clips as one file the clip player renders (`consolidate_sample_instances`), MIDI clips as a plain clip, the notes as played (performance applied, trim and loop expanded, song positions), its length pinned to the span, the old placements removed (their library clips stay), the new ones selected, one undo step; the notes go through `new_plain_clip` (`app_midi.rs`), which Print shares (neutral performance with the seed kept, no loop, no generator). |
| `app_eraser.rs` | The right-drag eraser (`controls::current().eraser`): the sweep's stroke per frame, the hits the panes report folded into one undo step, the Status bar count on release. |
| `app_export.rs` | Export, session side: what blocks it, plugins into and out of offline mode around a render, starting and polling the render and the output pipeline (`export_pipeline.rs`). |
| `export_pipeline/tests.rs` | Test-only: the export post stage, the temporary float master turned into the chosen files. |
| `docs_map_tests.rs` | Test-only: the Map tables of the area documents name every `.rs` under `src/` and only real files; every `crates/` and `plugins/` directory has a row. |
| `source_audit.rs` | Test-only: what the source-text audits count as production code (`is_test_module_file`, `production_lines`), and the growth guards: `SlimphonicApp`'s field ceiling and the 7,000-line file hard stop. |
| `app_effect_move.rs` | Copying or moving a configured effect to another chain (the MIDI and audio effects drag), each call one undo step. |
| `app_groovebox_song.rs` | The Groovebox song pattern: a Groovebox track with no MIDI (own lane or a Group above) plays its selected slot looped from beat 0 to the end of the song's last bar, as a pseudo clip and instance the playback and the lane both read; `publish_midi_notes` hands it over, export and freeze read the same published notes. |
| `app_groovebox_play.rs` | Groovebox Play: Space in a Groovebox window loops the song over one pattern from the bar under the playhead, the pattern sounding there as temporary MIDI while the track's placed clips fall silent; a slot picked while playing waits for the wrap. |
| `app_groovebox.rs` | The Slim Groovebox pattern on its track: kept in step with the instrument, edits as undo steps, rows added and removed (the last one empties its pad, undone with the plugin state), rows grown to filled pads each frame. |
| `app_grouping.rs` | Group Tracks on the session model: group, ungroup, dissolve, hierarchy-aware drop, Add Automation. |
| `app_grouping/link_tests.rs` | Test-only: Linked Automation Tracks through the real app (Add Automation, restricted targets, drops, deletes). |
| `app_grouping/tests.rs` | Test-only: Group Track grouping, ungrouping, dissolving, drops, delete dialog, mute/solo, shortcuts. |
| `app_inputs.rs` | A Recording track's external input: connect/disconnect, async open, and each take's life (armed, timed, written, placed). |
| `app_follow.rs` | Follow playhead (`FollowMode`, `follow_playhead_view` once per frame in `update()`) and the count-in rows (`CountIn`); saved in the project (`follow`, `count_in`), set from the Play button's right-click menu (`draw_play_menu`). |
| `app_freeze.rs` | Freeze (`Track::frozen`, files `<machine folder>/frozen/<track id>-<render>.wav`): menu actions, the modal render and its edit generation (`change_key` at start vs end), the buffer cache keyed `(track id, render)` that undo and redo read, `refresh_frozen_audio` once a frame, load-time validation (an unusable freeze loads the track unfrozen with a `LoadWarnings` line). |
| `app_ab.rs` | The A/B switch's session side: `AbState` (in `TracksView`, runtime only: never saved, never an undo step), `set_ab` as its one writer (posts `set_ab_source` to the engine), the Backquote key, `settle_ab` once a frame (a listened Reference that is gone or no longer a Reference returns the song; the last selected Reference is the key's target). The song returns on project open and New (`clear_previous_project`) and on Export, Freeze and Bake (`close_editors_for_render`). Tests: `app_ab_tests.rs`. |
| `app_meter_bridge.rs` | Slim Meter Bridge's session side: `add_reference_track`, `settle_meter_bridges` (Follow and the tap's drain, once a frame). |
| `app_meter_bridge_tests.rs` | Test-only: the Bridge added with a reference track, Follow, what is saved. |
| `app_keys.rs` | The main window's DAW-wide keys, fixed in every control scheme (`FIXED_KEYS`, also the F1 list): project, transport, selection, clip, view and undo keys; `split_selected_clips_at_playhead` and `quantize_selected_clips_start` live in `app_clips.rs`. |
| `app_inputs/alignment_tests.rs` | Test-only: frame-stamped takes on per-device captures, whole app on the fake backend and scripted capture devices. |
| `app_inputs/alignment_tests/jack_live.rs` | Test-only, ignored (`SLIMPHONIC_JACK_LIVE=1`): the whole app on a silent JACK engine records the built-in microphone on two tracks (sample-identical) and a software loopback (lands on the grid). |
| `app_inputs/track_input_tests.rs` | Test-only: a Recording track's input from a rope, whole app on the fake backend: placement on the beat, the rope rule, the project file, the dialog's offers. |
| `app_inputs/take_name_tests.rs` | Test-only: a take on a track named "AC/DC" or "../../x" records into `samples/` under a safe stem. |
| `app_inputs/go_wild_tests.rs` | Test-only: "Go wild: record now!" starts at once with no count-in, records until Stop, and a finished count-in never disarms it. |
| `app_inputs/take_tempo_offer_tests.rs` | Test-only: a take recorded under a sync tempo offers it on the Status bar; taking the offer is one undo step that leaves the take on the grid. |
| `app_inputs/release_input_tests.rs` | Test-only: an undo that drops or removes a track's input ends its take; autosave resumes; Save As is refused during a take and the File menu greys it. |
| `app_midi.rs` | MIDI clip/instance lifecycle: create, import, rename, clone, delete, place, move, remove; `place_new_midi_clip` (a new clip placed for one pass, one undo step: Groovebox Bake MIDI and the Slicer's Create MIDI clip), `slice_clip_notes` and `slices_to_midi_clip`. |
| `app_midi/slice_clip_tests.rs` | Test-only: "Create MIDI clip" from the Sampler's Slicer: the notes a slice table gives (one a beat on a two-bar loop, Play Start, White keys only, keys above 127 left out, a reversed slice) and the placed clip (the bar under the playhead, selected, over a clip already there, one undo step). |
| `app_midi/claim_tests.rs` | Test-only: devices, claims and pool routing through the real app (two devices, pads to a Drum Kit, reconnect, save/load, undo). |
| `app_midi_links.rs` | Controller links on the session: the mailbox drained per frame into knob moves, the Latch automation recorder. |
| `app_midi_record.rs` | MIDI recording, GUI side: captured events become per-track takes that Stop turns into clips in one undo step, then the record Strength's second step (`record_quantize`). |
| `app_midi_record/live_group_tests.rs` | Test-only: live keys recorded through the MIDI thread's routing and held table, the capture rule and the recorder: a Group's take gets each note once with its off, expressions and latched offs on the same lane; a frozen first member, every member frozen, a frozen instrument. |
| `app_midi_record/record_quantize_tests.rs` | Test-only: the record Strength through the recorder: every zone on two grids and meters, the second undo step, the running take, the loop ends, expressions, two lanes. |
| `app_midi/group_chain_tests.rs` | Test-only: the note sink: a Group whose MIDI chain runs takes its clips' notes, live keys, clip play and the audition; an empty or switched-off chain publishes as before; the first sixteen instruments are linked. |
| `app_midi/destination_tests.rs` | Test-only: the MIDI destination reaching the same instruments from every site, on a single track and a Group. |
| `app_midi/publish_notes_tests.rs` | Test-only: `publish_midi_notes` builds only when an input changed (note edit, instance, loop, generator, tempo, swing, meter, group, library, new handle, take) and once for 64 tracks over many frames. |
| `app_midi/print.rs` | Print (the performance pane's Print pill): `print_midi_clip` writes what the editor's placement plays (flat, every pass, no loop, trim 0) into a new library clip "<name> printed", switches only that placement to it and moves the editor, one undo step; refuses past `PRINT_NOTE_LIMIT` notes with a Status bar line. |
| `app_midi/print_tests.rs` | Test-only: Print through the session model: the same published notes before and after, the printed clip and placement, the undo step, the note cap, an unplaced clip, save and reopen. |
| `app_midi/generator_tests.rs` | Test-only: a generator clip through the session model (create, edit, undo, play, save/load). |
| `app_link_sync.rs` | Ableton Link, session side: switching it (exclusive with Follow MIDI clock, saved), the per-frame poll into `external_bpm`, the user's tempo going to the session, the align requests and the feed of the shared phase lock (`steer_link` into `steer_to`), the quantized launch of Play with peers (`start_link_launch`, `poll_link_launch`, cancel, relaunch on a seek, `link_seek_target`), Start Stop Sync (announce, peer's start and stop), the no-callback fallback, quit teardown. |
| `app_link_sync_tests/lock.rs` | Test-only: the phase lock Link shares with Follow, on simulated clocks (`live_events::TEST_NOW_NS`) and a `FakeLink`: extreme tempos, drift, latency change, joining, loops, aligns, export. |
| `app_link_sync_tests/lock/launch.rs` | Test-only: Play with peers on the same simulated clocks: the quantized launch (4/4, 7/8, 6/8), its wait and progress, cancel, count-in, a seek while playing, export busy. |
| `app_link_sync_tests/lock/start_stop.rs` | Test-only: Start Stop Sync on the same simulated clocks: our Play and Stop announced, a peer's start launched and its stop followed, a session already playing ignored, the echo and an export. |
| `app_listen.rs` | The Listen tool's song transport: a held press on a Tracks lane plays from the grid line at or left of it and the release stops and restores playhead and start position (`start_listening`, the refusals, `update_listening`'s per-frame end check); no take, no Link start. A press on a sample clip plays that clip's span alone through the preview voice (`listen_clip_span`) and starts no transport; a press on a MIDI clip plays that placement alone through the clip preview (`start_placement_preview`). |
| `app_midi_sync.rs` | External MIDI clock sync, session side: mode switching from the BPM menu and applying a followed clock. |
| `app_plugin_host.rs` | Per-frame host services for hosted plugins: main-thread callbacks, run-loop fds, the `clap.log` drain, track hints. |
| `app_project_io.rs` | Project new/open/save and the sample-folder housekeeping that runs while saving. |
| `app_project_io/bus_hardware_tests.rs` | Test-only: a Bus's hardware through the project file: the round trip, a vanished port, hardware on a non-Bus. |
| `app_project_io/package.rs` | Save as package: the pack step after a user's save of a Package home (serial, `song_files` plus `package.json`, temp and rename), and Save As into a `<name>.slimphonic` file. |
| `app_project_io/piece_build.rs` | The pieces of a save built from the session alone: `build_all_pieces` is the one whole-song build the save and the piece watch share (a look passes its `.mid` cache and gets the steady build); no file written, no plugin asked; the plugin walk and the state-path lookup they share. |
| `app_project_io/snap_build.rs` | The open's half of the pieces: a track's three pieces (`track_snap`) and an effect chain (`chain_snap`) become the snapshot entries `install_snapshot` installs, with ids, remaps (`settle_references`), clamps and kind rules said once as load warnings; no plugin loaded, no session touched. An arrival of one track builds its entry the same way. |
| `app_project_io/pieces_io.rs` | Save's half of the piece format: every piece through `SaveWriter::write_if_changed` (an unchanged piece is not rewritten), tombstones for the tracks and clips that are gone. |
| `app_project_io/pieces_io_tests.rs` | Test-only: a song as pieces: saved and reopened equal, a change rewrites only its own piece, tombstones, half-arrived tracks, an old `project.json` refused, Save As's new id, versions. |
| `app_project_io/bypass_tests.rs` | Test-only: an effect slot's bypass through a project file, including Master's chain. |
| `app_project_io/stale_reference_tests.rs` | Test-only: a saved project's references to missing or stale ids. |
| `app_project_io/project_map_tests.rs` | Test-only: a save while following a clock writes the project's own tempo. |
| `app_project_io/clip_file_independence_tests.rs` | Test-only: a clip's project `.mid` depends on the clip alone (no song tempo, meter or placement; a generator's is empty). |
| `app_project_io/atomic_write_tests.rs` | Test-only: a save never destroys the project it replaces: atomic writes, sweeps that spare foreign files, Save As into a non-empty folder, unchanged files not rewritten. |
| `app_project_io/autosave_tests.rs` | Test-only: the Full and Model tiers through a real folder: no plugin asked, no media copied, state and parameter values on reload, the revision, a failure shown once. |
| `app_project_io/save_cost_bench.rs` | Test-only: `bench_save_project_cost` (ignored): what a save costs on 8 synths, 100 clips and a 50 MB sample. |
| `app_project_io/failed_load_tests.rs` | Test-only: a load that fails after the clear leaves a blank unsaved project; a Model write never reuses another plugin's state file. |
| `app_project_io/save_as_tests.rs` | Test-only: Save As and project-file writing. |
| `app_project_io/package_open.rs` | Open and close of a package: `open_target` / `OpenPlan`, the leftover rules, the unpack into `.partial`, the working folder's delete rule (`working_to_leave`). |
| `app_project_io/package_tests.rs` | Test-only: Save As to a package and the Saves after it, and opening and closing one: the file, the working folder, the serial, the baseline, each failure, the transitions, the refusals, the leftovers, the delete rule, crafted entries. |
| `app_project_io/samples_choice_tests.rs` | Test-only: Collect into project or Keep references, through the busy jobs. |
| `app_project_io/clap_state_project_tests.rs` | Test-only: a CLAP plugin's full state through a project, with real binaries. |
| `app_project_io/track_id_tests.rs` | Test-only: track ids through save, load and undo. |
| `app_project_io/collaboration_id_tests.rs` | Test-only: ids of tracks, clips, placements and effect slots stay unique across sessions and are never renumbered. |
| `app_project_io/input_knob_tests.rs` | Test-only: input knobs through a project file. |
| `app_project_io/plugin_state_round_trip_tests.rs` | Test-only: every format's saved plugin state through one project file. |
| `app_project_io/saved_state_tests.rs` | Test-only: a missing or corrupt plugin state file is one load warning. |
| `app_project_io/tempo_range_tests.rs` | Test-only: a song tempo outside `TEMPO_RANGE` (or NaN) loads clamped with one warning line. |
| `app_project_io/song_key_tests.rs` | Test-only: the project's key round-trips, defaults to D minor, and a bad root or scale warns once. |
| `app_project_io/clip_mode_tests.rs` | Test-only: an automation clip's `domain` and `mode` round trip; a clip without or with an unknown one is reported and dropped with its placements. |
| `app_project_io/sample_clip_fields_tests.rs` | Test-only: sample-clip fields through a project file. |
| `app_project_io/missing_plugin_tests.rs` | Test-only: a project opened where its plugins are not installed: slots stay, save back unchanged, links kept. |
| `app_project_io/placement_tests.rs` | Test-only: a corrupt project.json never puts an impossible placement into the session; bad clips are dropped with a report. |
| `app_project_io/path_tests.rs` | Test-only: a path read from `project.json` that leaves the project folder is refused with one line (`..` everywhere, absolute except for samples). |
| `app_project_io/untrusted_id_tests.rs` | Test-only: ids no Slimphonic writes are refused, and a MIDI claim on a track that cannot play MIDI is dropped with a line. |
| `app_routing.rs` | Routing edits: adding a connection through the one cycle check; the Bus and Group delete dialogs. |
| `app_samples.rs` | Sample clip/instance lifecycle (`SampleLibraryClip`/`SampleClipInstance`) and the Sampler loading paths. |
| `app_samples/cleanup_undo_tests.rs` | Test-only: Clean Up Unused WAVs as an undo step (to the wastebasket, undo, redo). |
| `app_samples/sample_delete_tests.rs` | Test-only: a sample file's Delete refused while the song uses it, and a wastebasket that cannot be written leaving file and history alone, and "Delete for good?" for a file without one. |
| `app_sample_folders/tests.rs` | Test-only: what a move of the Samples tab's files and folders follows and refuses, New folder's undo, deleting a folder. |
| `app_samples/rename_undo_tests.rs` | Test-only: a sample file or folder rename as an undo step (move back, move forward, the blocked case). |
| `app_samples/playback_tests.rs` | Test-only: a placed sample clip played by the whole app on the fake backend. |
| `sample_analysis/saved.rs` | The note names of the song's own samples, `samples/notes.json`: its form, the load and the save. |
| `sample_analysis/saved_tests.rs` | Test-only: the saved note names: used after a reopen, a table that is ignored, a shared song, a failed write, Clean Up. |
| `sample_analysis/tests.rs` | Test-only: the note and chord table: one job per file, a dropped file's job stops, a failed file is not asked again, the first file first, what the app wants (an open Sampler's file too), the pause while a take records, the names (tuned, spelt). |
| `app_samples/slicer_settings_tests.rs` | Test-only: Slicer settings that stick: a sample swap keeps them and clears the points in one undo step, a project load keeps every point, a new Sampler starts from the remembered method and knobs. |
| `app_slice_kit.rs` | Send to Drum Kit from the Sampler's Slicer: `send_slices_to_drum_kit` writes the slice files on a `OneShot` (`slice_export::export_slices`, the job on the Sampler's `TrackView::kit_send`, a second send ignored meanwhile), `poll_kit_sends` lands it each frame, `make_slice_kit` makes in one undo step a Drum Kit track (`add_plugin_track`: no editor, the selection kept) right under the Sampler's, "<sample stem> kit", one pad per slice in order up to 128, opening the one `.sfz` written beside the slice files (`write_slice_kit`: key, gain, cents, linear velocity and "Slice NN" per slice) through the kit import (`drumkit_ui::import_kit_outcome`), and the slice clip on the pad keys (`place_new_midi_clip`); a failed render makes no track. |
| `app_slice_kit/tests.rs` | Test-only: Send to Drum Kit on the committed Sampler and Drum Kit: forty pads with keys, gain and pitch, a reversed slice's file, the clip on the pad keys, one undo step and redo, a second send, a failed render, a busy Sampler, the Sampler untouched, a Group, the 128-pad guard. |
| `app_self_test.rs` | `--self-test`: headless install check (bundled plugins load, the smoke song renders offline and is audible), `[self-test]` lines, exit 0 or 1. |
| `app_smoke.rs` | Smoke-play mode (`SLIMPHONIC_SMOKE=1`): builds a tiny song, plays it, prints the `[smoke]` line, closes normally. |
| `app_tracks.rs` | Track, instrument and effect lifecycle (`add_track_with_plugin`; `add_plugin_track` for a track another window makes, no editor opened); the plugin-editor window lifecycle and one-editor policy (`open_editor`, `close_editor`). |
| `app_tracks/editor_policy_tests.rs` | Test-only: at most one plugin editor open; closes on a Tracks-pane click, Escape or another editor. |
| `app_tracks/hidden_editor_tests.rs` | Test-only: a plugin GUI hidden long enough is destroyed, one per call, and rebuilt on next open. |
| `app_project_io/adjusted_base_tests.rs` | Test-only: a project opened with an Add lane over a plugin control keeps the saved base, not the heard value in the state blob. |
| `app_tracks/param_rescan_tests.rs` | Test-only: `clap_host_params` rescan, clear and flush from the test probe through the app's per-frame poll. |
| `app_tracks/app_instrument_flow_tests.rs` | Test-only: the app-level instrument add, swap and remove flow. |
| `app_tracks/track_kind_tests.rs` | Test-only: the track kinds and their per-kind behaviour. |
| `app_tracks/undo_reuse_tests.rs` | Test-only: undo reusing plugin instances. |
| `app_tracks/instrument_swap_editor_tests.rs` | Test-only: editors across an instrument swap. |
| `app_tracks/multi_track_tests.rs` | Test-only: operations over several selected tracks. |
| `app_tracks/threads_setting_tests.rs` | Test-only: the Threads setting. |
| `app_tracks/midi_effects_chain_tests.rs` | Test-only: a track's MIDI effects chain through save and reopen, undo, missing plugins, restarts, automation targets, the freeze digest, the VST3 role and its refused sources. |
| `app_tracks/zuiver_insert_tests.rs` | Test-only: Zuiver's Notes start from the song key at insert, in the insert's own undo step, and never follow a later key change, a paste, a duplicate or a project load. |
| `app_transport.rs` | The song transport: play/pause, stop, the audio-callback watchdog, the output-link check and Reconnect audio, song and loop-length helpers. |
| `app_transport/keep_awake_tests.rs` | Test-only: the per-frame suspend hold (`keep_system_awake`): playing, recording and an export ask once with their reason and release when they end. |
| `app_transport/output_links_tests.rs` | Test-only: the once-a-second output-link check and Reconnect audio on the fake backend scripted to lose its links. |
| `app_transport/device_lost_tests.rs` | Test-only: the watchdog's rebuild after a backend reports its output device gone, on the fake backend. |
| `app_undo.rs` | App-level undo/redo: the snapshot types and the snapshot, push and restore machinery; a Sampler's slice table as app steps (`edit_slice_table`: one step per edit, a drag's `Continue` folded into its `Begin`, the plugin's whole state stashed on it so undo cuts no voice; `apply_slice_action`: a panel `SliceAction` applied after the window loop and recorded in the window's `UndoLanes`). |
| `app_undo/effect_chain_undo_tests.rs` | Test-only: effect-chain add, remove and reorder as undo steps, on a track and on Master. |
| `app_undo/slice_table_undo_tests.rs` | Test-only: the Sampler's slice table through the app (`edit_slice_table`): read back, one undo step per edit or drag, no voice cut, the onsets. |
| `app_undo/drum_pad_state_tests.rs` | Test-only: every Drum Kit pad edit (load, clear, pad, kit, name) marks the plugin's state changed; a renamed pad reads unsaved, makes no undo step and survives a save and reopen. |
| `app_undo/clip_history_tests.rs` | Test-only: an undo checkpoint holds clip content without the editor histories, and a restore gives untouched clips their history back. |
| `app_web_catalog.rs` | The plugin catalogue's session model: catalogue, one `InstallJob` per entry, `status_of`; also in `src/web_catalog/CLAUDE.md`. |
| `app_web_catalog/tests.rs` | Test-only: `WebCatalog` and its worker against a fake `curl`; no network. |
| `main.rs` | Type definitions (`Track`, `TrackKind`, `SlimphonicApp`, ...), shared UI constants and the top-level `eframe::App::ui` glue. |

### Session modules

| File | Owns |
|---|---|
| `automation.rs` | Automation data model and evaluation: library clips, instances and the audio thread's placed shapes. |
| `automation_override.rs` | The automation-override epoch: a user-touched parameter is left alone for the rest of a pass; also in `docs/plugin-hosting.md`. |
| `clip_placement.rs` | The one shape every placed clip shares: `Placement`, the `PlacedClip` trait, snapping and length rules. |
| `computer_keyboard.rs` | The scale-locked computer-keyboard-as-MIDI mapping: pure key lookup (`KeyboardLayout`: root, scale and the octave the Z row starts in, default 2, and `spelling`: Plain sharps by default or ByKey, all set in the picker; root and scale are the project's key, octave and spelling saved in settings, composed by `SlimphonicApp::keyboard_layout()`; `note_key()` is the one place note names read it) and held-key tracking; `KeyboardScale::steps(root)` is the one builder of a `scale_steps::Scale` (membership, pitch-class mask, degree steps), which every scale question of the app asks (`crates/scale_steps`; `source_audit` keeps `.intervals()` out of the rest). |
| `keyboard_chord_tests.rs` | Test-only: the computer keyboard's chord path end to end, egui key events in, live events on the target track out. |
| `controls.rs` | The control scheme (see "Controls"): seven choices, presets, the rules the setters keep, the gesture queries every pane asks through `controls::current()`. |
| `clip_mix.rs` | `resolve_clips`: the one rule for what each Sample or Recording clip plays (audible span, fades, crossfade law, declick, covered clips); the Tracks lane and the engine both read it. |
| `decoded_audio.rs` | `DecodedAudioCache` (device-rate buffers shared by freeze and the clip player) and `ClipDecodeWorker`. |
| `edit_history.rs` | A per-editor undo/redo over whole-state snapshots, shared by the piano roll and the automation editor; `GestureEdge` (`Instant`, `Begin`, `Continue`); a plugin window's two lanes (`UndoLanes`, `take_window_step`), so its Ctrl+Z undoes the newest of its knob edits and its app steps (a Groovebox's pattern, a Sampler's slice table). |
| `load_safety.rs` | Loading untrusted content: `LoadWarnings` (primary) and `load_guarded` (`catch_unwind` backstop). |
| `lock_discipline_tests.rs` | Test-only: proof that the GUI never takes an audio lock and structural edits hold one only for a pointer swap. |
| `midi.rs` | Several MIDI inputs via `midir`: `MidiManager` (one connection per enabled device, hotplug poll, the computer keyboard as device 1), the divert of linked CCs, per-device activity text (no `//!` head). |
| `midi/devices.rs` | The device registry: stable `DeviceId`s, indices never reused, enabled defaults, the pure hotplug diff; outputs are entries too (`Direction`), one id rule for both. |
| `midi/note_sender.rs` | MIDI out: `NoteMessage` and the ring/thread that send notes, CCs and program changes to an output port by stable id, releasing held notes on stop. |
| `midi/held.rs` | Which notes are down per device and channel and the tracks each went to, so a note-off follows its note-on; Latch's latched notes and keys down. |
| `midi/held/tests.rs` | Test-only: the instrument channel a held note-on used comes back from its note-off and from a release. |
| `midi/latch_tests.rs` | Test-only: Latch through the MIDI handler and the computer keyboard, the exact on/off sequence each track receives. |
| `midi/mpe.rs` | `MpeInput`, per device and pure: MPE zones and RPN tracking turn member-channel bend, pressure and CC74 into note expressions; poly aftertouch into pressure on a plain device. |
| `midi/mpe/tests.rs` | Test-only: the MPE rules, and the handler end to end on a recording track. |
| `midi/routing.rs` | Where a live event goes: `LiveRoutes` (pool and claims, built per frame), the MIDI thread's pure `route`. |
| `midi_clip.rs` | A MIDI clip's data model: `MidiClip`, `MidiNote` (release velocity, per-note expressions), `LowerLane`, the controller curves (`ControllerCurve`, `controllers_over`), note naming; the clip's `performance` and `skips_midi_effects` (`midi_performance.rs`) and its Protect root cache (`root_flags`); `ExpandedNote` with its `source`, `pass`, `step` and `added`.; `pitch_view` (`PitchView`: the piano roll's Piano or Scale tab). |
| `midi_file.rs` | A minimal Standard MIDI File codec (`write_smf`, `read_smf`) for round-tripping clip notes (release velocity in the note-off) as real `.mid` files. |
| `midi_links.rs` | Controller links, the pure half: CC reading (absolute or three relative encodings), percent per message, the last-moved CC tracker. |
| `midi_take.rs` | A MIDI take and its pure rules: when it starts, bar bounds, the clip lane a controller feeds, naming, the record Strength's move (`RecordQuantize`). |
| `midi_sync.rs` | External tempo/transport sync over MIDI clock: sync modes and settings (`SyncMode`, `MidiSyncSettings`). |
| `midi_sync/clock_out.rs` | Audio-thread half of "Send MIDI clock": which messages a block produces, on which frame, into a fixed ring. |
| `midi_sync/follow.rs` | "Follow MIDI clock": a midir input measuring tempo and queueing transport commands for the GUI thread. |
| `midi_sync/phase_lock.rs` | The phase lock of "Follow MIDI clock": the PI controller from phase error to a tempo trim, and the session's per-reference bookkeeping (`FollowPhase`). |
| `midi_sync/phase_lock/tests.rs` | Test-only: the phase lock simulated against a clock with arrival jitter, a tempo mismatch and jumps. |
| `midi_sync/sender.rs` | The thread that takes time-stamped clock messages from the audio callback and sends each through midir when due. |
| `midi_sync/tempo.rs` | Tempo estimate from an incoming 24-ppqn clock and the hysteresis that decides when the project follows it. |
| `param_undo.rs` | Undo comes with the control: the `EditScope` every user edit reports to, the per-editor-window history (`ParamUndo`) and the `Gesture` the main window's app-undo step shares. |
| `plugin_category.rs` | What kind of instrument a plugin is, for the Browser's Instruments groups: override, catalogue row, metadata, Other. |
| `plugin_files.rs` | Files a plugin's saved state names, mapped between their location and the project's `samples/` folder. |
| `plugin_key.rs` | `PluginKey`, a plugin's stable identity across formats and install paths (`clap:`, `vst3:`, `ladspa:`). |
| `plugin_prefs.rs` | Per-plugin preferences keyed by `PluginKey`: hidden-by sources and category overrides, with format aliasing; and the Sampler's remembered Slicer method and knobs (`remembered_slicing`, `remember_slicing` on a Method or Knobs edit, written to `settings.json`'s `sampler_slicing` once it has rested 0.5 s, `write_rested_slicing` every frame; a test without `with_temp_config_home` reads none). |
| `presets.rs` | Preset persistence: one JSON file per preset, name-keyed params, categories, `PresetFile`. |
| `project.rs` | The on-disk project format: `song.json` and its pieces, `samples/`; the hand-written leaf schema types (`InstrumentData`, `MidiInstanceData`, ...), `SongRead` (the pieces a load applies), the project's `key` block (`KeyData`) and a MIDI clip's `performance` block (`PerformanceData`) with its checked load. |
| `project/pieces.rs` | The song as pieces (Collaboration plan, section 4): Song, Master, Sound, Lane, Clip and the per-machine rest, which Save builds directly (`write_project_with`, every piece a full struct literal; `check_unique_ids` refuses a repeated id, `order_key` makes the lane and clip keys) and the load applies as they are (`tracks`, `libraries` and `tempo_row` do the pairing, dedupe, tombstones, order and the two merges; `TrackPieces` is a track's three pieces), the `Envelope` with its manifest, `encode`/`decode` through `LoadWarnings`, `song_files`, `piece_names` (the one walk of the folders), `read_pieces`, `encode_all` (fills the manifests), `sha256_hex`, `write_content_named` (the one write-once content-named writer), `is_project_dir`. Save and Load go through it. |
| `project/presence.rs` | The people files `people/<session as 16 hex>.json` (`{name, host, boot_id, counter}`, written with `write_atomic`), `others` (untrusted: oversized, unparsable or oddly named is one warning and counts as gone), and `Watch`, the pure judgement of what the files say (`Seen`). |
| `project/presence_tests.rs` | Test-only: `Watch`'s table (marker liveness, a moving counter, 150 s of silence, a vanished file) and a hand-edited people file. |
| `project/pieces_tests.rs` | Test-only: the `rich()` pieces fixture, `tracks`, `libraries` and `tempo_row`'s rules, stable bytes and hashes, refused input, a track needing both halves, `song_files`. |
| `project/pieces_prune_tests.rs` | Test-only: `prune_old_machine_folders` (age, the 30-day rule for takes, symlinks, layout shape). |
| `collab/resolve.rs` | The routing resolver (Collaboration plan, stage B6a): `resolve(&Model) -> Resolved` decides from the song in memory which cables, sidechain picks, MIDI-source picks and group parents are in effect, and lists every stored reference that is not (`Why`: waiting, removed, loop, not allowed; `label` gives the text). Pure, never changes the song; a loop in routes plus sidechain taps, or in parents, is cut at the edge leaving the highest track id. |
| `collab/locks.rs` | Lock files (Collaboration C4): `LockFile`, `Entry`, `holder` (highest generation, a tie to the lower id), `take`, `prune`, `free_all`, `read`, `write`, `MyLocks` (`save.locks`). Pure rule over data. |
| `collab/folder_worker.rs` | The worker that reads the song folder for the writing window (`Sweep`: people, locks, session markers, piece files by name, size and time; `FolderWatch`: one request in flight, the fence that drops an answer older than my last write). |
| `collab/folder_worker_tests.rs` | Test-only: one rule of completeness per piece file, a sweep reading only what moved, a stale answer dropped. |
| `collab/locks_tests.rs` | Test-only: the holder table, taking one generation above, bad lock files warn once. |
| `app_edit_gate_tests.rs` | Test-only: a Lane another holds refuses its edits with the holder's name, a frozen lane still says Unfreeze, the holder table follows the lock files, a Song another holds refuses its edits and greys the Top menu's tempo, meter and swing. |
| `app_locks_tests.rs` | Test-only: the first edit takes before the save, leaving frees, a saved piece rests after two minutes (a crash's locks too), only a saved song's writer takes. |
| `collab/piece_watch.rs` | `PieceWatch` (Collaboration C3): the last look's piece hashes, the `.mid` cache by clip id and `expansion_key`, the change pair and `changed`; `compare` is pure. |
| `collab/resolve_tests.rs` | Test-only: waiting, removed and refused references, loop cuts in any track order. |
| `collab/rig_tests.rs` | Test-only: the rig for several machines (Collaboration stage C0). `Rig::new(n)`: n whole apps, each on its own thread (own settings root, random ids, own thread-locals) with its own copy of one saved song folder; `Machine::run` is lockstep, `settle` runs frames until the busy queue is empty; `Rig::frame(n, secs, events)` advances one simulated clock (`RawInput::time`); `Rig::deliver(Order)` copies changed files (writes and deletes) between the song folders in the chosen order (`Written`, `Reversed`, `LocksFirst`, `LocksLast`, `PiecesBeforeStates`, `Seeded`, `Withhold`); `conflicted_copy` leaves a sync service's clash file. The machine file and folder stay under each settings root. |
| `routing_graph.rs` | The routing graph's one cycle check (`would_create_cycle`) and `reroute_around`. |
| `sample_preview.rs` | Off-thread decoding for the Samples tab's preview (`PreviewDecoder`, prefetch window): files over 10 s by header (plain MP3/OGG: over 512 KB) stream from the first chunk, shorter ones are cached; a click cancels a decode-ahead. |
| `settings.rs` | App-level settings persisted across restarts, independent of any project (sample roots, the MIDI device registry, recent projects). |
| `span_edit.rs` | Time-span editing shared by clips and piano-roll notes: grid snapping, minimum span, edge moves. |
| `time_signature.rs` | The meter, and the one place a time signature becomes a length in quarter-note beats. |
| `track_hierarchy.rs` | The track hierarchy derived from each track's `parent_id`: `HierarchyNode` and the invariants every edit keeps. |
| `track_hierarchy/edits.rs` | Hierarchy edits worked out before anything changes: drops, grouping and ungrouping as checked `HierarchyEdit`s. |
| `track_selection.rs` | Tracks-pane and Mixer selection by track id, and the click, range and toggle rules. |
| `waveform_overview.rs` | A fixed-density per-channel waveform overview computed once per sample, off the GUI thread. |
| `clip_time.rs` | `ClipTime`: where a MIDI clip's beats sit in the song through one placement, and the clip-beat/song-beat maps. |
| `name_color.rs` | A stable OKLCH color derived purely from a name. |
| `encoders.rs` | Export's FLAC, MP3 and Ogg encoders, compiled in; the only file that names their crates. |
| `automation/clip_kind_tests.rs` | Test-only: `clip_fits` (domain against owner, no Tempo Add, piano-roll lanes Absolute only) and the project spellings. |
| `track_layout.rs` | Track heights and the one per-frame layout pass shared by the Tracks pane and the Mixer. |
| `automation/blend.rs` | The overlap crossfade between automation clips, a submodule of `automation.rs`. |
| `automation/lfo.rs` | The LFO-macher's pure model and renderer, a submodule of `automation.rs`. |
| `automation/modes.rs` | What the clip modes do to the value under them: `combine` (shared by the tempo row and the knob pass), the Add and Multiply axes, and the clip-by-clip evaluation of an Add or Multiply lane. |
| `automation/mode_tests.rs` | Test-only: `combine`, the axes, neutral outside a clip's length, no blend, hold or lead-in. |
| `automation/tempo.rs` | The tempo row's axes (BPM, factor), `evaluate_tempo_row` and `compile` of the row into a `TempoMap` on `tempo_map::cut`; GUI thread only, a submodule of `automation.rs`. |
| `automation/tempo/tests.rs` | Test-only: the axes, the evaluator (crossfade, hold, multiply), the compile (flat when neutral, ramps, steps, the 1024-segment fallback). |

**Session model** — tracks, clips, routing, undo/redo, all GUI-
thread-owned. See "Core data-model patterns" below for the two
shapes almost everything here is built from. `main.rs` itself now
holds only type *definitions* (`Track`/`TrackKind`, `SlimphonicApp`,
`InstrumentSlot`, `RouteEdge`/`RouteTarget`, `ClipRef`,
`DragPayload`, the per-kind clip/instance structs, ...) plus
`SlimphonicApp`'s own top-level `eframe::App::ui`/generic glue —
the actual *behavior*, split by domain into `app_*.rs` (`plans/
S.MainRsRefactor.md`, a pure file move with no behavior change):
- `app_tracks.rs` — track/instrument/effect lifecycle: add/remove/
  reorder a track, load a CLAP/VST3 instrument or effect onto one,
  change an existing track's instrument, and the instrument-editor
  GUI lifecycle (exclusive-open, a closed editor hidden, so it
  reopens as it was, and its GUI destroyed after 60 s hidden,
  `destroy_long_hidden_editors`; latency-cache refresh).
  One policy for every editor window: an instrument's or effect's plugin
  editor, a piano roll, an automation editor, a Sample editor (`editor_window.rs`'s
  `EditorWindow { Instrument, Effect, PianoRoll, Automation, Sample, Bus }`, which the
  window placement also keys by, plus a `WebInspector` placement key the
  policy never opens). At most one is open beside the pinned ones, and it stays open until a second
  one opens (`open_editor(which)` is the one opener, for every kind: it
  closes any other unpinned one first, plugin editors by a hide, piano rolls by
  `close_piano_roll`, automation editors by `close_automation_editor`; every
  Browser, clip-menu, lane, `create_*_clip` and slot path goes through it),
  until Escape (in the main window, unless a text field has the keyboard, or
  in any editor window, which reports it with `EditorEscape` for
  `apply_editor_close_policy`; a focused native plugin GUI keeps its Escape),
  or until the user moves, hides or closes it. No click anywhere and no focus
  change closes it. `close_editor()` closes the open one of any kind and is
  also what Export's start calls. Structural closes stay (track or slot
  removal, undo, project load, instrument swap, `destroy_long_hidden_editors`).
  `open_editor_window()` derives the open one from the windows' own flags.
  Anything that creates a clip closes the old editor before its undo
  checkpoint (`create_midi_clip`, `add_automation_clip_at`): an empty new clip
  discards itself on close, rewriting the history.
- `app_midi.rs` — the MIDI clip/instance lifecycle (create, import,
  rename, clone, delete, place, move, remove) for `midi_clip::
  MidiClip`/`MidiClipInstance`. Also `first_instance_of`/
  `tracks_placing` (re-exported from `main.rs` so `ui/tracks.rs`'s
  existing imports keep working). A `.mid` file
  dragged from the Browser's Clips tab onto a lane that takes MIDI clips
  is `drop_midi_file`: imported and placed at the snapped beat as one undo
  step, its piano roll closed; an unreadable file changes nothing and says
  why; a row taking no MIDI clips refuses it with a status-bar line
  (`refuse_midi_file_drop`). Also the
  generator lifecycle: `create_generator_clip` (a Browser template
  dropped on a lane), `apply_generator_edits` (the editor's deferred
  `GeneratorEdit`s, each `Instant`, `Begin` or `Continue`: the
  first two open an undo step, `Continue` folds into it), `set_
  generator` (an undo/redo result, no new history entry) and
  `bake_generator` ("Bake MIDI": notes kept, generator dropped, one undo step) and `rerender_generators` (after a time-signature change or a load).
- `app_samples.rs` — the same library/instance lifecycle for Sample-
  track clips (`SampleLibraryClip`/`SampleClipInstance`), plus the
  Sampler loading paths that create or reload one. Every way a sample
  reaches a Sampler goes through `load_wav_as_sampler` (Browse for Sample, a
  Browser drop on the window or the lane, an OS drop's `DropUse::Sample`).
  On a Sampler that already plays a sample it is a **swap**: the outgoing
  state rides on the swap's one undo step (`stash_outgoing_instrument_state`),
  the raw PCM goes first, then `edit_slice_table` with `Continue` folds
  `SliceTable::clear_for_new_sample` into that step (points, suppressed
  positions and base key go; Mode, method, knobs, Trigger, Voices, Play
  Through and White keys stay; the plugin picks a new base key). Undo reloads
  the old PCM, then its state with its points. A project load is no swap:
  state, then PCM, every point kept. A Sampler the user creates (no saved
  params or state reach `try_load_instrument_onto_track`) starts from the
  Slicer method and knobs last set in any Sampler
  (`start_from_remembered_slicing`, B16), in Playback mode.
- **Sample and Recording tracks have no Sampler.** Their instrument slot is
  `Empty`: the engine plays their clips itself (`audio/clip_player.rs`,
  `src/audio/CLAUDE.md`), so looping lives on the
  Sampler on an Instrument track. A clip's `edits` (`clip_mix::ClipEdits`: Swap L/R, Remove DC, the
  tune in cents, Keep length, Keep onsets) are part of its render key, the old sound playing until
  the new one lands unless the tune changed; its `normalize` renders
  nothing: it is a gain (`ClipAudio::normalize_gain`) from the whole sample's measures, which the
  worker sends with every render. A clip's `reversed` reads the mirrored half of its buffer
  (`AudioBuffer::played`; only a sample under a minute has one, `sample_asset::reversible`), its
  trim then counting from the sample's end: `SampleClipInstance::flip` moves it. A
  sample found too long after the load clears it (`unreverse_long_sample`), the trim kept. A `SampleClipInstance` carries its two fades
  (a length in seconds, auto until dragged, and a curve tension each) and a gain in dB
  next to its `Placement`, and a flag `plays` (saved as `plays: false` only when silent, a
  file without it plays): a silent clip is left out by `clip_mix::resolve_track_with`, so it is
  never heard, covers nothing and is neither drawn, hit nor grabbed on the lane
  (`lane_gestures::lane_sample_clips`); a copy and both parts of a cut keep the flag, a new or
  stamped clip plays, the schedule key and the freeze hash include it, Listen plays a silent
  clip as if it played, and it still counts as used by the song. The stacking order is the order of
  `Track::sample_instances`, later on top: creating, moving, pasting or lighting a clip
  (`set_sample_heard`, the click on a layer row) moves it to the end; a trim, a fade or gain edit does not.
  `clip_mix::resolve_clips` is the one rule for what plays: audible span, auto
  fades (a handover at an edge lying inside a clip below is the overlap of the two, at most
  25 % of the shorter, always with equal power, a clip inside another included), the
  3 ms edge declick (the project's "Declick clip edges", in the Play menu); its pure
  `layer_rows` packs the clips into layer rows per sample, in name order. The
  Tracks lane draws from it and `app_clip_audio.rs` publishes it to the engine.
  A saved Sampler on such a track in an old project file is ignored with one
  warning. A clip can be stretched (`ClipStretch`: Off, ToTempo, or a fixed
  ratio, always played length / original length) from the library entry's own
  `tempo_bpm`; `resolve_track_with` takes the stretched length as the source, and
  `app_clip_audio.rs` renders each `ClipAudioKey` (sample, ratio, edits) on the decode worker,
  always from the file; a clip whose length changed is silent until its new render lands. The clip menu
  has "Stretch to song tempo", tempo halve/double and "Tempo from song"; a grip in the
  clip's lower corner stretches by drag (`ui/tracks/stretch_grips.rs`, one undo step).
  A tune with Keep length off (the default) works as on tape: `SampleClipInstance::played_ratio` (stretch times
  tape factor) is the one ratio every length is read through, and `set_edits` scales trim and
  pinned length with it, the start fixed, the tune stopping where the played ratio would leave
  `STRETCH_RATIO_RANGE`. A clip stretched to the song tempo always keeps its length.
- **Freeze and Bake** (`app_freeze.rs`, `app_bake.rs`). Freeze renders a
  track's dry or wet signal (`audio::track_render`) to
  `<machine folder>/frozen/<track id>-<render>.wav` (this machine's folder of the song, never the song folder: `pieces::machine_folder`) and the track plays that file
  (`audio/frozen.rs`): "Freeze" keeps the effect chain running, "Freeze with
  effects" makes the buffer the wet tap. The render is modal with Cancel and
  works on every selected track at once, one undo step; undo and redo read the
  decoded buffers from a cache keyed `(track id, render)`. A frozen track's
  clips, editors, arming, claims and input knobs are locked and the name shows a
  snowflake. A changed source marks it out of date (sticky `stale`, a per-input
  `FreezeDigest` names what changed on hover) and "Refreeze" redoes it. Save
  brings the files into the project folder and sweeps unused ones; a bad file
  loads the track unfrozen with a `LoadWarnings` line; the Status bar warns past
  1 GB of frozen audio. Bake audio makes the sound a sample clip for good,
  replacing an Instrument track with a new Sample track at its place, same name, colour, group, routes, fader and effects, in one undo step (a track's kind is fixed at creation; no un-bake after a reopen);
  a bake that would cut a connection lists each cut in a confirm dialog and
  cleans them up in the same undo step.
- `app_inputs.rs` — a Sample track's external input (a "Recording
  track"): connect/disconnect through `audio_input.rs`'s backend
  trait (never on the GUI thread — a worker, polled), the auto-
  rename/color on connect, and `update_recording` (arm/record-button
  state to a running take, via `take_writer.rs`). A saved binding (`AudioInputData::Bound`:
  `source_id`, `source_channels`, `source_name` = the source's own name at bind time) whose id
  the backend does not know is looked for by name on this one (`match_source_across_backends`:
  a JACK id's client part against a Pulse source's description, or the saved `source_name`);
  the binding keeps its saved id until the user rebinds. A bound id with a NUL byte, over 1024
  bytes, or a channel count outside 1..=64 loads as no input plus one `LoadWarnings` line
  (`project::audio_input_checked`).
- `app_automation.rs` — both automation binding mechanisms' own
  session-model glue (track-bound clips, and a MIDI clip's controller
  curves), plus resolving both into the audio thread's
  flattened `PlacedAutomationTrack`/`PlacedMidiAutomation` shapes
  every frame.
- `app_project_io.rs` — project file I/O (new/open/save, inside a
  `plugin_files::ProjectFiles` scope) plus the sample-folder
  housekeeping (`cleanup_unused_samples`/`rename_sample_file`) that
  only ever runs as part of saving. The pieces of a save are built by one function per kind
  (`app_project_io/piece_build.rs`: `build_midi_clip`, `build_track`, `build_master`, `build_song` ...)
  and a builder writes nothing and asks no plugin: the save writes the `.mid` and plugin state
  files first (`plugins_by_owner`, the walk `files_plugin_states_name` shares), then builds. Two
  state-path maps feed the builders through `state_path`: the save's own `fresh_paths`, and
  `autosave.state_paths` (the last Full or Manual write's) for a piece rebuilt alone.
  A user's Save into the song's own folder gathers media before it writes: `gather_media` leaves
  out a Sound or Clip another holds (`MyLocks::refuses`; its path stays, no copy, no take
  retired, one `skipped_line` in the save's issues), and when it rewrote a path a second forced
  look lists and takes those pieces (a save that copies nothing does no second look). A Drum
  Kit pad is mapped inside the state fetch: a fetch that gave an outside file an inside name
  (`plugin_files::renamed_so_far`, also raised by a gather copy) and moved the piece's state
  path takes the piece before the write (and `unwritable` is judged again), and a piece
  another holds that I have not changed since the last whole save is not asked (it keeps its
  last state path; one I changed is asked, so the save leaves it unwritten and says so).
  Known limit: a held Drum Kit Sound whose pads stay outside is not named in the Status line.
  A Save As does none of this.
- `app_routing.rs` — routing edits: `connect_route` (every new
  connection, through `routing_graph::would_create_cycle`, the one
  loop check) and deleting a Bus that still receives audio (the
  Reroute / Break / Cancel dialog, `routing_graph::reroute_around`)
  or a Group that holds tracks (Ungroup and reroute tracks / Delete
  group and tracks / Cancel).
- `app_groovebox.rs` — the Groovebox pattern (`Track::groovebox`, `midi_generator::groovebox`):
  present exactly while the instrument is the Groovebox (`sync_groovebox`), in every undo
  checkpoint and the project file (`project::GrooveboxData`, validated into `LoadWarnings`);
  `apply_groovebox_edit` folds a drag into one undo step; removing the last row also empties its
  pad, the plugin state stashed on that checkpoint (a kept instrument loads a stashed state back
  on undo, `restore_snapshot`: `install_snapshot` then `finish_restore`); once a frame the rows grow to the highest pad with a sample or
  name (`grow_groovebox_rows_to_filled_pads`). The window's Ctrl+Z takes the newest of its knob
  and step edits (`UndoLanes`).
- `app_groovebox_play.rs` — Groovebox Play (`GrooveboxPlay`, D1a/D3a/O1a): plain Space in the
  window (`toggle_groovebox_play`) anchors at the bar under the playhead and loops the engine over
  one pattern (`groovebox_play_span`, ahead of clip play in `push_song_loop`); while it runs,
  `publish_midi_notes` gives the track's MIDI destination one rendered pass of the sounding slot
  at the anchor (`groovebox_play_notes`) and no placed-clip notes (the track's own or a Group's;
  running takes still sound), so the pattern is the only MIDI heard and never becomes a clip. A slot picked while playing takes over when the engine wraps (`step_groovebox_play`, which
  also ends the play with its window, track or transport); `stop_clip_play` ends it too, so every
  Stop path does. While the window is shown the lane draws the pattern's span as an outline
  (`draw_groovebox_ghost`); while it plays, that track's own clips draw in the frozen lane's
  inactive look, hover "Silent while Groovebox Play runs".
- `app_groovebox_song.rs` — the song pattern (`SongPattern`): a Groovebox track with no MIDI clips
  on its lane or a Group above (running takes do not count) plays its selected slot looped from
  beat 0 to `content_bars() * bar` (at least one pass, rounded up to a bar, so
  `song_length_beats` has a floor for a Groovebox-only song). `publish_midi_notes` tiles it
  through `instance_curved_notes` like a looped clip and swings it; a running Play takes the
  instrument first. The lane draws the pseudo instance faint with loop points (`draw_midi_instance`).
- `app_grouping.rs` — Group Tracks: grouping the selection (Ctrl/
  Cmd+G), ungrouping and dissolving (Ctrl/Cmd+Shift+G, the track
  menu), the track drop (`drop_tracks`, which also links a free
  Automation track dropped into an Instrument, Samples or Bus track)
  and Add Automation (`add_automation_for`: a Linked Automation Track
  below its parent, or a free last child of a Group): each worked out
  by `track_hierarchy`'s and `routing_graph::membership_routes`' pure
  functions first, then applied whole as one undo step.
- `app_transport.rs` — the main song transport: play/pause/stop, the
  audio-callback watchdog, song/loop-length helpers (whole bars by
  `content_bars`, which ignores up to 1 ms past a bar line, so a loop
  stretched to tempo a hair long does not loop through an empty bar), and the song's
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
  File > New, Quit and Open ask (`ask_leave`) and an unsaved project has a hidden folder: see
  "Save, autosave and crash recovery".
  New and Open leave the transport stopped at the loaded range's
  start, else 0. `push_song_loop` pushes `song_loop.engine_range()`, or
  clip play's mapped span while it runs (then also the engine's
  `stop_at_loop_end` flag, `AudioEngine::set_stop_at_loop_end`: the
  transport parks on the range end instead of wrapping); the Tracks
  `song_loop` itself is untouched. The Tracks ruler draws a second band
  for the mapped audible span of an open piano roll's play range
  (`open_play_range_band`, `RulerCtx::secondary_band`,
  `theme::clip_range_band`).
- `app_midi_sync.rs` — external MIDI clock sync (the BPM field's
  right-click menu): switching mode/port, and applying a followed
  clock's tempo and Start/Continue/Stop/Song Position through the
  same transport paths as the Top menu (`start_transport_now`,
  `pause_transport`, `seek_transport` in `app_transport.rs`). Start and Continue carry
  their arrival time (`FollowCommand::Start { at_ns }`, `live_events::now_ns`), and the
  start is an anchored seek: the callback begins the song as far in as the block that
  applies it is heard after that time (a stamp older than 2 s is ignored), so a follower
  starts in time instead of late by the GUI wake, the block wait and the output latency. "Heard"
  is one thing for every sync: callback time plus output latency plus the master lateness
  (`heard_lateness_ns`: the path compensation to Master, the Master chain's and oversampling's
  latency), in the anchored start, in Send's due stamps and in `song_beat_heard_at`.
  Continue resumes from the last Song Position (`FollowPhase::pending_position`, cleared by
  Start, Stop and the Continue that uses it), else from where a Stop left the playhead. Stopped,
  a Song Position moves the playhead at once; playing, it only records the position and the
  Continue does the one anchored seek (a sender's loop wrap is Song Position then Continue; with no Continue within one beat of clock, 24 pulses, `steer_phase` applies it the same way), unless
  that position heard at the stamp is within `IN_SYNC_SECS` of where we play: then no seek and
  the phase lock trims (a follower looping the same length passes a wrap untouched). A bare
  Continue while playing seeks nothing and only re-references the lock to the heard beat.
  Each mode has a signed offset in ms (`MidiSyncSettings::send_offset_ms` / `follow_offset_ms`,
  `OFFSET_RANGE_MS` = -100..=100, saved in `settings.json`, clamped on load). Follow adds it to
  the Start/Continue anchor (+ plays later). Send hands it to the callback as an atomic of
  nanoseconds (`AudioEngine::set_midi_clock_out_offset_ns`); `ClockOutScratch::begin_callback`
  adds it and the master lateness to the smoothed due time, and a stamp already past when the sender thread sees it is
  sent at once (`SenderSchedule::send_due`), so "earlier" reaches only as far as the output
  latency plus the frame's offset in the block.
  **Phase lock** (`SlimphonicApp::steer_phase`, `midi_sync/phase_lock.rs`): the tempo
  estimate's 0.01 BPM dead band alone drifts about 5 ms a minute, so once a frame, while a
  followed clock plays, the error between the clock's song position at its latest tick and the
  position we play at that instant is turned into a tempo trim. The MIDI thread counts ticks
  since the latest Start, Continue or Song Position (`FollowShared::tick_stamp`: epoch, ticks
  and arrival time under a seqlock, so the pair is read consistently without a lock); the
  GUI knows each reference's position (Start 0, Song Position its own, Continue the playhead
  it resumed from: `FollowPhase`) and trusts a stamp only when its epoch equals the number of
  references it applied. Tick `k` is at the reference plus `k / 24` beats; the clock is read at
  its arrival plus the Follow offset, and our position there is
  `AudioEngine::song_beat_heard_at` (the latest block's stamped song beat, heard at the
  output drift line's time for its frame, carried on through the map; nothing new on the
  audio thread, `None` while no line yet). `PhaseLock::update` smooths the error (0.5 s),
  then P (gain 0.05, rising to 13 times that at 5 ms: 1 + error / 0.4 ms) plus I (0.01),
  clamped at +-0.5 % with the integral frozen while clamped. Simulated (1 ms uniform arrival
  jitter): a clock 0.02 BPM fast is followed to under 1 ms after 10 s with the trim at
  +0.0166 % and a 0.004 % wobble; an initial 5 ms error is inside 1 ms in 2.9 s with 0.6 ms
  overshoot. The trim multiplies the tempo of the played map in `played_map`
  (`tempo_row.follow_trim`, applied at most every 50 ms and only for a change over 2e-5);
  the BPM field never shows it. The lock compares phase within a beat, never absolute
  position: the error is `clock - heard` wrapped into (-0.5, +0.5] beats
  (`phase_lock::wrap_beat_phase`), so our loop wrapping, a local seek by whole beats or a
  sender on another bar are invisible to it. The smoother restarts when the raw wrapped error
  jumps over a quarter beat between ticks. A smoothed error over 50 ms (a quarter of a beat
  at most, only past 300 BPM) is not chased: one anchored seek shifts our own position by
  that error (`heard + error` at the tick's time, the nearest beat-phase match) and the lock
  waits a second; this also rescues a lost start anchor (`start_transport_now` posts the
  seek and then plays). Absolute position comes only from Start, Continue and Song Position
  (the anchored start). Those, Stop, clock loss and leaving Follow reset the lock (trim 0).
  The measured tempo is a live override, never the project's: `TempoGate` adopts it into
  `tempo_row.external_bpm` and `tempo_bpm` is left alone (not unsaved, no undo step, not in
  the frozen-track digest). `SlimphonicApp::played_bpm()` is the one reader of "the tempo
  heard now" (the outside tempo while following, `tempo_bpm` in Internal and Send): the BPM
  field's label, the offset's percent-of-a-sixteenth, the clock-lost Status line and the
  tempo the instrument, effect and piano-roll panels are told; `played_map` plays it
  times `1 + follow_trim`. It stays through a lost clock and a stop (the song plays on at it)
  and ends when the mode leaves Follow. Two maps: `project_map()` is the project's own tempo and Tempo Track
  (what is saved in the `.mid` files, exported, frozen and hashed into a freeze's digest, and what
  `song_length_beats()` measures sample clips on); `played_map()` is what the engine plays and
  the playhead follows. They are the same map unless a clock is followed. An export or a Freeze
  render holds the engine: `begin_render_on_project_map` publishes the project map just before
  `begin_render`, and while `is_rendering` `played_map()` is the project map, so the per-frame
  publish keeps it; the frame after the render the played map goes out again. The live transport
  is stopped for a render. A frozen track plays its file at sample rate whatever the tempo, as in
  Internal mode when the tempo changes (its start sample is recomputed, `refresh_frozen_audio`).
- `app_link_sync.rs`, `link_sync/`, `app_state/link_state.rs` — Ableton Link (the BPM field's
  sync menu, a checkbox beside the three radios; GPL-2.0-or-later Link vendored in
  `third_party/ableton_link/`, built into the app on Linux through `link_sync/shim.cpp`; the
  audio half is in `docs/audio-engine.md`, "Ableton Link tick"). The settings `link_enabled`
  and `link_start_stop_sync` (both default off, `settings.json`, nothing in `project.json`) are
  read at start-up (`start_up_link`) and written by `set_link_enabled` and
  `set_link_start_stop_sync`; a session that cannot be made (no engine, a C++ error) leaves
  Ableton Link off with a Status warning. Switching on makes the `Link` at the project's tempo
  through `LinkState::factory` (a test hands in a `FakeLink`), enables it and hands it to the
  engine (`LinkAudio::enable`); switching off withdraws it and the poll keeps calling `collect`
  until the callback let go (`LinkState::disabling`), and Quit destroys it on the GUI thread
  after the stream stopped (`shut_down_link`). Off Linux `Link::new` returns the stub's
  `UNAVAILABLE` error.
  **Tempo:** with at least one peer the session's tempo is a live override in
  `tempo_row.external_bpm` (the same store Follow's `TempoGate` writes, so `tempo_from_outside`,
  `played_map` and the disabled Tempo Track follow with no second path; `refresh_tempo_row` ORs
  `link.on` in); alone, `external_bpm` is `None` and the project's tempo plays. `tempo_bpm` is
  never written by a peer: the project is not marked changed and its tempo returns when Ableton
  Link goes off. The user's own edit (field, drag, Tap, undo and redo) goes both ways:
  `write_own_tempo` sets `tempo_bpm` as always (an undo step) and posts it to the session
  (`request_tempo`); the BPM field stays editable. A loaded or blank project's tempo is offered
  to the session only when no peer is there (`offer_project_tempo_to_link`). The session's
  range 20..999 BPM lies inside the played range; typing stays within `TEMPO_RANGE`.
  **Exclusive with Follow MIDI clock:** `enable_link` turns Follow to Internal and
  `link_yields_to_follow` (called from `choose_midi_sync`) turns Ableton Link off, each with
  one Status line; Send MIDI clock combines (it reads the played map).
  **Phase lock:** the lock is Follow's (`FollowPhase`, `PhaseLock`, `steer_to`; one state
  serves both, since they exclude each other). Its input differs: once a frame while playing,
  `steer_link` compares Link's beat at a reading's instant with the beats played at the same
  heard instant (`AudioEngine::heard_beats_at`), each measured from a reference pair taken at
  the last *align* (`AlignRefs`: Link's beat, beats played). Beats *played* (`beats_played`
  on the transport stamp: each block adds its advance, a start resets it, seeks and loop wraps
  leave it) mean a loop wrap or a local seek is no phase error. The error is wrapped to half
  a beat (`wrap_beat_phase`); the first comparison after an align made beside peers is wrapped
  to half a quantum (`wide_next`) and re-anchors once, so our bars land on the session's.
  Only a reading that carries the newest align (`AppliedAlign::seq` against
  `LinkState::align_seq`) steers; each reading steers once. The trim (at most 0.5 %) multiplies
  the played map as for Follow and the field never shows it. The quantum is
  `TimeSignature::quarters_per_bar()`, passed with every request. An *align* asks Link to put
  the song beat of the first block that plays after the request on its timeline, at that
  block's heard time (the callback fills both in: `request_align`); it is sent when Ableton
  Link is switched on while playing, at every start that is not a launch (`begin_playing`),
  and at every seek while no peer is there (`link_align_after_seek`). In simulation the lock
  holds a session within 0.25 ms over ten minutes at +100 and -80 ppm device drift and recovers
  from a latency step within 5 s (under 1 ms; the 0.5 % cap is 5 ms of slew a second); nothing
  was measured against a second app yet.
  **Play with peers is a quantized launch** (`start_link_launch`, `poll_link_launch`,
  `LinkState::launch`): Play posts the playhead's beat; the callback asks Link for the next time
  that beat has the bar's phase (`request_launch`, evaluated two periods plus 20 ms after the
  block is heard) and the answering reading gives that instant on our clock. The song starts
  anchored there (`start_transport_now_within`, `AudioEngine::seek_anchored_within`; the engine
  holds the transport until the instant is heard, `docs/audio-engine.md`) with the lock's
  references set to the start's own pair, and the hold is two bars plus 1 s long. A start that
  would fall closer than the safe lead (at least 50 ms, `LAUNCH_MIN_LEAD_NS`; the output latency, master lateness and two periods when larger: `AudioEngine::anchor_safe_lead_ns`) moves one bar later (`bars_late`; a
  few percent of presses). Every later reading re-reads the instant (a tempo change moves the
  anchor, a move over 21 us re-posts it) until the engine plays. The Play button's face fills
  with the progress (`launch_progress`); Escape or a second Play cancels with a plain Stop
  (`cancel_link_launch`); a seek while it waits starts the launch over from the new beat
  (`relaunch_link_at`); a start of another kind (a count-in finishing) takes its
  place. The count-in is not used with peers; alone it works as before and an ordinary start
  is only aligned. **A seek while playing with peers** lands on the same place in the bar the
  playhead is in (`link_seek_target`), so the session's phase stays.
  **Start Stop Sync** (a sub-checkbox shown while on; applied to the session by the poll through
  the owner claim, one try a frame): our Play (the launch's or the align's commit) tells the
  session the song plays, our Stop and Pause tell it stops (`announce_link_stop`, not when the
  session already shows a stop); a peer's start launches us from our start position, quantized,
  and its stop pauses where we are. A play state change is a peer's only when we did not
  announce it: `announced` holds the request epoch that carries ours and readings older than
  that epoch say nothing; the first reading after the option was applied is only the
  baseline (`seen_playing`, `baseline_after_ns`), so joining a session that plays does not start
  us. A seek while our own launch waits announces stop then start in one frame; a peer may see
  the stop.
  **Export, Freeze and Bake** use `project_map()`; while an export runs (`is_rendering`) the
  poll drops the launch, releases the lock, makes no request and the callback makes no tick, so
  peers never see the real-time pass.
  **No callback** (no stream, or the block serial `AudioEngine::block_serial` stood still for
  250 ms): the poll commits the requests itself through `LinkAudio::app_tick`, Link's
  application-thread pair, behind the same owner claim. While on, the poll asks for a repaint
  every 100 ms. Stamps whose two clock reads were over 50 us apart are dropped and logged at
  most once a second.
  **Takes:** while a take records under the lock's trim, `TrimTrack` notes each trim step and
  after Stop the one resampling pass that corrects the device's clock drift (`DriftCorrection`)
  also stretches the take to the project time it covers (`with_trim`), so a long take plays back
  on the grid with Ableton Link off. This covers device-input takes; a take recorded from an
  internal route is not corrected, and the clip's length uses the untrimmed played map
  (`untrimmed_played_map`). A take that started while `external_bpm` was set (Link or MIDI
  clock) remembers that tempo; when it differs from the project's by over 0.01 BPM,
  `offer_session_tempo` posts a Status notice with a `StatusAction::AdoptTempo` pill ("Use 128
  BPM"): a click makes it the project's start tempo as one undo step
  (`adopt_session_tempo`), with no restretch question, since the take sits on the grid it was
  played on.
  **Not yet checked by a person:** everything on screen and every manual row of `LinkTesting.md`.
  Open: Link's tick evaluates at the raw callback time plus latency while the GUI's lock reads
  the drift fit's heard time (a constant offset on a jittery backend is possible); an
  engine-late launch (a stream rebuild outlasting the wait) leaves the references wrong until
  the lock corrects it.
- `app_follow.rs` — per-project, non-undoable view and transport choices from the
  Play button's right-click menu. Follow: *Page* eases the Tracks pane's scroll
  over 0.15 s so the playhead sits a third from the left when it leaves the view
  (or wraps, or is seeked); *Smooth* pins it there every frame; a user scroll
  cancels a running ease; stopping leaves the view. Count-in: On Record / On Play
  and 1 or 2 bars, clicking whether or not the metronome is on (the button only decides the click while the song plays; `toggle_playback` counts in when
  `on_play`, or `on_record` with Record armed). The metronome itself is mixed after the master chain at -6 dBFS
  (`render_master`), delayed by the path plus chain latency so it lands with the
  music; an export never has it.
- `app_clip_preview.rs` — the standalone clip-audition transport
  (previewing a MIDI clip from the library/piano-roll independent
  of the song's own transport) — not to be confused with
  `app_transport.rs`'s own, separate main transport. Also the
  automation clip editor's Space (`toggle_song_from_automation_clip`):
  playing or counting in, it is the Stop button (`stop_all`); stopped, it plays the song
  (no count-in, through `begin_playing`, the start position untouched)
  from the loop range's start when there is one, else from the clip's
  first placement (the song start for an unplaced automation clip).
  Ctrl+Space is the clip audition. Its wall-clock player (`AlonePlayer`, which also plays a
  Listen press) is shared with `app_clip_play.rs`, and so are the notes both play:
  `refresh_alone_notes` builds the clip's notes as the song plays them (expanded,
  performed, swung from content beat 0 at the start tempo) into an `AloneNotes` cache
  on `ClipPreview` / `ClipPlay`, rebuilt only when its key changes.
- `app_clip_play.rs` — clip play, Space in a focused piano roll: see "Piano roll play range" below.
- `app_smoke.rs` — `SLIMPHONIC_SMOKE` mode: builds a tiny song in
  memory, plays it, reports the dropout counters and closes (the
  ritual's smoke run, see the root `CLAUDE.md`, "Established conventions").
- `app_web_catalog.rs` — the plugin catalogue's session model: `WebCatalog`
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
  (`load_restored_effect`, the loader an open uses too; `EffectSlot::reuse_id`) with that
  state (the saved parameter values only when it holds none or refuses it; an open writes
  them over the state), its
  bypass (applied after the state), sidechain source and MIDI source; the Automation
  tracks' targets on it come back with the snapshot's targets, so
  editor windows, placements and targets find it. The loop range is part of a
  snapshot; restoring it leaves the start position alone. Neither undo
  nor project open ever opens an editor: only a user's pick does
  (`open_editor_after_pick`).
  Clean Up Unused WAVs is an undo step too: it removes the library clips nothing uses (no
  lane, clipboard, instrument or plugin state; a take still in the machine `takes/` stays).
  Every plugin's state is searched for the file's name (a saved state file that is there but
  unreadable skips the run), and the files no kept version names either move to the wastebasket.
  The checkpoint holds each file's way back (`AppSnapshot::removed_files`): undo and redo cross it
  after the restore, a redo moves a file only if it is still unused (`free_to_go`), and a file
  that cannot go is named. A Project row's Delete is the same. A file any kept
  version names is not unused (`app_versions::without_files_versions_name` searches each
  version's piece files and the state files they name (found in the song folder) for the file's name, since only a plugin can
  parse its state); a version that cannot be read skips the run ("Clean Up skipped: version
  <name> could not be read"). A rotated-out version frees its files for the next Clean Up.
  Parameter undo comes with the control, like automation: every user edit
  goes through `parameters::apply_edit`, which reports the control and its
  value before to the draw's `param_undo::EditScope` (no caller snapshots or
  diffs; `no_caller_takes_a_param_snapshot`). Where the control is drawn
  picks the history: an instrument/effect editor window opens its own scope
  and keeps its own `EditHistory` (`param_undo.rs`, one entry per gesture:
  pointer up, typing done, scroll settled; Ctrl+Z in that window only, never
  while a text field has focus); the main window's panels (the Filters &
  Effects pane's knobs) draw inside `SlimphonicApp::with_main_window_edits`,
  one app undo step per gesture (`AppSnapshot::params`, written back as user
  edits). A hardware controller's move (`apply_edit(.., false)`), automation
  and an undo's own writes are not reported; a linked move has its own entry
  (`app_midi_links.rs`). A preset load writes through `write_recorded`, so it
  is one entry too. An app undo otherwise never changes a kept plugin's
  parameters. Also the unsaved-
  changes check (`has_unsaved_work`, `differs_from_saved`): unsaved when
  `edit_history::edit_revision()` (bumped by every undo step made, undone or
  redone, in any history; a cancelled step puts it back) or `plugin_hash`
  (every 0.25 s while a project is open, and on a close request: each
  plugin's param values, not its read-only ones, and dirty epoch, and each
  effect chain via `chain_fingerprint`; controls an Automation track targets
  are skipped, as automation writes them) differs from what `mark_saved` took at the last
  save/open. A user's preset load, editor undo of a state or Drum Kit
  pad load counts as a change (`ClapPluginCore::host_changed_state`); about 170 µs
  for 32 tracks with 35 000 params.
- `app_eraser.rs` — the right-drag eraser: `update_eraser` computes this
  frame's stroke once before the panes draw; the Tracks pane's lanes
  (placed clips, interior automation points), the Mixer (cables) and the
  piano roll (notes, its own) hit-test it and report through
  `erase_instance`/`erase_automation_point`/`erase_route`, the first hit
  opening the undo step the rest join (`within_last_undo_step`); the
  count goes to the Status bar on release. It is on while
  `controls::current().eraser(..)` holds: the right button alone where
  right-click deletes, Shift+right where it opens the menu
  (`rmb_on_item`), so a right-click is a stroke of length zero and the
  two share one path.
- `app_clips.rs` — the placement operations every clip kind shares
  (move, remove, finish a Ctrl+drag duplicate), generic over
  `clip_placement::PlacedClip`; the kind-named entry points in
  `app_midi.rs`/`app_samples.rs`/`app_automation.rs` are one-line
  wrappers over these. Also here: the clip multi-selection, the set
  edits and the clipboard (see "Clip selection" below).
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
  clip-play cursor, else the audition's cursor, else the playing song's
  playhead mapped into the clip's content by `app_midi::song_to_content_beat` (a placement on
  the resolved track, a Group's included, first; the trim, a song-bars
  generator's phase and the clip loop as playback walks them, through
  `playing_trim` and `midi_clip::content_beat_at`); a generator's step
  marker follows the same mapper; with none of those it draws the
  editor's playhead.
  **Per-note expressions** (note expressions plan, 2026-10-24). A
  `MidiNote` carries `release_velocity: u8` (a plain field, always
  present, `DEFAULT_RELEASE_VELOCITY` 64, the MIDI convention for an
  unspecified note-off) and `expressions: Vec<NoteExpression>`, empty for
  the common note. A `NoteExpression` is a `NoteExpressionKind` (`Pan`
  -1..1 with 0 centre, `Tuning` -48..48 semitones, `Pressure` 0..1, `Brightness`
  0..1 with 0.5 neutral (MPE timbre, CC74); the kind's `range`/`default_value`;
  `brightness_from_cc74`/`cc74_from_brightness` in `midi_clip.rs` map 0..64 to 0..0.5 and
  64..127 to 0.5..1, 64 being exactly 0.5, and invert it) and a list of `ExpressionPoint`s
  (`offset_beats` from the note start, `value`). A lane writes
  one point at offset 0; a curve (more than one point, `is_curve`) comes only from
  recording or a file and is not edited: the piano roll draws it in the note
  (`note_grid::expression_lines`; a single value draws nothing, Pan is never drawn). In edits it is cropped, never slid: `MidiNote::crop` (`NoteExpression::cut`) serves
  every change of a note's span that keeps the rest in place (split, edge resize, legato,
  quantize with Ends on or the end kept, playback), `join_curves` serves Glue, Stretch scales, a move
  carries it. A tempo change keeps curves in beats; `curves_follow_tempo` words say so.
  A MIDI take records curves from MPE input and poly aftertouch (`MidiTake::apply`:
  each `NoteExpression` for an open (channel, note) appends a point, a curve's first point
  always at offset 0, a late starter preceded by the neutral; the step rule `value_at` is
  the last point at or before an offset; when the note closes `thin` drops points within
  `thin_tolerance` of the last kept one, keeps first and last, doubles the tolerance until
  at most `MAX_EXPRESSION_POINTS` (512) remain, and a curve flat at neutral is removed).
  A note at the neutral default stores no entry
  (`set_expression` to it removes it) and sends no event, so most users
  never meet them; copies and pastes carry them with the `MidiNote` clone.
  *Persistence.* Tuning, Pressure and Brightness travel in the clip's own `.mid` as MPE
  (`midi_file.rs`, 2026-10-25: the MPE configuration message, a pitch-bend range of
  ±12 on each member channel, ±48 when a note's tuning needs it, every note on a member channel of its own with its bend
  channel pressure and, off neutral, a CC74 just before its note-on; a clip with neither is written exactly
  as before; read back from the bend and pressure in force at each note-on, a tuning to
  the cent. A curve's later points are a bend, channel pressure or CC74 on the note's member
  channel at the point's tick, never past the note's end; on read, one arriving while notes
  sound on a member channel becomes a point on every note sounding on it, thinned per note.
  Two notes sharing a member channel (more than fifteen at once) keep their start values but
  not their in-note points, with one warning on the save (`write_smf`'s `Ok(Some)`, shown via
  `plugin_files::warn`)), so a clip dragged to another DAW keeps them. MPE has no per-note pan, so `project.json`
  holds `note_expressions` (Pan only; a Tuning, Pressure or Brightness entry there is passed over,
  the `.mid` being their source) beside the clip (`project::NoteExpressionData`:
  `note_id`, `kind` name, points), matched to notes by id on load; a file
  without the field has none. The loader numbers the `.mid`'s notes 1..n in
  `midi_file::order_key` order (start, pitch, end, velocities as they
  survive the ticks), so the saver names each note by the id it will have
  after a reload, not its session id. A bad entry (unknown kind, no
  points, out of range) goes through `LoadWarnings` once and is skipped.
  The release velocity travels in a real SMF note-off, not a note-on with
  velocity 0. A generator clip saves no expressions (its notes are
  rendered). *Playback.* A CLAP instrument gets one note-expression event
  per expression right after the note-on, same frame offset, `note_id` -1
  as the note-on carries (pan sent as `(pan + 1) / 2`, tuning in
  semitones, pressure and brightness as is, CLAP id 5 for brightness), and the note-off carries
  `release_velocity / 127` (64 by default for a placed note; a live key's
  note-off still sends 0). The bundled Drum Kit plays Tuning and Pan on the hit
  the note-on started (so its piano-roll Tune and Pan lanes are heard) and
  ignores Pressure. A
  MIDI-dialect port drops the expressions; VST3 and LADSPA ignore them
  (`Instrument::note_expression_at` defaults to a no-op). The audio path
  stays allocation-free: `ExpressionValues` (fixed size) sits inside
  `PlacedMidiNote`, `Onset` carries it with each scanned note-on, the
  track handle keeps the pending release velocity per pitch
  (`scheduled_release`), and an instrument's event list is sized with
  `NOTE_EVENT_ROOM` (`note_input.rs`). The clip audition
  and clip play's MIDI-only mode push the same through the live ring
  (`LiveEvent::NoteExpression`, `NoteOffVelocity`); live keys carry none.
  *Mid-note points* (a placed note's Tuning, Pressure and Brightness curves) travel with the
  note on the GUI side as `audio::CurvedNote` (`expand_notes` shifts offsets by the cut, drops
  points past the cut end and starts a cut note at `value_at(cut)`; the per-destination merge
  concatenates; `Swing::apply` warps each point's beat with its note) and are flattened per
  track in `PlacedNotes` (`audio/schedule/placed_notes.rs`). The engine sends each point at its frame
  after the block's note-ons (`schedule_segment`), only while its note holds the voice, and a
  note joined mid-slide (seek, play-from, loop wrap) starts at the curve's value there. A
  running take and a pan stay on the note-on only.
  *The lane.* The piano roll's bottom pane is a `LowerLane`: Velocity,
  Release, Pan, Tuning, then the clip-automation targets.
  Release is a unipolar bar like velocity,
  Pan and Tuning bipolar about a centre line (the Tuning lane's scale stays ±12; a stored value past it draws at the edge) (pan snaps to 0.05, tuning to
  whole semitones; the fine modifier frees pan and steps tuning in
  cents). A note at its
  default draws a ghost tick, a double-click resets, one undo step per
  gesture. A note with a Tuning curve shows its start value and no gesture
  changes it (`set_lane_value`).
  **Piano roll play range.** A `MidiClip` carries three runtime fields,
  none of them saved, undoable or kept past the editor: `editor_instance`
  (the `(track_id, instance_id)` the roll was opened from;
  `open_midi_clip_piano_roll(id, from)`, the Browser and menu pass `None`),
  `play_range` (clip-local beats) and `editor_playhead`; closing the editor
  clears them (and stops its clip play). `clip_time::ClipTime::resolve` maps
  the clip through that placement, else the earliest: `audible` is the
  content window the placement plays in its first pass (a loop-extended
  placement counts its first occurrence only, except that a placement that
  repeats its content, a generator clip or a looped clip placed longer than
  its length, is the whole placement: `natural_length` and `audible` span it, so clip play loops the song over it and a range selects a part), `content_to_song` and
  `song_to_content` map within it. The ruler is the Tracks pane's shared
  `timeline::draw_ruler`: clip-local bars from 1, content outside `audible`
  greyed, a drag on empty makes the range, edges and body resize and move
  it, right-click removes it, a click places the editor playhead (snapped,
  Alt free), and a change of the range start places the playhead there while
  stopped. No undo. Clip play (`app_clip_play.rs`, `ClipPlay`): Space in
  the focused piano roll (`toggle_clip_play`) plays the range in a loop
  until Stop, or with no range the editor playhead to the clip's end,
  wrapping to bar 1. *SongDriven* where the content is placed: the song
  transport plays and the engine's loop range is the mapped audible span
  (pushed by `push_song_loop`; the Tracks `song_loop` is untouched); when
  the range runs past the audible window the engine's `stop_at_loop_end`
  flag parks the song on the end. *MidiOnly* where it is not: the song is
  parked and the clip's notes fire on the track handle by wall clock
  (`AlonePlayer`, as the audition does); at the range end
  the cursor wraps to the range start, and entering audible content seeks
  the song and resumes it. Stop returns the editor playhead to where Play
  began, a second Stop to the range start (or bar 1; `clip_play_parked`).
  Space in the main window stops clip play like it stops the audition;
  Ctrl+Space stays the pure audition. Known limits: an unplaced clip cannot
  clip-play (no track to sound through; Space is a no-op); a range edited
  during clip play applies on the next Play; the engine may play up to one
  block past the span end.
  A clip's first open seeds its grid from the main grid but never coarser
  than 1/4 (`MidiClip::seed_grid_on_first_open`; the 1/4 triplet becomes 6);
  ghost notes skip tracks whose instrument names its notes (a Drum Kit).
When a request only touches one of these domains (e.g. "fix MIDI
clip renaming," "the Sample track loader," "undo isn't restoring
X"), go straight to the matching `app_*.rs` file rather than
`main.rs` itself — `main.rs` is now the place to look only for a
type's own *shape*, or genuinely cross-cutting `SlimphonicApp`
glue that doesn't belong to one domain.

## Core data-model patterns

Two patterns repeat throughout the codebase; reach for them first before
inventing a third way to shape new state.

- **One `Track` struct, one `TrackKind` enum** (`Instrument`, `Bus`,
  `Sample`, `Recording`, `Automation`, `Group`, `Midi`, `Reference`) — not eight separate track
  types. A track's kind is fixed at creation (Bake replaces an Instrument track with a new Sample track). A `Midi` track is notes only (MIDI clips, piano roll, keys, recording; no instrument, audio,
  knobs or effects), a hardware Bus's MIDI child today and not in the Add menu yet; its differences
  are `TrackKind` questions (`plays_notes`, `takes_midi_clips_without_instrument`, `makes_audio`,
  `records_midi`, `is_hardware_child_kind`), never a kind comparison or a role check. A `Reference` (plan `20261203.ReferenceTrack`; "+ Reference track" in the Add menu, saved as "reference") is a Sample track beside the song, not in it: `supports_sample_clips` gives it the clip player, and each difference is one predicate, `TrackKind::is_outside_mix` (no Mute or Solo, `track_shows_mute_solo` false; `recompute_daw_mutes` leaves it out both ways; output stage unity; left out of stems by default), `is_target` (no cable, send or Group can end on it: `accepts_child`, `connect_route`, the resolver, `group_refusal`) and `can_render_into_a_file` (no Freeze or Bake). It takes no effects (`chain_takes` false for both roles, `no_effects_reason`; a song's stored ones are dropped on load with a warning) and keeps the neutral grey (`has_own_color` is true for every other kind). Its Gain and Pan are the Input stage (`shows_input_knobs`); it has no fader and no output pan. Its one cable, to Master at gain 0, is computed (`Track::reference_edge`, the `take_feed_edge` pattern), never stored: `route_targets` is always empty (load drops stored ones with one warning), `stage_routes` stages it, `routes_between` answers it, so a Master slot's sidechain pick takes a reference; the Mixer draws neither it nor an OUT. A latent effect on a reference counts toward Master's arrival like any cable's: it delays the song. A `Group` is a Bus with membership: Bus behaviour reaches it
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
  correction of the same kind (`20260919.RecordingTrackSplit` in `docs/design-notes.md`): it started as a Sample track with a bound input
  hanging off it, which read to users as one track that unpredictably
  grew recording controls, and was split into its own kind — a
  structural superset of `Sample` via `TrackKind::supports_sample_clips`,
  not a parallel reimplementation. A third time, the MIDI generator
  (`20261010` in `docs/design-notes.md`): a `MidiClip` whose `generator:
  Option<Generator>` turns `notes` and `loop_end` into a cache
  `rerender_generator` rewrites from its parameters, so every lane,
  Group, audition, undo and save path is the MIDI clip's own, with no
  fourth clip kind to teach them. `notes_mut` and `set_loop_markers`
  assert there is no generator and the editor dispatch (generator
  clips open `generator_ui`, never the piano roll) keeps hand edits off
  the cache; the phase (`Phase::ClipStart | SongBars`) is resolved in
  `instance_notes` alone. A fourth time, for automation, the LFO-macher
  (`20261024`): an `AutomationLibraryClip` with `generator:
  Option<LfoGenerator>` and a render cache, so lanes, Groups, undo and save stay the
  automation clip's own (see "Automation" below).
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
  placed many times, or zero times (kept for later reuse). A new placement is built in one
  place, `ClipInstanceCopy::fresh`, and put on a lane by one function, `SlimphonicApp::place_clip`
  (`app_clips.rs`: `clip_fits` for any clip kind, no undo step of its own: the caller's gesture
  takes it; `stamp_clips` and a duplicate go through `place_copy`). A sample clip follows
  REAPER's "Beats (position only)" on the tempo map (`clip_mix::clip_frames`): it starts at
  `seconds_at(start_beat)`, its length, trim and fades are fixed in seconds at `bpm_at(start_beat)`
  (a `ToTempo` clip stretches by that ratio), and it is drawn to `beat_at(start + length)`
  (`TempoMap::drawn_len_beats`); there is no audio stretching on a ramp. Moving such a clip keeps what it plays (`PlacedClip::set_start`, `Placement::move_start_on_map`: trim and a pinned length are rescaled by the tempo ratio, every start change goes through it; a `ToTempo` clip is fixed in beats and keeps them), and a move snaps the end exactly, the start being the beat its seconds before the line (`snapped_move_in_secs`). The hit tests take the drawn length, and the waveform maps each pixel column through the map's seconds. The fade, trim and stretch drags put the edge on the pointer's beat through the map (`TempoMap::local_len_beats`, `secs_between`; `resize_placement_on_map`, `stretched_on_map`, `dragged_fade_secs_on_map`); a clip's project `.mid` carries no tempo and no meter (the file is a function of the clip alone, 4-beat bars of padding; a generator clip's is the empty clip). Readers of song time
  take the map (`SlimphonicApp::project_map()` for what is rendered, hashed or saved,
  `played_map()` for what plays now): the Export dialog's length line, Freeze's crop and
  digest (a changed map marks a freeze stale), a generated (LFO-macher) clip's render (cached per
  (tempo, length), rendered at `bpm_at(placement start)`) and Feel (milliseconds converted at
  the tempo where the note's pair starts). The song tempo, the tempo field, clock follow and the
  sample tempo checks share `time::TEMPO_RANGE` (40..300); a project file whose tempo is outside
  it (or NaN) loads clamped with one `LoadWarnings` line (`song_tempo_from_data`). Automation
  additionally has a *placed* shape (`automation::PlacedAutomationTrack`/
  `PlacedAutomationClip`) — the audio thread's own flattened, absolute-
  time view, rebuilt fresh from the library/instance model every frame
  (`SlimphonicApp::resolve_automation_tracks`/`resolve_midi_automation`)
  rather than the audio thread ever touching GUI-side library/instance
  state directly.
  The clip on the Tracks cursor (`loaded_clip`) is an
  `app_clips::LoadedClip`: the library `ClipRef`, plus a
  `ClipInstanceCopy` of the exact placement when a click on a placement
  loaded it (a later click on an empty lane stamps that trim and pinned
  length through `place_clip`); a load from the Browser has no copy and
  stamps the natural form.

  **Clip selection.** `app.clip_selection` is an
  `selection::IdSelection<SelectedClipInstance>` (`SelectedClipInstance` =
  owner (`SelectionOwner`: a track id, or the tempo row), kind, instance id): the ids in click order with an anchor, the
  last the focus. The validated getter keeps its old name,
  `selected_clip_instance()`, and returns the focus; the selection is independent of
  `loaded_clip` (a click on a clip still loads it for stamping, but a box
  select or Ctrl+A shows and acts on its clips with nothing loaded); `selection_members()` yields every member that still
  exists (tracks and the tempo row, as `LaneOwner`), dropping stale ids, and `clip_selection_resolved()`
  only those on tracks. The tempo row's clips select, box-select, delete, copy, duplicate and move
  like any lane's; a paste puts tempo kinds on the row and knob clips on the selected track
  (`automation::clip_fits`). The click rules are the control scheme's
  (`click_mods`), the same four as `track_selection::Selection::click`
  (Plain selects one, Toggle adds or removes, Range replaces by the clips
  in the box between the anchor and the clicked clip, AddRange appends),
  which stays its own code (Master and the hierarchy). The range box spans the
  tracks between the two in `self.tracks` order and the beats from the
  earlier start to the later end; clips whose span intersects it join. A
  press on a clip never changes the selection (so a drag can carry the
  set); the click, a release without travel, applies the rules, queued
  through `actions.clip_click` since the range needs every track. An
  unselected clip dragged on its own becomes the sole selection at the
  drop, not at the press, so a toggle-click keeps working. Escape and Ctrl+Shift+A
  clear it; a click on an empty lane clears it and still steers the Browser.

  **Set edits.** A set moves in time only, every clip on its own track
  (`SetDragPlan`, `move_clip_set`): the drop applies the dragged clip's
  snapped delta to all, clamped so the earliest start stays at or above 0.
  A copy-modifier drag copies every member at the press
  (`duplicate_selection_for_drag`, through a `duplicate_set_to_create`
  action since a row cannot read other tracks), the copies become the
  selection and the drag moves them. Ctrl+D duplicates the block (earliest
  start to latest end) right after itself, each copy on its own track, the
  copies selected. Delete/Backspace removes the set; the clip menu's Remove
  and the right-click delete take only the clicked clip (it leaves the
  selection, the rest stay). Ctrl+E (`split_selected_clips_at_playhead`, each clip the playhead is
  inside) is `cut_clips`, the one clip cut rule (notes cut through the same `span_edit::cut_parts`):
  a cut is two edge trims of a clone (`ClipInstanceCopy::split_at`: the left part's right edge and
  the right part's left edge, each as the drag makes it, so a sample clip's trim follows the tempo
  map's seconds and its audio stays put; skipped when either would go below the clip's minimum
  length); a sample clip's left part keeps the fade in and the right the fade out, the other
  fade back to the default; an LFO-macher clip is cut too, its right part restarting its own
  cycle (trim stays 0); a cut clip that was selected leaves all its parts selected, an unselected
  one changes nothing in the selection; tempo-row clips are not cut (no track). Limit: a `ToTempo`
  clip cut exactly across a tempo step has its right part take the ratio at its own start, as a
  left-edge trim does. Alt+Q/Ctrl+U (`quantize_selected_clips_start`) act on every
  member. Left/Right (`nudge_selected_clips`, from `app_keys.rs`, not while
  the Browser has the keyboard) move the set by one grid step, or by
  `span_edit::FINE_NUDGE_BEATS` (1/48 beat, unsnapped) with the grid
  modifier; all-or-nothing, so none passes beat 0. Each of these is one undo
  step (`as_one_undo_step`). A single selected clip keeps the plain drag,
  track change included. Vertical moves of a set are not offered.

  **Clipboard.** `app.clip_clipboard: Vec<ClipboardClip>` (kind, a
  `ClipInstanceCopy`, the beat offset from the block's earliest start, the
  row offset from the top-most source track, and that track's id), runtime
  only, never saved. Ctrl+C fills it, Ctrl+X also deletes (one undo step).
  Ctrl+V pastes the block at the playhead with the top-most clip on the
  focus track and the others their row offsets below; a row that is missing
  or cannot hold that kind skips its clip, and the Status bar speaks only
  then, with the count. With no track selected a paste goes back onto the
  source tracks by id while they exist. The pasted clips become the
  selection, one undo step; the library clip is shared, as with Ctrl+D
  ("Make unique" stays a menu action).

### The MIDI destination

Whatever MIDI is aimed at a track goes to its **MIDI destination**,
`track_hierarchy::midi_destination(nodes, id)`: an Instrument track
itself, every Instrument track below a Group (top to bottom, at most
`MAX_MIDI_DESTINATION`, 16), and nothing for any other kind. It is the one
place a Group and an Instrument differ for MIDI; every MIDI site asks it
and none checks `TrackKind::Group` itself:

- clip playback (`publish_midi_notes`: each placing track's notes go to its
  destination, in track order; a Group's own handle gets none). While only placed clips
  sound, each handle keeps a key (`placed_notes_keys`) of everything its notes come from, and
  an unchanged key skips the expansion: `MidiClip::notes` is a `Versioned` whose `&mut` access
  bumps a generation, `MidiClip::expansion_key` lists the clip's other inputs. A new input to
  `instance_curved_notes` joins the key, with a republish test in `app_midi/publish_notes_tests.rs`.
  A song pattern's rows, Run modes, pad keys and the song's end are in the key. Takes and a
  Groovebox Play skip the key (they change without an edit),
- live input (the pool is the focus track's destination, so a Bus, Samples
  or Recording track gets no live notes; see "Live input" below),
- the clip audition and the piano roll's keys (`ClipPreview::handles`,
  `step_held_set`) and the track dropdown's "Group X (n
  instruments)" label (`preview_target_label`),
- controller curves (`resolve_midi_automation`),
- the piano roll's note names (its first destination instrument's) and lit
  keys (`app_midi::lit_handles_for_clip`: the union of the destinations of
  every track placing the clip, each handle once, so a Group's clip lights
  from its instruments).

`accepts_midi_clips` is `!midi_destination(..).is_empty()`, and
`SlimphonicApp::midi_destination_handles(id)` (`app_midi::
destination_handles`) gives the live-event handles.

**Where notes are sent** is `app_midi::note_sink`, which differs from the destination for one
case: a Group whose MIDI effects chain runs (`TrackHandle::midi_effects_run`, the rule the audio
thread uses) takes its clips, takes, patterns, Play, live keys, clip play and the audition
itself, and the engine plays its chain's output on its instruments (`docs/audio-engine.md`,
"The MIDI effects stage"); otherwise the sink is the destination. `midi_destination` keeps
naming the instruments for what lights keys, names notes or carries CC lanes.

**A track's MIDI effects chain** is `TrackHandle::midi_effects`, the audio chain's own
`EffectChain` and `EffectSlot` types with `EffectRole::Midi`, reached through the same
`effect_chains`/`effect_slots`/`find_effect_slot` walks, so load, save, undo, missing plugins,
restarts and automation targets are the audio chain's code. Its id is
`EffectChainId::TrackMidi(id)`; it is saved as `Sound::midi_effects` and
`midi_effects_off`, both left out when empty or on. `track_hierarchy::takes_midi_effects`
says who has one: a track that plays notes into an instrument, or a Group with an instrument
below it; Master never.

### The project's key

The root and scale are part of the project: `SlimphonicApp::key` (a `midi_clip::NoteKey`, root
0..11 and a `KeyboardScale`), saved as the `key` block of `project.json` (`project::KeyData`:
`root`, and `scale` by its settings id, `"natural_minor"`). A new project, File > New and a file
without the block are D minor (`computer_keyboard::DEFAULT_KEY`); a root outside 0..11 becomes D
and an unknown scale Natural minor, each with one `LoadWarnings` line, the other half kept
(`song_key_from_data`). The key is a field of `SongSettings`: a pick in the Top menu's picker is
one `GestureEdge::Instant` step (`push_song_step`), which also marks the project unsaved. The
keyboard's octave (`low_octave`) and its note spelling describe the machine and the user's taste,
so they stay in `settings.json` (`ComputerKeys`, `settings::save_keyboard_layout`).
`SlimphonicApp::keyboard_layout()` composes the `KeyboardLayout` from both halves and is the one
reader; the picker edits that copy and `set_keyboard_layout` splits it back (a new root or scale
to the project, a new octave or spelling to the settings file). Its readers: the computer
keyboard, note names, a new generator's tuning (`generator_init`) and Protect root (below).

### MIDI clip performance

How a clip's written notes are played, without changing them (the piano roll's performance
panel; its interface: `docs/ui-layout.md`, "The piano roll's performance panel").

*The model.* `MidiClip::performance` is a `midi_performance::Performance`: a master switch
`enabled`, a `seed` (`xorshift::mix(clip id)` for a new clip, so two clips never vary alike),
`vary_per_pass`, and one block per section. Off is a value of each section, never a switch; each
block's `is_neutral()` says it changes nothing:
- `Chance`: chance 0..100 %, neutral at the default 100; skew -100..100; `protect_root`.
- `Arp`: `pattern: Option<Pattern>`, neutral at `None` (shown as "Off", the first entry); rate one
  of `GRID_OPTIONS`, default 4 steps per beat; range 1..3 octaves.
- `Strum`: `direction: Option<StrumDirection>` (Up, Down, Alternate), neutral at `None` (Off
  first); speed 1..50 % of the 1/4 step, default 10.
- `Flam`: time 0..32 % of the 1/4 step, default 0; level 0..90 % of the note's velocity, default
  50; above 0..127, 0 meaning every note. Neutral when time or level is 0.
- `Humanize`: timing 0..25 % of the 1/4 step, length 0..25 % of the note, velocity 0..30, release
  velocity 0..30, pan 0..50 %, tuning 0..20 cents, each either way. Neutral when all are 0. The
  pane's Randomize row is its pan and tuning.
- `Velocity`: range 0..200 %, offset -64..64. Neutral at range 100 % and offset 0.

The ranges are the constants at the top of `midi_performance.rs`. `Performance::enabled` is a
master switch kept in the model for later use: it is on for every clip, nothing in the UI writes
it, and the pane's visibility never touches it (that is `MidiClip::show_performance_pane`, view
state, not saved). Whether anything is on is derived: `Performance::is_neutral()` (the master
off, or every section neutral). `perform` returns its input on its first line when the
performance is neutral, before it builds the draws or the tone ranks, and `performed_expanded` skips
the work that would feed it (root naming, and the key in the digests only for a clip that reads
it), so a neutral clip costs what a clip with no performance costs and plays its
expanded notes untouched, bit for bit. `MidiClip::skips_midi_effects` (default false) says
whether the clip's notes go around the track's MIDI effects; `bypasses_midi_effects()` is
`performance.enabled && skips_midi_effects`, so a plain or generator clip always goes through
them. The carriers take the performance and `skips_midi_effects` whole: `MidiClip::expansion_key`,
`snapshot_clone`, the app undo's `MidiClipSnapshot` (so the dirty mark and the freeze digest see a
change), the piano roll's `UndoSnapshot` and `clone_midi_clip_with` (a duplicate keeps them, seed
included). In `project.json` the clip entry's `performance` block (`project::PerformanceData`, one
`*Data` per section) is written whenever it differs from a new clip's (the seed counts); never for
a generator clip. A section has no `enabled` key, the Arp pattern and the Strum direction are
optional strings (absent: Off), `enabled` is written only when false, `skips_midi_effects` only
when true, and no `centre` or `midi_effects` string exists. On load every value is clamped into
its range with one `LoadWarnings` line (`performance_from_data`); an unknown Arp pattern, an Arp
rate off the grid or an unknown strum direction warns, and a block on a generator clip is dropped
with a warning.

`MidiClip::pitch_view` (`PitchView::Piano` | `Scale`) is the piano roll's tab, saved per clip:
the clip entry's `pitch_view` is `"scale"` for the Scale tab and left out for Piano; an unknown
value loads as Piano with one `LoadWarnings` line. A clip copy carries it (`snapshot_clone`,
`clone_midi_clip_with`). It is view state: no undo step, not in the app undo's `MidiClipSnapshot`
and so not in a freeze's digest (a tab click must not make a frozen track stale). A restore
(undo, redo) keeps the live clip's tab and Ghost notes toggle for every clip that exists on
both sides (`carry_view_state_over` in `app_undo.rs`); a clip it brings back takes its
snapshot's. A tab switch calls `edit_history::note_view_change`: it moves the revision the
dirty check and the continuous save read, so the choice is saved, but not the one a frozen
track's change key reads (`edit_revision_of_content`), so a render in progress is not
discarded. Another saved view setting that should mark the project as changed without an edit
calls the same function. A clip whose rows are named notes shows Piano
whatever it holds (`piano_roll::scale_tab_available`) and keeps the saved value.

*Where it runs.* On the GUI thread, per placement, before swing: `midi_clip::expand_notes`, then
`midi_performance::perform` unless the clip is neutral, then the one mapper to `CurvedNote`
(`placed_curved_notes`, which `instance_curved_notes` uses too). The builders are in `main.rs`:
`instance_performed_notes` (the song, from `publish_midi_notes`), `performed_curved_notes` (it
also sets `PlacedMidiNote::bypass` from `bypasses_midi_effects()`) and `performed_expanded` (before placing;
Print and the played view read it). `ExpandedNote` carries `source` (the written note's index),
`pass` (its `content_segments` index), `step` (its Arp step) and `added` (a grace note or an Arp
step beyond a tone's first). The Tracks lane, the ghost notes, the Clips tab, the lower lane and
the Groovebox song pattern stay on written notes (`instance_notes`, `instance_curved_notes`).
Clip play outside the placement and the audition use one builder,
`SlimphonicApp::clip_alone_notes` (`app_clip_preview.rs`): a window of the intro and one loop
cycle (the whole clip without a loop) from content beat 0, performed and swung as a placement at
song beat 0 under the start tempo; each wrap with each pass (`vary_per_pass`) on plays the next passes
(`AloneNotes::wrapped`). It is cached in `AloneNotes` and rebuilt only when its key changes
(`refresh_alone_notes`). The song build memoizes performed placements in
`app_state/performed_notes.rs` (`PlacementBuild`, keyed on instance id, placement and the clip's
`expansion_key`, keeping only the last build's placements), and the same file keeps each open
piano roll's played view; a quiet frame performs nothing. The audio thread is untouched: it gets
ordinary notes, plus the bypass flag plan 2's MIDI effects read.

*The sections,* in this order, each passing its input through while neutral: **Arp, Chance,
Velocity, Strum, Flam, Humanize**. The order is the point. Chance rolls on the Arp's steps, so it
thins an arpeggio step by step and never removes the long written note under it. Velocity shapes
the written and arp notes before Flam, so a grace note follows at Flam's Level of its note's
already shaped velocity (Range would otherwise move the grace notes alone). Strum and Flam then
move and add notes, and Humanize, last, jitters all of them (its velocity jitter survives a Range
of 0). A chord is one rule for every chord-aware section (`midi_performance::chords`): within a
pass, notes whose starts lie within 25 % of the 1/4 step (`CHORD_WINDOW`) of the group's first
note, anchored on that first note so a run of close notes does not chain; tones numbered by pitch
from the lowest. Each section regroups the notes as they reach it, except Chance, which reads the
chords of the notes as they entered `perform` (`tone_ranks`, before the Arp).
- **Arp**: each chord played as steps of a `arp_patterns::Pattern`, a step every 1/rate beat from
  the chord's start until its longest tone ends, each step drawing only from the tones still
  held, over Range octaves (a pitch above the piano roll's range is dropped). A tone's first step
  at its own pitch is that written note's occurrence; every other step is added. Random draws
  per step. Guitar picking and Guitar strum play the guitar grip of the held chord instead
  (`arp_patterns`' `guitar.rs`), with no Range; a picked string's note lasts until its string's
  next turn, cut where the chord stops.
- **Chance**: each note after the Arp (an arp step, or a plain note) plays when its draw is under
  p = clamp(C - S(2t - 1)min(C, 1 - C), 0, 1), so 100 % plays everything, 0 % nothing, the mean
  over a chord stays C, and a positive Skew drops the high tones first. The tone position t =
  (k-1)/(n-1) is that of the note's source in its written chord (0.5 for a single note), so Skew
  reads the written chord whatever the Arp plays. Protect root keeps every generated note whose
  source `root_flags` marks, in any octave: the written notes grouped by the same rule over
  their written starts (never across a loop marker), each chord of two or more named once by
  `chords::identify` in the project's key and its root found by `role_of`; a single note is its
  own root. The draw keys on the source, the pass and the arp step, so each step rolls on its own
  and the same seed gives the same result in any window. The flags are cached per clip
  (`RootCache`, keyed on the notes' generation, the loop markers and the key), so 64 passes name
  each chord once. The key joins the publish key, the placement memo, the played view, the
  alone-notes key and the freeze digest only for a clip that reads it (`Performance::reads_key`,
  `hash_key_into`).
- **Velocity**: new = centre + (v - centre) x Range + Offset, rounded and kept to 1..=127. The
  centre is the mean velocity of all the clip's written notes (not the crop, the pass or what
  Chance skipped; 64 for an empty clip); nothing stores it.
- **Strum**: in each chord of two or more, the k-th tone in strum order starts k x Speed % of
  the 1/4 step later; Up low to high, Down high to low, Alternate turning chord by chord and
  starting Up at each pass.
- **Flam**: before each note louder than Above, a grace note of the same pitch starting Time %
  of the 1/4 step earlier and ending where the note starts, at Level % of its velocity (at least
  1); one that would start before the placement is dropped. A grace note sits directly before its
  note, and Humanize keeps the pair together (`keep_grace_notes_before_their_notes`).
- **Humanize**: each amount its own draw either way: Timing shifts the start, Length scales the
  length (not a grace note's), Velocity and Release velocity add, Pan and Tuning shift the start
  value and every curve point. Each Arp step draws its own values.
A moved note keeps its length, is cut at its pass's end and at the window's end, is never shorter
than 1/64 beat, and a start before the placement lands on it (`Edges::place`). A clip placed twice
performs alike in both placements, pass for pass.

*Randomness.* Every draw is `xorshift::seed(&[seed, pitch, start tick, rank, pass, kind, step])`
(`Dice`): the note's key is its content on the grid the `.mid` stores (`midi_file::
clip_note_order_key`: pitch, start tick, and its rank among the written notes with that pitch and
tick in that order), because note ids are renumbered on every load. `pass` counts only with Vary
per pass on (otherwise every pass draws as the first), `kind` keeps a note's draws of different
kinds independent, and `step` gives each Arp step its own. So save and reopen, a copy and a Print
draw alike; moving or re-pitching a note rerolls that note alone (and an exact duplicate's rank);
Rand (`seed = xorshift::mix(seed)`, one undo step) rerolls everything, and each pass
changes what the later passes draw.

*Print* (`app_midi/print.rs`, `print_midi_clip`). One entry, the pane's Print pill (active while
`Performance::offers_print`: the performance changes notes). It writes every note the placement
plays (`performed_expanded`, every pass, before swing) with their start expressions and curves
into a new library clip "<name> printed" through `clone_midi_clip_with`, no loop markers, the
placement's trim at 0 and its length kept (pinned if need be). The copy's performance is neutral
with the seed kept, its `skips_midi_effects` copied. It switches only the editor's placement to
the copy (the one `ClipTime::resolve` maps the editor through; others keep the original, which
stays in the Clips tab; an unplaced clip prints as a placement of trim 0 over its natural
length) and moves the editor to it, as one main-window undo step (`push_app_undo`). A Print that
would write more than `PRINT_NOTE_LIMIT` (200,000) notes changes nothing and says so in the
Status bar. The clip's controller curves are written as the notes go
(`midi_clip::controllers_over`, which Consolidate shares: what playback gives, sampled into
straight points; a Pitch Bend rests at its centre before its first stretch). There is no Print without Arp: Chance
rolls on the Arp's output, so the written notes cannot carry it.

*Undo.* Every pane edit is one step in the clip's own history (the piano roll's Ctrl+Z): the
`UndoSnapshot` carries the performance and `skips_midi_effects`, pushed at a gesture's start,
`Continue` folding a drag into it. The toolbar's Performance button is no step: it only shows or hides the pane
(`MidiClip::show_performance_pane`), as `show_played_view` (always on) is view state; neither is
saved or undone.

### Cables carry MIDI (slot sources)

**One route, one rope, all signals** (Bram, 2026-10-24). A Mixer cable from
track A to track B carries A's audio, with the rope's gain, and makes A's
MIDI available on B; there is no second rope kind, no MIDI flag on
`RouteEdge`/`GraphRoutes`, and the cycle check is untouched. **The receiver
picks:** an effect whose plugin declares a note input (CLAP note-ports, a
VST3 active event input; `EffectSlot::has_note_port`, re-read after a
restart, never true for LADSPA) shows a "MIDI in" dropdown on its wrapper bar,
the Sidechain dropdown's twin. Only Instrument tracks are offered as
sources in v1 (a Schrittmacher clip on one qualifies); Sample, Recording,
Bus, Group and Automation tracks are not. Instruments are not offered MIDI
from ropes in the interface; the code does not block it
(`TapEvent::replay`'s test feeds an Instrument track from another's log).

**"This track"** (Bram, 2026-11-28). On a track that plays notes (`TrackKind::plays_notes`: Instrument,
Midi) the MIDI-in list's first entry after None is "This track": the effect takes the notes its own
track plays, live keys and clips, after the track's MIDI effects. It is stored as the slot's `midi`
source with the track's own id (no new field), needs no rope (`sync_midi_inputs` keeps it and counts
the track as a listener; `render_track`'s `note_lookup` accepts the owner), and is aligned like any
source (`slot_late` less the MIDI chain's lateness). Copying or moving the effect to another track
makes it that track's own notes when it plays notes, else the pick is dropped. A Midi track has no
audio effects, so there it exists only in the list's rules. A Group is not offered (its own notes are
those of its members' clips).

An effect slot has inputs from tracks: `EffectSlot::sidechain` and
`EffectSlot::midi`, each a `SlotSource { id, cleared }` (`effects.rs`) with
shared helpers (`get`, `set`,
`fingerprint`) and two thin setters (`set_sidechain_source` keeps its extras:
the `sidechain_delay` reset and the hidden follows-source param;
`set_midi_source` bumps `midi_epoch` and makes the slot's `NoteInput`).
`SlotInput::{Sidechain, Midi}` names the kind for `add_slot_route(kind, slot,
owner, source)`, which adds the gain-0 route unless one exists, sets the
source and is one undo step. Both ride the undo snapshot, the dirty
fingerprint, track deletion (`disconnect_slot_sources_from`, relinked by
undo while `cleared`) and the project file (`midi_source_track_id` beside
`sidechain_source_track_id`, resolved with the sidechain's deferred list;
a missing track is a load warning "effect <name>: MIDI source track <id>
not found, cleared").

**The rope is the route** for MIDI: a `midi` pick needs its source to route to the slot's
owner, and the resolver decides it (`Why::NotAllowed`, "its MIDI source no longer routes here").
A pick whose rope goes stays stored, shown with that reason and not in effect, and plays again
when the rope returns, as a sidechain pick does; only deleting the source track, the picker's
"None" and the MIDI-chain kind rule clear one. `sync_midi_inputs`, run by `stage_routes` (every
route commit, once a frame), keeps each source track's `note_listeners` count from the picks in
effect and the MIDI Output Bus's ropes. Neither kind says anything in the Status bar when a
cable goes.

Engine side: `audio/CLAUDE.md` ("The note log") and `docs/plugin-hosting.md`
("Notes into an effect"). Prepared for the later **MIDI send track**
(hardware MIDI out, built as the MIDI Output Bus, see "External hardware"):
`TapEvent` and `note_out` are consumer-agnostic; the Bus's forward reads a
track's log the way a receiving slot does.

### Live input

Notes and controllers from a MIDI device or the computer keyboard reach
tracks through one route table, never through a per-device target list.

- **The pool.** Every enabled device is in the pool, and the pool is the
  MIDI destination of the focus track
  (a track claiming a device is left out of it). The computer
  keyboard is device 1 (`midi::devices::KEYBOARD_INDEX`, channel 0,
  through `KeyboardNotes`), so both keyboard paths and a hardware keyboard
  take the same route.
- **Claims.** `Track::midi_claims` (saved in `TrackMachine`, snapshotted for
  undo) lists the claimed devices (one entry per device, every channel; an
  older file's keys/pads half loads as the whole device), chosen in the "Claim MIDI device" dropdown on the instrument wrapper's Generic tab
  (one undo step per check). A claiming track hears only its
  claims, whatever has focus, and records them without the focus too
  (`midi_lane_is_target`). Several tracks may claim one device and all hear
  it; a device nobody claims stays in the pool. An absent device yields no
  route, so a claimed track is silent rather than falling back to the pool.
- **One table, one filter.** `app_tracks::live_routes` builds a
  `midi::routing::LiveRoutes` once a frame on the GUI (pool, claims, the
  linked CCs); each `Destination` is a handle plus its `LiveSource`
  (device, channel, `record_lane`). A Group fans out to its instruments but
  carries one recording copy (the first unmuted, unfrozen, unclaimed child,
  tagged with the Group's lane), so a Group clip gets each note once; a frozen
  child drops its live keys uncaptured, so a Group whose every instrument is
  frozen is refused as a frozen lane is (`frozen_record_blocker`: no take). The MIDI
  thread's `routing::route` is pure and only filters that table by device
  and channel; it allocates nothing it did not get.
- **Held notes.** `midi/held.rs` keeps, per device and channel, the tracks
  each note-on went to with the `LiveSource` each copy was routed with, so the
  note-off goes where its note-on went even after a focus or claim change, and
  the off, a latched note's release and a per-note expression are tagged as
  that copy's on through `LiveSource::for_held_note` (recorded on the lane the
  on was, a Group's unrecorded copies nowhere); a note-off with no record is dropped. An
  unplugged device's chord is closed at the next hotplug poll
  (`MidiManager::poll_hotplug`, once a frame, throttled: idle, or 250 ms
  while a take runs). Every live note-on and note-off goes through
  `LiveTargets::start_note` / `end_note`, every off through `send_offs`.
- **Zuiver's Notes** start from the song key at insert (`add_effect_to_chain_at`, between `load_effect`
  and the undo checkpoint, so the insert's own undo step holds them; paste, duplicate, undo and a
  project load restore the slot's own notes) and again from a right-click on the panel's Fixed pill, one
  undo step each, never automatically (`app_tracks/zuiver_insert_tests.rs`).
- **Latch** (Play helpers) lives in the same table, under the same lock: the
  Play helpers dialog's Latch pill, the one switch, sends `PlayHelpersAction::Latch`, which sets `MidiManager::set_latch` beside
  `PlayHelpers::latch`. With Latch on, a key let go marks its note latched
  instead of ending it. A press while none of that device's keys is down (an
  entry whose key is down, counted over every channel, so an MPE key counts
  once) first ends the device's latched notes; a press while one is down ends
  only its own key's latched note, then plays. Switching Latch off ends the
  latched notes, not the keys still down. A focus change, Stop and an unplug
  end latched notes as they end held ones (`release_pool_notes` keeps a
  claimed device's), and an unplug's removed entries count as up. The
  computer keyboard lifts a key at `HeldKeys::release`, before its graced
  note-off, so a quick release-then-press replaces the chord, and an
  auto-repeat release+press pair (`KeyPress::Resume`) puts it down again. A
  latched note's off is sent, and so captured by a take, when it ends; the
  sustain pedal passes raw and can stack with Latch. The offs of the latched
  notes a press replaces carry `LiveSource::latch_release` (`Released`), so
  Grid assist's hold times them with that press (`docs/audio-engine.md`).
- **Devices.** `midi/devices.rs`: a `DeviceId` is the port name minus its
  trailing client:port numbers (` #2` for an identical twin), so it
  survives a replug; the registry hands out stable indices (never reused
  for another device, the keyboard being 1), remembers absent devices and
  is saved as `midi_devices` in `settings.json` with each enabled flag.
  ALSA software ports (clients under 16 or from 128 up) are off until the
  user enables them; every other new device starts on, and so does every one on Windows,
  where names carry no client number. The Top menu's device list shows presence, errors and
  the enable switch, and Reassign moves a vanished device's claims and
  links to another (`rewrite_device`). The Play helpers group (Settings > Play helpers…)
  (`app_state::PlayHelpers`, `ui/play_helpers_ui.rs`): Grid assist and the record Strength
  are saved per machine beside the devices (`play_grid_assist`, absent = off;
  `play_strength`, absent = 1, clamped to 0..=1); Latch always starts off.
- **MPE devices.** A device row's "MPE" switch (`DeviceEntry::mpe`, saved
  as `MidiDeviceSetting::mpe`; `LiveRoutes::mpe_devices` carries it to the
  MIDI thread) makes `midi/mpe.rs` read that device's member channels
  (default: lower zone, 15 members): a note-on starts on its member channel
  (`LiveEvent::NoteOn { channel }`, kept in the held table so the note-off
  matches), and bend, channel pressure and CC74 become `NoteExpression`s
  (Tuning, Pressure, Brightness) sent to the tracks that note went to
  (`DownKeys::copies_of`), never through `track_cc` or the links. Master
  channel messages stay as for a plain device. An MPE Configuration Message
  (RPN 6) is tracked even while the switch is off; the MIDI thread posts the
  device to `LinkInbox::mpe_configured`, and the GUI (`update_links`) is the
  only writer of the switch: it turns it on, saves and says so in the Status
  bar. A plain device's poly aftertouch becomes that key's Pressure. The
  master channel's own bend range (RPN 0 there) is not tracked: its bend
  passes through raw.
- **Linked CCs** are diverted on the MIDI thread before any ring, so a
  linked controller never reaches an instrument ("Controller links",
  below).

### Takes

An audio take and a MIDI take are one concept with two media:

| | Audio take | MIDI take |
|---|---|---|
| Starts | Record on, playing, an armed Recording track | Record on, playing, the track is a target (focus or claim); the first event instantiates it |
| Decides | `update_recording` (`app_inputs.rs`) | `wants_midi_take` (`midi_take.rs`), driven by `app_midi_record.rs` |
| Aligned to | The first frame heard (`take_timing.rs` stamps) | The delivery frame, one block after the key (`CapturedEvent::song_beat`) |
| Runs | `take_writer` streaming a WAV | Events collected into a `MidiTake`; the clip drawn live |
| Lives in | `active_takes` | `midi_takes` (keyed by the lane's track id) |
| Stop | Asynchronous finish (the writer closes), one undo step per take (two for a looped take, see Loop) | Synchronous `finish_recording`, one undo step for every take and automation clip together |
| Loop | Wraps at the range the recording started in, and lands at Stop as one clip per pass, stacked, the last complete pass on top (`complete_take`: the parts, one marker write, two undo steps: the whole recording as one clip, then the passes; the export's real-time pass runs with the song's loop off, so it never wraps); no wrap when it started outside the range | Overdubs inside the range the recording started in; no wrap when it started outside the range |
| Row | The armed pulse (`RowCtx::will_record`), then the growing take box, for both media | |

**The record Strength** (Play helpers, `midi_take::RecordQuantize`). A MIDI take keeps its notes
as played; the Strength moves them where they are read, with `grid_assist::recorded_shift` on
the beat as written (un-swung) against the Top menu's grid from song beat 0. Its two readers:
`running_take_notes` (the take heard in the next loop pass, on the current grid) and the clips
made on Stop. `finish_recording` makes those clips as played in its one undo step, then
`quantize_recorded_clips` moves their notes in a second step, pushed only when at least one note
moved; the Status line names the takes once, adding "on the grid at N % (Undo: as played)". One
Undo gives the take as played, a second removes it. Only the start moves: the length stands and
the expression points (offsets from the start) go with it. In a take that wrapped, a note the
move takes out of the loop range lands where the loop plays that moment: a target on the range
end is the range start (the live hold sounds it there), one before an off-grid range start lies
as far before the range end. With Grid assist off or the Strength at 0 nothing moves and Stop
stays one step. A grid change during a take may be heard on the old grid in the next pass and
made on the new one (accepted).

**A take from a track.** A Recording track's input (`AudioInputBinding::origin`) is either a
sound-card source (`InputOrigin::Device`) or the audio one rope into it delivers
(`InputOrigin::Track`; saved as `AudioInputData::Track`). The take records exactly that rope's
contribution (the source's output times the rope's gain, Mono mixed down, Stereo kept); other
ropes into the track still mix in and are not recorded. The audio thread hands each block of the
rope to the track's `TrackFeed` (`audio_input/track_feed.rs`, from `render_track`'s routed-in sum),
whose clock is the engine's output frames: `advance_take_timing` takes a feed's start and stop
from the rendered stamps (`resolve_start_rendered`/`resolve_stop_rendered`), with no device
delta, drift or record offset. The audio arrives `incoming_max_latency` frames late against the
song, so the take's stop is that much later and its clip is placed with `trim_start` = that
delay (`ActiveTake::trim_frames`, read from the feed at start): the first audible frame sits on
the punch beat. A routing change that moves the delay mid-take is one Status-bar line; the take
is kept. **The rope is the route** (as for MIDI picks): `keep_inputs_open`, once a frame in
`update_recording`, lets go of the input whose source no longer routes into the track (rope erased,
source deleted), finishing its take, and connects it again when the rope or the track is back. The
pick stays stored, never cleared: the resolver's `Reference::RecordingInput` says why it is not in
effect ("removed", "waiting for ...", "the rope its input comes from is gone"), the dialog's title
shows that (`TrackInputOffers::unresolved`) and a load counts it in the one "not in effect" line. The dialog ("From tracks" in `ui/audio_input_ui.rs`) lists the roped
tracks with Mono/Stereo picks (`track_input_offers`); a track is connected by pulling a rope in
the Mixer, the one way. (The dialog's Level row reads `InputCapture::take_peak_hold` and the capture meter's `level_lufs`/`level_dba`; the capture ignores the
first 300 ms of a new capture there, one atomic read and store per block. The dialog's
device tree groups a card's sources into one folder: `ui/input_source_ui.rs`, `device_groups`.)
A rope drawn in the Mixer into a Recording track that has
no input yet becomes its input, Stereo, silently and in the rope's own undo step (`draw_rope`,
`adopt_new_rope_as_input`; Bram, 2026-11-05); a sidechain rope (gain 0) does not. A render
records no live input, as before.

Pause ends takes like Stop; an empty Stop pushes no undo step; a focus
change never ends a take (only a track no longer being a target, a
punch-out, Stop or the track's deletion does).

The MIDI side in detail: the audio thread, while delivering a live event
in `drain_live_events`, pushes a `CapturedEvent` (tagged by its
`LiveSource`; the untagged producers are not captured) into the
engine-wide `BoundedMpsc`; when full it counts `midi_capture_dropped`.
The GUI drains it each frame (`drain_captured`). The first note-on on a
lane starts the take; a note-off alone does not, and a key held at the
start is recorded from the clip's start. Bounds are rounded to whole bars
(`take_bounds`, `overdub_bounds` on a wrap). At Stop the take becomes a
library `MidiClip` named "<Track> take N" (`take_name`) plus an instance on
the lane (a Group's id for a Group), through `push_library_midi_clip`,
which import shares. Controllers that no link takes become the clip's
controller curves (`lane_target_for`; CC 1 is `ModWheel`, pitch bend its
own target), in percent (`record_points`). Per-note expressions (MPE bend, pressure,
CC74, poly aftertouch) are not lanes: they become curves on the note itself. Nothing is quantized on
input; Alt+Q in the piano roll does that afterwards.

## Automation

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
  then hard-clip — never last-write-wins. An Automation track's value runs from the song's
  start: before its first clip it holds the value that clip starts on, between clips and
  after the last the value the previous clip ended on (`automation::evaluate_lane`; the lane
  draws both as dotted lines). A MIDI clip's controller curves say nothing before their clip
  (`evaluate_track`). A **Linked Automation Track**
  (`Track::linked_to`, a child of an Instrument, Samples or Bus track)
  automates only its parent's own parameters: `track_hierarchy::
  link_allows` is the one rule (reached through `target_allowed` for a
  track that may be free), used by the targets dialog (which then
  lists only the parent and has no "Add last tweaked"),
  `SlimphonicApp::add_automation_target` (every target add, which also names it), a drop that links
  and `check_invariants`. A lane's `automation_targets` hold each target's saved identity
  (`AutomationTarget`: `project::SavedTarget`, its identity and the name shown while it waits,
  plus the parameter it resolves to now, `id`; named when it is added, `saved_target`).
  The file names a target by identity, never position (`project::AutomationTargetData`): the
  track or effect slot by id, the plugin by `PluginSource::identity`, the parameter by its
  stable id (`EffectControl::stable_id`), a strip knob by `parameters::StripControl`.
  `SlimphonicApp::resolve_targets` re-finds every target and controller link by identity
  (`resolve_target`, the one matcher) on events, never per frame: a load, an undo, an
  instrument change, a plugin that came back or was reloaded (the two installers:
  `try_load_instrument_onto_track` and `swap_effect_slot`, which Retry, Locate, Reload and the
  rescan's retry all pass through). A target whose plugin is missing or replaced (Change
  Instrument) stays on the lane, drives nothing and is listed greyed, by its saved name, in
  the lane's targets popup (Remove takes it by its place in the lane) and flagged by the
  lost glyph; it drives again when its plugin does, and is never re-pointed. A deliberate
  removal (an effect removed, a track deleted, a wet Bake) drops the controller
  links that aimed at it (`drop_links_aimed_at`) but keeps the lane targets: they read
  "removed" (its track or effect slot is gone: a track deleted in this session or tombstoned
  in the file, or a slot missing from a live chain) or "waiting" (anything else), the
  resolver's `Reference::AutomationTarget` through `RoutingView::target_whys`, and drive again
  on undo or when the thing arrives. A Bake leaves no notice. A MOVED effect's automation
  follows it (`follow_moved_effect`, `AutomationTargetData::re_own`, in the move's one undo step):
  a free lane's targets and the controller links always; a linked lane only when every one of its
  targets aims at the effect and the destination track links its children (it then moves under
  it with its clips); otherwise its targets stay and read "removed". A copy gets none. A plugin clearing a
  parameter's automation drops that target and its active links (`drop_cleared_targets`).
  Every control has a stable id (CLAP, VST3, LADSPA port, strip knobs). A linked track's targets
  picker also has a "Recently tweaked" section above the tree: the touch
  history (`parameters::RecentTouches`, newest first, one entry per
  parameter, runtime only, 16 kept) filtered by `link_allows` to the
  parent's reach, at most three (`recent_for_picker`); absent when none
  qualify. A free track keeps its single "Add last tweaked" button.
- **Overlapping clips on one lane crossfade** (`automation/blend.rs`; before the
  LFO-macher the first clip in the Vec won): each placed clip carries
  `fade_in_beats`/`fade_out_beats`, worked out once on the GUI thread by
  `PlacedAutomationTrack::new` (the one constructor both resolvers use; the
  clips come out ordered by start), and `evaluate_track` takes the weighted
  mean of the covering clips, the latest-starting one where every weight is 0.
  A clip inside another fades in and out over its whole length, two clips
  ending together end on the later one. The audio thread allocates nothing.
- **Clip modes** (`ClipMode`: Absolute, Add, Multiply; `automation/modes.rs`): the resolver
  publishes one `PlacedAutomationTrack` per (lane, target, mode). Per target and block the
  audio pass plays `heard = clamp(base x product(Multiply) + sum(Add), 0..100 %)`, `base`
  being the Absolute lanes' value (crossfade, hold and lead-in as above) or else the knob's
  own. Add (-50..+50 % of rotation) and Multiply (x0.5..x2, the tempo adjustment axis) are
  neutral outside each clip's length and never blend. The heard value is stamped beside the
  control's value, not written to it (`src/audio/CLAUDE.md`); the tempo row shares `combine`.
  What the GUI draws is the heard value while a lane is current: one clock for the whole UI
  (`atomic_value::shown_block`, set once per frame in `update` from the engine's
  `block_serial`, 0 without an engine) and one read, `EffectControl::shown_value`, which the
  parametric EQ's graph and readout, every parameter knob (`KnobFace::shown`: the plugin,
  strip (Mixer and Tracks Volume, Pan, Input gain and pan, the last two on an Instrument, a Recording track and every Bus (`Track::has_input_knobs`; the header draws them only while they have an input, `shows_input_knobs`); Master's are not parameters),
  nested (Attack and its tension) and rate (free and synced) knobs) and the dynamics graphs'
  curves use; it falls back to the set value when the lane ends. Edits (a drag, wheel, reset,
  typed value, a graph handle) start from `value`, the base. A knob sets its face through
  `widgets::heard_shown`, which also requests a repaint while `EffectControl::is_adjusted`,
  so a panel needs no repaint of its own for its knobs (a panel's picture or graph still asks
  for one). The Sampler's envelope picture, markers and crossfade region and the Triadic
  Synth's oscillator displays (Waveform and Freedom) draw it too; a picture that is also a drag
  surface (the Sampler's markers, the dynamics graphs' handles) edits through
  `EffectControl::rebased` (the set value moved by what the drag moved the drawn one). Not yet
  on it: the Wummsgeber's shape editor and Offset (the free-draw editor reads and writes the
  same points); the Drum Kit and the Arpeggiatore draw no picture from parameters.
- **LFO-macher clips** (`automation/lfo.rs`, `ui/lfo_macher_ui.rs`, design record
  `docs/design-notes.md` "20261024. LFO-macher"): an `AutomationLibraryClip` whose
  `generator: Option<LfoGenerator>` is set is computed, not drawn, the same shape
  as a generated MIDI clip. Its `points` are a flat stub nothing plays or edits;
  the generator is private behind `generator()`/`set_generator`, the one writer, which
  drops the renders. `AutomationLibraryClip::points_for(length)` hands out an
  `Arc<[AutomationPoint]>`: a generated clip renders a length the first time it is
  asked (a `RefCell` cache of eight lengths, oldest dropped; so a lane drawn mid-drag
  at a new length never shows the stub), a drawn clip shares its points as one copy
  while they are unchanged. `SlimphonicApp::refresh_generated_automation` only tells
  each generated clip the tempo and bar length (`set_render_tempo`; a change drops the
  renders). The resolvers place that `Arc` as it is: a `PlacedAutomationClip`'s points
  are clip-relative from `origin_beats` (the start less the trim), so a frame's lanes
  copy nothing and an unchanged lane compares equal by pointer. The natural length
  (the longer of the fades' sum, `LfoGenerator::minimal_length_beats` in whole bars,
  and four bars) is set into `length_beats` when the clip is made or edited and kept
  through a meter change; a saved length is loaded as it is, lifted (with a warning)
  if it is shorter than the fades. An instance
  following the clip follows it, a pinned one is lifted to the minimum by
  `grow_instances_to_minimum` inside the edit's own undo step (the editor's undo
  restores the generator alone, the app's both). A resize drag never goes under the
  minimum (`InstanceDragState.min_length`, passed in by the lane through
  `AutomationClipInstance::minimal_length`) and a generated instance's left edge moves
  it, it never trims (`trim_start` stays 0, `pin_generated_instance_trims`). Every
  point-editing path refuses a generated clip (`is_generated`, `editable_points`:
  lane hit tests, the five `AutomationPointEdit` methods, the eraser's point hits,
  the lane double-click); a split restarts the right part's cycle. Placing: the Browser's Generators group drags `NewLfoMacher` onto
  an Automation lane or below the tracks, an empty Automation lane's menu
  (Shift+right-click with the default scheme) offers "New LFO-macher"
  (`add_lfo_macher_at`, one undo step, the editor stays closed), a double-click on a
  placed one opens the editor through `EditorWindow::Automation`. The editor returns
  `LfoEdit { clip_id, lfo, gesture }`s from the viewport loop that borrows the library
  and `apply_lfo_edits` applies them after it, as the Schrittmacher's edits are.
  `project.rs` writes `LfoGeneratorData` (enums as strings, `points` omitted) and
  validates it through `LoadWarnings` (`lfo_from_data`: an unknown name takes the
  default, a NaN the default value, an out-of-range number is clamped, a bad custom
  curve replaced, each reported once).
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
  `pitch_bend`), which silences that track's controller curve on the same
  CC number (or pitch bend) — only a clip's curves can collide
  with it. Each latch stores one process-wide epoch
  (`EffectControl::override_epoch`, `TrackHandle::controller_override`)
  that the audio callback alone advances at a loop wrap, a Stop reset
  and a fresh Play, so every override ends in O(1) without the audio
  thread visiting a control. The Mixer's automation ring dims while its
  knob is overridden.
- **Plugin-side changes are caught, not lost** — a parameter moved inside a
  plugin's own GUI is adopted on the GUI thread: `docs/plugin-hosting.md`,
  "Parameter sync".
- **Controller curves** (`midi_clip::ControllerCurve`, `MidiClip::controllers`): Pitch
  Bend, Mod Wheel or a CC number, picked in the piano roll's lower-lane menu, are part of the
  MIDI clip: one curve per target, points in clip content beats, 0..100 %, no library entry,
  placement or mode, so no sharing between clips. Showing a lane writes nothing; a curve
  without points is removed. Edited in the lower lane with the automation editor's gestures
  (`edit_curve_points`, `EndPointTimes::Free`); a step of the roll's own undo. Playback
  follows the notes: one placed stretch per `content_segments` stretch of each placement
  (trim, loop), the points shared by `Arc`; nothing is said before the first placement and
  the last value holds after (`resolve_midi_automation`). Saved inside the clip's own JSON.
  Resolved to raw MIDI CC/pitch bend (`instrument::Instrument::control_change`/
  `pitch_bend`) sent alongside the clip's notes to whatever track currently plays it, never
  through `ParameterId`.

### The tempo row

The song's tempo is not a number but a `TempoMap` (`tempo_map.rs`) that the GUI compiles and
publishes (`AudioEngine::publish_map`, on change only). The row is a third lane owner
(`LaneOwner::TempoRow`) beside the tracks: its placements live in
`SlimphonicApp::tempo_row` (`app_state/tempo_row.rs`: instances and height, both in undo
snapshots and the project file; `shown`, "Show tempo row", is saved but not an undo step), never in
`tracks`. The row is selectable (`Selection::TempoRow`, beside `Master`: no track is lit, keyboard and MIDI focus stay with the last focused track); its height buttons and collapsed click are the track rows' shared functions (`ui/tracks/header.rs` `RowId`). Only `shown` shows the row (a clip alone does not; an empty shown row stays); a hidden row
takes part in nothing (Ctrl+A, box select, delete, paste and the eraser skip it, hiding prunes its
clips from the selection, nothing can be dropped on it) but its clips still play. Its library
clips are ordinary `AutomationLibraryClip`s with two fields, `domain: ClipDomain` (`Knob`, `Tempo`) and
`mode: ClipMode` (`Absolute`, `Add`, `Multiply`). (Tempo, Absolute) is a tempo clip (points
are 0..100 % of `TEMPO_RANGE`, linear in BPM; overlaps crossfade, the last value holds) and
(Tempo, Multiply) an adjustment (a factor, `2^((v-50)/50)`; multiplies for its own length only,
stacked ones multiply); Add is saved and placed but does not play yet. `automation::clip_fits`
(`AutomationLibraryClip::fits(owner)`) is the one placement rule: the domain matches the owner,
never (Tempo, Add), and a piano-roll lane takes Absolute only. It is applied at the lane applied at the lane
drop, the drop below the tracks, click-to-place, paste (`clip_fits`,
`place_clip`) and on load; a tempo clip never carries a generator.
`automation::tempo::compile` cuts the row (evaluated in `f32` by `evaluate_tempo_row`) into
segments within 0.05 BPM of the true tempo, at most 1024 (the tolerance doubles past that and the
Status bar says so); a row that never leaves the start tempo compiles to the flat map exactly,
so the time gate holds. `SlimphonicApp::project_map()` is that compile (cached by a fingerprint of
its inputs); `played_map()` is it, or flat at the clock's tempo while a MIDI clock drives the tempo,
and is what the lane drawing and the published map use. The row's clips never reach `resolve_automation_tracks`.

### Recording automation from a linked knob

A linked knob moved during a take is recorded as Latch automation: from
its first move to Stop the parameter is held as user-controlled
(`EffectControl::set_user_controlled`, held across a loop wrap so the
recording is not overwritten by the pass), and `automation::record_points`
turns the dated samples into curve points, adding hold points so a step
stays a step and dropping only exact repeats. A later pass over the same
span wins (a drop in the sample beat starts a pass, which deletes earlier
samples inside its span). The clip goes to a Linked Automation Track whose
only target is that parameter, found or created without moving the
selection (`add_automation_for(parent, select)`, or
`add_top_level_automation` for Master); `automation::replace_span` trims
the instances already there, never the library clips, and a track shared
by several targets is warned about and not reused. At Stop the parameter
returns to its pre-take value, and the whole of it is one undo step with
the MIDI clips (`finish_automation_takes`, called from `finish_recording`).

### Controller links

A `midi_links::ControllerLink` binds one hardware CC (device, channel, cc)
to a parameter (`target`), 1-to-N (one CC may drive several). Its `mode`
is absolute (the knob jumps) or relative, in one of three encodings (two's
complement, binary offset, sign bit; `detect_mode` guesses from a wiggle).
The Links dialog shows the mode as text, "(detected)" until the user picks
one from the row's right-click menu (`mode_overridden`, saved; the menu also
has "Detect again", which lets the next wiggle of that knob set it). Links are saved in the project by identity (`ControllerLinkData`, inactive ones too),
undoable, and go inactive while the target does not resolve (the plugin replaced, missing
or missing: `resolve_targets`, which says so in the Status bar; the Links dialog then names it by its saved name). A deleted track or removed effect drops its links; an unplugged device is not "inactive".

On the MIDI thread a linked CC is diverted into a mailbox (`LinkedCcEvent`)
before any track ring, so a linked CC never reaches the instrument as raw
CC. Once a frame the GUI drains it and moves the knob with
`parameters::apply_edit(control, percent, touch: false)`, in taper percent
(a frequency knob sweeps equal octaves per step) and without taking "last
touched". The same thread tracks the last-moved CC (a burst of two messages
within a second); the last tweaked knob and that CC form the pending pair,
and neither expires: the CC stays for the session, the parameter until its
target is removed (`resolve_targets`). The Status bar shows "device CC n |
param (track · plugin)" (an instrument parameter names the track alone; before
any knob moved only "Last tweaked: param"), the Links button in the Top menu
opens the Links dialog (every link in creation order with Remove and a
right-click mode menu, then the pending pair with "Add new link" at the
bottom; there is no Relink), and Ctrl+L links the pair at once. A linked knob carries a 4 px accent dot
(`widgets::knob::draw_link_marker`).

## Controls

The mouse gestures are one scheme, `controls::Controls`
(`plans/20261019.ControlSchemes.md`): the *grid* modifier (ignore the grid
while dragging), the *fine* modifier (a tenth of the travel on every knob, the Mixer gain needle, the EQ band tokens, the transfer-curve handles and the step and note-selector drags, all through `widgets::fine_scale`), the *copy* modifier (a drag starting on a
clip or note moves a copy), the *selection* modifier (a click toggles one
item; held when a box starts on empty space, the box adds), the right-click
action on a placed item (*delete* or *menu*; Shift+right-click does the
other), the rename gesture (*Shift+click* or *double-click*; F2 and
Ctrl+R rename in every scheme, as does an item's menu) and *double-click a note*
(*Delete* in the Ableton preset only, else *Nothing*; piano roll notes only, by
`list_click` so both clicks hit the same note, and only a note that existed before
the first press). The *copy* modifier also acts at a press: held at a piano roll Paint press the drag resizes one new note (`paint_longs`), held on a Cut click, in the piano roll or the Tracks, it cuts on every grid line to the end (`cut_repeats`; a cut's
snap leaves it out, `cut_snap`). Presets spell the
habits of Slimphonic (the default: Shift for grid and fine, Ctrl, Ctrl, delete, Shift+click),
Ableton, FL Studio, Bitwig and Cubase; any edited row is Custom. The Slimphonic preset alone has
a second key for grid and fine, Alt (`Controls::also`, derived, not saved, only where Alt reaches
the app); Alt keeps its own jobs on a note, so the value drag and the velocity wheel ignore it.
The setters
keep the rules: grid and copy differ (picking a taken key swaps; fine may share any key), Shift
never both renames and toggles (Shift+click rename gives way to double-click
while Shift selects), and on Linux Alt stays off all four
modifier rows (grid, fine, copy, select; a preset's Alt grid gets the
permutation substitute, and an Alt fine follows it) until the user ticks "Alt with the mouse works
on this desktop", because the desktop's window-move grab eats Alt+press. The fine key of Ableton,
FL Studio and Cubase (Shift, Ctrl, Shift) also starts the value drag, so during such a drag the
grid key gives the fine steps (`value_drag_fine`). The
grid modifier also picks the fine nudge: Left/Right move selected
clips or notes by `span_edit::FINE_NUDGE_BEATS` (1/48 beat, unsnapped)
instead of a grid step.

Everything a pane decides asks the scheme, never a modifier directly:
`controls::current()` (a static `RwLock`, read like the palette, set at
start-up from `settings::load_controls` and by the Control scheme dialog, which
also saves) with `snap`, `fine`, `copy_drag`, `click_mods` (`ClickMods`:
Shift alone ranges unless Shift is taken by selecting or renaming, then
Ctrl+Shift ranges), `box_adds`, `rmb_on_item`, `eraser`, `rename_click` and
`describe(Intention)`, which gives help texts and hovers the user's own
binding ("Ctrl-drag", "Shift+click, F2 or Ctrl+R"). The rename gesture is
one shared check, `ui::list_click::rename_click` (`rename_shift_click`
where a double-click has a job of its own: a placed clip opens its editor;
a Browser sample row takes the full gesture, Enter adds its track). The right-button eraser is
`app_eraser.rs`: one sweep, one undo step, the count in the Status bar;
a right-button press in eraser mode on a Tracks lane also clears `clip_selection`
(`TracksPaneActions::clear_clip_selection`), hit or miss; in menu mode it does not.
A CC lane of the piano roll is picked from the named list in `midi_clip.rs` (`NAMED_CCS`;
Mod Wheel stays its own `ModWheel` target, Expression is the default); "Other CC..."
takes the unnamed numbers `cc_is_automatable` allows (not 0, 6, 32, 38, 96-101, 120-127);
`label()` is the long name, `short_label()` the lane corner's;
where right-click means the menu, a placed clip gets Open / Rename / Remove
(`ui/tracks/actions.rs`), a note "Delete note", a knob its value box
(Shift+right-click: its menu with type a value, reset, link to the last
moved hardware knob), in every scheme. The dialog is
`ui/controls_ui.rs`, Settings > Control scheme in the Top menu.
Shortcuts are rows of one table, `actions::ROWS` (an `Action`, its settings id, F1 group, the
`keys.*` text of its name, default chords such as `"Ctrl+Shift+S"`: "Ctrl" is egui's
`command`, the modifiers match exactly). `settings.json`'s `"shortcuts": {"save": ["Ctrl+B"]}`
(a single string counts as one chord) overrides a row; it is kept as written, checked entry by
entry at start-up (`Keymap::new`) and never rewritten: an unknown id, a bad chord, a bare
note-row letter or a chord another action holds keeps that default and raises one settings
notice. The keymap lives in the egui context (`actions::install` at start-up), so every window
asks `actions::pressed(ctx, Action::X)`; each handler keeps its own guards. The piano roll reads
the same table: an action is the main window's (it has an F1 group), the piano roll's (listed in
`actions::ROLL`, which also gives its F1 group and its own `keys.roll_*` wording) or both, as
Select all, Duplicate, Quantize, Delete, Undo, Redo and F1 are. A chord may repeat across the two
windows (Glue and Group are both Ctrl+G) but a clash within one window keeps the default. Each
window's F1 list is generated from the table (`help_groups`) plus its hand-written rows
(`FIXED_KEYS`, `piano_roll::SHORTCUTS`). Not in the table, not
overridable: Space and Ctrl+Space, Escape, the arrows, the tool keys 1-4, backtick, Alt+S and
Ctrl+C/X/V (events). egui's own UI zoom is off. The Tracks keys wait behind a modal dialog.
Fixed in every scheme: the keys (`app_keys.rs`, `FIXED_KEYS`, never a
bare letter since the computer keyboard plays notes: Ctrl+N/O/S/Shift+S,
Space, Home/End, Ctrl+Shift+R/F9 record, Ctrl+Shift+M metronome, ` (Backquote, by its physical key: A/B between the song and the last selected Reference), Ctrl+A (every clip) and
Ctrl+Shift+A, Esc drops the clip selection, F2/Ctrl+R, Ctrl+D, Ctrl+C/X/V
(clip clipboard), Left/Right (nudge the selected clips), Ctrl+E split
at the playhead, Alt+Q/Ctrl+U quantize the selected clips' starts, Delete, Ctrl++/=/-
zoom, Ctrl+0 reset view, Ctrl+1/2/3 grid, Alt+S snap (Ctrl+Shift+S is Save
As), Ctrl+T new track, Ctrl+G, Ctrl+L, F11, F1 the shortcuts window shared
with the piano roll, `widgets::shortcuts_window`, whose brace rows read the
scheme through `controls::shortcut_keys`), middle-drag pan, Ctrl+wheel zoom,
a right-click on the loop range (removes it), a drag on a sample clip's lower-corner
stretch grip (the edge crops), the eraser's exemptions
(tracks, library clips, the loop range, knobs, connectors, the clip handles), the Sampler's
piano strip (click plays, right-click sets the root; the editor is its own
OS window, so its right-press never reaches the main window's eraser).

### Sections

Named song sections (`sections.rs`, state in `SlimphonicApp::sections`, `app_state/sections.rs`:
`list`, `selected`; actions in `app_sections.rs`, each one undo step). A `Section` is a
span on the shared `Placement` (pinned length, no trim, `PlacedClip` without content bounds, as
the loop range), sorted by start, never overlapping, gaps allowed; `clamp_edit` keeps a moved or
resized one off its neighbours and beat 0, `create_span` gives a new one the first free run of a span. Ids come from `new_id` and are not saved. Saved in the Song piece
(`sections`, `SectionData`; load drops a bad or overlapping one with one warning, the earlier
stays). In the undo snapshot;
a restore drops a selection whose section is gone. File > New clears all of it. Selecting one
clears the clip selection.

## Project file format (`project.rs`)

A plain folder of per-piece files (`project/pieces.rs`, Collaboration plan section 4), so a
change rewrites only its own piece (`SaveWriter::write_if_changed` skips bytes the last save
wrote):

- `song.json`: format version, project id, tempo, meter, key, swing, the tempo row, Samples choice. Its presence is what makes a folder a project (`pieces::is_project_dir`, the one check).
- `master/master.json`: the master chain, volume, pan.
- `tracks/<id>/sound.json`: a track's kind, instrument, effects, MIDI effects, mixer values, mute, sends.
- `tracks/<id>/lane.json`: name, colour, parent, order key, the clips placed, automation lanes.
- `clips/<id>.json`: one library clip (MIDI, sample or automation entry); a MIDI clip's notes are the real `.mid` beside it, `clips/<id>.mid` (`pieces::clip_notes_file`), rewritten in place when the clip changes and named in the clip's manifest with its SHA-256.
- `tracks/<id>/<sha256 hex>.clapstate|vst3state` and `master/<sha256 hex>.…`: a plugin's saved state, named by the SHA-256 of its bytes and written once (`pieces::write_content_named`: a file of that name is left alone, so two people's files cannot collide and a half-arrived one is never taken for the old). The Sound's (or Master's) manifest lists the ones it names (`pieces::sound_manifest`, filled by `encode_all` from the pieces' own `state_path`s). A Model autosave writes none: the pieces keep naming the files of the last Full or Manual save, and a Full or Manual save removes the state files of the Master's and the live tracks' folders that no live piece names (`project::remove_unused_state_files`). A state file named but absent is one warning per plugin, and the plugin loads from its saved parameters. A missing plugin keeps the path of a state file it could not read in its saved record (`RemovedEffect::state_path`, so undo, move, copy and Locate carry it), the save names it again (`Held::unread_state_path`), a Save As copies the file when it is there, and Retry or Locate read it again. Without an audio engine (it is made once, at start-up) the Master's effects are not loaded: `save.unloaded_master` keeps their records as read, `build_master` writes them back and a Save As copies their state files (`carry_unloaded_state`).
- Not in the folder: this machine's half (solo, loop, count-in, grid, view heights, device choices, freezes) is a side file, `settings::state_dir()/projects/<project id>/<16 hex digits of the SHA-256 of the folder's canonical path>.json` (`pieces::machine_file`, beside `pieces::machine_folder`, the one function that builds the key; the folder holds `frozen/` and `takes/`: frozen audio and the takes: a take lives there from recording until a Save copies it into the song, and the 30-day cleanup at start removes what the song on disk no longer names; a `frozen/` or a take file in a song folder is ignored; without a state folder both go under the OS temp folder and nothing is recovered after a crash; Save As copies the frozen files to the new key's folder, and the unsaved song's own folder goes with its hidden folder; same envelope as a piece, per-track entries by track id). Save writes it through `write_outside_song`, so soloing or scrolling changes nothing in the song folder. It holds the entries of the tracks the session holds: a track whose piece failed to load loses its view state (height, solo, freeze) on the next save. Missing or damaged gives the defaults (one warning only when damaged); a `machine.json` in a song folder is ignored. Save As writes it for the new id and folder; versions hold none; an unsaved song's hidden folder is keyed the same way. Without a state folder nothing is saved.
- A computer without a plugin or a hardware port never changes what another set: a missing plugin writes back its saved record, parameters and state, the port and a bound input device live only in this side file, and `collab/rig_tests.rs`'s `a_computer_without_the_plugin_or_the_hardware_never_changes_what_others_set` proves it through a save, both autosaves, an edit of another piece, an edit of the piece holding the missing effect and Collect samples.
- Old machine folders go at start-up: `pieces::prune_old_machine_folders(state_dir, now, open)`, called after `prune_old_unsaved_projects(open)` (`open`: the song folders live sessions have open, read once in `main`), removes a `projects/<id>/<key>` folder and side file whose newest modification time (side file, folder, every file under it) is over `settings::UNSAVED_KEEP_DAYS` old and whose `takes/` is then empty; a symlink or any read error keeps the pair. It is also the one 30-day rule for takes: a file in `takes/` not modified for that long is deleted unless the song on disk names it (`app_versions::without_files_named_in`, the Clean Up walk) or a version younger than 30 days does (`without_files_versions_name`, so a Revert to it finds the take; an older version protects nothing), all of them when the song folder is gone but its parent folder is there (an unmounted drive keeps every take), none when it cannot be read or is unknown. The folder records its song in a `song` file (written with the side file), because its name is only a hash. A song in `open` is skipped.
- Opening a song counts as using it: `read_machine` sets the side file's modification time to now, so a song opened daily but never saved is not pruned. A Save As out of a never-saved song puts that song's whole machine folder (takes and frozen renders alike) in `Gather::owned`, since `forget_machine` deletes all of it: a stranded take named by an instrument sample or a plugin state is copied in, and a failed copy fails the save.

A track exists when both its `sound.json` and `lane.json` do. Deleting a track or clip writes
`"deleted": true` into its piece files (a tombstone; `pieces::tracks` and `libraries` skip them), because an absent file
cannot be told from one that has not arrived. Only a piece the session had joined into the song
(`AutosaveState::live`: filled by the open, by every save, emptied by `forget_disk`/`forget_files`)
is tombstoned when it leaves; a piece that never joined (damaged, half arrived) is never
touched. A clip the load refuses (its `.mid` missing, its sample path refused, an unknown
automation domain or mode) leaves `live` at the end of the library load, so its file stays as it is
on disk, neither rewritten nor tombstoned, and its placements wait (below); the clip comes back
when the cause is gone. Every file is written atomically and the Song piece last, so a torn save still opens; a clip's `.mid` whose hash differs from its piece's manifest gives one warning at the next open (no interrupted-save marker). A version that finds a file a live piece's manifest names missing keeps itself and says so in the Status bar. Clean Up and the version scans skip tombstoned pieces. A folder holding only an old `project.json` is
refused ("made by an older Slimphonic: this version cannot read it") and left untouched (the Open picker and Recent list accept such a folder, `pieces::looks_like_a_song`, so the message shows). The
project id (`SaveState::project_id`) is kept by Save and new for a Save As into another folder.
A project folder is named `<song>.slimphonic`: the naming rule lives beside `is_project_dir`
(`pieces::project_folder_name` adds the suffix to a safe file name, never twice; `shown_project_name` /
`shown_folder_name` take it off, and every place that shows a folder's name goes through them: the Recent
list, `project_label`, the Open and Save As rows, Status lines, the name Save As gives the song).
The suffix is never a load check: any folder `is_project_dir` accepts opens, with or without it.
`pieces::save_as_refusal` decides before anything is written (a file of the name, or a folder that is
not empty unless it is the project's own); Save As onto an existing project's name is therefore refused.
Besides the pieces: `samples/` (WAVs the project uses, copied in on save if not already
there, the files a plugin's state names included: `plugin_files.rs`) +
the plugin states and `.mid` files above (a `.mid` carries a tempo and a time-signature meta event). A file a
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
PCM), and VST3 has no such mechanism. A SoundFont is one item of `samples/`
(`soundfont_item.rs`): a state that names an `.sfz` gets a folder
`samples/<name>-<hash8>/` (hash8 of `sfz::needs`' fingerprint) with the
`.sfz`, its includes and every sound at their places below the instrument's top
folder, plus `source.json` (an `.sf2` is such a folder with the one file, its
fingerprint the SHA-256 of its length and tables, `Sf2::fingerprint`, so no load
reads the sounds for it; the player's state keeps the preset as bank and program);
written beside its place and renamed, reused only
when every file holds the same bytes. Under Collect one up to 20 MB
(`COLLECT_LIMIT`) is copied, a larger one stays a reference unless its
fingerprint is in `song.json`'s `collect_anyway`; Keep references copies
nothing; one in a folder the app removes (`Gather::owned`) is always copied.
While the original's fingerprint equals the copy's, every tier keeps naming the
copy. One whose needs cannot be told is copied as the lone `.sfz`, with the
reason said. The player's own state keeps name, fingerprint, size and
`source.json` (our fields only, a web address without user part, query or
fragment: `sfz::source_note`) for an instrument that is gone. A player whose
file is not there after a load fails is looked for by that fingerprint in the
sample libraries and download folders, on a worker (`soundfont_missing.rs`):
found, it is loaded (through the extension's `relocate`, so the knobs stay) and
the Status bar says so; not found, or never read and so without a fingerprint,
it is a row of the missing-plugins dialog with Download (a direct https archive
whose size and SHA-256 the note gives, unpacked into the download folders'
`Instruments/<name>-<hash8>`, one at a time), else Open page, and Locate…
(another file only when it has the old name, with a warning). A result for a
player that has another file by then is dropped (`SlimphonicApp::lacks`). The
player keeps asking for the old path until then, so a save keeps the reference.
Clean Up takes a
folder only when it is provably ours and nothing was added to it
(`is_own_folder`), and removes half-filled `.incoming-*` folders over a day old. `pieces::sample_entries` is the
one walk of `samples/` (files, and the `<name>-<hash>` folders with everything
in them, no links): Save As, packages and Clean Up use it, the last moving a
folder as one item; a listing names every file an instrument needs.
`source.json` (address, site, the archive's SHA-256 and size, date) is written
into an unpacked pack by the Online libraries and the Starter Pack. The folder is `project::samples_dir`;
every sample entering the project is named `<stem>-<hash8>.<ext>` (`project::sample_file_name`: the stem through `names::file_stem`, hash8 the first 8 hex of the SHA-256 of the file's bytes) by `project::store_sample`, the one writer: copies on save (`copy_into_samples`, plugin-state files, downloads from the staging folder under the name the user gave), slice files (`slice_export.rs`, `<sample stem> slice NN`), bakes (`<track> baked N`) and a finished take (renamed from the writer's temporary `<track> take <YYMMDD> <NN>`, a looped take's passes `<NN>a`, `<NN>b` ..., NN the day's highest plus one, in `complete_take`). The same bytes arriving twice are one file, whatever stem the first had (an existing file whose name ends in the hash and whose bytes hash the same is reused); a name taken by other bytes is never overwritten, the hash in the name lengthens (8, 16, 32, 64 digits). Deleting a Project sample clip, or discarding an export pass's take, removes or parks the file only when `SlimphonicApp::sample_file_may_go` says nothing else names it (the filter Clean Up uses: the session, plugin states, kept versions). A sample is referenced from its piece, never listed in a manifest; display names drop the suffix (`sample_asset::sample_stem_without_hash`). Positions are stored in engine beats
(quarters), so a meter change never moves anything; the time signature is
checked on load (`TimeSignature::is_supported`, else 4/4 with a warning).
The tempo row (`tempo_row`, written while the row is shown or has clips; `shown` defaults to hidden)
holds the row's `shown`, height and its placements (`AutomationInstanceData`); its clips are
ordinary entries of `automation_library`, whose records carry `domain` (`"knob"`, `"tempo"`) and
`mode` (`"absolute"`, `"add"`, `"multiply"`). A load drops, with a `LoadWarnings` line, a placement
of a clip on an owner it does not fit, a clip whose domain or mode is missing or unknown (an older
file's `kind` is not read) together with its placements, and a tempo clip with an LFO-macher; a tempo clip's point values are clamped to its
0..100 axis. A freeze block stores `song_end_secs` (the song end through the tempo map it was
rendered with) where it once stored a tempo: the longest length its file may have.
The loop range (`loop_range`, `null` without one; whether it is on isn't
saved) is validated like one made on the ruler (`LoopRange::new`): one
that isn't finite, starts before 0, ends at or before its start or is
too short is dropped with a warning.
The song's `key` block is "The project's key" above; a MIDI clip's entry carries its
`performance` block and `midi_effects` choice ("MIDI clip performance" above), never the `.mid`.
A sample library entry stores its natural length in seconds
(`natural_length_secs`, required): an untrimmed sample placement
(`PlacementLength::FollowsClip`) is that long at any tempo
(`SampleLibraryClip::natural_length_beats(tempo)`), and an edge drag pins
it to beats like every other kind.
The on-disk
schema (`Sound`, `Lane`, `MidiInstanceData`, `InstrumentData`, ...) is
hand-written and explicitly field-mapped to/from the runtime session
structs in `save_project`/`open_project` — not a `#[derive]` straight on
`Track`/`MidiClip` — so the runtime shape can evolve independently of
the on-disk one. No backward-compatibility obligation applies to this
schema pre-1.0 (see the root `CLAUDE.md`, "Established conventions") — a field is
required, not `#[serde(default)]`-guarded, unless there's a real reason
for it to be optional. Each track saves its `id`, `parent_id` and
`linked_to`, and every cross-reference (routes, automation targets,
sidechain sources, effect MIDI sources) names a track by id; an effect slot is still saved
by its position in the chain. On load a track keeps its saved id unless
this session already used it or another track in the file took it
first (then it gets a fresh one and references follow through a map);
a broken hierarchy is reported and repaired, except a parent that is not in the song: that
`parent_id` stays on the track and is saved back untouched, the track shows at the top level
(`track_hierarchy::parent_in`, the one predicate every reader asks) until the Group arrives, and
any drag of it replaces the stored id (it is the user's edit). The resolver reports it as a waiting
`Reference::Parent`. A cable, sidechain pick or MIDI-source pick that
names a track the song does not have is kept as stored, saved back untouched and shown by the
Mixer as not in effect ("waiting for ..." or "removed" for a tombstoned track, `SongRead::removed`
into `RoutingView`); a loop is cut only in the resolver, at the edge leaving the highest id; one
load line counts them. A clip placement (MIDI, sample, automation, the tempo row's) whose clip is
not in the library (its Clip piece damaged or not arrived, or a tombstone) is kept the same way
(`Reference::ClipPlacement`, with `Model::clips` / `removed_clips` from `SongRead::removed_clips`):
the lane draws it as a greyed stub, "waiting for clip" or "removed", at its stored length or one
bar (`effective_length`); it can be selected, moved and deleted, plays nothing (`resolve_track_with`
and the note path skip it), and open, rename and cut answer "This clip is not there yet"
(`clip_is_there`). Its own load line: "N clip placement(s) wait for their clip." Deleting a library
clip still removes its placements. A waiting sidechain pick starts with the slot's hidden "Sidechain" parameter off, so a save before the track arrives writes 0 there (the pick itself is unchanged; the parameter returns to 1 when the track does). A plugin,
effect or instrument, is one `PluginData` (its `PluginSourceData`,
tagged by `format`, the display name, the parameter values and a
`state_path`): its `SavedPluginState` goes in `plugins/` as
`track_<id>.clapstate`/`.vst3state` or `effect_<slot id>.…`, and on load a
state the plugin takes wins over `params`, a refused one is a warning.

## External hardware

Plan `plans/20261107.ExternalHardware.md` (record: `docs/design-notes.md`, "20261107. External
hardware"). Hardware lives on **Buses** only (D1), never in a plugin and never on a Group; the
concept is owned by `app_bus_hardware.rs` (`ui/bus_window.rs` is its window, `hardware_latency.rs`
its pure measurement rules, `audio/hardware_bus.rs` its engine half).

- **The Bus kinds.** `Track::hardware: Option<BusHardware>` (`HardwareKind` Output | Input,
  `Signal` Audio | MIDI, a `PortPick`); `None` is a plain Bus. One Bus has one kind (D2). Audio
  Output and Audio/MIDI Input pick ports from `PortLists` (the backend's `outputs()` and input
  sources, the cached MIDI port lists); `set_hardware` is the one writer and removes or restores the Output Bus's Master
  `RouteEdge` (an Output Bus stages none); a changed kind takes the hardware rope out of effect (it stays stored and waits, `hardware_rope_edges` lists the ones in effect; the resolver's `Reference::HardwareRope` says why and the Mixer draws it as a warning stub like a cut cable; the same resolver pass keeps the lower holder id's rope when two come from one Output Bus and cuts the cable or tap that closes a loop with a rope (a rope is a physical patch, recording what is wired outside the computer, so the cable yields: it is cut and reads "would close a loop") and puts a rope out of effect only for a loop of ropes and take feeds alone, so undo, redo or a kind change back to Output never brings a loop; engine, hardware and the loop check see only ropes in effect) and settles the take or send track (`settle_child`, below). `apply_bus_action` takes every `BusAction` of the Bus
  window (`SetKind`, `SetSignal`, `SetPort`, `SetArm`, `SetLatencyBase`, `SetLatencyTrim`,
  `MeasureLatency`, `Close`); a change of the Bus's hardware is one undo step (the hardware is in
  `TrackSnap`), a re-pick of the same value none;
  `bus_view` builds the read-only `BusView` the window draws. A Group gets no action.
- **A pair's latency measurement is forgotten on change.** A new port or signal on either end
  of a measured pair (`on_hardware_changed`) zeroes the Input Bus's base and trim and clears
  `latency_measured_for` (`forget_pair_measurement`, the same call a re-rope to another partner
  makes); the window reads "not measured". A rename or colour keeps it, undo restores it with the
  snapshot, and no fingerprint is saved. A kind change cuts the rope and keeps the numbers for the
  same pair roped again.
- **Menus and Export.** `Track::carries_audio_for_routing` (not an Output Bus, not a Midi track)
  filters the Connect-a-track list and the audio sidechain picks (`SidechainPick::carries_audio`);
  a MIDI source list keeps a send track, and a source already in use stays listed. The Export dialog
  counts the tracks whose every route target is an Output Bus (`tracks_feeding_hardware_only`): the
  offline render leaves them out.
- **An Output Bus sends straight to its port (D3).** It is refused effects (a kind change with
  effects is refused, a drop onto it too); its fader is the level sent; its slots come from
  `HardwareBuses::slots` (two per Bus, never reused). `sync_hardware_buses` publishes: the stream's
  extra-output list (`Err("needs JACK")` on cpal, shown in the window), a `NoteSender` per MIDI
  Output Bus (`publish_midi_outputs`; the sender is dropped, releasing held notes, when the port
  or kind goes), and each Bus's `TrackHandle` targets. Ports are named after the Bus and follow
  its rename. Every two seconds `check_ports_present` looks for a device coming or going (the
  cached `audio_output_ports` / `midi_output_ports` lists, shared with the Bus window so no
  per-frame probe client): a flip republishes (re-linking the slots) and restarts that Bus's MIDI
  sender, which is also how a failed start is retried.
- **An Input Bus owns the `AudioInputBinding`** (`Track::accepts_audio_input`: a Recording track
  or an audio Input Bus), monitored through its chain and fader. Its IN takes only the hardware
  rope (D19: `connect_route` refuses a plain rope; a Bus that becomes an Input Bus, or loads as
  one, has the plain ropes into it and a rope-fed binding removed, `clear_foreign_inputs`, with one
  Status or `LoadWarnings` line, inside the same undo step).
- **The mute rules.** D12: the take track's Mute is `Track::muted`, muted by default; unmuted it
  plays its takes, the Bus drops the live input (`drain_monitor`) and its Output Bus is silenced
  (`hardware_out` withheld); a running take silences it through `daw_muted` (`recompute_daw_mutes`),
  never through `Track::muted`, so the file and the undo snapshots always hold the user's Mute
  (`take_track_plays`: unmuted and not recording). D13: `recompute_daw_mutes` (`app_transport.rs`) silences a take track
  exactly when its Input Bus is silent, so soloing the Bus keeps its take track.
- **`connection_edges()`** (`app_routing.rs`) appends two computed kinds beside the route and
  sidechain edges: each take track to its Bus (`extend_take_feeds`) and each hardware rope, Output Bus to
  Input Bus (`hardware_rope_edges`), so the three `would_create_cycle` callers (routing, effect
  moves, project load) refuse a loop back (D14). Grouping and the reroute after a delete start from
  the same edges without the routes (`fixed_edges`: taps, take feeds, ropes).
- **The project file.** A Bus's `Sound::hardware` (`BusHardwareData`), `returns_from`,
  `latency_base_frames`, `latency_trim`, `latency_measured_for`, and a take track's input as
  `AudioInputData::Parent`. Loading drops a record on a non-Bus, a port that cannot be right or a
  foreign input on an Input Bus (D19) and an Output Bus's effect chain (D3), each with one
  `LoadWarnings` line; a `returns_from` is always kept, and the resolver says whether it is in
  effect (missing or non-Output Bus, a second rope from one Output Bus, a loop: the Mixer stub); a
  saved port the hardware no longer offers stays as saved, with one line naming the Bus
  (`warn_about_missing_ports`, skipped for audio inputs while the source list is still empty).
- **`InputOrigin::Parent`** (`main.rs`): a take track's audio input, "tap my Input Bus's device";
  `reconnect_track_input` resolves it to the Bus's own pick, so the capture registry shares one
  device between the two taps.
- **Public actions** on `SlimphonicApp` (all in `app_bus_hardware.rs`): `apply_bus_action`,
  `connect_hardware_rope(from, to)` / `disconnect_hardware_rope(input_bus)` (one undo step each;
  the Mixer and the eraser call them), `ensure_child_track(bus)` (the arm path and the export pass),
  `begin_latency_measurement` / `poll_latency_measurement` (via the action; polled each frame),
  `sync_hardware_buses` / `publish_hardware` (frame pass and after an edit), `live_input_buses`
  (Export), `measured_input_bus`, `release_notes_of_silenced_midi_buses`.

- **The hardware rope** (`app_bus_hardware.rs`): an Output Bus's OUT roped into an Input Bus's
  IN is `Track::returns_from` on the Input Bus (the Output Bus's id), with the pair's
  `latency_base_frames`, `latency_trim` (-1..=1) and `latency_measured_for` (the Output Bus the
  base was measured for). `applied_latency_frames` = base x (1 + trim), capped at
  `audio::MAX_COMPENSATION_SAMPLES`; `publish_returns` hands it to the engine as the Bus's
  `return_latency` while its take track is muted (live), 0 while it plays takes, and then the
  Output Bus's `hardware_out` is withheld (D12). `connect_hardware_rope` / `disconnect_hardware_rope`
  are one undo step each; the rope is an edge of `connection_edges` (D14: a loop back into the
  Output Bus is refused by the one cycle check), v1 allows one Input Bus per Output Bus (one
  marked check), and a plain `connect_route` onto an Input Bus is refused. Disconnecting keeps
  base, trim and `measured_for`; reconnecting the pair measured for applies them again, any other
  starts at 0 (D15). A deleted Bus or changed kind cuts the rope.
  Takes need no extra offset: the latency is the Bus's own, so the stamps' lateness carries it.
  Project keys on a Bus's `Sound` and `TrackMachine`: `returns_from`, `latency_base_frames`, `latency_trim`,
  `latency_measured_for`; a `returns_from` naming a missing or non-Output Bus stays stored and waits.
- **Measure latency** (`app_bus_hardware.rs` `begin_latency_measurement` / `poll_latency_measurement`,
  the pure rules in `hardware_latency.rs`, the state in `app_state::Measurement`): five pings, 300 ms
  apart, planned in the engine's output frame clock (`PingPlan`) and published on the Output Bus's
  `TrackHandle::ping`; the Input Bus's listener is a take cut from its capture (`begin_take` /
  `pop_take`, read by a `latency-measure` worker: onsets locate each reply, the loudest sample
  around it is compared with the click's own) or, for MIDI, `MidiManager::listen_for_note_ons` (the
  MIDI thread stamps each note-on of the device; clock bytes are not notes). The median becomes the
  Input Bus's base through `SetLatencyBase` (trim reset) and `latency_measured_for`, one undo step (`set_latency`);
  three replies at least, within 1 ms of each other, else a named Status line and nothing stored.
  An audio listener that gets no frames ends 2 s after the last reply window ("the input delivered
  no audio"); a project load, a deleted Bus and a kind or port change of either Bus end the run
  (`end_latency_measurement_of`).
  "(approximate)" when the input runs on a clock of its own (`output_clock` is `None`: placed by
  `frame0_ns` and the ping's heard time). The transport must be stopped (it also stops the run),
  the Input Bus is muted through `push_mutes_to_engine` and the Output Bus sends only the pings
  while it runs. All four pair kinds exist (a rope joins any Output Bus to any Input Bus): the Output Bus's signal says what is sent, the Input Bus's what is counted (`hardware_latency::send_of` / `count_of`: click peak, note onset, first note-on). Measuring refuses while the Input Bus's take track plays.
  A MIDI Output Bus whose own mute, or that of a track roped into it, turns on releases the notes
  its port holds (`NoteSender::release_held`).
- **Take tracks** (`app_bus_hardware.rs`): an armed audio Input Bus holds one Recording track,
  a MIDI Input Bus (once it has a port) one `Midi` track, linked under it
  (`Track::is_take_track`: `linked_to` set on a Recording or Midi track means "follows its
  Input Bus"; `TrackKind::accepts_child` lets a Bus hold them, `track_hierarchy::holds_child` narrows
  it to the one of the Bus's signal, and a drop never makes one: `landing_refusal`).
  `ensure_child_track` makes it ("<Bus> take", muted, right below the Bus, no `route_targets`);
  a changed kind or signal unlinks it (`sync_child_track`: free, no input, no claim, takes kept).
  Its audio input is `InputOrigin::Parent` (saved as `AudioInputData::Parent`), resolved by
  `reconnect_track_input` to the Bus's own device pick, so the registry shares one device between
  the two taps; a take track has no input dialog and `accepts_audio_input` refuses it, so `bind_take_to_parent` (run from `sync_child_track` on every Bus change) is the only writer of its input; a MIDI take track claims the Bus's port instead. The Bus never records
  (`update_recording` skips Buses): `set_track_arm` on a Bus arms its take track, and the Bus
  shows the arm back. The take track feeds its Bus by a computed rope (`Track::take_feed_edge`:
  in `connection_edges`, `stage_routes` and the Mixer's rope pass while either is selected, no
  eraser). Mute: it has one (no Solo); unmuted it plays its takes and `sync_take_tracks` sets the
  Bus's `TrackHandle::drain_monitor` (the live input is dropped, hook
  `on_take_track_mute_changed`); the take track's own monitor is always drained; a running take
  keeps it silent (`recompute_daw_mutes` raises its `daw_muted`; its Mute is untouched); its
  `daw_muted` is its Bus's otherwise. A MIDI take track hears its claim only while muted
  (`Track::hears_its_claims`: unmuted clips replace the live port) and a muted one still
  captures the live events routed to it (`LiveFate::CaptureOnly`, `TrackHandle::consume_live`).
  A MIDI Output Bus with a port holds the mirror image, a **send track** (`Track::is_send_track`,
  `ensure_child_track`: "MIDI", a `Midi` track, unmuted, a stored route into the Bus so `forward_roped_notes`
  forwards its clip and live notes). `TrackKind::takes_midi_clips_without_instrument` lets a MIDI clip
  sit on it with an empty slot; a removed port keeps it ("→ no port").
  **The settle rule** (`settle_child`, first step of `on_hardware_changed`, the one place that decides): a Bus's child
  keeps its track when its role is unchanged (same `BusChild` variant and same `TrackKind`; a port change is
  that), re-applying its claims, binding or route and never touching its Mute. When the role changed or went
  (kind or signal change, hardware removed) the child is unlinked at once (no role, no route into the Bus) and
  deleted with its linked lanes inside the pick's undo step; its library clips and samples stay in the
  Browser and Ctrl+Z restores Bus and child. A removal deferred for an open editor leaves the unlinked track
  waiting in `pending_track_removal`, so the Bus is consistent meanwhile; `apply_bus_action` sets one Status line last
  (deleted, cables cut, tracks now audible). A loaded file's stale child (`unlink_stale_bus_children`, before
  the hierarchy repair) is unlinked with its route cut and one `LoadWarnings` line. Which role a linked track has is `Track::bus_child`, derived from its Bus and never saved
  (`refresh_bus_children`, once per frame by `sync_take_tracks` and after a load).
- **Export with external hardware** (`app_export.rs`, D16/D20): an Input Bus with live external audio
  (`live_input_buses`: Audio signal, port, input binding) shows the Export dialog's "External hardware:
  record in real time first" (`ExportChoices::real_time_first`, per dialog, ticked by default; unticked
  the render is today's offline one and the dialog warns "External hardware is not in the file", as
  the offline backend has no inputs). Ticked, `begin_export_from` makes it two stages: `Stage::RealTime`
  (`ExportPass`: `ensure_child_track` for each live Bus, the take tracks forced muted, then once they
  are connected `RecordNow` on each and play from the range start to the range end plus the tail,
  `poll_pass_stage` once a frame; 4 s of tail when the export rings out) and then the usual
  `Stage::Rendering` with those take tracks unmuted. When the render ends (however it ends)
  `end_export_pass` puts back each take track's Mute and arm and removes the pass's takes: their
  clips, library entries, WAV files and undo steps (`discard_take_sample_clip`), and any take track
  the pass had to make (`ensure_child_track`) with its undo steps, so the project is as before. A Stop, Cancel or a take that never
  starts ends the job with the notice and the same cleanup. `export_blocked_reason` also refuses while
  a latency measurement runs.

## Session modules

- `time_signature.rs` (the meter: engine beats are quarter notes everywhere,
  and `quarters_per_bar(num, den)` = `num * 4 / den` is the one rule for a
  bar's length, 6/8 = 3, 7/8 = 3.5, 2/2 = 4; `beat_unit_quarters` the beat
  unit, `TimeSignature` both halves as one value
  (`SlimphonicApp::time_sig`/`bar_beats`), `grid_lines` every timeline's bar,
  beat-unit and snap lines; the grid, snapping (`span_edit::SnapGrid`, bars
  always in it; moves round to the nearest line, `snap`, while placing a
  note or clip is left-biased, `snap_place`: the left line through two
  thirds of a cell), loop, song length, bar snapping, clip and generator lengths,
  metronome, `.mid` export and both plugin transports all go through it)
- `loop_range.rs` (the song's loop range, a `PlacedClip` with no content,
  `has_content_bounds` false, plus `RangeCreate` and the start position's pure
  rules, `TransportStart`)
- `clip_placement.rs` (the shared `Placement`/`PlacedClip` every placed clip
  embeds, plus the pure trim/extend math)
- `edit_history.rs` (the per-editor undo/redo history the piano roll,
  automation editor and plugin editor windows share; `param_undo.rs` is the
  plugin windows' parameter layer on it; `UndoLanes` orders a Groovebox's or a
  Sampler's window edits across its parameter undo and app undo)
- `plugin_files.rs` (`ProjectFiles`: the files a plugin's state names, copied
  into the project on save and mapped back on open; see "Project file format")
- `track_hierarchy.rs` (the track hierarchy from `Track::parent_id` alone:
  depth/children/subtree, `check_invariants`, `repair`, the subtree-aware
  block drag, and in `track_hierarchy/edits.rs` the drop slot under the
  pointer and the drop/group/ungroup edits worked out before anything changes;
  `TrackKind::accepts_child` is the kind rule; `midi_destination`, see "The
  MIDI destination")
- `track_selection.rs` (the multi-selection by id)
- `routing_graph.rs` (the routing loop check, the reroute a deleted Bus leaves
  behind, and the routes a Group membership change leads to)
- `load_safety.rs` (`LoadWarnings`/`load_guarded`, the two primitives every
  foreign-content load path now uses — see the root `CLAUDE.md`, "Established conventions")
- `file_kind.rs` (what kind of file a path names before anything opens it: `FileKind::of` is
  Audio, Midi, Kit or Other by the extension alone, in any case, never reading the file (Project
  too: a file named `project.json`; `of_dropped` also takes a folder holding one, the only look
  at the disk); the
  Browser's Samples and Clips tabs, the sample and kit pickers, OS file drops and downloaded
  names all ask it, and `FileKind::extensions` lists a kind's extensions for a hint or a
  Status line. Audio's list is `audio_decode::AUDIO_EXTENSIONS`, so it is what decodes. A
  preset is not a kind: its extension depends on the plugin (`presets::is_preset_file`, the
  same `has_extension` rule). `source_audit`'s `file_kind_extensions_are_listed_only_in_their_homes`
  fails on a second list)
- `midi.rs` + `midi/` (device I/O via `midir`, separate from `midi_file.rs`'s on-disk
  `.mid` round-trip; its port lists leave out this process's own ports; one
  connection per enabled device, the registry, held notes and the route
  filter in `midi/`, see "Live input")
- `midi_take.rs`, `midi_links.rs` (the pure rules of MIDI takes and controller
  links; their session glue is `app_midi_record.rs`, `app_midi_links.rs`)
- `midi_sync.rs` + `midi_sync/` (MIDI clock follow and send: the least-squares
  tempo estimator and display hysteresis, the follow connection, the
  audio-thread `ClockGenerator` that puts each 24-ppqn tick on its exact frame
  into a wait-free ring (at a loop wrap a Song Position Pointer for the range
  start and a Continue; SPP counts sixteenths, so a range start off that grid
  resumes at the next sixteenth), and the sender thread that sends it when
  that frame is heard; both ports are saved as a `DeviceId` and found again through
  `midi::resolve_port`, as a MIDI Output Bus's is; the phase lock (`phase_lock.rs`) is shared with
  Ableton Link, see `app_link_sync.rs` above)
- `settings.rs` (the on-disk app-settings file — the MIDI device registry, etc. —
  separate from `project.rs`'s per-project one). `audio_driver` is the low-latency
  driver picked on Windows, `audio_driver_buffers` the buffer size per driver. Its `backend` key
  (`auto`, `jack`, `cpal` or `driver`, `BackendSetting`; one this system lacks runs as Auto; missing or unknown reads as Auto, the unknown one reported once) is the
  Audio popup's Backend row, read at start-up by `audio_backend::default_backend`;
  `SLIMPHONIC_BACKEND` wins over it, and a forced `jack` that cannot start is an error, never a
  fallback. Its `input_gains` key maps a source's description to the input gain (dB over
  the source's neutral point) re-applied at every connect (`load_input_gain`/`save_input_gain`).
  A saved input is `source_id` plus `source_name` (see `app_inputs.rs` above), so a
  project finds its input again on the other backend)

## Testing

- Tests for an `app_*.rs` file live in `app_*/…_tests.rs` or its own `#[cfg(test)] mod`; a unit needing private types of `main.rs` (`Track`, `InstrumentHandle`) goes in a test module inside `main.rs`.
- A `SlimphonicApp` for a test: see the `rig()` helpers in the `app_*.rs` test modules (`app_routing.rs`, `app_freeze.rs`, `app_effect_move.rs`) and extend the nearest.
- Settings: `settings::with_temp_config_home`. Save warnings: `plugin_files::warn`. More: `docs/recipes.md`, `docs/guards.md`.

## The busy job slot (`app_state/busy.rs`, `app_busy.rs`)

An operation that blocks the GUI thread for a noticeable time is not run in the click's frame:
the entry point calls `queue_busy_job(BusyJob::..)` (a panel with only a `Context` reaches the same slot through
`Busy::of(ctx)`), the frame ends with the busy cursor (`CursorIcon::Wait`, one egui end-of-pass hook for every
viewport, installed in `Dialogs::new`), and `run_busy_jobs` runs the job at the start of the next frame, once
the desktop has the cursor. Routed: File > Open (menu, Open Recent, a dropped project, both open questions),
Save, Save As, the save before a quit, a New or an Open (`AfterSave` names what follows the save), Revert,
a sample into the Sampler (Browser Enter, the instrument window's browse,), an instrument load or change, an effect add (Browser, drop, Add menu), a missing plugin's Retry and Restart, a plugin Rescan (`run_busy`, one general `BusyJob::Run`),
a MIDI file import, Clean Up and a Drum Kit or Groovebox window's kit import and file drop (`KitJob`).
Not routed: the autosave (it writes in its own frame and never copies media, so it stays invisible), the
command line's and the crash reopen's open (no frame exists yet), and operations whose result a caller uses
inside an undo step (`add_drum_kit_track_with_kit`, a sample dropped on the Tracks pane) or whose status line the caller follows with its own (a file dropped on a plugin window). The operations
themselves (`open_project`, `save_project`, ...) stay direct calls for code that is not a click.

## Save, autosave and crash recovery

The project is written a few seconds after every change, and a crashed session reopens by
itself. One save path (`save_project(tier)` in `app_project_io.rs`) serves Ctrl+S, the
autosave, and the questions; every file it writes goes temp + rename
(`platform::fs::write_atomic`), the sweeps run after the Song piece (`song.json`) and remove only files shaped
like the project's own, and a file whose bytes are unchanged is not rewritten
(`app_state/written_files.rs`). What an open read counts as written: `read_pieces` hashes the bytes
of every piece file and live clip `.mid` it found (`Pieces::read`) and `apply_project` installs
them, so the first save after an open writes only what would differ (a repaired value, a recovered
take, a deleted file, an edit); a read that does not end in `apply_project` installs nothing.
`apply_project` builds the tracks and the Master chain through the one installer an undo uses:
`snap_build` turns the pieces into a snapshot (nothing loads), `install_snapshot` builds the
session, `warn_install_problems` words what failed, then the open's own repairs and
`finish_restore` run. A Groovebox pattern stays whatever becomes of its plugin (missing, failed,
held by safe mode: the placeholder keeps it, Retry brings it back); `snap_build` drops it, with a
line, only on a track whose instrument is not the Groovebox, and Remove on the placeholder clears it.

### The project home

`SaveState::home` is a `ProjectHome`, one of three:

| Home | `dir()` (where files go) | `known_path()` (the song as the user knows it) | `kept_baseline()` |
|---|---|---|---|
| `Unsaved(folder)` | the hidden folder | the same | `last_full` |
| `Saved(folder)` | the user's folder | the same | `last_full` |
| `Package { package, working }` | `working`, `<package file name>_<YYYYMMDD>.slimphonic-open/` beside the package | the package file | `last_packed` |

A never-saved project has a hidden folder, `settings::unsaved_root()/<yyyymmdd-hhmmss>-<pid>`
(`dirs::state_dir`, `slimphonic/unsaved`): chosen at start and by New, created by the first
write into it (the autosave, a Save's bakes in `samples/`; a finished take waits in the machine `takes/` until a Save copies it into the song), so a
blank app leaves nothing. `ProjectHome::saved()` is the user's folder (a package's working
folder counts; Export, Samples tab, Open/Save As start), `dir()` any. Save As moves in what the song uses (`gather_media`: a take its clip or instrument names is copied from the machine `takes/`, a failed copy fails the Save As; a take no clip names stays in the hidden song's machine folder for the 30-day cleanup) except the versions made in the hidden folder (they go with it: the
new song's Revert list starts empty) and deletes the hidden folder; Quit, New's and Open's Close on a never-saved project delete it
(`discard_unsaved_home`). A crash or a kill leaves it: Open Recent lists every such
folder holding a `project.json` as "Unsaved <date time>" after the saved ones (never
remembered as a saved recent), and `SlimphonicApp::new` prunes those older than 30 days, except one that another live session has open; a pruned one takes its audio and machine folder with it. The
title and the `*` work for an unsaved project as for a saved one.

**The baseline rule.** `SaveState::kept_baseline()` is the one baseline the title's `*`
(`SaveState::dirty`, `differs_from_saved`, `differs_from`) and the quit / New / Open questions
read: the last written pair for a folder, the last packed pair (`last_packed`, set only by a
successful pack, an open or New) for a package. One more clause keeps the `*`: the song still
uses a sound in project staging (an online-library download, an unpacked ZIP) that exists on
disk, named by a clip, an instrument slot or, as of the last Full or Manual write, a plugin
state (`SaveState::states_in_staging`); only a user Save (Manual) collects it into the song. The Full autosave writes a package's working folder and never
packs, so the `*` stays until the next user Save. `AutosaveState::last_full` is private to
`app_state`: nothing else reads a baseline field.

**Packages.** A `Package` home saves, opens and closes as "Project packages" below says.

### The save tiers

`SaveTier` (`app_state/autosave.rs`):

- **Manual** (Ctrl+S, Save As, the questions): the pieces, the `.mid` files and every
  plugin's state; frozen files are moved, the recent entry is noted, and referenced media
  (plugin state files included) is copied into `samples/` only when the project's
  `samples_choice` is Collect. Needs a folder the user chose. The only tier that fsyncs. For a Package home the pack step
  follows it ("Project packages").
- **Full** (autosave, transport stopped): the model, the `.mid` files and every plugin's state,
  into whatever folder the project lives in, the hidden one included. No media copy, no recent.
  No fsync either (`durability_of`): it runs on the GUI thread, where one fsync on a busy disk
  froze a frame for seconds; the writes are still atomic renames, so an app crash loses nothing.
  One rule for all media: only the user's own Save under Collect gathers it. A plugin state's
  sample file (a Drum Kit pad) outside the project keeps its own absolute path in a Full write
  (an earlier Manual copy of it is still named), and the next Collect Manual save copies it in.
- **Model** (autosave, transport playing): the model and the `.mid` files only. No plugin is
  asked for its state (the last Full write's state files stay), no fsync.

A Manual save also writes the note names of the samples in the song's `samples/` that it uses
(`samples/notes.json`, unsynced, not through `write_recorded`), except while somebody else is in
the song. A failure is only logged.

The sample choice (`SamplesChoice`, `SaveState::samples`, `project.json`'s required
`samples_choice`; a new project starts from `settings.json`'s `samples_choice`, default
Reference: the key exists, no screen sets it yet) is decided once per save in `save_project_from`
as a `plugin_files::Gather`, whose `takes(path)` is the one predicate for the model's samples
(`gather_media`) and for the files plugin states name (`ProjectFiles`):

`all || path is under an owned folder`: `all` is the Collect choice; the owned folders are the
one a Save As leaves (its `samples/`, takes and bakes go with it) and the download
staging `project-downloads/`. Keep references applies only to the user's own files elsewhere.

Every copy `gather_media` makes goes through one rule (`collected`, with `Gather::owns`): a copy
that fails for a source in an owned folder fails the save (nothing else would hold the file); for
any other source it is a warning naming the file, the item keeps its path and the save ends
"with issues". A finished take's MOVE into `samples/` keeps its own rule: it fails the save.

| Tier | Choice | Gathers media | Frozen files | Recent list |
|---|---|---|---|---|
| Manual | Collect | everything outside, plugin state files too | saved | noted |
| Manual | Reference | only owned folders (above) | saved | noted |
| Full, Model | either | no | no | no |

A Manual save counts what stays outside (`SaveState::left_outside`: the project's own sample
references plus the files plugin states named) and the Status line says so. File > Collect
samples sets Collect and saves (`collect_samples`), behind the busy cursor.

The scheduler is `autosave_tick` (`app_autosave.rs`), polled with the dirty check:
`AutosaveState::due` returns a tier once 5 s have passed since the last change
(`AUTOSAVE_QUIET_SECS`) or 60 s since the last write (`AUTOSAVE_CAP_SECS`), comparing the change
pair with the one the tier that would run last wrote. Nothing is written (`autosave_blocked`)
while a take records, an Export or a latency measurement runs, a folder picker, the Quit/New/
Open question or the Revert dialog is open, or in the smoke run. A take's start is the one
exception: `autosave_hook_take_started` writes a Model save before its first block. A failure
is shown once per cause in the Status bar ("Autosave failed: ...") and retried after the quiet
time. The GUI never holds an audio lock while a tier runs (a plugin's state is fetched through
the existing main-thread path).

The piece watch (`app_pieces_watch.rs`, `collab/piece_watch.rs`) rides the same poll: when the change
pair moved in a saved or packed song with no export or freeze running (a read-only window: only
for its baseline, so what it edits is listed once it becomes the writer), `look_at_pieces`
builds every piece the way a save does (`build_all_pieces`, nothing written, no plugin asked),
hashes the encoded pieces and keeps in `save.pieces.changed` the names whose hash differs from the
last look's. A look leaves out what the plugin hash skips (automated and read-only controls, an
automated strip knob at its default) and the piano roll's tab, hashes a Sound's and the Master's
plugin dirty epochs with its bytes, and encodes a `.mid` again only when its clip's
`expansion_key` moved. New, Open and a Save As into another folder reset it (the next look is the
baseline and lists nothing); every save into the song's own folder looks first (`watch_pieces`: the look, then the
locks), forced for a Manual save (a Save As into the same folder too), which re-baselines
after, since it rewrites media paths with no undo step; a retracted step
that a look had seen winds the revision back as always and forces the next look (`force_next`), so
a retraction never reads as an edit.
It requests no repaint: an edit made while idle is found within about 1.25 s.

### The questions

Leaving the project asks (`ask_leave`, answered by `answer_leave`), with the same
order everywhere and Cancel last (also Escape): a song saved to a folder asks nothing (`leave_saved_song`:
the same save as Ctrl+S, then the quit, New or Open; a read-only window just leaves; a failed save keeps the song open); a package has Save and Quit / Save and continue, then Quit without saving / Continue without
saving (drops the changes and the working folder); a never-saved one has the
same three, its Save going through Save As, after which the app quits or starts the new project
(`save.after_save_as`; a cancelled picker or a failed save drops it). Open asks the same, without
the Save button for a never-saved song (no Save As there). Quit, File > New (`file_new`) and Open
(`request_open_project`) ask the same way; an empty untitled
session and a clean saved project leave unasked. `reset_to_blank_project` then returns to what
a fresh app has (`home` `Unsaved`, so the first Save goes through Save As).

### The session marker

Each running Slimphonic keeps `sessions/<nonce>.json` (the window's random id, not the pid: pids restart low after a reboot and a new session must not overwrite a crashed one's waiting takes) in `settings::state_dir()`
(`app_state/session_marker.rs`, owned by `app_session_marker.rs`): the open project's folder,
its pid, process start time and boot id, a `Stage` and the running takes. It is written when
the home changes (`sync_session_marker`: open, Save As, New, the first write into the hidden
folder) and deleted on a clean quit (`quit_now`, and after `run_native` returns). Quit is refused while recording (`recording_blocks_reason`: the close button, the question's answers and `quit_now` all ask it, with "Stop recording first."); an exit that bypasses the refusal leaves the take file in the machine `takes/` and the marker behind, for the next open of the song. A marker is
live only when pid, start time and boot id all match a running process (`platform::process`,
`platform::os::boot_id`); any other is a crashed session.

At start (`recover_crashed_session`) the newest crashed `Open` session's project reopens with no dialog:
the marker is first rewritten as `Reopening`, the project opens (a never-saved one keeps its
hidden `Unsaved` home), and after the first frame completes the old marker goes and this
process's own is written. Every other crashed marker is parked: one that lists no takes is deleted, one that lists takes is rewritten `Stage::Waiting`, which never reopens anything and says nothing at start (a failed reopen and the loop guard park theirs the same way); `recover_crashed_session` deletes a `Waiting` marker written over 30 days ago. The Status bar says "Recovered <name> from <hh:mm>" and the title
carries "(recovered <hh:mm>)" until the first Manual save or five minutes. The loop guard: a
start that finds a `Reopening` marker (the app died while reopening) stays blank, parks it
and says so, so a project that kills the app cannot loop; older crashed markers are parked,
their projects stay in Open Recent. Opening a folder a live marker (another pid) names is
refused with "<name> is open in another Slimphonic window". Tests get a markers folder only
inside `with_temp_config_home` (a per-test settings folder; a spawned thread carries it with `settings::inherit_test_root`).

A logout, `kill` or Ctrl-C (SIGTERM, SIGHUP, SIGINT) is not handled: the default action ends the
app at once, the marker stays and the next start recovers the project from the continuous save,
so at most the last few seconds are lost. There is no relaunch after a crash either: one process,
and the user starts the app again.

### Takes in the marker

The marker lists the running takes (`TakeEntry`: file path, track id, start beat, sample rate,
skipped frames), added by `start_take` the moment the writer exists and refreshed once the take's
start is resolved. `complete_take` places the clip on the file where it was written (the machine
`takes/`, nothing moves at finish); the first write of any tier after that drops every entry whose
take no longer runs, so the model and the marker never both describe the clip. An entry is a running take and its file path.
Recovery (`recover_waiting_takes`, run by every open, `open_project_in`) reads the entries of every crashed session's marker that names the opened song (`SessionMarker::names`: its `project_dir` is the song's folder or its `package` is the song's package, so a package reopened on a later day still matches; a marker with no takes goes too, except in safe mode, since that open was its recovery) and places each whose file exists and which no sample clip of the loaded project
references, through `place_take_clip` (the one placement path `complete_take` uses), on its
track if it still takes sample clips, else on a new Recording track named after the file; one Status line
names the takes (`recovered_recordings`). The entries are copied into this session's marker, and the old markers go at the first frame (`session_marker_frame`). A normal open adopts nothing from `takes/` itself: a discarded take stays discarded and a file no marker lists is the 30-day cleanup's. The clip names the file where it lies in `takes/`, nothing is moved on open (a move into a package's working folder would be deleted by Continue without saving). Only the user's Save brings it into `samples/` (`gather_media`: a content-named copy, every user of the path repointed, this song's and the leaving song's machine `takes/` are in `Gather.owned` so a failed copy fails the save; a save deletes no take file: the originals stay in `takes/` (an Undo step or an older version may name one) until the 30-day cleanup, which spares a take any version younger than 30 days names (`prune_old_takes`); a Save As always empties Undo and Redo; an autosave gathers nothing). It marks the
song changed and is no undo step (undoing it would orphan the file again). A zero-frame file with audio behind it is left as found. The take writer rewrites the WAV header every few seconds; recovery
first runs `wav_writer::repair_header` on the file, so a crashed take comes back at all the audio on disk.

### Versions and Revert

`app_versions.rs`: the folder keeps `versions/<yyyymmdd-hhmmss>-opened|manual|timed/`, each a
copy of the pieces and the `.mid` note files (`piece_files`), never media and never a state file: a version
names the write-once, content-named state files through its pieces' manifests and they stay in the
song folder while any version names them (`remove_unused_state`, run only after a Manual or Full save, whose in-memory manifests are what is in use, and at the end of a Revert, never after a prune or a Model write; it reads nothing when no state file is unnamed, then the pieces on disk and the versions one at a time; an unreadable piece or version or a link keeps
every state file; a deleted track's state files go by the same rule). A save deletes only a state file the session KNOWS (`AutosaveState::known_state`: those the open's pieces named, plus those each Full or Manual save named), so a file another computer wrote stays; and none while another installation holds a piece (`locks.others`). A Revert sweeps every unnamed one. Save As does not carry an unsaved song's versions into its first folder. `save_project` writes the
`-opened` one before the session's first write of any tier (`AutosaveState::versioned_open`,
cleared by New and Open; nothing is written while the folder has no `project.json`), a `-manual`
one after each Manual save, and a `-timed` one after a Full or Model write once 15 minutes of
editing have passed since the last version (`editing_secs`, counted as the cap counts). At most
3 timed and 7 opened, manual plus before-revert stay, oldest of a kind first. File > Versions…
(disabled with "No versions yet") is the modal of `ui/versions_ui.rs` (a view in, a
`VersionsAction` out, applied by `run_versions_dialog`): a selectable list, kept versions first
then a separator then the automatic ones, each newest first, label left and date right
("Today 14:30", "Yesterday 21:05", else "2026-12-08 21:05", `date_text` over the local clock's
two days), under it the Revert and Cancel pills. The list and the names are read from disk when
the dialog opens and after each rename or delete, never per frame (`VersionsDialog`, held in
`dialogs.versions`). Nothing is selected at first; a click or Up / Down selects; Enter or Revert
queues the `BusyJob::Revert` of the selected row (a double-click only selects, unless the
control scheme's rename gesture is the double-click); Escape or Cancel closes. F2, Ctrl+R, the
rename gesture or the row menu's "Rename and keep" / "Rename" opens a name field in the row: an
automatic row becomes a kept one through `keep_version` (called with `copied_now` false, so
every take in the machine folder's `takes/` counts as loose, not only the ones this save
copied), a kept row's `name.txt` is rewritten; Escape ends only the typing. Delete (the key or
the row menu) removes that one version folder, any kind, and says `Deleted version "<name>"`
(an automatic row: its label and date). A refused or failed rename or delete goes to the Status
bar and leaves the list. The state a Revert replaced is a `-beforerevert` version ("Saved before
revert"). Picking one first reads and checks the version as an open does (`read_project_dir`): one this
build cannot open is refused ("Revert failed: this version cannot be opened by this build of
Slimphonic; nothing was changed") before anything on disk changes, never converted. Then it writes a Full save and a `-beforerevert` version of the current state (so Revert is
reversible), copies the chosen pieces and `.mid` files over the folder through `write_atomic`, removes the
pieces and `.mid` files it lacks (no state file is copied or swept; one the version names that is missing from the folder is reported in the Status line and the Revert goes on), forgets what the last save wrote (`WrittenFiles::clear`), reopens the folder and says "Reverted to <label>". Sample paths survive it (`revert_keeps_sample_paths_intact`). A version that cannot
be written never fails the save (stderr only).

A fourth kind, `-kept` (`VersionWhy::Kept`), is a version the user named with File > Save
Version… (Ctrl+Alt+S, `Action::SaveVersion`: a modal with one name field, Enter saves, Escape
cancels, an empty name does nothing, at most 60 characters through the field's `char_limit`).
Its name is the one line of `name.txt` in the version folder (`version_name`: untrusted, at most
256 bytes read, first line, control characters stripped, 60 characters, empty = none); the
folder name stays `<stamp>-kept`. `names_to_prune` never drops a `-kept` name, so a kept version
holds its state files like any other. Save Version is the Manual save with the one-shot slot
`save.keep_next_version`: `AfterSave::KeepVersion(name)` carries it through `BusyJob::Save` (a saved
song: the arm sets the slot before the save) or `save.after_save_as` (a never-saved song: the
SaveAs arm sets it before the Save As, so the first Save's picker comes first and a cancelled
picker leaves nothing). `version_after_write(Manual)` takes the slot and runs the one keep path,
`keep_version(path, name, true)`, on the path `write_version` returned: refused (nothing changed, the
Status says "This version uses a recording that is not in the song's folder. Revert to it, then save a version.") when the version
names a file in the machine folder's `takes/`; else `name.txt` by `write_atomic`, then the
folder renamed to `-kept` (a failing rename reports its own error). Status: `Saved version
"<name>"`. Refused while a take records, with the Revert's text. A Package home keeps the
version in its working folder's `versions/` like any other; a pack carries the kept ones
(`kept_version_files`: each `-kept` folder's pieces, `.mid` files and `name.txt`, plus the state
files its pieces name; automatic versions never), and a rename or a delete of a kept version in
a Package home calls `save.mark_package_behind()` (the `*`, the next Save packs). Opening a
package unpacks them into the working folder's `versions/` with no special step.

### Data folder housekeeping

`data_housekeeping.rs`, from `on_exit` (only the window's process reaches it; a smoke run and
tests skip it): `remove_retired_dirs(settings::data_dir())` deletes the folders named in
`RETIRED_DATA_DIRS` (`web_sounds`), nothing it does not recognise; a symlink of that name is
unlinked, never followed. Then `prune_staged_downloads_on_exit`: files under the online
libraries' `project-downloads/` older than `settings::UNSAVED_KEEP_DAYS` (30) that the open
project (`files_in_use`, the set Clean Up keeps), its versions and every unsaved project's hidden
folder (and their versions) do not name are removed by `prune_staged_downloads`, then the empty
subfolders; a symlink is never followed or removed, a file with an unreadable or future time is
kept, and a folder that cannot be read means nothing is pruned that run
(`app_versions::without_files_named_in` does the searching: names, not a parse, as for Clean
Up). One `[housekeeping]` stderr line says what went.

### A song on the command line

`slimphonic <path>` (`open_from_command_line`; the package's desktop file runs it on a
double-click) opens a package or song folder as File > Open does, with no welcome screen and no
crash recovery: a stale marker stays for the next plain start, and the Status line says so
(opening the crashed song itself is its recovery). The first path wins, and `--safe-mode`
anywhere opens it in safe mode. When this session crashes too, only the newer one is offered
(the rule of any two crashed sessions).

### Safe mode

`slimphonic --safe-mode <folder>` (`app_command_line.rs`) opens a project whose plugin crashes on
load: `SaveState::safe_mode` makes `try_load_instrument_onto_track` and the effect loader
`load_restored_effect` (an open and an undo or redo; a user's Retry is not held back)
return the kept-missing form with `MissingReason::SafeMode` instead of instantiating, so every
slot keeps its saved parameters and state and a save writes them back unchanged; a retried
effect that comes back through undo is held again. It skips
`recover_crashed_session` (a stale marker stays for the next normal start), shows "(safe mode)"
in the title and a Status line counting the kept plugins; Open, New and Save As end it.

### `--version` and `--self-test`

`main` reads the command line once (`app_command_line.rs`), before the log redirect.
`--version` prints `Slimphonic <version>` and exits 0. `--self-test` (`app_self_test.rs`) points
`HOME` at a fresh temporary folder and drops the `XDG_*` homes (so settings, state, data, cache
and `~/.clap` all fall in it, deleted at the end), loads every `plugin_library::BUNDLED` file by
path, builds an app on `audio_backend::offline::HeadlessBackend` (no device; `new_with` skips the
plugin scan on `CommandLine::self_test` and `WebCatalog::new` its start-up sweeps, so no
third-party plugin loads and no real plugin folder is touched), renders the smoke song through
the engine's own offline render, takes its peak from the decoded file, prints `[self-test]`
lines and exits 0 or 1 with `process::exit`.

### Presence

The writing window of a saved song does not read the folder itself every poll: `collab/folder_worker.rs`
has one worker thread (`FolderWatch::ask`, one request at a time, also when alone: every `POLL_SECS`) that reads
`people/`, `locks/`, the session markers and the piece files by name, size and modification time
(`Sweep`; contents only of those whose stamp moved, and of those still unsettled: arriving, refused or
younger than 2 s) and answers a `FolderNews`. The GUI thread takes it once a frame (`take_folder_news`)
and feeds the same functions the direct reads feed (`take_people`, `take_locks`), dated from when it was
ASKED (`FolderWatch::asked_at`: a worker that hung must not make an old table look fresh); the next ask
and the frame `presence_frame` wants count from `due_at`, so a hanging folder is waited for at the poll's
pace. `FolderWatch::pieces` is a map by name of the pieces whose bytes `WrittenFiles` does not know, each
`pieces::read_one`'s `PieceOnDisk` (`have` of `of` companions, or failed; nothing applies them yet); a
newer answer about a piece replaces it. My own read or write of `locks/`, a save or an open
(`FolderWatch::fence`, a fresh `FolderWatch` at an open) lets a request in flight go: its answer would be
older than what I know; the next ask starts a worker that reports every piece again. The direct reads
stay where a decision is taken: an open, before a save, a take, a take-over. A read-only window keeps its
own look.

A person is shown by name: `settings::person_name()` (`settings.json` `person_name`, else the login
name with a capital, else the computer's; trimmed, 40 characters, no control characters; set in
Settings > Collaboration…, `draw_collaboration_dialog`) is written as `name` into the people file and
the lock file beside `host`. Every text goes through `presence::person_label` (a name from a file is
cleaned there, once; my own name on another computer reads "Bob on studio-pc"); presence and
recording still compare hosts and boot ids, never names. Saving a new name rewrites my people file
at once and my lock file at the next frame.

A saved song (a plain folder, not a package or the hidden unsaved one) holds one file per open
window, `people/<session nonce as 16 hex>.json` (`project/presence.rs`; identity is the session,
two windows on one computer are two). It is written at open, rewritten every 120 s and removed at
quit, New, Open and Save As. A window that finds others' files opens READ-ONLY (`SaveState::read_only`):
no Save, no autosave, no people file, no arming or recording (all answer `read_only_refusal`, enforced
in `save_project`, `autosave_blocked`, `save_project_as_into` for the same folder, `set_track_arm`,
`record_now`, `toggle_record_button`). Nothing in the song folder is written, moved or deleted
while read-only: every other user action that would (Clean Up, Delete or rename of a sample, bake,
Send to Drum Kit, a version) asks `writable_song_dir` and gets the same refusal. The open decides read-only at once (`sync_presence`, right after the load, before anything is
recovered): a read-only open recovers no waiting takes and leaves the crashed session's marker and
takes for a writable open. Export's default folder while read-only is the unsaved song's (Music), never
`<song>/Exports`; a folder picked inside the song is refused. Edits still work in memory and Save As copies into a writable
folder. The title says why and a pinned Status notice (`pin("presence")`: it survives every other message, the poll refreshes its text, a click dismisses it until its text changes) offers Open anyway (also the File menu): writable at
once, nobody told, the last save wins. A session of this computer (same host name AND boot id, both in the file) is live while its
session marker is (a dead one's file is deleted); a file left before this computer's reboot has
another boot id and is judged by its counter like another computer's; another computer's is live while its counter keeps changing and
gone 150 s (heartbeat plus 30 s) after it was first seen unchanged, and a file judged gone is deleted (a session alive after all rewrites it at its next heartbeat). A read-only window looks every 5 s
and becomes writable by itself when nobody is left. `main.rs` asks a repaint every 5 s while read-only and at the next heartbeat while writable, so the heartbeat and the poll run in an idle or hidden window (whether a
minimised window gets those frames is unverified). Files in `people/` not named `<16 hex>.json`
(sync temp and conflict copies, upper case, a sign) are ignored; an unreadable one, a link included, warns once. The same folder walk reads `locks/` (`presence::id_files`).

Locks (`collab/locks.rs`, `app_locks.rs`): each installation (an id kept in `settings.json`
per computer, by its hashed machine id, `settings::collaborator_id`; a settings folder copied
or synced to another computer gets an id there, an unreadable machine id has its own) writes `locks/<id as 16 hex>.json`, `{name, host, pieces: {<piece file
name>: {generation, state held|free, content?, from?}}}`. Among everybody's entries for a piece the highest
generation decides, a tie goes to the lower id. `content` is the `pieces::Hash` (first 16 bytes of the
SHA-256, 32 hex digits, the one `WrittenFiles` keeps of every file it read or wrote) of the piece FILE as its owner last wrote it (a
tombstone included; a clip's manifest names its `.mid`); `from` the content the entry was taken on. A
take copies the deciding entry's `content` into both; a take-over uses `WrittenFiles::hash_of` the file (what
this window shows). After every save that wrote pieces (`SaveWriter::wrote`, `record_content`, also
Revert's copy), my file gets, in ONE write after the pieces (`write_locks`, which reads `locks/` first),
the new `content` of each: in its held entry (`from` stays), or as a free entry unless somebody holds the
piece (`locks::record`; the generation rises only when the deciding entry is not mine). The names wait in
`MyLocks::pending` until a lock write succeeds (the frame's `write_locks` retries; a Save As's names go with
the move of the home, `sync_presence`, which also drops my memory). A new free entry's `from` is the
content it replaces. My memory (`MyLocks::file`) decides over an older copy on disk (`locks::keep_memory`:
the same or a lower generation, or no entry, is written over: a save and a free change an entry without
raising it; `take_locks` flags a differing copy, `MyLocks::stale`, for the next `write_locks`, and leaving
frees from memory); only the first read after an open seeds memory from disk. Nothing
yet acts on `content`/`from` (D1b2). No code prunes tombstone files, so no entry goes with one yet (E2).
A lock file may be 8 MiB. After a look (`watch_pieces`), the writer of a
saved song (not read-only, not a package) reads `locks/` once and takes every listed piece that is
free, one generation above the highest seen; a piece its file as last written holds costs nothing.
A save into the song's own folder looks first, so the lock is written before the piece. Leaving the
song (`leave_presence`: home moved, quit, `on_exit`) turns every held entry free at its
generation, and so does a rest: a held piece saved by a Full or Manual save that wrote every state
file, with no edit, no open editor on it and nothing recording for `REST_SECS` (2 minutes), is freed
by `rest_pieces` (C10a). The People list's "Give back" frees one piece at once (`give_back`, the same one write of my file as a rest, `free_mine`; greyed while the piece has unsaved changes or a take records on it); the next edit takes it again. `MyLocks::others` (piece -> the holder's `Holding`: collaborator id and label (`person_label`, not a host label), `locks::held_by_others`, built
through `holder` for each Song, Master, Sound, Lane and Clip the song has) is rebuilt from the
files read at a take (`take_locks`, on every folder answer, alone or not: every `presence::POLL_SECS`) and at becoming the writer (`look_at`, `open_anyway`); `others_here` (it is not empty, or a person of `Watch::people` is present) only gates the name tags; the read makes no id (my first people file write does). The
people file also says `id` (the collaborator id, the lock file's name) and `hue` (0..8, `name_color::PERSON_HUES`, read modulo 8): my first write
takes the lowest hue no present person has and keeps it, unless a present person of a lower id has the same one (then I move, or stay when none is free). `Watch::people` keeps `{id, hue, label}` (`person_label`) of the people PRESENT at the last read (`is_gone`'s one rule; a gone person's file is deleted); a writer, alone or not,
reads `people/` and `locks/` through the folder worker every `POLL_SECS`, which is how a newcomer is found; `SlimphonicApp::is_present(dir, id)` reads fresh at the click (a take-over judges now). `holder_tag(piece)` is what a name tag
paints: me, another with the hue of the person there (none when gone), nobody; `None` for every piece while I am alone in the song. A held
Lane refuses what a frozen track refuses of the Lane (`refuse_lane_edit`: its clips, arm and
record, the lane's gestures, an OS file drop, rename, colour, a MIDI take (silently, as a frozen
lane's), a knob-automation take, Bake MIDI, Create MIDI clip, an automation lane's targets) with `edit_refusal`'s text
("<host> holds this track's Lane") in the Status bar; Listen, live MIDI and a frozen lane's dimmed
automation stay frozen-only. Frozen is unchanged. A held Sound greys (`held_scope`: inactive, the
text on hover) the header's input knobs, Mute (not Solo), the Mixer strip's knobs and the effect
chains' slot rows and power toggle, and refuses (`refuse_if_held`, the text in the Status bar) a
Mute apply, an effect picked, removed or reordered (`apply_chain_edits`, only when the frame
carries one of them), the Add paths, a Browser effect dropped on a track row and a slot moved out
of or into the chain (`refuse_effect_edit`); a held Master greys its two knobs and its chain the
same way (`EffectChainId::piece`: a track's audio and MIDI chains are its Sound). A held Sound's or
Master's plugin window does not open and an open one closes, and a linked knob, a sample load, a new
sidechain route from it and a sample rename on disk leave it alone (C7). The Song's settings, a Clip's
content, cables, the instrument swap and group moves are refused the same way
(`docs/design-notes.md`, "C6b2" to "C7").

A save never writes a piece another installation holds (C12b1). `save_project_from` first reads
`locks/` again (`reread_before_save`, the same `reread_others` as the poll) when I hold anything and
the last read is `POLL_SECS` old; `locks::prune` drops my entries `holder` gives to somebody else, a
tie to the lower id included, from `save.locks.file`. `MyLocks::unwritable` names the files of
every piece in `others` or `diverged` (a clip and its `.mid` together); `SaveWriter::write_if_changed`
skips them without recording a write, tombstones too (`song_pieces` includes the pieces the session
had and deleted, and a skipped tombstone is asked again by the next save). After a save that
wrote, `MyLocks::diverged` is the pieces that save skipped again plus the skipped ones a look listed
since the last whole save (`touched.edited > saved_at`: playback alone changes a held Sound's bytes
too); a piece whose bytes are skipped no more (my change undone) leaves it. While it is not empty
one pinned notice says so ("<edit_refusal>: your change to it is not saved", or "Your changes to N
pieces others hold are not saved"), and `edit_refusal` refuses edits of a diverged piece after its
holder freed it ("Your change to <what> is not saved"). A diverged piece stays unwritten, the
unused-state sweep and the deletion of copied-in takes stay off, and Revert is refused
("...: revert later") while `others` or `diverged` is not empty. Leaving or reopening the folder
clears `diverged`. Save As passes no files, so it writes everything (and leaves `diverged` as it is).

Taking over (C11a): the one question "may I edit this" is `MyLocks::refuses` (held by another or
diverged: `editable_of`, `refuse_if_any_clip_held`, `lane_held`, the set drag's preview). A refused
edit's Status line and the pinned diverged notice carry `StatusAction::TakeOver(piece)` ("Take over…");
it opens a question (`ask_take_over`, `Dialogs::question` as every confirmation), and "Take
over" runs `take_over` (`app_locks.rs`): `locks/` read again, my entry one generation above the highest
(`locks::take_over`, whoever holds it), my file written (a failure changes nothing), `others` rebuilt,
the piece out of `diverged`, marked edited now, its files forgotten by `WrittenFiles` (the next save
sets aside what the holder wrote and writes mine) and `note_edit()` so the autosave comes. The model
and the undo stack are untouched; the former holder is told nothing. `take_over` takes a list of
pieces in that one write (a deleted track's twin tombstone per piece; a piece a present computer
records on refuses the whole list with the existing "is recording on this track" warning).
`ask_take_over` opens the question and
judges once, there, whether the holder is present (`is_present`, by its collaborator id): a holder that is gone and
holds more than this piece offers "Take over everything" (all its pieces of the song, not another
installation's), "Take over only this" and Cancel. Texts name a piece mid-sentence
by `piece_label` ("the song", "the Master", "a deleted track"; `PieceName::nameless`), at a
sentence start by `piece_name`.

Recording (C11b): a Lane with a running audio or MIDI take is taken at once and its entry carries
`recording: true` (`locks::Entry`, written only when true); `publish_recording` runs every frame
(`write_locks` returns early when the flags already match), and the flag goes when the take has left
`active_takes` / `midi_takes`, however it ended. `take_over` refuses while the deciding entry is
another's and recording and its holder is present (`is_present`: its people
file not judged gone, a window of this computer alive by its session marker); a flag a crash left
from a computer that is gone does not hold; the writer refreshes its sightings of the people files
(`see_people`, shared with `look_at`) at each poll, so "gone" is judged
by a moving counter. Leaving a saved song: `has_unsaved_work` counts a non-empty `diverged`; a quit, New or Open whose save
(`BusyJob::Save`) left `diverged` not empty asks first (`leave_unless_diverged`,
`Dialogs::diverged_leave`, "Quit anyway" / "Continue anyway" / "Cancel").

A file that changed under me is kept before a save writes over it (C12b2). In `write_project_with`,
with a Saved home and no Save As (`SaveWriter::watch_moved`), `keep_moved` reads each file that WOULD
be written (a clip and its `.mid` are one unit: either checks both; files that would not be written
are not read; the files' pieces come from `collab::locks::piece_files`, as `unwritable`'s do).
`WrittenFiles::moved`: there, and neither the known hash nor what I would write (unreadable counts,
missing does not; with no hash known at all, after a failed Revert cleared them, nothing is moved
and every file is written). A moved Sound or Master that I do not hold and no look listed
since the last whole save (`MyLocks::listed_since`, the one test `note_diverged` uses) is left alone
as a held piece is (playback alone changes its bytes), and so is any such one while `others` is not
empty. Any other moved file: one `VersionWhy::SetAside` version of the folder before the first write
(its own pool of 20 in `names_to_prune`; `copy_parts` leaves out files nobody can read only for this
kind; no readable `song.json`: no version, the save writes and a warning says so), the moved hashes
are learned (a retry makes no second version) and one pinned notice names what was set aside
("<track or clip name> changed outside this window; the other version is under File > Versions…",
"N pieces changed ..."); it is unpinned before each pin and when the folder is left. The state sweep also spares
what the pieces on disk name (`remove_unused_state` reads them after the write).

### What a crash loses

An edit made inside a plugin's own GUI since the last stop (a Model write asks no plugin, so
state changes during playback wait for the next Full write), and the undo history (snapshots
live in memory only). Everything else is at most one quiet time (5 s) or one cap (60 s) old.

## Project packages (`app_project_io/package.rs`, `package_open.rs`, `crates/project_package`)

A song is saved as a **folder** (`<name>.slimphonic/`, an ordinary project folder: the suffix is
only a name, never a load check) or as a **package**: one ordinary zip file `<name>.slimphonic`
that any zip tool opens. The app never edits a package in place. It works in a **working folder**
beside the package, `<package file name>_<YYYYMMDD>.slimphonic-open/` (`pieces::working_folder_of`,
the day the folder was made; `pieces::package_of_working` reads the package back from the name,
whatever case its `.slimphonic` suffix was spelled in; crash recovery opens `marker.package`), and packs
it on every user Save. The session's `ProjectHome` (`SaveState::home`, table in "The project
home") says which: `Package { package, working }`; `dir()` is the working folder,
`known_path()` the package, and the name shown anywhere (title, Recent, Status) is the package's
file name without `.slimphonic`, never the working folder's.

### Where each file lives

| What | Folder home | Package home |
|---|---|---|
| Pieces (`song.json`, `master/`, `tracks/`, `clips/`), `samples/` | the project folder | the working folder, and in the package zip |
| `samples/notes.json`, the samples' note and chord names: not a piece (no lock, no manifest, not in versions, left by Clean Up) | with `samples/` | with `samples/` |
| `package.json` `{ "save_serial": n }` | none | the working folder and the package's first entry; `n` counts the package's Saves |
| Versions (`versions/`), `frozen/` audio | `versions/` in the folder; frozen audio and takes in the machine folder | `versions/` in the working folder (only the kept ones are packed); frozen audio, and a take while it records, in the machine folder keyed by the package (`pieces::package_of_working`, `machine_folder_in`), so deleting the working folder loses neither of those; a take, finished or not, stays in the machine folder's `takes/` until a Save copies it into the working folder's `samples/`, so Quit without saving keeps a take finished since the last save |
| The session marker's `package` field | none | the package path |

What a pack holds is `pieces::song_files(working, warnings)` plus `package.json`: the piece
files of every live piece, the files each piece's manifest names (plugin states, a clip's
`.mid`), and the files directly in `samples/` (a subfolder, a link or any other non-file there is
skipped with a warning, as are automatic `versions/`, `frozen/` and everything else), plus
`app_versions::kept_version_files`: the kept versions (`pack_working_folder` sorts and dedups the
whole list: a state file the song and a version both name is listed once, a name listed twice
makes the package unopenable). `crates/project_package`
writes them (`write`, `list`, `read_entry`, `unpack`; unsafe names, links, encrypted and
duplicate-by-case entries are left out of an unpack and reported once per kind).

### What each action does

| Action | Package home |
|---|---|
| Autosave (Full / Model) | writes the working folder only; the package is not touched and the title's `*` stays (`SaveState::kept_baseline` is `last_packed`) |
| Save (Ctrl+S) | the ordinary Manual save of the working folder, then the pack step (`pack_working_folder`, inside `save_project_from`): `package.json` gets serial + 1, the files are zipped into `<package>.<unique>.tmp` and renamed over the package (`write_atomic_with`), then `mark_packed` makes the package the baseline |
| A failed pack | the old package stays, the old `package.json` is put back (the folder's serial never runs ahead of the package's), the working folder is saved and the song stays changed; Status: `The package "<path>" could not be written (<what>: <error>); the changes are saved in <working>` |
| Save As, Folder or Package | `Save Project As`: see `docs/ui-layout.md`. To a package: the folder Save As of a new working folder (`save_project_as_into` with its rollback), then one pack. A failed one restores the previous home, id, name and baseline and removes the new working folder. Save As to the open package's own name is the plain Save |
| Open (picker, Recent, drop, command line, crash recovery) | `open_path` asks `open_target` first, before any state changes: `Folder`, `Unsaved`, `Package` (a regular `*.slimphonic` file that `project_package::list` reads and that names `song.json`; a working folder whose package file exists lands here too, so the user never edits one as a folder), `Shipped` (such a package under `resources_root()/assets/songs`, below) or `Refused(reason)` |
| Revert | `reopen_keeping_home`: the working folder reopens at the version, the home stays the package and the package is marked behind (`mark_package_behind`) |
| New, Open, Quit | leave question, then the close rule below |

### Shipped songs

The demo song and the templates are packages in `assets/songs/{demo,templates}` (tracked, in the
.deb). Opening one makes a new song: `open_shipped` unpacks it into a new hidden unsaved folder,
so Save asks for a name, the package is never written and there is no working folder. A skipped
entry or a failed open removes that folder. Until something changes (`SaveState::untouched`,
`is_untouched`), leaving it asks nothing and deletes the folder. A change seen once (the dirty
check, a plugin reload, any open) clears it for good.

### Opening: the leftover table

`open_package` looks at the working folders beside the package (any day, `leftovers_of`; the
newest by name wins) and decides before unpacking. `package serial` is `package.json` in the
zip (0 when it has none), `working serial` the one in the working folder.

| Leftover working folder | Result |
|---|---|
| none | unpack into `<working>.partial/`, rename when complete, open it as the Package home |
| open in another window of this app on this machine | refused: `"<name>.slimphonic" is already open in another Slimphonic window.` |
| its `song.json` project id is not the package's | refused: `"<folder>" is not a working copy of "<file>"; move the folder aside to open the package.` |
| its `song.json` cannot be read | refused: `The working copy "<folder>" cannot be read; move the folder aside to open the package.` (the package's own unreadable `song.json`: `The song in "<file>" cannot be read.`) |
| same song, working serial = package serial | continued: opened as the Package home, the song marked changed, Status `Continued where the last session stopped; the package is saved again with the next Save.` |
| same song, working serial = package serial + 1, or no readable working serial | continued as an unfinished save (killed during the zip): Status `The last save of this package did not finish; continued from the working copy, and the next Save writes the package again.` |
| same song, any other serial | refused (the package was replaced): `"<file>" was changed since the working copy "<folder>" was made; move the folder "<folder>" aside to open the package.` |

No refusal says "delete". Before an unpack, stale `<package>.<unique>.tmp` files and `.partial`
folders of that package are removed; a free-space check (`platform::fs::free_bytes` against the
sum of the entries' sizes) refuses with `There is not enough free space to open "<name>": it needs
<n> MB and <m> MB are free.`; a failed unpack leaves nothing
(`"<name>" could not be unpacked: <error>`). Other refusals: `"<name>" is neither a project folder
nor a .slimphonic package.`, `"<name>" is a package without a song in it.`, `"<name>" is not a
readable package: <error>.` A working folder that is the open song's own and that the leave
decision drops is unpacked afresh and swapped in only once complete.

### Closing

The working folder is deleted (`working_to_leave`, `remove_working_folder`; `release_working_folder`
at quit) only when the package holds what is in memory (`!differs_from_saved`: the last pack
succeeded and nothing changed since) or the user answered **Quit without saving** or **Continue without saving**
(`SaveState::dont_save`, taken once at the start of an open even when it is refused). The callers
are the exit, New, Open (after the new song opened) and a Save As to another home. A crash, a
kill or a failed pack never reaches them, so the folder stays and the next open continues in it.
The leave question for a package with changes is `There are still unsaved changes.` with Save and Quit, Quit without saving, Cancel (New and Open: Save and continue, Continue without saving).

### Deliberately not handled

- Two windows unpacking the same package at once: the "already open" check reads only a working
  folder that already exists, and both would unpack into the same `.partial`.
- A working folder whose package file was deleted or moved: `open_target` finds no package and
  opens it as a plain project folder (a working folder is a valid song folder).
- Not built: the "which one do you keep" question for a replaced package, and a read-only package
  folder. A package keeps its "already open" refusal (`open_in_another_window`,
  `app_session_marker.rs`); a saved folder opens read-only instead (Presence, below).

## The routing resolver (`collab/resolve.rs`)

`resolve` reads a view of the tracks (stored routes, parents, per-slot sidechain and MIDI picks, the removed ids) and returns what is in effect plus every stored reference that is not, with a `Why`: waiting for a track that has not arrived, removed, cut to break a loop, or refused by the kinds. It never changes the song, so a waiting reference stays stored.
A loop of any length in routes plus sidechain taps, and separately in parents, is cut at the edge leaving the highest track id, the same whatever the track order.
The routing view (`routing.rs`) calls it; it also reports the parents that wait, which `track_hierarchy` reads as top level.

## Slim Meter Bridge: Follow and "Add reference track"

"Add reference track" (the Add menu only; a dropped file never makes a Reference track:
`add_reference_track`, `app_meter_bridge.rs`) also adds a Slim Meter Bridge at the END of Master's
chain, in Follow mode, in the same undo step as the track, unless Master already has one (left as it is)
or its chain is full (`MAX_CHAIN_LEN`: the track alone, the Status bar says why). A new project has none.
A Bridge's pick is Follow (the default) or a fixed reference. ONE saved flag on the slot,
`project::EffectSlotData::follows_reference` (`Option<bool>`, only a Bridge writes it); a fixed pick is
the ordinary saved sidechain pick, empty while following. The followed track
(`MeterBridge::followed`) is runtime only: `settle_meter_bridges` sets it once a frame to
`AbState::last` (the reference last selected or switched to with A/B this session; `reset_ab` clears it
on every project open, so a just-opened song is shown alone), it reaches the engine through
`EffectSlot::sidechain_pick` and the routing's publish, is no undo step, is not in the dirty fingerprint
and is never saved. The flag is in the undo checkpoint (`EffectSnap::follows`).
