//! An undo or a Save As never leaves a take running without its input, or without its file.

use super::take_tests::{app_with_armed_track, FakeCapture};
use super::*;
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
fn save_as_is_refused_while_a_take_runs_and_the_take_file_survives() {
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
        app.takes.finish_takes_for_exit();
        app.discard_unsaved_home();
    });
}

#[test]
fn save_as_waits_for_a_take_and_open_for_an_armed_record_too() {
    for (name, save_as_waits, open_waits) in [
        ("idle", false, false),
        ("armed idle", false, true),
        ("armed playing", true, true),
        ("audio take", true, true),
        ("MIDI take", true, true),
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
                let take = crate::midi_take::MidiTake::start(1, 0.0, 0.0, std::iter::empty());
                app.takes.midi_takes.insert(1, take);
            }
            let mut enabled = false;
            crate::headless_frame::run_frame(&Default::default(), Default::default(), |ui| {
                enabled = app.save_as_menu_item(ui).enabled();
            });
            assert_eq!(!enabled, save_as_waits, "Save As, {name}");
            let open_blocked = app.recording_blocks_open().is_some();
            assert_eq!(open_blocked, open_waits, "Open, {name}");
            app.takes.finish_takes_for_exit();
            app.discard_unsaved_home();
        });
    }
}
