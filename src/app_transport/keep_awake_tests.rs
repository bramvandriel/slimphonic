//! The per-frame suspend hold: which of playing, recording and exporting asks, with which
//! reason, and only on a change; on the fake backend with a recording fake lock.

use eframe::egui;

use super::keep_awake_reason;
use crate::audio_backend::fake::FakeBackend;
use crate::platform::suspend::tests::FakeLock;
use crate::platform::suspend::SuspendInhibitor;
use crate::SlimphonicApp;

fn app_with(lock: &FakeLock) -> SlimphonicApp {
    let (backend, _driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    app.perf.keep_awake = SuspendInhibitor::new(Box::new(lock.clone()));
    app
}

/// The frames' part of it: the engine's playing flag read back, then the hold.
fn frames(app: &mut SlimphonicApp, n: usize) {
    for _ in 0..n {
        app.playing = app.audio.as_ref().unwrap().is_playing();
        app.keep_system_awake();
    }
    app.perf.keep_awake.settle();
}

#[test]
fn nothing_is_asked_while_stopped() {
    let lock = FakeLock::default();
    let mut app = app_with(&lock);
    frames(&mut app, 10);
    assert!(lock.calls().is_empty());
}

#[test]
fn playing_asks_once_with_playing_and_stopping_releases_once() {
    let lock = FakeLock::default();
    let mut app = app_with(&lock);
    app.begin_playing();
    frames(&mut app, 200);
    assert_eq!(lock.calls(), ["take Playing"], "many frames, one request");
    app.stop_all();
    frames(&mut app, 200);
    assert_eq!(lock.calls(), ["take Playing", "release"]);
}

#[test]
fn a_failing_lock_is_logged_once_and_playback_goes_on() {
    let lock = FakeLock::failing("fake");
    let mut app = app_with(&lock);
    app.begin_playing();
    frames(&mut app, 3);
    app.stop_all();
    frames(&mut app, 3);
    app.begin_playing();
    frames(&mut app, 3);
    assert!(app.playing && app.audio.as_ref().unwrap().is_playing());
    assert_eq!(app.perf.keep_awake.settle(), 1, "one log line");
    assert_eq!(lock.calls(), ["take Playing", "take Playing"]);
}

#[test]
fn recording_asks_with_recording_even_while_playing() {
    assert_eq!(keep_awake_reason(true, true, false), Some("Recording"));
    assert_eq!(keep_awake_reason(false, true, true), Some("Recording"));
    let lock = FakeLock::default();
    let mut inhibitor = SuspendInhibitor::new(Box::new(lock.clone()));
    let reason = keep_awake_reason(true, true, false);
    inhibitor.set(reason.is_some(), reason.unwrap_or_default());
    inhibitor.settle();
    assert_eq!(lock.calls(), ["take Recording"]);
}

#[test]
fn an_export_asks_with_exporting_and_releases_when_it_ends() {
    let lock = FakeLock::default();
    let mut inhibitor = SuspendInhibitor::new(Box::new(lock.clone()));
    // A render: the transport is not playing; then the output stage; then done.
    for exporting in [true, true, true, false, false] {
        let reason = keep_awake_reason(false, false, exporting);
        inhibitor.set(reason.is_some(), reason.unwrap_or_default());
    }
    inhibitor.settle();
    assert_eq!(lock.calls(), ["take Exporting", "release"]);
}

#[test]
fn nothing_running_needs_no_hold() {
    assert_eq!(keep_awake_reason(false, false, false), None);
    assert_eq!(keep_awake_reason(true, false, false), Some("Playing"));
    assert_eq!(keep_awake_reason(true, false, true), Some("Exporting"));
}

/// Removes the render's folder however the test ends.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_running_export_holds_the_system_awake_until_it_ends() {
    use crate::ui::export_ui::{ExportDialog, RenderRun, Stage};
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "slimphonic-keep-awake-export-{}",
        std::process::id()
    )));
    let lock = FakeLock::default();
    let mut app = app_with(&lock);
    let progress = app
        .audio
        .as_mut()
        .unwrap()
        .begin_render(crate::audio::RenderJob {
            start_beats: 0.0,
            end_beats: 100_000.0,
            tail: crate::audio::TailMode::Cut,
            temp_dir: crate::audio::render_temp_dir(&scratch.0),
            master: true,
            stems: Vec::new(),
            stems_through_master: false,
            paced_by: None,
        })
        .expect("the render starts");
    let mut dlg = ExportDialog::new(&Default::default(), &app.export_context());
    dlg.stage = Stage::Rendering(RenderRun {
        progress,
        start_beats: 0.0,
        request: crate::export_pipeline::ExportRequest {
            formats: Vec::new(),
            sample_rate: 48_000,
            dither: crate::export_pipeline::DitherMode::Off,
            normalise: crate::export_pipeline::Normalise::Off,
            tags: Default::default(),
            out_dir: scratch.0.clone(),
            name: "x".to_string(),
            master: true,
            stems: Vec::new(),
        },
        offline_plugins: false,
        cancelling: false,
        pass: None,
    });
    app.export_dialog = Some(dlg);
    frames(&mut app, 5);
    assert_eq!(lock.calls(), ["take Exporting"]);
    assert!(app.abandon_export(), "the render ends");
    frames(&mut app, 5);
    assert_eq!(lock.calls(), ["take Exporting", "release"]);
}
