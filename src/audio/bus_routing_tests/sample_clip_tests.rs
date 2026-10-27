//! Sample clips through the real bundled Sampler: wherever playback
//! enters a clip (a start, a seek, a loop wrap, a new sample under it),
//! the clip sounds from the matching frame of its sample, as a MIDI note
//! under the playhead does.

use super::*;
use crate::audio::test_signal;

/// Frames per beat at 120 BPM and 48 kHz.
const FRAMES_PER_BEAT: usize = 24_000;
/// The test sample's length: 12 beats at 120 BPM.
pub(super) const SAMPLE_FRAMES: usize = 12 * FRAMES_PER_BEAT;
/// Past the Sampler's attack, before reading the output back.
const SETTLE: usize = 1_024;
/// Past the release tail of a voice a restart ended (50 ms).
const RELEASED: usize = 3_000;
/// How much output each check reads back.
const WINDOW: usize = 256;

pub(super) fn sampler_track() -> Arc<TrackHandle> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_sampler/sampler.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Sampler");
    let (sampler, _) =
        crate::clap_host::instantiate_instrument(&info, 48_000, crate::effects::MAX_BLOCK_FRAMES)
            .expect("loads");
    let track = TrackHandle::new(1);
    track.set_instrument(Some(sampler));
    track.set_routes_to_master(true);
    load(&track, 0);
    track
}

/// Loads the test signal from its frame `skip` on as the track's sample.
fn load(track: &TrackHandle, skip: usize) {
    let samples = test_signal::stereo(skip + SAMPLE_FRAMES).split_off(skip * 2);
    assert!(track.instrument_load_sample(Arc::new(AudioBuffer {
        samples,
        frames: SAMPLE_FRAMES,
    })));
}

/// One clip at `start_beat`, its window `trim_start_beats` into the
/// sample, the sample 12 beats long at the tempo it was dropped at.
pub(super) fn place(
    track: &TrackHandle,
    start_beat: f32,
    length_beats: f32,
    trim_start_beats: f32,
) {
    track.set_sample_notes(vec![PlacedSampleNote {
        start_beat,
        length_beats,
        trim_start_beats,
        natural_length_beats: (SAMPLE_FRAMES / FRAMES_PER_BEAT) as f32,
    }]);
}

fn harness(track: Arc<TrackHandle>, loop_beats: f32) -> MixHarness {
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(loop_beats);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// `frames` frames of the left channel, in blocks of 256 as the harness
/// renders them (the callback advances the playhead itself).
fn render_left(harness: &MixHarness, frames: usize) -> Vec<f32> {
    let mut left = Vec::with_capacity(frames);
    while left.len() < frames {
        let n = (frames - left.len()).min(256);
        left.extend(harness.render_frames(n).chunks(2).map(|f| f[0]));
    }
    left
}

/// Asserts output frame `at` of `left` plays sample frame `expected`
/// (within a frame), `skip` being where the loaded copy starts.
fn assert_plays(left: &[f32], at: usize, expected: usize, skip: usize, what: &str) {
    let heard = test_signal::locate(&left[at..at + WINDOW], skip + expected, 3_000)
        .unwrap_or_else(|| panic!("{what}: silent at output frame {at}"));
    assert!(
        heard.abs_diff(skip + expected) <= 1,
        "{what}: output frame {at} plays sample frame {}, expected {expected}",
        heard as i64 - skip as i64
    );
}

#[test]
fn starting_playback_inside_a_sample_clip_plays_it_from_there() {
    let track = sampler_track();
    place(&track, 4.0, 12.0, 0.0);
    let harness = harness(track, 32.0);
    let into = 30_000;
    harness
        .playhead_samples
        .store((4 * FRAMES_PER_BEAT + into) as u64, Ordering::Relaxed);
    let left = render_left(&harness, 4_096);
    assert_plays(&left, SETTLE, into + SETTLE, 0, "start mid-clip");
    assert_plays(&left, 3_000, into + 3_000, 0, "start mid-clip, later");
}

#[test]
fn starting_inside_a_trimmed_clip_adds_its_trim() {
    let track = sampler_track();
    // The clip's window starts one beat into the sample.
    place(&track, 4.0, 11.0, 1.0);
    let harness = harness(track, 32.0);
    let into = 10_000;
    harness
        .playhead_samples
        .store((4 * FRAMES_PER_BEAT + into) as u64, Ordering::Relaxed);
    let left = render_left(&harness, 2_048);
    assert_plays(
        &left,
        SETTLE,
        FRAMES_PER_BEAT + into + SETTLE,
        0,
        "start mid trimmed clip",
    );
}

/// The sample plays in real time whatever the tempo, so the frame a
/// mid-clip start reaches is the time since the clip's start, not a share
/// of its length in beats at the tempo it was dropped at (120 BPM here).
#[test]
fn a_mid_clip_start_at_another_tempo_lands_where_playing_through_would() {
    let track = sampler_track();
    place(&track, 4.0, 12.0, 0.0);
    let harness = harness(track, 32.0);
    harness.tempo_bpm.set(90.0);
    // 3 beats into the clip at 90 BPM: 2 seconds.
    harness
        .playhead_samples
        .store((7 * 32_000) as u64, Ordering::Relaxed);
    let left = render_left(&harness, 2_048);
    assert_plays(
        &left,
        SETTLE,
        96_000 + SETTLE,
        0,
        "start mid-clip at 90 BPM",
    );
}

#[test]
fn a_seek_into_a_sample_clip_plays_it_from_there() {
    let track = sampler_track();
    place(&track, 4.0, 12.0, 0.0);
    let harness = harness(track, 32.0);
    // Playing before the clip, then a seek 1.5 beats into it.
    render_left(&harness, 1_024);
    harness.post_seek(5.5);
    let left = render_left(&harness, 2_048);
    let into = 3 * FRAMES_PER_BEAT / 2;
    assert_plays(&left, SETTLE, into + SETTLE, 0, "seek mid-clip");
}

#[test]
fn a_seek_within_a_sounding_clip_moves_its_playback() {
    let track = sampler_track();
    place(&track, 0.0, 12.0, 0.0);
    let harness = harness(track, 32.0);
    render_left(&harness, 4_096);
    harness.post_seek(6.0);
    let left = render_left(&harness, 4_096);
    assert_plays(
        &left,
        RELEASED,
        6 * FRAMES_PER_BEAT + RELEASED,
        0,
        "seek forward inside the clip",
    );
    harness.post_seek(2.0);
    let left = render_left(&harness, 4_096);
    assert_plays(
        &left,
        RELEASED,
        2 * FRAMES_PER_BEAT + RELEASED,
        0,
        "seek back inside the clip",
    );
}

/// The loop wraps to beat 0, so a clip there restarts from its own start
/// while the same clip still sounds from the end of the pass before.
#[test]
fn a_loop_wrap_restarts_a_sounding_clip_from_its_start() {
    let track = sampler_track();
    place(&track, 0.0, 8.0, 0.5);
    let harness = harness(track, 8.0);
    let before_wrap = 2_000;
    harness.playhead_samples.store(
        (8 * FRAMES_PER_BEAT - SETTLE - before_wrap) as u64,
        Ordering::Relaxed,
    );
    let left = render_left(&harness, SETTLE + before_wrap + RELEASED + SETTLE);
    let trim = FRAMES_PER_BEAT / 2;
    assert_plays(
        &left,
        SETTLE,
        trim + 8 * FRAMES_PER_BEAT - before_wrap,
        0,
        "before the wrap",
    );
    assert_plays(
        &left,
        SETTLE + before_wrap + RELEASED,
        trim + RELEASED,
        0,
        "after the wrap",
    );
}

/// A loop range starting inside a clip: every wrap chases the clip, which
/// sounds from the range start's frame of its sample.
#[test]
fn a_wrap_to_a_range_start_inside_a_clip_plays_it_from_there() {
    let track = sampler_track();
    place(&track, 4.0, 12.0, 0.5);
    let harness = harness(track, 32.0);
    harness.loop_range.store(6.0, 8.0);
    let before_wrap = 2_000;
    harness.playhead_samples.store(
        (8 * FRAMES_PER_BEAT - SETTLE - before_wrap) as u64,
        Ordering::Relaxed,
    );
    let left = render_left(&harness, SETTLE + before_wrap + RELEASED + SETTLE);
    let trim = FRAMES_PER_BEAT / 2;
    assert_plays(
        &left,
        SETTLE,
        trim + 4 * FRAMES_PER_BEAT - before_wrap,
        0,
        "before the wrap",
    );
    // The range starts two beats into the clip.
    assert_plays(
        &left,
        SETTLE + before_wrap + RELEASED,
        trim + 2 * FRAMES_PER_BEAT + RELEASED,
        0,
        "after the wrap",
    );
}

/// The hidden Sampler drops its voices with its old sample: a clip
/// sounding when a new sample loads restarts on it, at the frame the
/// playhead has reached.
#[test]
fn a_new_sample_under_a_sounding_clip_plays_from_the_playhead() {
    let track = sampler_track();
    place(&track, 0.0, 12.0, 0.0);
    let harness = harness(track.clone(), 32.0);
    render_left(&harness, 8_192);
    let skip = 100_000;
    load(&track, skip);
    let left = render_left(&harness, 4_096);
    assert_plays(&left, RELEASED, 8_192 + RELEASED, skip, "after the reload");
}
