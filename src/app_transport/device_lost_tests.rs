//! The watchdog's rebuild after a backend reports its output device gone, on the fake backend.

use eframe::egui;
use test_tmp::TestDir;

use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::audio_backend::{BackendId, OUTPUT_DEVICE_LOST};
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
fn a_rebuild_that_keeps_failing_is_said_once_and_retried_with_the_back_off() {
    for (reason, said) in [
        (
            OUTPUT_DEVICE_LOST,
            "Audio output device was lost; no output device found.",
        ),
        (
            "server reset",
            "Audio stream stalled and could not reconnect: server gone",
        ),
    ] {
        let (mut app, driver) = app();
        let opens = driver.requests().len();
        let tries = || driver.requests().len() - opens;
        driver.fail_next_open("server gone");
        driver.reset_requested(reason);
        frame_at(&mut app, 1.0);
        assert_eq!(tries(), 1, "{reason}: one try");
        assert!(!driver.has_stream(), "{reason}: no device yet");
        assert_eq!(app.status.text(), Some(said), "{reason}: said");
        app.status.clear();
        // One failure: the next try waits 4 s, the one after that 8 s.
        driver.fail_next_open("server gone");
        frame_at(&mut app, 4.9);
        assert_eq!(tries(), 1, "{reason}: still waiting");
        frame_at(&mut app, 5.0);
        assert_eq!(tries(), 2, "{reason}: retried");
        assert_eq!(app.status.text(), None, "{reason}: not said again");
        frame_at(&mut app, 12.9);
        assert_eq!(tries(), 2, "{reason}: the wait doubled");
        frame_at(&mut app, 13.0);
        assert_eq!(tries(), 3, "{reason}: retried");
        assert!(driver.has_stream(), "{reason}: a device is back");
        if reason == OUTPUT_DEVICE_LOST {
            assert_eq!(
                app.status.text(),
                Some("Audio output device was lost; reconnected to Fake device.")
            );
        }
    }
}

fn app_on_drivers(picked: Option<&str>) -> (SlimphonicApp, FakeDriver, FakeDriver) {
    let (backend, driver, system) = FakeBackend::windows(&["Alpha", "Beta"], picked);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    (app, driver, system)
}

#[test]
fn a_start_says_why_the_picked_driver_does_not_play_or_that_one_could_be_picked() {
    crate::settings::with_temp_config_home(|| {
        let hint = "A low-latency driver is installed (Alpha). Pick it in Settings > Audio… for \
                    lower latency and recording.";
        let gone = format!(
            "Fell back to {}: Gone could not be opened (not installed).",
            BackendId::Cpal.name()
        );
        for (picked, said) in [
            (None, Some(hint)),
            (Some("Alpha"), None),
            (Some("Gone"), Some(gone.as_str())),
        ] {
            let (app, ..) = app_on_drivers(picked);
            assert_eq!(app.status.text(), said, "{picked:?}");
        }
    });
}

#[test]
fn a_drivers_own_reset_reopens_it_until_it_asks_too_often_or_stalls() {
    crate::settings::with_temp_config_home(|| {
        let asked = "Alpha asked to be restarted.";
        let fell_back = |why| format!("Fell back to {}: {why}", BackendId::Cpal.name());
        // Resets at 0.1 s, 0.2 s ...; the last one is far enough from the first or not.
        for (last_at, lost) in [(0.4, true), (10.15, false)] {
            let (mut app, driver, system) = app_on_drivers(Some("Alpha"));
            for at in [0.1, 0.2, 0.3, last_at] {
                app.status.clear();
                let opens = driver.requests().len();
                driver.reset_requested(asked);
                frame_at(&mut app, at);
                if at < last_at || !lost {
                    let requests = driver.requests();
                    assert_eq!(requests.len(), opens + 1, "one rebuild at {at}");
                    assert_eq!(requests[opens].sample_rate, 0, "at the driver's rate");
                    assert_eq!(app.status.text(), Some(asked));
                }
            }
            assert_eq!(system.has_stream(), lost, "the last reset at {last_at}");
            if lost {
                let said = fell_back("Alpha asked to be restarted too often.");
                assert_eq!(app.status.text(), Some(said.as_str()));
            }
        }
        // It comes back at a size of its own, and opening it takes a while, which is no stall.
        crate::settings::save_driver_buffer("Alpha".to_string(), Some(256)).unwrap();
        let (mut app, driver, system) = app_on_drivers(Some("Alpha"));
        driver.set_only_size(512);
        driver.on_open(|| std::thread::sleep(std::time::Duration::from_millis(200)));
        driver.reset_requested(asked);
        frame_at(&mut app, 0.0);
        assert_eq!(crate::settings::load_driver_buffer("Alpha"), Some(512));
        frame_at(&mut app, 2.1);
        assert!(driver.has_stream(), "a slow open");
        frame_at(&mut app, 4.0);
        assert!(system.has_stream() && !driver.has_stream(), "a stall");
        let said = fell_back("Alpha stopped responding.");
        assert_eq!(app.status.text(), Some(said.as_str()));
        let audio = app.audio.as_ref().unwrap();
        assert_eq!(audio.picked_driver().as_deref(), Some("Alpha"), "kept");
    });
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
