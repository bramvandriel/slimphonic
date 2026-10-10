//! A placed sample clip played by the whole app on the fake backend: the
//! drop, the hidden Sampler's load and the engine together.

use super::*;
use crate::audio::test_signal;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};

const RATE: u32 = 48_000;
/// Frames per beat at the default 120 BPM.
const FRAMES_PER_BEAT: usize = 24_000;
/// Past the Sampler's attack and any ended voice's release.
const SETTLE: usize = 4_096;

/// An app on the fake backend with one Samples track holding a minute of
/// the test signal, placed at `start_beat`, with the loop over the song
/// as `update()` sets it. The file stays until `TempFile` drops.
fn app_with_clip(name: &str, start_beat: f32) -> (SlimphonicApp, FakeDriver, TempFile) {
    let (backend, driver) = FakeBackend::new((RATE, RATE), 0);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.set_oversampling_factor(1);
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(InstrumentKind::Sample);
    let path =
        std::env::temp_dir().join(format!("slimphonic_test_{name}_{}.wav", std::process::id()));
    let samples = test_signal::stereo(60 * RATE as usize);
    wav_writer::write_wav_f32(&path, 2, RATE, &samples).unwrap();
    app.create_sample_instance(idx, &path, start_beat);
    let loop_beats = app.loop_length_bars() * app.time_sig_num as f32;
    app.audio
        .as_ref()
        .unwrap()
        .set_loop_length_beats(loop_beats);
    (app, driver, TempFile(path))
}

struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// `frames` output frames of the left channel.
fn pump(driver: &FakeDriver, frames: usize) -> Vec<f32> {
    let mut left = Vec::with_capacity(frames);
    while left.len() < frames {
        assert!(driver.pump(512));
        left.extend(driver.output().chunks(2).map(|f| f[0]));
    }
    left
}

/// Asserts `left[at..]` plays the sample from its frame `expected`.
fn assert_plays(left: &[f32], at: usize, expected: usize) {
    let heard = test_signal::locate(&left[at..at + 256], expected, 3_000)
        .unwrap_or_else(|| panic!("silent at output frame {at}"));
    assert!(
        heard.abs_diff(expected) <= 1,
        "output frame {at} plays sample frame {heard}, expected {expected}"
    );
}

#[test]
fn play_from_inside_a_sample_clip_sounds_from_there() {
    let (mut app, driver, _file) = app_with_clip("mid_clip_play", 4.0);
    // 36 beats into the 120-beat clip.
    app.seek_transport(40.0);
    app.publish_sample_notes();
    app.toggle_playback();
    let left = pump(&driver, 2 * SETTLE);
    assert_plays(&left, SETTLE, 36 * FRAMES_PER_BEAT + SETTLE);
}

/// The clip sounding on another sample when its own loads (here the
/// Sampler's editor was open, which holds auto-loading off): the load
/// used to drop that voice, leaving the clip silent until its start came
/// round again.
#[test]
fn a_sample_loaded_under_a_sounding_clip_plays_from_the_playhead() {
    let (mut app, driver, _file) = app_with_clip("load_while_sounding", 4.0);
    let idx = app.tracks.len() - 1;
    app.tracks[idx].show_editor = true;
    app.seek_transport(40.0);
    app.publish_sample_notes();
    app.toggle_playback();
    let before_load = 2_048;
    let left = pump(&driver, before_load);
    assert!(
        left.iter().any(|s| s.abs() > 0.01),
        "the clip sounds on the old sample"
    );
    app.tracks[idx].show_editor = false;
    app.publish_sample_notes();
    let left = pump(&driver, 2 * SETTLE);
    assert_plays(&left, SETTLE, 36 * FRAMES_PER_BEAT + before_load + SETTLE);
}
