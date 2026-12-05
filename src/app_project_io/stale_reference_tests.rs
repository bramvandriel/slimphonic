use super::*;
use crate::{track_hierarchy, InstrumentKind, RouteEdge, RouteTarget};
use eframe::egui;

fn temp_project_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_stale_ref_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A folder holding only an older `project.json` fails with the one refusal message,
/// is left as it is, keeps the open
/// project as it was, and shows a dialog until it is dismissed.
#[test]
fn an_unreadable_project_fails_with_a_dialog_and_keeps_the_open_one() {
    crate::settings::with_temp_config_home(|| {
        let dir = temp_project_dir("old_format");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("project.json"),
            r#"{"daw_version": "0.0.1", "project_name": "old"}"#,
        )
        .unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(InstrumentKind::Sampler);
        let err = app
            .open_project(dir.clone())
            .expect_err("an old format fails");
        assert!(err.contains("made by an older Slimphonic"), "{err}");
        assert_eq!(app.tracks.len(), 1, "the open project stays");

        app.report_open_failure("old", err);
        let ctx = egui::Context::default();
        fn has_text(shape: &egui::Shape, text: &str) -> bool {
            match shape {
                egui::Shape::Vec(v) => v.iter().any(|s| has_text(s, text)),
                egui::Shape::Text(t) => t.galley.text() == text,
                _ => false,
            }
        }
        // A new egui window lays itself out on its first frame and
        // paints from the second.
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_open_failure(ctx)
        });
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_open_failure(ctx)
        });
        assert!(out
            .shapes
            .iter()
            .any(|s| has_text(&s.shape, "Project not opened")));
        assert!(app.dialogs.open_failure.is_some());
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_open_failure(ctx)
        });
        assert!(app.dialogs.open_failure.is_none(), "dismissed");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// Three Buses saved as a song in `rig`: the app and the ids in track order.
fn three_buses(rig: &test_tmp::TestDir) -> (SlimphonicApp, [u64; 3]) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    for _ in 0..3 {
        app.add_track(InstrumentKind::Bus);
    }
    let ids = [app.tracks[0].id, app.tracks[1].id, app.tracks[2].id];
    app.save_project_as(rig.to_path_buf(), None).expect("save");
    (app, ids)
}

fn open(rig: &test_tmp::TestDir) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.open_project(rig.to_path_buf()).expect("open");
    app
}

fn sound_bytes(rig: &test_tmp::TestDir, id: u64) -> Vec<u8> {
    std::fs::read(rig.join(project::pieces::sound_file(id))).unwrap()
}

/// Cuts a track's Lane piece in half (a damaged piece: the track does not load); returns the
/// healthy text.
fn damage_lane(rig: &test_tmp::TestDir, id: u64) -> String {
    let lane = rig.join(project::pieces::lane_file(id));
    let healthy = std::fs::read_to_string(&lane).unwrap();
    std::fs::write(&lane, &healthy[..healthy.len() / 2]).unwrap();
    healthy
}

fn cable_to(app: &mut SlimphonicApp, from: usize, to: u64) {
    app.tracks[from].route_targets.push(RouteEdge {
        target: RouteTarget::Track(to),
        gain: 60.0,
    });
}

/// Why each of `owner`'s cables is not in effect, as the Mixer says it.
fn reasons(app: &SlimphonicApp, owner: u64) -> Vec<String> {
    app.routing_view()
        .unresolved_for(RouteTarget::Track(owner))
        .map(|(_, why)| why)
        .collect()
}

#[test]
fn a_route_to_a_missing_track_survives_open_and_save_untouched() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("route_missing_kept");
        let (mut app, ids) = three_buses(&rig);
        cable_to(&mut app, 0, 999);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let before = sound_bytes(&rig, ids[0]);

        let mut reopened = open(&rig);
        assert_eq!(
            reopened.tracks[0].route_targets.len(),
            app.tracks[0].route_targets.len(),
            "kept in memory"
        );
        assert_eq!(reasons(&reopened, ids[0]), ["waiting for track 999"]);
        reopened
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        assert_eq!(sound_bytes(&rig, ids[0]), before);
    });
}

#[test]
fn a_route_to_a_missing_track_comes_into_effect_when_the_track_arrives() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("route_arrives");
        let (mut app, ids) = three_buses(&rig);
        assert!(app.connect_route(ids[0], RouteTarget::Track(ids[1]), 60.0));
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let healthy = damage_lane(&rig, ids[1]);

        let waiting = open(&rig);
        assert_eq!(waiting.tracks.len(), 2, "the damaged track did not load");
        waiting.stage_routes();
        assert_eq!(waiting.tracks[0].track.staged_edges().0, []);
        assert_eq!(reasons(&waiting, ids[0]).len(), 1);

        std::fs::write(rig.join(project::pieces::lane_file(ids[1])), healthy).unwrap();
        let back = open(&rig);
        back.stage_routes();
        assert_eq!(
            back.tracks[0].track.staged_edges().0,
            [(ids[1], 60.0)],
            "the cable plays with no edit"
        );
        assert!(reasons(&back, ids[0]).is_empty());
    });
}

#[test]
fn a_reference_to_a_tombstoned_track_reads_removed() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("route_removed");
        let (mut app, ids) = three_buses(&rig);
        cable_to(&mut app, 0, ids[2]);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        for file in [
            project::pieces::sound_file(ids[2]),
            project::pieces::lane_file(ids[2]),
        ] {
            let bytes = std::fs::read(rig.join(&file)).unwrap();
            let gone = project::pieces::tombstone(&bytes).expect("a piece to tombstone");
            std::fs::write(rig.join(&file), gone).unwrap();
        }
        let reopened = open(&rig);
        assert_eq!(reopened.tracks.len(), 2);
        assert_eq!(reasons(&reopened, ids[0]), ["removed"]);
    });
}

#[test]
fn a_loop_in_the_file_is_cut_at_the_highest_id_and_stays_stored() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("loop_stored");
        let (mut app, ids) = three_buses(&rig);
        // The cycle 0 -> 1 -> 2 -> 0, stored by hand as a hand-edited file would hold it.
        cable_to(&mut app, 0, ids[1]);
        cable_to(&mut app, 1, ids[2]);
        cable_to(&mut app, 2, ids[0]);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");

        let reopened = open(&rig);
        for (t, was) in reopened.tracks.iter().zip(&app.tracks) {
            assert_eq!(t.route_targets.len(), was.route_targets.len());
        }
        let highest = *ids.iter().max().unwrap();
        for id in ids {
            let expected: &[&str] = if id == highest {
                &["would close a loop"]
            } else {
                &[]
            };
            assert_eq!(reasons(&reopened, id), expected, "track {id}");
        }
        assert!(reopened
            .status
            .text()
            .unwrap_or_default()
            .contains("1 cable(s)"));
    });
}

#[test]
fn opening_a_song_with_unresolved_references_gives_one_summary_warning() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("summary");
        let (mut app, _) = three_buses(&rig);
        cable_to(&mut app, 0, 998);
        cable_to(&mut app, 1, 999);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let message = open(&rig).status.text().unwrap_or_default().to_string();
        assert_eq!(message.matches("not in effect").count(), 1, "{message}");
        assert!(
            message
                .contains("2 cable(s) or source pick(s) are not in effect; the Mixer shows why."),
            "{message}"
        );
        assert!(!message.contains("no longer exist"), "{message}");
    });
}

#[test]
fn an_unresolved_automation_target_is_not_counted_as_a_cable() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("target_not_cable");
        let (mut app, ids) = three_buses(&rig);
        let lane = app.add_automation_for(ids[0], false).expect("lane");
        let lane = app.tracks.iter().position(|t| t.id == lane).unwrap();
        app.tracks[lane]
            .automation_targets
            .push(crate::AutomationTarget {
                saved: project::SavedTarget {
                    target: project::AutomationTargetData::TrackEffect {
                        track_id: 998,
                        slot_id: 7,
                        plugin: "clap:some.delay".to_string(),
                        parameter: 2,
                    },
                    name: "Ghost - Delay - Time".to_string(),
                },
                id: None,
            });
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let opened = open(&rig);
        assert!(opened
            .tracks
            .iter()
            .any(|t| t.automation_targets.len() == 1));
        let message = opened.status.text().unwrap_or_default().to_string();
        assert!(!message.contains("cable(s)"), "{message}");
    });
}

/// A saved song: a Bus whose rope feeds a Recording track as its input. The app and the ids
/// `(source, recording)`.
fn recorded_input(rig: &test_tmp::TestDir) -> (SlimphonicApp, [u64; 2]) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let source = app.add_track(InstrumentKind::Bus);
    let rec = app.add_track(InstrumentKind::Recording);
    let ids = [app.tracks[source].id, app.tracks[rec].id];
    assert!(app.connect_route(ids[0], RouteTarget::Track(ids[1]), 100.0));
    app.connect_track_source(rec, ids[0], crate::audio_input::InputChannels::Mono(0));
    app.save_project_as(rig.to_path_buf(), None).expect("save");
    (app, ids)
}

fn input_of(app: &SlimphonicApp, id: u64) -> (Option<u64>, bool) {
    let track = app.tracks.iter().find(|t| t.id == id).unwrap();
    let source = track.audio_input.as_ref().and_then(|b| b.source_track_id());
    (source, track.track.input_capture().is_some())
}

#[test]
fn a_recording_input_from_a_missing_track_survives_open_and_save_untouched() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("input_missing_kept");
        let (_, ids) = recorded_input(&rig);
        crate::project::edit_json(&rig, |json| {
            for track in json["tracks"].as_array_mut().unwrap() {
                if track["audio_input"]["kind"] == "Track" {
                    track["audio_input"]["source_track_id"] = 9999.into();
                }
            }
        });
        let mut opened = open(&rig);
        assert_eq!(
            input_of(&opened, ids[1]),
            (Some(9999), false),
            "kept, silent"
        );
        assert_eq!(reasons(&opened, ids[1]), ["waiting for track 9999"]);
        let before = sound_bytes(&rig, ids[1]);
        opened
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        assert_eq!(sound_bytes(&rig, ids[1]), before);
        assert_eq!(input_of(&open(&rig), ids[1]).0, Some(9999));
    });
}

#[test]
fn a_recording_input_connects_again_when_its_source_arrives() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("input_arrives");
        let (_, ids) = recorded_input(&rig);
        let healthy = damage_lane(&rig, ids[0]);
        let mut waiting = open(&rig);
        assert_eq!(input_of(&waiting, ids[1]), (Some(ids[0]), false));
        assert_eq!(reasons(&waiting, ids[1]).len(), 1);

        std::fs::write(rig.join(project::pieces::lane_file(ids[0])), healthy).unwrap();
        let mut back = open(&rig);
        back.sync_track_inputs();
        assert_eq!(
            input_of(&back, ids[1]),
            (Some(ids[0]), true),
            "no edit needed"
        );
        assert!(reasons(&back, ids[1]).is_empty());
        waiting.sync_track_inputs();
        assert!(!input_of(&waiting, ids[1]).1, "still waiting");
    });
}

#[test]
fn the_load_summary_counts_them() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("summary_input_rope");
        let (mut app, _) = recorded_input(&rig);
        let hardware = app.add_track(InstrumentKind::Bus);
        app.tracks[hardware].set_hardware(Some(crate::app_bus_hardware::BusHardware::new(
            crate::app_bus_hardware::HardwareKind::Input,
        )));
        app.tracks[hardware].returns_from = Some(998);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        crate::project::edit_json(&rig, |json| {
            for track in json["tracks"].as_array_mut().unwrap() {
                if track["audio_input"]["kind"] == "Track" {
                    track["audio_input"]["source_track_id"] = 9999.into();
                }
            }
        });
        let message = open(&rig).status.text().unwrap_or_default().to_string();
        assert!(
            message
                .contains("2 cable(s) or source pick(s) are not in effect; the Mixer shows why."),
            "{message}"
        );
    });
}

/// A saved song with a MIDI clip (one note), a sample clip and an automation clip, each placed
/// once at beat 0 on its own lane. Removes its wav on drop.
struct Placed {
    rig: test_tmp::TestDir,
    wav: std::path::PathBuf,
    /// The lanes' track ids, in the order MIDI, sample, automation.
    lanes: [u64; 3],
    /// The clips' ids in the same order.
    clips: [u64; 3],
}

impl Drop for Placed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.wav);
    }
}

fn placed(name: &str) -> (Placed, SlimphonicApp) {
    let rig = test_tmp::TestDir::new(name);
    let wav = crate::app_samples::sample_clip_instance_tests::temp_wav(name, 44100, 44100);
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let synth = app.add_track(InstrumentKind::Sampler);
    let midi = app.add_midi_clip_at(synth, 0.0);
    let clip = app.midi_library.iter_mut().find(|c| c.id == midi).unwrap();
    clip.notes_mut().push(crate::midi_clip::MidiNote {
        id: 1,
        note: 60,
        start_beat: 0.0,
        length_beats: 1.0,
        velocity: 100,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    clip.next_note_id = 2;
    let sample = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(sample, &wav, 0.0);
    let auto = app.add_automation_track();
    app.add_automation_clip_at(auto, 0.0);
    let lanes = [synth, sample, auto].map(|i| app.tracks[i].id);
    let clips = [midi, app.sample_library[0].id, app.automation_library[0].id];
    app.save_project_as(rig.to_path_buf(), None).expect("save");
    (
        Placed {
            rig,
            wav,
            lanes,
            clips,
        },
        app,
    )
}

fn clip_piece(p: &Placed, id: u64) -> std::path::PathBuf {
    p.rig.join(project::pieces::clip_file(id))
}

/// Cuts every Clip piece in half (damaged: the clips do not load); the healthy texts.
fn damage_clips(p: &Placed) -> Vec<String> {
    p.clips
        .iter()
        .map(|&id| {
            let text = std::fs::read_to_string(clip_piece(p, id)).unwrap();
            std::fs::write(clip_piece(p, id), &text[..text.len() / 2]).unwrap();
            text
        })
        .collect()
}

fn lane_bytes(p: &Placed) -> Vec<Vec<u8>> {
    (p.lanes.iter())
        .map(|&id| std::fs::read(p.rig.join(project::pieces::lane_file(id))).unwrap())
        .collect()
}

fn instance_counts(app: &SlimphonicApp) -> [usize; 3] {
    [
        app.tracks[0].midi_instances.len(),
        app.tracks[1].sample_instances.len(),
        app.tracks[2].automation_instances.len(),
    ]
}

/// What the engine is given from the MIDI lane and the sample lane.
fn engine_gets(app: &SlimphonicApp) -> (usize, usize) {
    app.publish_midi_notes(app.time_sig().bar_beats());
    let notes = app.tracks[0].track.published_curved_notes().len();
    let clips = crate::clip_mix::resolve_track(
        &app.tracks[1].sample_instances,
        &app.sample_library,
        &app.played_map(),
        48_000,
        false,
    );
    (notes, clips.len())
}

#[test]
fn a_placement_of_a_missing_clip_survives_open_and_save_untouched() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_kept");
        let before = lane_bytes(&placed);
        damage_clips(&placed);

        let mut reopened = open(&placed.rig);
        assert_eq!(instance_counts(&reopened), [1, 1, 1], "kept in memory");
        reopened
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        assert_eq!(lane_bytes(&placed), before);
    });
}

#[test]
fn a_placement_plays_again_when_its_clip_arrives() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_arrives");
        let healthy = damage_clips(&placed);

        // The engine is given nothing for a stub, whatever its stored length.
        assert_eq!(engine_gets(&open(&placed.rig)), (0, 0));

        for (&id, text) in placed.clips.iter().zip(healthy) {
            std::fs::write(clip_piece(&placed, id), text).unwrap();
        }
        let back = open(&placed.rig);
        assert_eq!(engine_gets(&back), (1, 1), "it plays with no edit");
        assert!(back.routing_view().waiting_clips().is_empty());
    });
}

#[test]
fn a_placement_of_a_tombstoned_clip_reads_removed() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_removed");
        let file = clip_piece(&placed, placed.clips[0]);
        let gone = project::pieces::tombstone(&std::fs::read(&file).unwrap()).expect("a piece");
        std::fs::write(&file, gone).unwrap();
        // The sample's clip piece is only damaged.
        let sample = clip_piece(&placed, placed.clips[1]);
        let text = std::fs::read_to_string(&sample).unwrap();
        std::fs::write(&sample, &text[..text.len() / 2]).unwrap();

        let reopened = open(&placed.rig);
        let reasons = reopened.routing_view().waiting_clips();
        assert_eq!(
            reasons,
            [
                (
                    crate::ClipKind::Midi,
                    placed.clips[0],
                    "removed".to_string()
                ),
                (
                    crate::ClipKind::Sample,
                    placed.clips[1],
                    "waiting for clip".to_string()
                ),
            ]
        );
    });
}

#[test]
fn a_stub_has_its_stored_length_or_one_bar() {
    crate::settings::with_temp_config_home(|| {
        let (placed, mut app) = placed("stub_length");
        // Only the sample's placement is pinned; the others follow their clip.
        app.tracks[1].sample_instances[0].placement.length =
            crate::clip_placement::PlacementLength::Pinned(3.0);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        damage_clips(&placed);

        let stubs = open(&placed.rig);
        let bar = stubs.bar_beats();
        assert_eq!(
            stubs.tracks[0].midi_instances[0].effective_length(&stubs.midi_library, bar),
            bar
        );
        assert_eq!(
            stubs.tracks[1].sample_instances[0]
                .length_beats(&stubs.sample_library, &stubs.played_map()),
            3.0
        );
        assert_eq!(
            stubs.tracks[2].automation_instances[0].effective_length(&stubs.automation_library),
            crate::clip_placement::MISSING_CLIP_BEATS
        );
    });
}

#[test]
fn a_trimmed_stub_still_spans_one_bar() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_trimmed");
        damage_clips(&placed);

        let mut stubs = open(&placed.rig);
        let bar = stubs.bar_beats();
        stubs.tracks[0].midi_instances[0].placement.trim_start = 6.0;
        stubs.tracks[1].sample_instances[0].placement.trim_start = 6.0;
        assert_eq!(
            stubs.tracks[0].midi_instances[0].effective_length(&stubs.midi_library, bar),
            bar
        );
        assert_eq!(
            stubs.tracks[1].sample_instances[0]
                .length_beats(&stubs.sample_library, &stubs.played_map()),
            crate::clip_placement::MISSING_CLIP_BEATS
        );
    });
}

#[test]
fn a_stub_can_be_moved_and_deleted_with_undo() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_edit");
        damage_clips(&placed);
        let mut app = open(&placed.rig);
        let id = app.tracks[0].midi_instances[0].id;

        app.move_midi_instance(0, id, 0, 8.0, false);
        assert_eq!(app.tracks[0].midi_instances[0].start_beat, 8.0);
        app.undo();
        assert_eq!(app.tracks[0].midi_instances[0].start_beat, 0.0);

        app.remove_clip_instance(
            &crate::lane_owner::LaneOwner::Track(0),
            crate::ClipKind::Midi,
            id,
        );
        assert!(app.tracks[0].midi_instances.is_empty());
        app.undo();
        assert_eq!(app.tracks[0].midi_instances.len(), 1, "undo brings it back");
    });
}

#[test]
fn an_operation_that_needs_the_clip_says_it_is_not_there() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_guard");
        damage_clips(&placed);
        let mut app = open(&placed.rig);
        let [midi, _, auto] = placed.clips;
        let instance = app.tracks[0].midi_instances[0].id;
        let cut = [(
            crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[0].id,
                crate::ClipKind::Midi,
                instance,
            ),
            vec![0.5],
        )];

        type Operation<'a> = (&'a str, &'a dyn Fn(&mut SlimphonicApp));
        let operations: [Operation; 4] = [
            ("open the piano roll", &|a| {
                a.open_midi_clip_piano_roll(midi, None)
            }),
            ("rename", &|a| {
                a.start_clip_rename(crate::ClipRef::Midi(midi), String::new(), None)
            }),
            ("open the automation editor", &|a| {
                assert!(!a.clip_is_there(crate::ClipRef::Automation(auto)))
            }),
            ("cut", &|a| assert!(!a.cut_clips(&cut, false))),
        ];
        for (what, operation) in operations {
            app.status.clear();
            operation(&mut app);
            assert_eq!(
                app.status.text(),
                Some("This clip is not there yet."),
                "{what}"
            );
        }
        assert!(app.open_editor_window().is_none());
        assert!(app.renames.clip_rename.target().is_none());
        assert_eq!(app.tracks[0].midi_instances.len(), 1, "not cut in two");
    });
}

#[test]
fn a_tempo_row_placement_of_a_missing_clip_is_kept() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("tempo_stub");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let points = vec![crate::automation::AutomationPoint {
            id: 1,
            time_beats: 0.0,
            value: 50.0,
            tension: 0.0,
        }];
        let clip = app.push_library_automation_clip(points, 4.0);
        let (domain, mode) = crate::automation::TEMPO_CLIP;
        let entry = app
            .automation_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        (entry.domain, entry.mode) = (domain, mode);
        assert!(app.place_automation_instance(&crate::lane_owner::LaneOwner::TempoRow, clip, 0.0));
        app.save_project_as(rig.to_path_buf(), None).expect("save");
        project::edit_json(&rig, |json| {
            json["automation_library"] = serde_json::json!([])
        });

        let mut reopened = open(&rig);
        assert_eq!(reopened.tempo_row.instances.len(), 1);
        reopened
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let saved = project::read_json(&rig);
        assert_eq!(saved["tempo_row"]["instances"].as_array().unwrap().len(), 1);
    });
}

#[test]
fn opening_a_song_with_waiting_placements_gives_one_summary_line() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_summary");
        damage_clips(&placed);
        let message = open(&placed.rig)
            .status
            .text()
            .unwrap_or_default()
            .to_string();
        assert_eq!(
            message.matches("wait for their clip").count(),
            1,
            "{message}"
        );
        assert!(
            message.contains("3 clip placement(s) wait for their clip."),
            "{message}"
        );
        assert!(!message.contains("no longer exist"), "{message}");
    });
}

#[test]
fn a_healthy_song_opens_with_no_placement_warning() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_healthy");
        let reopened = open(&placed.rig);
        let message = reopened.status.text().unwrap_or_default().to_string();
        assert!(!message.contains("placement"), "{message}");
        assert_eq!(instance_counts(&reopened), [1, 1, 1]);
    });
}

#[test]
fn deleting_a_library_clip_still_removes_its_placements() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("stub_delete");
        let mut app = open(&placed.rig);
        app.delete_midi_clip(placed.clips[0]);
        assert!(app.tracks[0].midi_instances.is_empty());
        app.undo();
        assert_eq!(app.tracks[0].midi_instances.len(), 1, "one undo step");
    });
}

/// Rewrites a clip piece through `edit` (given the clip's body); the healthy text.
fn change_clip(p: &Placed, id: u64, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let text = std::fs::read_to_string(clip_piece(p, id)).unwrap();
    let mut piece: serde_json::Value = serde_json::from_str(&text).unwrap();
    edit(&mut piece["piece"]["body"]);
    std::fs::write(clip_piece(p, id), piece.to_string()).unwrap();
    text
}

/// The clip's piece is still the file the save wrote, and a save of the reopened song leaves it
/// that way (neither rewritten nor turned into a tombstone).
fn assert_survives_a_save(p: &Placed, id: u64) {
    let before = std::fs::read(clip_piece(p, id)).unwrap();
    let mut app = open(&p.rig);
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    assert_eq!(std::fs::read(clip_piece(p, id)).unwrap(), before);
}

#[test]
fn a_midi_clip_whose_file_is_missing_survives_the_next_save_on_disk() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("midi_missing_kept");
        let notes = placed
            .rig
            .join(project::pieces::clip_notes_file(placed.clips[0]));
        std::fs::rename(&notes, placed.rig.join("away.mid")).unwrap();
        assert_survives_a_save(&placed, placed.clips[0]);
    });
}

#[test]
fn a_midi_clip_whose_file_is_missing_and_plays_again_once_the_file_is_back() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("midi_missing_back");
        let notes = placed
            .rig
            .join(project::pieces::clip_notes_file(placed.clips[0]));
        std::fs::rename(&notes, placed.rig.join("away.mid")).unwrap();
        assert_eq!(engine_gets(&open(&placed.rig)).0, 0);
        assert_survives_a_save(&placed, placed.clips[0]);
        std::fs::rename(placed.rig.join("away.mid"), &notes).unwrap();
        let back = open(&placed.rig);
        assert_eq!(instance_counts(&back)[0], 1);
        assert_eq!(
            engine_gets(&back).0,
            1,
            "the clip and its placement are there"
        );
    });
}

#[test]
fn a_sample_clip_whose_path_is_refused_survives_the_next_save_on_disk() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("sample_refused_kept");
        change_clip(&placed, placed.clips[1], |c| {
            c["path"] = "../outside.wav".into()
        });
        assert_survives_a_save(&placed, placed.clips[1]);
    });
}

#[test]
fn save_as_carries_a_clip_the_load_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("save_as_carries");
        change_clip(&placed, placed.clips[1], |c| {
            c["path"] = "../outside.wav".into()
        });
        let left = std::fs::read(clip_piece(&placed, placed.clips[1])).unwrap();
        let mut app = open(&placed.rig);
        let other = test_tmp::TestDir::new("save_as_carries_into");
        let new = other.join("Copy");
        app.save_project_as(new.clone(), None).expect("save as");
        let carried = new.join(project::pieces::clip_file(placed.clips[1]));
        assert_eq!(std::fs::read(carried).unwrap(), left);
    });
}

#[test]
fn a_sample_clip_whose_path_is_refused_and_plays_again_once_the_path_is_right() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("sample_refused_back");
        let healthy = change_clip(&placed, placed.clips[1], |c| c["path"] = "../x.wav".into());
        assert_eq!(engine_gets(&open(&placed.rig)).1, 0);
        assert_survives_a_save(&placed, placed.clips[1]);
        std::fs::write(clip_piece(&placed, placed.clips[1]), healthy).unwrap();
        let back = open(&placed.rig);
        assert_eq!(instance_counts(&back)[1], 1);
        assert_eq!(
            engine_gets(&back).1,
            1,
            "the clip and its placement are there"
        );
    });
}

#[test]
fn an_automation_clip_of_an_unknown_domain_survives_the_next_save_on_disk() {
    crate::settings::with_temp_config_home(|| {
        let (placed, _) = placed("domain_unknown");
        let healthy = change_clip(&placed, placed.clips[2], |c| c["domain"] = "bogus".into());
        assert_survives_a_save(&placed, placed.clips[2]);
        std::fs::write(clip_piece(&placed, placed.clips[2]), healthy).unwrap();
        let back = open(&placed.rig);
        assert!(back.routing_view().waiting_clips().is_empty());
        assert_eq!(back.automation_library.len(), 1, "the clip is back");
    });
}

/// A saved song with a track `child` in a Group, and a second Group beside it; the ids in the
/// order child, first group, second group. The first Group's Lane piece is then cut in half
/// (the Group "has not arrived"); the healthy text.
fn child_whose_group_is_missing(rig: &test_tmp::TestDir) -> ([u64; 3], String) {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let child = app.add_empty_instrument_track();
    let child = app.tracks[child].id;
    let group = app.group_tracks(&[child]).expect("grouped");
    let other = app.add_group_track();
    let other = app.tracks[other].id;
    app.save_project_as(rig.to_path_buf(), None).expect("save");
    let healthy = damage_lane(rig, group);
    ([child, group, other], healthy)
}

/// The parent a track's pieces store, read from the song folder.
fn stored_parent(rig: &test_tmp::TestDir, id: u64) -> Option<u64> {
    let text = std::fs::read_to_string(rig.join(project::pieces::lane_file(id))).unwrap();
    let text: String = text.split_whitespace().collect();
    let at = text.find("\"parent_id\":")? + "\"parent_id\":".len();
    text[at..]
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|n| n.parse().ok())
}

#[test]
fn a_track_whose_group_is_missing_keeps_its_parent_through_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("parent_kept");
        let ([child, group, _], _) = child_whose_group_is_missing(&rig);
        assert_eq!(stored_parent(&rig, child), Some(group));
        let mut app = open(&rig);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        assert_eq!(stored_parent(&rig, child), Some(group));
    });
}

#[test]
fn a_track_whose_group_is_missing_shows_top_level_meanwhile() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("parent_top_level");
        let ([child, group, _], _) = child_whose_group_is_missing(&rig);
        let app = open(&rig);
        assert_eq!(track_hierarchy::depth(&app.tracks, child), 0);
        assert!(track_hierarchy::preorder(&app.tracks).contains(&child));
        assert_eq!(track_hierarchy::check_invariants(&app.tracks), Ok(()));
        let child = app.tracks.iter().find(|t| t.id == child).unwrap();
        assert_eq!(child.parent_id, Some(group), "stored for the next save");
    });
}

#[test]
fn a_track_whose_group_is_missing_rejoins_the_group_when_it_arrives() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("parent_arrives");
        let ([child, group, _], healthy) = child_whose_group_is_missing(&rig);
        open(&rig)
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        std::fs::write(rig.join(project::pieces::lane_file(group)), healthy).unwrap();
        let app = open(&rig);
        assert_eq!(track_hierarchy::depth(&app.tracks, child), 1);
        assert_eq!(track_hierarchy::children_of(&app.tracks, group), [child]);
    });
}

#[test]
fn a_track_whose_group_is_missing_dragging_it_into_another_group_replaces_the_stored_parent() {
    crate::settings::with_temp_config_home(|| {
        let rig = test_tmp::TestDir::new("parent_replaced");
        let ([child, _, other], _) = child_whose_group_is_missing(&rig);
        let mut app = open(&rig);
        assert!(app.drop_tracks(child, track_hierarchy::DropSlot::Into(other)));
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        assert_eq!(stored_parent(&rig, child), Some(other));
    });
}
