use super::*;
use crate::audio_backend::fake::FakeInputBackend;
use crate::audio_input::{InputChannels, InputSourceKind};
use crate::one_shot::OneShot;
use crate::platform::camera::test_source;
use crate::ui::widgets::modal_tests::Screen;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn camera(id: &str) -> CameraInfo {
    CameraInfo {
        id: id.to_string(),
        name: format!("Cam {id}"),
    }
}

/// An app on a fake microphone whose camera listing answers `cameras`, the dialog open.
fn rig(cameras: Vec<CameraInfo>) -> (SlimphonicApp, Arc<FakeInputBackend>) {
    let mic = FakeInputBackend::new(&[("mic", 2)]);
    let mut app = SlimphonicApp::for_test();
    app.input_state.backend_override = Some(mic.clone());
    app.tutorial.system.list = Box::new(move || {
        let cameras = cameras.clone();
        OneShot::spawn("test-cameras", move || Ok(cameras)).ok()
    });
    app.open_tutorial_dialog();
    let start = Instant::now();
    while app.input_sources.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "no sources");
        app.poll_input_sources();
    }
    settle(&mut app);
    (app, mic)
}

/// Waits until the dialog has the camera listing.
fn settle(app: &mut SlimphonicApp) {
    let start = Instant::now();
    while view(app).camera_text == "Looking for webcams…" {
        assert!(start.elapsed() < Duration::from_secs(5), "no listing");
    }
}

fn view(app: &mut SlimphonicApp) -> TutorialView {
    app.tutorial_view().expect("the dialog is open")
}

/// The voice-over's input connected, and the take's file while it records.
fn connect(app: &mut SlimphonicApp, idx: usize) {
    let start = Instant::now();
    while app.tracks[idx].track.input_capture().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "no capture");
        app.poll_pending_input_connects();
    }
}

#[test]
fn the_voice_over_track_is_muted_on_the_chosen_mic_in_one_step_and_records() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, mic) = rig(Vec::new());
        let before = app.tracks.len();
        // The third pick of a stereo source: both channels.
        app.apply_tutorial_action(TutorialAction::PickMic(2));
        assert!(!view(&mut app).has_voice_over);
        app.undo.undo_stack.clear();
        app.apply_tutorial_action(TutorialAction::AddVoiceOver);
        assert_eq!(app.undo.undo_stack.len(), 1);
        assert_eq!(app.tracks.len(), before + 1);
        let idx = before;
        // The engine is muted too, without waiting for the frame's end.
        assert!(app.tracks[idx].track.is_muted());
        let track = &app.tracks[idx];
        assert_eq!((track.name.as_str(), track.muted), ("Voice-over", true));
        assert_eq!(track.kind, TrackKind::Recording);
        let binding = track.audio_input.as_ref().unwrap();
        assert_eq!(binding.device_source_id(), Some("mic"));
        assert_eq!(binding.channels, InputChannels::Stereo(0, 1));
        assert!(view(&mut app).has_voice_over);
        app.apply_tutorial_action(TutorialAction::PickMic(0));
        assert!(!view(&mut app).has_voice_over, "another input of it");

        // A second track on the same microphone shares the device.
        let second = app.add_track(InstrumentKind::Recording);
        let source = mic.source("mic");
        app.bind_track_device(second, &source, "L", InputChannels::Mono(0));
        connect(&mut app, idx);
        connect(&mut app, second);
        assert_eq!(mic.devices_opened(), 1);

        app.playing = true;
        app.recording = true;
        app.update_recording();
        let take = &app.takes.active_takes[&app.tracks[idx].id];
        let writer = take.writer.clone();
        for block in 0..100 {
            assert!(mic.pump("mic", &[0.25; 960], block * 10_000_000, 0));
            app.update_recording();
        }
        assert!(crate::take_writer::tests::wait_for(|| writer
            .frames_written()
            > 0));
        assert!(app.tracks[idx].muted);
        app.takes.active_takes.clear();
        app.remove_session_marker();
        app.discard_unsaved_home();

        app.undo();
        app.undo();
        assert_eq!(app.tracks.len(), before);
    });
}

#[test]
fn the_choices_survive_a_restart_and_the_mode_does_not() {
    crate::settings::with_temp_config_home(|| {
        let cameras = vec![camera("a"), camera("b")];
        let (mut app, _mic) = rig(cameras.clone());
        app.apply_tutorial_action(TutorialAction::PickCamera(camera("b")));
        app.apply_tutorial_action(TutorialAction::PickMic(1));
        app.apply_tutorial_action(TutorialAction::SetOn(true));
        app.apply_tutorial_action(TutorialAction::Close);
        assert!(app.tutorial.is_on(), "closing leaves the mode");

        let (mut app, _mic) = rig(cameras);
        let view = view(&mut app);
        assert_eq!((view.camera_id.as_deref(), view.mic), (Some("b"), Some(1)));
        assert!(!view.on && !app.tutorial.is_on());
    });
}

#[test]
fn the_webcam_box_says_how_the_listing_went() {
    crate::settings::with_temp_config_home(|| {
        let kept = camera("kept");
        crate::settings::save_tutorial_camera(&kept).unwrap();
        let refused = "The system does not allow access to the webcam";
        for (answer, text, usable) in [
            (None, "Looking for webcams…", false),
            (Some(Err(Failure::Refused)), refused, false),
            (Some(Ok(Vec::new())), "Cam kept (not connected)", false),
            (Some(Ok(vec![kept.clone()])), "Cam kept", true),
        ] {
            let (answered, later) = mpsc::channel();
            let later = std::cell::RefCell::new(Some(later));
            let (mut app, _mic) = rig(Vec::new());
            app.tutorial.system.list = Box::new(move || {
                let later: mpsc::Receiver<_> = later.borrow_mut().take().unwrap();
                let job = move || later.recv().unwrap_or(Ok(Vec::new()));
                OneShot::spawn("test-cameras", job).ok()
            });
            app.open_tutorial_dialog();
            if let Some(answer) = answer {
                answered.send(answer).unwrap();
                settle(&mut app);
            }
            let view = view(&mut app);
            assert_eq!((view.camera_text.as_str(), view.can_switch), (text, usable));
            // A kept webcam that is gone is named by the box, not listed.
            assert_eq!(view.cameras.len(), usize::from(usable));
        }
        // With nothing kept and nothing listed.
        crate::settings::save_tutorial_camera(&camera("x")).unwrap();
        let (mut app, _mic) = rig(Vec::new());
        app.dialogs.tutorial.as_mut().unwrap().camera = None;
        assert_eq!(view(&mut app).camera_text, "No webcam found");

        // The microphone box with no input at all.
        let mut app = SlimphonicApp::for_test();
        app.input_state.backend_override = Some(FakeInputBackend::new(&[]));
        app.open_tutorial_dialog();
        assert_eq!(view(&mut app).mic_text, "Looking for microphones…");
        while app.input_sources_rx.is_some() {
            app.poll_input_sources();
        }
        assert_eq!(view(&mut app).mic_text, "No microphone found");
    });
}

/// Through the drawn dialog: the pill starts the test camera and stops it, another webcam
/// picked meanwhile is switched to, and the button makes the track.
#[test]
fn the_dialogs_pills_switch_the_mode_and_add_the_track() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, _mic) = rig(vec![camera("a"), camera("b")]);
        let opened = Rc::new(RefCell::new(Vec::new()));
        let ids = opened.clone();
        app.tutorial.system.open = Box::new(move |id| {
            ids.borrow_mut().push(id.to_string());
            test_source::bars(|| {})
        });
        let screen = Screen::new();
        let mut draw = |ui: &mut egui::Ui| app.draw_tutorial_dialog(ui.ctx());
        screen.settle(&mut draw);
        // The title reads the same, higher up.
        screen.click_lowest_text("Tutorial mode", &mut draw);
        screen.click_lowest_text("Add voice-over track", &mut draw);
        assert_eq!(*opened.borrow(), ["a"]);
        assert!(app.tracks.iter().any(|t| t.name == "Voice-over"));
        app.apply_tutorial_action(TutorialAction::PickCamera(camera("b")));
        assert_eq!(*opened.borrow(), ["a", "b"]);
        let mut draw = |ui: &mut egui::Ui| app.draw_tutorial_dialog(ui.ctx());
        screen.click_lowest_text("Tutorial mode", &mut draw);
        assert!(!app.tutorial.is_on());
    });
}

#[test]
fn only_the_interfaces_are_offered_as_microphones() {
    let mic = FakeInputBackend::new(&[("mic", 1), ("monitor", 2)]);
    let mut sources = crate::audio_input::AudioInputBackend::list_sources(&*mic);
    sources[1].kind = InputSourceKind::DesktopMonitor;
    let labels: Vec<_> = interface_picks(&sources)
        .into_iter()
        .map(|p| p.label)
        .collect();
    assert_eq!(labels, ["mic, In 1"]);
}
