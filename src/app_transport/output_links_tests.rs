//! The once-a-second check of the main outputs' links and the Audio popup's Reconnect audio,
//! on the fake backend scripted to report its links lost.

use std::ffi::OsStr;
use std::time::Duration;

use eframe::egui;

use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::audio_backend::{OutputLinks, Relink};
use crate::{env_switch, SlimphonicApp};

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
    app.check_output_links();
}

fn linked() -> Relink {
    Relink::Linked {
        to: "system".to_string(),
    }
}

fn no_device() -> Relink {
    Relink::NotLinked {
        why: "no playback device found".to_string(),
    }
}

#[test]
fn the_link_check_runs_at_most_once_a_second() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    for (at, relinks) in [
        (10.0, 1),
        (10.5, 1),
        (10.99, 1),
        (11.0, 2),
        (11.2, 2),
        (12.5, 3),
    ] {
        frame_at(&mut app, at);
        assert_eq!(driver.relinks().len(), relinks, "at {at}");
    }
}

#[test]
fn a_lost_output_is_relinked_once_without_waiting_and_said_in_the_status_bar() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(linked());
    frame_at(&mut app, 5.0);
    assert_eq!(
        driver.relinks(),
        vec![Duration::ZERO],
        "one attempt, no wait"
    );
    assert_eq!(
        app.status.text(),
        Some("Audio output was disconnected; reconnected to system.")
    );
    app.status.clear();
    frame_at(&mut app, 6.0);
    assert_eq!(
        driver.relinks().len(),
        1,
        "linked again: nothing more to do"
    );
    assert_eq!(app.status.text(), None);
}

#[test]
fn a_loss_that_persists_is_said_once_and_retried_every_second() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    frame_at(&mut app, 1.0);
    assert_eq!(
        app.status.text(),
        Some("Audio output is disconnected; no playback device found.")
    );
    app.status.clear();
    for at in [2.0, 3.0, 4.0] {
        frame_at(&mut app, at);
    }
    assert_eq!(driver.relinks().len(), 4, "tried every second");
    assert_eq!(app.status.text(), None, "said once per loss");
}

#[test]
fn a_loss_restored_by_a_later_relink_says_it_was_reconnected() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    frame_at(&mut app, 1.0);
    driver.set_relink_result(linked());
    frame_at(&mut app, 2.0);
    assert_eq!(
        app.status.text(),
        Some("Audio output was disconnected; reconnected to system.")
    );
    // A second loss is said again.
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    frame_at(&mut app, 3.0);
    assert_eq!(
        app.status.text(),
        Some("Audio output is disconnected; no playback device found.")
    );
}

#[test]
fn an_output_relinked_from_outside_after_a_reported_loss_says_so() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    frame_at(&mut app, 1.0);
    driver.set_output_links(OutputLinks::Linked);
    frame_at(&mut app, 2.0);
    assert_eq!(app.status.text(), Some("Audio output is connected again."));
    app.status.clear();
    frame_at(&mut app, 3.0);
    assert_eq!(app.status.text(), None, "said once");
}

#[test]
fn a_backend_with_no_links_to_check_is_never_relinked() {
    let (mut app, driver) = app();
    for at in [1.0, 2.0, 3.0] {
        frame_at(&mut app, at);
    }
    assert!(driver.relinks().is_empty());
    assert_eq!(app.status.text(), None);
}

#[test]
fn reconnect_audio_relinks_a_linking_backend_with_the_bounded_wait() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Linked);
    driver.set_relink_result(linked());
    let opens = driver.requests().len();
    app.reconnect_audio();
    assert_eq!(driver.relinks(), vec![Duration::from_secs(2)]);
    assert_eq!(driver.requests().len(), opens, "no rebuild");
    assert_eq!(
        app.status.text(),
        Some("Audio output reconnected to system.")
    );
}

#[test]
fn reconnect_audio_rebuilds_the_stream_on_a_device_backend() {
    let (mut app, driver) = app();
    let opens = driver.requests().len();
    app.reconnect_audio();
    assert_eq!(driver.requests().len(), opens + 1, "one new stream");
    assert!(driver.has_stream());
    assert_eq!(app.status.text(), Some("Audio output reconnected."));
}

#[test]
fn reconnect_audio_with_no_target_reports_the_reason() {
    let (mut app, driver) = app();
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    app.reconnect_audio();
    assert_eq!(
        app.status.text(),
        Some("Could not reconnect the audio output: no playback device found.")
    );
}

fn switch(text: &str) -> Result<bool, String> {
    env_switch::parse(Some(OsStr::new(text)))
}

#[test]
fn the_auto_reconnect_switch_is_on_when_unset_or_empty() {
    assert_eq!(env_switch::parse(None), Ok(true));
    assert_eq!(switch(""), Ok(true));
}

#[test]
fn each_on_spelling_of_the_switch_is_on_in_any_case() {
    for text in ["1", "true", "TRUE", "True", "on", "On", "yes", "YeS"] {
        assert_eq!(switch(text), Ok(true), "{text}");
    }
}

#[test]
fn each_off_spelling_of_the_switch_is_off_in_any_case() {
    for text in ["0", "false", "FALSE", "fAlse", "off", "OFF", "no", "No"] {
        assert_eq!(switch(text), Ok(false), "{text}");
    }
}

#[test]
fn an_unknown_switch_value_is_refused_by_name() {
    assert_eq!(switch("maybe"), Err("maybe".to_string()));
    assert_eq!(switch("2"), Err("2".to_string()));
}

const RECONNECT_OFF: &str =
    "Audio output is disconnected; automatic reconnect is off (Settings > Audio… > Reconnect audio).";

#[test]
fn with_auto_reconnect_off_a_lost_output_is_said_once_and_never_relinked() {
    let (mut app, driver) = app();
    app.perf.jack_auto_reconnect = false;
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(linked());
    frame_at(&mut app, 1.0);
    assert_eq!(app.status.text(), Some(RECONNECT_OFF));
    app.status.clear();
    for at in 2..=30 {
        frame_at(&mut app, at as f64);
    }
    assert!(driver.relinks().is_empty(), "never relinked");
    assert_eq!(app.status.text(), None, "said once per loss");
}

#[test]
fn with_auto_reconnect_off_links_restored_from_outside_are_still_reported() {
    let (mut app, driver) = app();
    app.perf.jack_auto_reconnect = false;
    driver.set_output_links(OutputLinks::Lost);
    frame_at(&mut app, 1.0);
    driver.set_output_links(OutputLinks::Linked);
    frame_at(&mut app, 2.0);
    assert_eq!(app.status.text(), Some("Audio output is connected again."));
    // A second loss is said again.
    driver.set_output_links(OutputLinks::Lost);
    frame_at(&mut app, 3.0);
    assert_eq!(app.status.text(), Some(RECONNECT_OFF));
    assert!(driver.relinks().is_empty());
}

#[test]
fn with_auto_reconnect_off_reconnect_audio_still_relinks() {
    let (mut app, driver) = app();
    app.perf.jack_auto_reconnect = false;
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(linked());
    frame_at(&mut app, 1.0);
    app.status.clear();
    app.reconnect_audio();
    assert_eq!(driver.relinks(), vec![Duration::from_secs(2)]);
    assert_eq!(
        app.status.text(),
        Some("Audio output reconnected to system.")
    );
}

#[test]
fn with_auto_reconnect_on_a_lost_output_is_relinked_each_second_as_before() {
    let (mut app, driver) = app();
    assert!(app.perf.jack_auto_reconnect, "on is the default");
    app.perf.jack_auto_reconnect = true;
    driver.set_output_links(OutputLinks::Lost);
    driver.set_relink_result(no_device());
    frame_at(&mut app, 1.0);
    assert_eq!(
        app.status.text(),
        Some("Audio output is disconnected; no playback device found.")
    );
    frame_at(&mut app, 2.0);
    assert_eq!(driver.relinks(), vec![Duration::ZERO, Duration::ZERO]);
}
