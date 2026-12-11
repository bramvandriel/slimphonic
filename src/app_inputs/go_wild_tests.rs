//! "Go wild: record now!" starts at once with no count-in and records until Stop.

use super::take_tests::FakeCapture;
use super::*;
use crate::audio_backend::fake::FakeDriver;
use crate::InstrumentKind;

/// An app on the fake engine with a Recording track holding a fake capture, the count-in
/// for a record start on.
fn rig(tag: &str) -> (SlimphonicApp, FakeDriver, usize) {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(InstrumentKind::Recording);
    app.tracks[idx].name = format!("GoWild {tag} {}", std::process::id());
    app.tracks[idx].audio_input = Some(AudioInputBinding {
        origin: crate::InputOrigin::Device {
            source_id: "fake".to_string(),
            source_channels: 1,
            source_name: None,
        },
        channels: InputChannels::Mono(0),
        display_name: "Fake".to_string(),
        arm: ArmState::Off,
    });
    app.tracks[idx]
        .track
        .set_input(Some(FakeCapture::with_rate(48_000)));
    app.count_in.on_record = true;
    (app, driver, idx)
}

fn arm_of(app: &SlimphonicApp, idx: usize) -> ArmState {
    app.tracks[idx].audio_input.as_ref().unwrap().arm
}

fn counting_in(app: &SlimphonicApp) -> bool {
    app.audio.as_ref().unwrap().is_counting_in()
}

/// One frame's worth of engine and app: blocks, then the recording pass.
fn frame(app: &mut SlimphonicApp, driver: &FakeDriver, blocks: usize) {
    for _ in 0..blocks {
        assert!(driver.pump(512));
    }
    app.update_recording();
    if let Some(audio) = &app.audio {
        app.playing = audio.is_playing();
    }
}

/// Ends every take the test started and its files.
struct Cleanup<'a>(&'a mut SlimphonicApp);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0.takes.finish_takes_for_exit();
        self.0.takes.active_takes.clear();
        self.0.discard_unsaved_home();
    }
}

#[test]
fn go_wild_starts_recording_at_once_with_no_count_in() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("at-once");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.record_now(idx);
        assert!(app.playing, "the transport plays in the same frame");
        assert!(!counting_in(app));
        assert_eq!(arm_of(app, idx), ArmState::RecordNow);
        frame(app, &driver, 1);
        assert!(app.takes.take_running(), "the take starts on the next pass");
    });
}

#[test]
fn go_wild_in_an_empty_project_records_past_the_first_bar() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("past-bar");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.record_now(idx);
        // 48 kHz, 120 bpm: a bar is 96000 frames, 188 blocks; go past four bars.
        for _ in 0..5 {
            frame(app, &driver, 400);
            assert!(app.playing);
            assert!(app.takes.take_running());
            assert_eq!(arm_of(app, idx), ArmState::RecordNow);
        }
        assert!(
            app.audio.as_ref().unwrap().playhead_beats() > 16.0,
            "the song did not wrap: {}",
            app.audio.as_ref().unwrap().playhead_beats()
        );
    });
}

#[test]
fn go_wild_during_a_count_in_cancels_it_and_starts_now() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("during-count-in");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.audio.as_ref().unwrap().start_count_in(1);
        assert!(counting_in(app));
        app.record_now(idx);
        assert!(!counting_in(app) && app.playing);
        frame(app, &driver, 1);
        assert!(app.takes.take_running());
    });
}

#[test]
fn stop_in_the_top_menu_ends_a_go_wild_take_and_disarms() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("top-stop");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.record_now(idx);
        frame(app, &driver, 2);
        assert!(app.takes.take_running());
        app.stop_all();
        frame(app, &driver, 2);
        crate::app_inputs::take_tests::update_until_no_take(app);
        frame(app, &driver, 1);
        assert!(!app.playing);
        assert_eq!(arm_of(app, idx), ArmState::Off);
    });
}

#[test]
fn stop_recording_in_the_dialog_ends_a_go_wild_take_and_disarms() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("dialog-stop");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.record_now(idx);
        frame(app, &driver, 2);
        assert!(app.takes.take_running());
        // What the dialog's pill does (`ArmPaneAction::StopRecording`).
        app.stop_all();
        crate::app_inputs::take_tests::update_until_no_take(app);
        frame(app, &driver, 1);
        assert!(!app.playing);
        assert_eq!(arm_of(app, idx), ArmState::Off);
    });
}

#[test]
fn a_count_in_that_finishes_never_disarms_a_record_now_track() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("race");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.set_track_arm(idx, ArmState::RecordNow);
        app.audio.as_ref().unwrap().start_count_in(1);
        app.transport_start.play_or_pause();
        // Blocks until the callback ends the count-in; the very next recording pass is the
        // frame the race needed.
        while counting_in(app) {
            assert!(driver.pump(512));
        }
        app.tracks_view.heard_take = Some(crate::app_state::HeardTake {
            track_id: 1,
            instance_ids: vec![2],
        });
        app.update_recording();
        assert_eq!(arm_of(app, idx), ArmState::RecordNow);
        assert!(app.playing);
        frame(app, &driver, 1);
        assert!(app.takes.take_running());
        assert_eq!(
            app.tracks_view.heard_take, None,
            "a new take ends the audition"
        );
    });
}

#[test]
fn the_bus_windows_go_wild_starts_at_once_with_no_count_in_and_records_a_take() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("bus");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        let binding = app.tracks[idx].audio_input.clone();
        let bus = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[bus].id;
        app.apply_bus_action(
            id,
            crate::ui::bus_window::BusAction::SetKind(Some(
                crate::app_bus_hardware::HardwareKind::Input,
            )),
        );
        app.tracks[bus].audio_input = binding;
        let take = app
            .ensure_child_track(id)
            .expect("an Input Bus has a take track");
        let take = app.tracks.iter().position(|t| t.id == take).unwrap();
        app.tracks[take]
            .track
            .set_input(Some(FakeCapture::with_rate(48_000)));
        app.apply_bus_action(id, crate::ui::bus_window::BusAction::RecordNow);
        assert!(app.playing);
        assert!(!counting_in(app));
        frame(app, &driver, 2);
        assert!(app.takes.take_running(), "the Bus's take track records");
        assert_eq!(arm_of(app, take), ArmState::RecordNow);
    });
}

#[test]
fn a_count_in_finishing_after_go_wild_does_not_start_again() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("late-finish");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.audio.as_ref().unwrap().start_count_in(1);
        app.record_now(idx);
        frame(app, &driver, 1);
        assert!(app.playing);
        // A second start would take the transport off its start position again.
        app.transport_start.stop();
        // The callback's last count-in block reports its finish after the cancel.
        app.audio
            .as_ref()
            .unwrap()
            .report_count_in_finished_by_hand();
        app.update_recording();
        assert!(
            app.transport_start.at_start_position,
            "a count-in that was cancelled started the transport again"
        );
    });
}

#[test]
fn a_stop_in_the_count_ins_last_block_is_not_followed_by_a_start() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, _idx) = rig("stop-late-finish");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.audio.as_ref().unwrap().start_count_in(1);
        frame(app, &driver, 1);
        app.stop_all();
        app.audio
            .as_ref()
            .unwrap()
            .report_count_in_finished_by_hand();
        frame(app, &driver, 1);
        assert!(!app.playing, "a Stop was followed by a start");
    });
}

/// One real GUI frame while a count-in runs: a block, then the recording pass (which polls
/// the count-in every time).
fn count_in_then_start(app: &mut SlimphonicApp, driver: &FakeDriver) {
    let mut frames = 0;
    while counting_in(app) {
        frame(app, driver, 1);
        frames += 1;
        assert!(frames < 2_000, "the count-in never ended");
    }
    for _ in 0..4 {
        frame(app, driver, 1);
    }
}

#[test]
fn record_with_the_daw_counts_in_then_records() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, idx) = rig("with-daw");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        let capture = FakeCapture::with_rate(48_000);
        app.tracks[idx].track.set_input(Some(capture.clone()));
        app.set_track_arm(idx, ArmState::WithDaw);
        app.recording = true;
        app.toggle_playback();
        assert!(counting_in(app) && !app.playing);
        count_in_then_start(app, &driver);
        assert!(app.playing, "the transport started after the count-in");
        assert!(app.takes.take_running());
        capture.take.push(&[0.5; 6000]);
        frame(app, &driver, 2);
        app.stop_all();
        frame(app, &driver, 2);
        crate::app_inputs::take_tests::update_until_no_take(app);
        assert!(
            !app.tracks[idx].sample_instances.is_empty(),
            "the take ended as a clip"
        );
    });
}

#[test]
fn play_with_count_in_on_play_starts_after_the_count_in() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, driver, _idx) = rig("on-play");
        let guard = Cleanup(&mut app);
        let app = &mut *guard.0;
        app.count_in.on_play = true;
        app.toggle_playback();
        assert!(counting_in(app) && !app.playing);
        count_in_then_start(app, &driver);
        assert!(app.playing, "the transport started after the count-in");
    });
}
