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

/// A project.json this version can't read (an older format) fails
/// with a reason naming the version that saved it, keeps the open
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
        assert!(err.contains("saved by Slimphonic 0.0.1"), "{err}");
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

#[test]
fn a_route_to_a_track_id_that_no_longer_exists_is_dropped_and_reported() {
    crate::settings::with_temp_config_home(|| {
        let ctx = egui::Context::default();
        let mut app = SlimphonicApp::new(ctx, None, None);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge {
            target: RouteTarget::Track(bus_id),
            gain: 1.0,
        }];

        let dir = temp_project_dir("route");
        app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save should succeed");

        // Hand-corrupt the saved route to point at a track index
        // that doesn't exist (only 2 tracks were ever saved).
        let mut project_file = project::read(&dir).expect("read back should succeed");
        project_file.tracks[synth_idx].route_targets[0].target =
            project::RouteTargetData::Track { track_id: 999 };
        project::write(&dir, &project_file, crate::platform::fs::Durability::Synced)
            .expect("write-back should succeed");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded
            .open_project(dir.clone())
            .expect("a stale route must not fail the whole load");

        assert_eq!(
            reloaded.tracks[synth_idx].route_targets.len(),
            0,
            "the dangling route should have been dropped, not kept or panicked on"
        );
        let msg = reloaded.status.text().unwrap_or_default();
        assert!(
            msg.contains("route"),
            "expected the dropped route to be reported, got: {msg:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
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
