//! The watchdog's rebuild after a backend reports its output device gone, on the fake backend.

use eframe::egui;
use test_tmp::TestDir;

use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::audio_backend::OUTPUT_DEVICE_LOST;
use crate::SlimphonicApp;

fn app() -> (SlimphonicApp, FakeDriver) {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    (app, driver)
}

/// The per-frame pass at `ui_time` = `at`.
fn frame_at(app: &mut SlimphonicApp, at: f64) {
    app.ui_time = at;
    app.status.tick(at);
    app.check_audio_watchdog();
}

#[test]
fn a_lost_output_device_rebuilds_the_stream_at_once_and_says_so_once() {
    let (mut app, driver) = app();
    let opens = driver.requests().len();
    driver.reset_requested(OUTPUT_DEVICE_LOST);
    // Well inside the heartbeat's 2 s timeout.
    frame_at(&mut app, 0.1);
    assert_eq!(driver.requests().len(), opens + 1, "one new stream");
    assert!(driver.has_stream());
    assert_eq!(
        app.status.text(),
        Some("Audio output device was lost; reconnected to Fake device.")
    );
    app.status.clear();
    frame_at(&mut app, 0.2);
    assert_eq!(driver.requests().len(), opens + 1, "nothing more to do");
    assert_eq!(app.status.text(), None, "said once");
}

#[test]
fn a_lost_device_with_none_to_open_is_said_once_and_retried_with_the_back_off() {
    let (mut app, driver) = app();
    let opens = driver.requests().len();
    driver.fail_next_open("no default output device");
    driver.reset_requested(OUTPUT_DEVICE_LOST);
    frame_at(&mut app, 1.0);
    assert_eq!(driver.requests().len(), opens + 1);
    assert!(!driver.has_stream());
    assert_eq!(
        app.status.text(),
        Some("Audio output device was lost; no output device found.")
    );
    app.status.clear();
    // One failure: the next try waits 4 s, the one after that 8 s.
    driver.fail_next_open("no default output device");
    frame_at(&mut app, 4.9);
    assert_eq!(driver.requests().len(), opens + 1, "still waiting");
    frame_at(&mut app, 5.0);
    assert_eq!(driver.requests().len(), opens + 2, "retried");
    assert_eq!(app.status.text(), None, "not said again");
    frame_at(&mut app, 12.9);
    assert_eq!(driver.requests().len(), opens + 2, "the wait doubled");
    frame_at(&mut app, 13.0);
    assert_eq!(driver.requests().len(), opens + 3);
    assert!(driver.has_stream(), "a device is back");
    assert_eq!(
        app.status.text(),
        Some("Audio output device was lost; reconnected to Fake device.")
    );
}

#[test]
fn a_stall_that_cannot_reconnect_is_said_once_and_retried_with_the_back_off() {
    let (mut app, driver) = app();
    let opens = driver.requests().len();
    driver.fail_next_open("server gone");
    driver.reset_requested("server reset");
    frame_at(&mut app, 1.0);
    assert_eq!(driver.requests().len(), opens + 1);
    assert_eq!(
        app.status.text(),
        Some("Audio stream stalled and could not reconnect: server gone")
    );
    app.status.clear();
    driver.fail_next_open("server gone");
    frame_at(&mut app, 4.9);
    assert_eq!(driver.requests().len(), opens + 1, "still waiting");
    frame_at(&mut app, 5.0);
    assert_eq!(driver.requests().len(), opens + 2, "retried");
    assert_eq!(app.status.text(), None, "not said again");
    frame_at(&mut app, 12.9);
    assert_eq!(driver.requests().len(), opens + 2, "the wait doubled");
}

#[test]
fn an_ordinary_stream_error_counts_and_rebuilds_nothing() {
    let (mut app, driver) = app();
    let opens = driver.requests().len();
    driver.stream_error("A buffer underrun or overrun occurred.");
    frame_at(&mut app, 0.5);
    assert_eq!(driver.requests().len(), opens);
    assert_eq!(app.status.text(), None);
    let errors = app
        .audio
        .as_ref()
        .unwrap()
        .dropouts()
        .stream_errors
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(errors, 1);
}

#[test]
fn a_lost_device_is_rebuilt_only_once_a_running_render_is_over() {
    let scratch = TestDir::new("slimphonic-device-lost-render");
    let (mut app, driver) = app();
    driver.reset_requested(OUTPUT_DEVICE_LOST);
    let audio = app.audio.as_mut().unwrap();
    let progress = audio
        .begin_render(crate::audio::RenderJob {
            start_beats: 0.0,
            end_beats: 100_000.0,
            tail: crate::audio::TailMode::Cut,
            temp_dir: crate::audio::render_temp_dir(&scratch),
            master: true,
            stems: Vec::new(),
            stems_through_master: false,
            paced_by: None,
        })
        .expect("the render starts");
    let opens = driver.requests().len();
    frame_at(&mut app, 0.5);
    frame_at(&mut app, 5.0);
    assert_eq!(
        driver.requests().len(),
        opens,
        "no rebuild during the render"
    );
    assert_eq!(app.status.text(), None);
    progress.cancel();
    app.audio.as_mut().unwrap().wait_render();
    let opens = driver.requests().len();
    frame_at(&mut app, 5.1);
    assert_eq!(
        driver.requests().len(),
        opens + 1,
        "the pending request ran"
    );
    assert_eq!(
        app.status.text(),
        Some("Audio output device was lost; reconnected to Fake device.")
    );
}
