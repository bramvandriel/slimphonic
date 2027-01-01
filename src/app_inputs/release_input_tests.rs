//! An undo or a Save As never leaves a take running without its input, or without its file.

use super::take_tests::{app_with_armed_track, FakeCapture};
use super::*;
use crate::app_state::AfterSave;
use crate::{InputOrigin, InstrumentKind};

fn running_take_after_a_snapshot(tag: &str) -> (SlimphonicApp, u64) {
    let (mut app, idx) = app_with_armed_track(tag);
    app.tracks[idx]
        .track
        .set_input(Some(FakeCapture::with_rate(48_000)));
    let id = app.tracks[idx].id;
    app.push_app_undo();
    app.start_take(idx, StartAnchor::Now);
    (app, id)
}

/// Stops the take's writer and places it, as the per-frame pass would a moment later.
fn settle_take(app: &mut SlimphonicApp, id: u64) {
    app.takes.active_takes[&id].writer.stop_and_join();
    app.complete_take(id);
}

#[test]
fn undo_while_recording_finishes_the_take_and_stop_places_it() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, id) = running_take_after_a_snapshot("undo-take");
        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
        // The undo changes the binding, so it drops the capture.
        app.tracks[idx].audio_input.as_mut().unwrap().origin = InputOrigin::Device {
            source_id: "other".to_string(),
            source_channels: 1,
            source_name: None,
        };
        app.undo();
        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
        assert!(app.tracks[idx].track.input_capture().is_none());
        assert!(app.takes.active_takes[&id].stop.is_some(), "the take ends");
        assert!(!app.takes.take_running());
        settle_take(&mut app, id);
        assert!(app.takes.active_takes.is_empty());
        app.discard_unsaved_home();
    });
}

#[test]
fn undo_that_removes_a_recording_track_finishes_its_take() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        app.push_app_undo();
        let (with_track, idx) = app_with_armed_track("undo-removes");
        let binding = with_track.tracks[idx].audio_input.clone();
        let idx = app.add_track(InstrumentKind::Recording);
        app.tracks[idx].audio_input = binding;
        app.tracks[idx]
            .track
            .set_input(Some(FakeCapture::with_rate(48_000)));
        let id = app.tracks[idx].id;
        app.start_take(idx, StartAnchor::Now);
        app.undo();
        assert!(app.tracks.iter().all(|t| t.id != id), "the track is gone");
        assert!(app.takes.active_takes[&id].stop.is_some(), "its take ends");
        settle_take(&mut app, id);
        app.discard_unsaved_home();
    });
}

#[test]
fn autosave_resumes_after_an_undo_during_a_take() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, id) = running_take_after_a_snapshot("undo-autosave");
        app.undo();
        settle_take(&mut app, id);
        assert!(!app.autosave_blocked());
        app.discard_unsaved_home();
    });
}

#[test]
fn save_as_new_and_open_are_refused_while_a_take_runs_and_the_take_file_survives() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx) = app_with_armed_track("save-as");
        app.tracks[idx]
            .track
            .set_input(Some(FakeCapture::with_rate(48_000)));
        let id = app.tracks[idx].id;
        app.start_take(idx, StartAnchor::Now);
        let path = app.takes.active_takes[&id].writer.path().to_path_buf();
        let target = std::env::temp_dir().join(format!("slim-save-as-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&target);
        let result = app.save_project_as(target.clone());
        assert!(result.is_err(), "refused: {result:?}");
        assert!(
            app.save.home.is_unsaved(),
            "the hidden folder is still home"
        );
        assert!(path.is_file(), "the take's file survives");
        assert!(!target.exists());
        // "Continue without saving", at New and at Open, and the New that follows a save.
        type Leave = fn(&mut SlimphonicApp);
        let leaves: [(&str, Leave); 3] = [
            ("New", |a| {
                a.answer_leave(&Default::default(), AfterSave::NewProject, 1)
            }),
            ("Open", |a| {
                let then = AfterSave::Open("elsewhere".into());
                a.answer_leave(&Default::default(), then, 1)
            }),
            ("New after a save", |a| a.start_blank_project()),
        ];
        for (name, leave) in leaves {
            app.status.clear();
            leave(&mut app);
            app.run_busy_jobs(&Default::default());
            let said = app.status.text().unwrap_or_default();
            assert!(said.contains("Stop recording first."), "{name}: {said}");
            assert!(path.is_file() && app.tracks.len() == 1, "{name}");
        }
        app.takes.finish_takes_for_exit();
        app.discard_unsaved_home();
    });
}

#[test]
fn save_as_waits_only_while_a_take_runs() {
    for (name, waits) in [
        ("idle", false),
        ("armed idle", false),
        ("armed playing", false),
        ("audio take", true),
        ("MIDI take", true),
        ("knob take", true),
    ] {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with_armed_track("blocks");
            app.recording = name.starts_with("armed");
            app.playing = name == "armed playing";
            if name == "audio take" {
                let capture = FakeCapture::with_rate(48_000);
                app.tracks[idx].track.set_input(Some(capture));
                app.start_take(idx, StartAnchor::Now);
            } else if name == "MIDI take" {
                app.takes.start_midi_take();
            } else if name == "knob take" {
                let target = crate::parameters::list_parameters(&app.tracks, None)[0].id;
                let take = crate::app_midi_links::AutomationTake {
                    pre_take_percent: 0.0,
                    samples: Vec::new(),
                    control: crate::parameters::control_of(&app.tracks, None, target).unwrap(),
                    last_beat: 0.0,
                };
                app.takes.automation_takes.insert(target, take);
            }
            let mut enabled = false;
            crate::headless_frame::run_frame(&Default::default(), Default::default(), |ui| {
                enabled = app.save_as_menu_item(ui).enabled();
            });
            assert_eq!(!enabled, waits, "{name}");
            app.takes.finish_takes_for_exit();
            app.discard_unsaved_home();
        });
    }
}
