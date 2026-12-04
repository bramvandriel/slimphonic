use super::*;
use crate::{InstrumentKind, RouteEdge, RouteTarget};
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
    app.save_project_as(rig.to_path_buf()).expect("save");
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
fn a_midi_instance_pointing_at_a_missing_clip_is_dropped_and_reported() {
    crate::settings::with_temp_config_home(|| {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        let dir = temp_project_dir("midi_instance");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save should succeed");

        // Hand-corrupt the placement to reference a clip id that was
        // never saved to the library -- the same shape a clip whose
        // own .mid file failed to load would leave behind.
        let mut project_file = project::read(&dir).expect("read back should succeed");
        project_file.tracks[idx].midi_instances[0].midi_id = 99999;
        project::write(&dir, &project_file, crate::platform::fs::Durability::Synced)
            .expect("write-back should succeed");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded
            .open_project(dir.clone())
            .expect("a stale MIDI instance must not fail the whole load");

        assert_eq!(
            reloaded.tracks[idx].midi_instances.len(),
            0,
            "the dangling instance should have been dropped, not kept or panicked on"
        );
        let msg = reloaded.status.text().unwrap_or_default();
        assert!(
            msg.contains("MIDI clip placement"),
            "expected the dropped instance to be reported, got: {msg:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    });
}
