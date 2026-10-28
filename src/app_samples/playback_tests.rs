//! A placed sample clip played by the whole app on the fake backend: the
//! drop, the decode worker and the clip player together.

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
    let loop_beats = app.loop_length_beats();
    app.audio.as_ref().unwrap().set_song_end_beats(loop_beats);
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
    app.settle_clip_audio();
    app.toggle_playback();
    let left = pump(&driver, 2 * SETTLE);
    assert_plays(&left, SETTLE, 36 * FRAMES_PER_BEAT + SETTLE);
}

/// The clip is silent while its sample decodes on the worker and then sounds from where
/// the playhead has got to, not from the clip's start.
#[test]
fn a_sample_that_lands_under_a_playing_clip_sounds_from_the_playhead() {
    let (mut app, driver, _file) = app_with_clip("decode_while_playing", 4.0);
    app.seek_transport(40.0);
    app.toggle_playback();
    let mut left = Vec::new();
    for _ in 0..4_000 {
        app.publish_clip_schedules();
        left.extend(pump(&driver, 512));
        if left.iter().any(|s| s.abs() > 0.01) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        left.iter().any(|s| s.abs() > 0.01),
        "the clip never sounded"
    );
    // Wait out the 3 ms ramp, then the output frame says where the source must be.
    let at = left.len();
    app.publish_clip_schedules();
    let more = pump(&driver, 2 * SETTLE);
    assert_plays(&more, SETTLE, 36 * FRAMES_PER_BEAT + at + SETTLE);
}

/// A 2 s clip of a 100 BPM loop under a 120 BPM song, stretched to the song: it plays
/// `2 * 100 / 120` s (1.667 s) of audio and then nothing.
#[test]
fn a_clip_stretched_to_the_song_tempo_plays_its_stretched_length() {
    let (backend, driver) = FakeBackend::new((RATE, RATE), 0);
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.set_oversampling_factor(1);
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let idx = app.add_track(InstrumentKind::Sample);
    let path = std::env::temp_dir().join(format!(
        "slimphonic_test_stretch_play_{}.wav",
        std::process::id()
    ));
    let _file = TempFile(path.clone());
    wav_writer::write_wav_f32(&path, 2, RATE, &test_signal::stereo(2 * RATE as usize)).unwrap();
    app.create_sample_instance(idx, &path, 0.0);
    app.sample_library[0].tempo_bpm = Some(100.0);
    app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::ToTempo;
    let loop_beats = app.loop_length_beats();
    app.audio.as_ref().unwrap().set_song_end_beats(loop_beats);
    app.settle_clip_audio();
    app.toggle_playback();
    let left = pump(&driver, 2 * RATE as usize);
    let end = (2.0 * 100.0 / 120.0 * f64::from(RATE)).round() as usize;
    let loud = |from: usize, to: usize| left[from..to].iter().any(|s| s.abs() > 0.01);
    assert!(
        loud(end - 4_800, end - 480),
        "still playing just before the end"
    );
    assert!(
        !loud(end + SETTLE, 2 * RATE as usize),
        "silent after the stretched end"
    );
}
