//! The clip player (`clip_player.rs`) inside `render_track`: a Sample or Recording track's
//! clips played from a published schedule. 120 BPM at 48 kHz: one beat is 24 000 frames.
//! Wherever a test compares samples it reads the track's sidechain tap (its own signal,
//! unity gain, no chain) and skips the 3 ms ramp that follows a start, seek or wrap.

use super::graph_fixture::{build, Fnv, Rng};
use super::*;
use crate::audio::clip_player::{ClipSchedule, ScheduledClip, Swap};
use crate::audio::FrozenAudio;
use crate::clip_mix::{self, ClipFade, ClipInput, MixSettings};

const BEAT: u64 = 24_000;
const BLOCK: usize = 256;
/// The discontinuity ramp: 3 ms.
const RAMP: usize = 144;

/// Frame `n` holds `(n + 1) * 5e-6` on both channels: every frame is told apart.
pub(super) fn ramp(frames: usize) -> Arc<AudioBuffer> {
    let samples = (0..frames)
        .flat_map(|n| {
            let v = (n + 1) as f32 * 5e-6;
            [v, v]
        })
        .collect();
    Arc::new(AudioBuffer { samples, frames })
}

pub(super) fn constant(frames: usize, level: f32) -> Arc<AudioBuffer> {
    Arc::new(AudioBuffer {
        samples: vec![level; frames * 2],
        frames,
    })
}

pub(super) fn input(
    id: u64,
    start_beat: f64,
    length_beats: f64,
    buffer: &AudioBuffer,
) -> ClipInput {
    ClipInput {
        id,
        start_beat,
        length_beats,
        trim_beats: 0.0,
        source_secs: buffer.frames as f64 / 48_000.0,
        fade_in: ClipFade::default(),
        fade_out: ClipFade::default(),
        gain_db: 0.0,
    }
}

pub(super) fn schedule_at(
    tempo: f64,
    declick: bool,
    clips: &[(ClipInput, Arc<AudioBuffer>)],
) -> ClipSchedule {
    schedule_on(&crate::tempo_map::TempoMap::flat(tempo), declick, clips)
}

/// The schedule the GUI would publish for `map`.
pub(super) fn schedule_on(
    map: &crate::tempo_map::TempoMap,
    declick: bool,
    clips: &[(ClipInput, Arc<AudioBuffer>)],
) -> ClipSchedule {
    let inputs: Vec<ClipInput> = clips.iter().map(|(input, _)| *input).collect();
    let resolved = clip_mix::resolve_clips(
        &inputs,
        &MixSettings {
            map,
            rate: 48_000,
            declick,
        },
    );
    ClipSchedule {
        rate: 48_000,
        map_generation: 0,
        clips: resolved
            .into_iter()
            .map(|clip| ScheduledClip {
                buffer: Some(clips[clip.input_index].1.clone()),
                reversed: false,
                swap: None,
                clip,
            })
            .collect(),
    }
}

fn schedule(declick: bool, clips: &[(ClipInput, Arc<AudioBuffer>)]) -> ClipSchedule {
    schedule_at(120.0, declick, clips)
}

pub(super) fn track_with(schedule: ClipSchedule) -> Arc<TrackHandle> {
    let track = TrackHandle::new(1);
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    track.set_clip_schedule(schedule);
    track
}

fn playing_at(track: &Arc<TrackHandle>, playhead: u64) -> MixHarness {
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(32.0);
    harness.playhead_samples.store(playhead, Ordering::Relaxed);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// The left channel of the track's own signal for the next block of `frames` frames.
fn block_left(harness: &MixHarness, track: &TrackHandle, frames: usize) -> Vec<f32> {
    harness.render_frames(frames);
    track
        .sidechain_tap
        .contents()
        .chunks(2)
        .map(|f| f[0])
        .collect()
}

/// What the clips give at song frame `song`, left channel, by the reference law.
fn expected_left(schedule: &ClipSchedule, song: i64) -> f32 {
    let clips: Vec<_> = schedule.clips.iter().map(|c| c.clip.clone()).collect();
    clip_mix::weights_at(&clips, song)
        .iter()
        .zip(&schedule.clips)
        .map(|(w, c)| {
            let rel = song - c.clip.start_frame;
            let src = (c.clip.source_offset_frames + rel) as usize;
            let buffer = c.buffer.as_ref().unwrap();
            if rel < 0 || src >= buffer.frames {
                return 0.0;
            }
            w * c.clip.gain * buffer.samples[src * 2]
        })
        .sum()
}

/// Asserts `left[skip..]` (a block starting at song frame `from`) is the reference.
fn assert_reference(schedule: &ClipSchedule, left: &[f32], from: i64, skip: usize, what: &str) {
    for (f, &got) in left.iter().enumerate().skip(skip) {
        let want = expected_left(schedule, from + f as i64);
        assert!(
            (got - want).abs() < 2e-6,
            "{what}: frame {f} (song {}) is {got}, expected {want}",
            from + f as i64
        );
    }
}

#[test]
fn a_cropped_clip_stops_exactly_at_its_visible_end() {
    let buffer = constant(200_000, 0.5);
    // Half a beat: 12 000 frames, in a source far longer.
    let track = track_with(schedule(false, &[(input(1, 0.0, 0.5, &buffer), buffer)]));
    let harness = playing_at(&track, 0);
    let mut left = Vec::new();
    while left.len() < 12_800 {
        left.extend(block_left(&harness, &track, BLOCK));
    }
    assert_eq!(left[RAMP], 0.5);
    assert_eq!(left[11_999], 0.5, "the last visible frame sounds");
    assert!(
        left[12_000..].iter().all(|&s| s == 0.0),
        "and nothing after it"
    );
}

/// A schedule whose one clip was edited after resolving, as a corrupt file could leave it.
fn corrupted(edit: impl FnOnce(&mut clip_mix::ResolvedClip)) -> ClipSchedule {
    let buffer = constant(50_000, 0.5);
    let mut schedule = schedule(false, &[(input(1, 0.0, 1.0, &buffer), buffer)]);
    edit(&mut schedule.clips[0].clip);
    schedule
}

#[test]
fn a_huge_placement_cannot_overflow_the_clip_player() {
    // Debug builds panic on i64 overflow; without the guard these overflow.
    let edits: [fn(&mut clip_mix::ResolvedClip); 4] = [
        |c| {
            c.len_frames = i64::MAX;
            c.start_frame = i64::MIN / 2;
        },
        |c| c.start_frame = i64::MAX - 10,
        |c| {
            c.len_frames = i64::MAX;
            c.start_frame = 0;
            c.source_offset_frames = i64::MAX;
        },
        |c| {
            c.len_frames = i64::MIN;
            c.start_frame = i64::MIN;
        },
    ];
    for edit in edits {
        let track = track_with(corrupted(edit));
        let harness = playing_at(&track, 0);
        for _ in 0..4 {
            harness.render_frames(BLOCK);
        }
    }
    // Off the resolved tempo the player rebuilds start and end from beats.
    let mut off_tempo = corrupted(|c| {
        c.start_beat = -1e300;
        c.end_beat = 1e300;
    });
    off_tempo.map_generation = 1;
    let track = track_with(off_tempo);
    let harness = playing_at(&track, 0);
    harness.render_frames(BLOCK);
}

#[test]
fn in_range_clips_play_bit_identically() {
    // A clip placed and trimmed well inside the bound is played exactly by the reference law.
    let buffer = ramp(100_000);
    let mut clip = input(1, 1.0, 2.0, &buffer);
    clip.trim_beats = 0.5;
    let schedule = schedule(false, &[(clip, buffer)]);
    let track = track_with(schedule.clone());
    let harness = playing_at(&track, BEAT - 600);
    let left = block_left(&harness, &track, 4_096);
    assert_reference(&schedule, &left, BEAT as i64 - 600, RAMP, "in range");
}

#[test]
fn a_trimmed_start_begins_at_the_trim() {
    let buffer = ramp(100_000);
    let mut clip = input(1, 0.0, 2.0, &buffer);
    clip.trim_beats = 1.0;
    let track = track_with(schedule(false, &[(clip, buffer.clone())]));
    let harness = playing_at(&track, 0);
    let left = block_left(&harness, &track, 1_024);
    let at = 600;
    assert!(
        (left[at] - buffer.samples[(BEAT as usize + at) * 2]).abs() < 1e-7,
        "frame {at} plays the source from the trim on"
    );
}

#[test]
fn a_start_a_seek_and_a_loop_wrap_inside_a_crossfade_are_exact_after_the_ramp() {
    let (a, b) = (ramp(300_000), constant(300_000, 0.25));
    // B enters over A's last two beats: a quarter of the shorter clip, beat 6 to 7, is the
    // crossfade.
    let set = schedule(
        true,
        &[(input(1, 0.0, 8.0, &a), a), (input(2, 6.0, 4.0, &b), b)],
    );
    let mid = 6 * BEAT + BEAT / 2;
    let track = track_with(set.clone());

    // A start in the middle of the crossfade.
    let harness = playing_at(&track, mid);
    for block in 0..2 {
        let left = block_left(&harness, &track, BLOCK);
        let from = (mid + block * BLOCK as u64) as i64;
        assert_reference(
            &set,
            &left,
            from,
            if block == 0 { RAMP } else { 0 },
            "start",
        );
    }
    // A seek into it.
    harness.post_seek(6.5);
    let left = block_left(&harness, &track, BLOCK);
    assert_reference(&set, &left, (6 * BEAT + BEAT / 2) as i64, RAMP, "seek");
    let left = block_left(&harness, &track, BLOCK);
    assert_reference(
        &set,
        &left,
        (6 * BEAT + BEAT / 2) as i64 + BLOCK as i64,
        0,
        "after seek",
    );

    // A wrap at the end of a loop whose last frames are inside the crossfade.
    let track = track_with(set.clone());
    let harness = playing_at(&track, mid - 300);
    harness.loop_range.store(6.0, 6.5);
    let left = block_left(&harness, &track, BLOCK);
    assert_reference(&set, &left, (mid - 300) as i64, RAMP, "before the wrap");
    let left = block_left(&harness, &track, BLOCK);
    let wrap = 44;
    let before = (mid - 300 + BLOCK as u64) as i64;
    assert_reference(&set, &left[..wrap], before, 0, "up to the wrap");
    assert_reference(&set, &left[wrap..], 6 * BEAT as i64, RAMP, "after the wrap");
}

/// `render_clips` over `frames` from `from`, the left channel.
fn rendered_left(set: &ClipSchedule, from: u64, frames: usize) -> Vec<f32> {
    let map = crate::tempo_map::TempoMap::flat(120.0);
    let both = clip_player::render_clips(
        set,
        &map,
        48_000,
        from as i64,
        frames,
        clip_player::Start::Steady,
    );
    assert_eq!(both.len(), frames * 2);
    both.chunks(2).map(|f| f[0]).collect()
}

#[test]
fn render_clips_equals_the_engines_own_tap_through_gains_and_a_crossfade() {
    let (a, b) = (ramp(300_000), constant(300_000, 0.25));
    let mut set = schedule(
        true,
        &[(input(1, 0.0, 8.0, &a), a), (input(2, 6.0, 4.0, &b), b)],
    );
    set.clips[0].clip.gain = 0.7;
    set.clips[1].clip.gain = 1.3;
    let track = track_with(set.clone());
    let span = 6 * BEAT + BEAT / 2;
    let harness = playing_at(&track, span - BLOCK as u64);
    // The first block is the start-up ramp; the second starts at the span.
    block_left(&harness, &track, BLOCK);
    let engine = block_left(&harness, &track, 3 * BLOCK);
    let joined = rendered_left(&set, span, 3 * BLOCK);
    assert!(engine.iter().any(|&v| v > 0.1), "the span is not silent");
    assert_eq!(engine, joined);
}

#[test]
fn a_clip_holding_dc_has_no_start_ramp_when_the_span_starts_inside_it() {
    let dc = constant(300_000, 0.5);
    let set = schedule(false, &[(input(1, 0.0, 8.0, &dc), dc)]);
    let joined = rendered_left(&set, BEAT, 2 * RAMP);
    assert!(joined.iter().all(|&v| v == 0.5), "{:?}", &joined[..4]);
}

#[test]
fn two_overlapping_clips_with_different_samples_both_sound_through_the_crossfade() {
    // Both laws: the player's per-fade `r` must be the one the reference reads.
    for r in [0.0, 0.5] {
        let (a, b) = (constant(300_000, 0.5), constant(300_000, 0.25));
        let mut set = schedule(
            true,
            &[(input(1, 0.0, 4.0, &a), a), (input(2, 3.0, 4.0, &b), b)],
        );
        set.clips[1].clip.r_in = r;
        let track = track_with(set.clone());
        // The middle of the overlap beat.
        let song = 3 * BEAT + BEAT / 2;
        let harness = playing_at(&track, song - 400);
        block_left(&harness, &track, BLOCK);
        let left = block_left(&harness, &track, BLOCK);
        let from = (song - 400 + BLOCK as u64) as i64;
        assert_reference(&set, &left, from, 0, "crossfade");
        let clips: Vec<_> = set.clips.iter().map(|c| c.clip.clone()).collect();
        let weights = clip_mix::weights_at(&clips, from + 144);
        assert!(
            weights[0] > 0.1 && weights[1] > 0.1,
            "both clips have a share: {weights:?}"
        );
        let heard = left[144];
        assert!(
            heard > 0.25 && heard < 0.75,
            "{heard} is neither clip alone"
        );
    }
}

#[test]
fn a_clip_inside_another_hands_over_and_lets_it_return() {
    let (a, b) = (constant(400_000, 0.5), constant(100_000, 0.25));
    let set = schedule(
        true,
        &[(input(1, 0.0, 8.0, &a), a), (input(2, 3.0, 1.0, &b), b)],
    );
    let track = track_with(set.clone());
    let harness = playing_at(&track, 3 * BEAT - 2_000);
    let mut left = Vec::new();
    while left.len() < 4 * BEAT as usize / 2 + 8_000 {
        left.extend(block_left(&harness, &track, BLOCK));
    }
    let at = |song: u64| left[(song - (3 * BEAT - 2_000)) as usize];
    assert_eq!(at(3 * BEAT - 1_000), 0.5, "A alone before the punch");
    assert_eq!(at(3 * BEAT + BEAT / 2), 0.25, "B alone inside it");
    // B's fade is a quarter of its beat, 6000 frames, equal power: 240 frames in, A weighs
    // cos(a) and B sin(a) with a = pi/2 * 240 / 6000, so 0.5 cos(a) + 0.25 sin(a) = 0.5147
    // (a mix of two levels, so it may stand above A's own 0.5).
    let a = std::f32::consts::FRAC_PI_2 * 240.0 / 6_000.0;
    let want = 0.5 * a.cos() + 0.25 * a.sin();
    assert!(
        (at(3 * BEAT + 240) - want).abs() < 1e-3,
        "A hands over to B's edge: {} vs {want}",
        at(3 * BEAT + 240)
    );
    assert_reference(&set, &left, 3 * BEAT as i64 - 2_000, RAMP, "punch-in");
    // Past B's end A is back at its own level.
    assert_eq!(at(4 * BEAT + 1_000), 0.5);
}

#[test]
fn a_fully_covered_clip_is_silent_and_the_clip_on_top_plays_alone() {
    let (a, b) = (constant(100_000, 0.5), constant(300_000, 0.25));
    let set = schedule(
        true,
        &[(input(1, 1.0, 1.0, &a), a), (input(2, 0.0, 4.0, &b), b)],
    );
    let track = track_with(set);
    let harness = playing_at(&track, BEAT + 1_000);
    let left = block_left(&harness, &track, BLOCK);
    assert!(
        left[RAMP..].iter().all(|&s| s == 0.25),
        "only the top clip is heard"
    );
}

#[test]
fn a_three_deep_stack_gets_the_right_weights() {
    let (a, b, c) = (
        constant(500_000, 0.5),
        constant(500_000, 0.25),
        constant(500_000, 0.125),
    );
    let set = schedule(
        true,
        &[
            (input(1, 0.0, 10.0, &a), a),
            (input(2, 2.0, 6.0, &b), b),
            (input(3, 4.0, 2.0, &c), c),
        ],
    );
    let track = track_with(set.clone());
    // Through C's fade-in over B over A, and back out.
    for edge in [4 * BEAT, 6 * BEAT - 240, 2 * BEAT, 8 * BEAT - 240] {
        let harness = playing_at(&track, edge - 400);
        block_left(&harness, &track, BLOCK);
        let left = block_left(&harness, &track, BLOCK);
        assert_reference(&set, &left, (edge - 400 + BLOCK as u64) as i64, 0, "stack");
    }
    let harness = playing_at(&track, 5 * BEAT);
    let left = block_left(&harness, &track, BLOCK);
    assert!(
        left[RAMP..].iter().all(|&s| s == 0.125),
        "C's body hides B and A"
    );
}

#[test]
fn minus_96_db_is_exact_silence_and_plus_20_log_2_db_doubles() {
    let buffer = ramp(100_000);
    let mut quiet = input(1, 0.0, 2.0, &buffer);
    quiet.gain_db = -96.0;
    let track = track_with(schedule(false, &[(quiet, buffer.clone())]));
    let left = block_left(&playing_at(&track, 0), &track, 1_024);
    assert!(left.iter().all(|&s| s == 0.0));

    let mut loud = input(1, 0.0, 2.0, &buffer);
    loud.gain_db = 20.0 * 2f32.log10();
    let track = track_with(schedule(false, &[(loud, buffer.clone())]));
    let left = block_left(&playing_at(&track, 0), &track, 1_024);
    for f in [RAMP, 500, 1_000] {
        let want = 2.0 * buffer.samples[f * 2];
        assert!(
            (left[f] - want).abs() < want * 1e-5,
            "frame {f}: {} vs {want}",
            left[f]
        );
    }
}

#[test]
fn the_edge_declick_follows_the_project_flag() {
    let buffer = constant(100_000, 0.5);
    let edge_frames = |declick: bool| {
        let track = track_with(schedule(
            declick,
            &[(input(1, 1.0, 1.0, &buffer), buffer.clone())],
        ));
        let harness = playing_at(&track, BEAT - 500);
        let mut left = Vec::new();
        while left.len() < 1_024 {
            left.extend(block_left(&harness, &track, BLOCK));
        }
        left[500..500 + 6].to_vec()
    };
    let on = edge_frames(true);
    let off = edge_frames(false);
    assert_eq!(on[0], 0.0, "the raised cosine starts at zero");
    assert!(on[1] > 0.0 && on[1] < 0.01, "and rises slowly: {on:?}");
    assert_eq!(off, [0.5; 6], "without it the clip starts at full level");
}

#[test]
fn a_tempo_change_while_playing_plays_the_source_where_playing_through_would() {
    let buffer = ramp(400_000);
    let track = track_with(schedule(false, &[(input(1, 2.0, 6.0, &buffer), buffer)]));
    let harness = playing_at(&track, 3 * BEAT);
    block_left(&harness, &track, BLOCK);
    // The playhead keeps its beat across the change: 3 beats and one block, then twice as
    // fast. The clip starts at beat 2, so output frame 800 of the next block is one beat
    // and 256 old frames past it, at the new tempo, from the very first block.
    harness.publish_tempo(240.0);
    let left = block_left(&harness, &track, 1_024);
    let heard = (left[800] / 5e-6).round() as i64 - 1;
    let want = ((3.0 + 256.0 / 24_000.0 - 2.0) * 12_000.0) as i64 + 800;
    assert!(
        (heard - want).abs() <= 1,
        "the source is at frame {heard}, expected {want}"
    );
}

#[test]
fn a_schedule_for_another_rate_plays_silence() {
    let buffer = constant(100_000, 0.5);
    let mut set = schedule(false, &[(input(1, 0.0, 2.0, &buffer), buffer)]);
    set.rate = 44_100;
    let track = track_with(set);
    let left = block_left(&playing_at(&track, 0), &track, 1_024);
    assert!(left.iter().all(|&s| s == 0.0));
}

#[test]
fn a_source_shorter_than_its_clip_plays_to_its_end_and_a_short_buffer_does_not_panic() {
    let buffer = constant(1_000, 0.5);
    // The resolver cuts the clip to the source.
    let set = schedule(false, &[(input(1, 0.0, 4.0, &buffer), buffer.clone())]);
    assert_eq!(set.clips[0].clip.len_frames, 1_000);
    let track = track_with(set);
    let left = block_left(&playing_at(&track, 0), &track, 2_048);
    assert_eq!(left[999], 0.5);
    assert!(left[1_000..].iter().all(|&s| s == 0.0));

    // A schedule whose buffer is shorter than the length it claims.
    let long = constant(200_000, 0.5);
    let mut set = schedule(false, &[(input(1, 0.0, 4.0, &long), long)]);
    set.clips[0].buffer = Some(constant(1_000, 0.5));
    let track = track_with(set);
    let left = block_left(&playing_at(&track, 0), &track, 2_048);
    assert_eq!(left[999], 0.5);
    assert!(left[1_000..].iter().all(|&s| s == 0.0));
}

#[test]
fn a_clip_without_its_buffer_is_silent_but_still_covers() {
    let (a, b) = (constant(300_000, 0.5), constant(300_000, 0.25));
    let mut set = schedule(
        false,
        &[(input(1, 0.0, 4.0, &a), a), (input(2, 1.0, 1.0, &b), b)],
    );
    set.clips[1].buffer = None;
    let track = track_with(set);
    let harness = playing_at(&track, BEAT + BEAT / 2);
    let left = block_left(&harness, &track, BLOCK);
    assert!(
        left[RAMP..].iter().all(|&s| s == 0.0),
        "A is covered by B, which has not decoded"
    );
}

#[test]
fn the_render_stop_cuts_clips() {
    let buffer = constant(300_000, 0.5);
    let track = track_with(schedule(false, &[(input(1, 0.0, 4.0, &buffer), buffer)]));
    let harness = playing_at(&track, 0);
    harness
        .render
        .enter_with_tap_points(&[(1, TapPoint::Dry)], 100_000);
    harness.render.set_stop_beats_for_test(0.5);
    let mut left = Vec::new();
    while left.len() < 14_000 {
        harness.render_frames(BLOCK);
        let tap = harness.render.tap_samples_at(1, TapPoint::Dry);
        left.extend(tap.chunks(2).map(|f| f[0]));
        harness.render.clear_taps_for_test();
    }
    assert_eq!(left[11_999], 0.5, "sounds to the stop frame");
    assert!(left[12_000..].iter().all(|&s| s == 0.0), "and not past it");
}

#[test]
fn a_frozen_sample_track_is_not_doubled() {
    let buffer = constant(300_000, 0.5);
    let track = track_with(schedule(false, &[(input(1, 0.0, 4.0, &buffer), buffer)]));
    track.set_frozen(Some(FrozenAudio::new(
        constant(300_000, 0.1),
        0,
        TapPoint::Dry,
    )));
    let harness = playing_at(&track, 0);
    harness.render_block();
    let left = block_left(&harness, &track, BLOCK);
    assert!(
        left.iter().all(|&s| (s - 0.1).abs() < 1e-7),
        "only the frozen file is heard"
    );
    assert_eq!(track.frozen_blocks_played.load(Ordering::Relaxed), 2);
}

#[test]
fn the_track_is_silent_while_stopped_and_starts_with_a_ramp_again() {
    let buffer = constant(300_000, 0.5);
    let track = track_with(schedule(false, &[(input(1, 0.0, 4.0, &buffer), buffer)]));
    let harness = playing_at(&track, 1_000);
    let left = block_left(&harness, &track, BLOCK);
    assert!(left[0] < 0.01 && left[RAMP] == 0.5, "a start ramps in");
    harness.playing.store(false, Ordering::Relaxed);
    let left = block_left(&harness, &track, BLOCK);
    assert!(left.iter().all(|&s| s == 0.0), "stopped is silent");
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .playhead_samples
        .store(1_000 + BLOCK as u64, Ordering::Relaxed);
    let left = block_left(&harness, &track, BLOCK);
    assert!(left[0] < 0.01, "the next start ramps in again");
}

/// Sample clips on some of the fixture's tracks, from a stream of their own so the seed's
/// graph is the one the golden digests record.
fn with_clips(seed: u64) -> super::graph_fixture::Fixture {
    let fixture = build(seed, 2);
    let mut rng = Rng::new(seed ^ 0xC11B);
    let buffers = [ramp(60_000), constant(60_000, 0.2), constant(60_000, -0.3)];
    fixture.harness.tracks.with_published(|graph| {
        for track in graph.tracks.iter() {
            if !rng.chance(1, 2) {
                continue;
            }
            let pick = |rng: &mut Rng| buffers[rng.below(3) as usize].clone();
            let mut clips = Vec::new();
            for k in 0..2 + rng.below(3) {
                let buffer = pick(&mut rng);
                let start = 0.001 * rng.below(60) as f64;
                let len = 0.01 + 0.001 * rng.below(60) as f64;
                clips.push((input(k + 1, start, len, &buffer), buffer));
            }
            track.set_clip_schedule(schedule(true, &clips));
        }
    });
    fixture
}

#[test]
fn the_parallel_graph_equals_the_serial_mix_with_sample_clips() {
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    let mut heard = false;
    for seed in 0..60 {
        let (mut off, mut on) = (Fnv::new(), Fnv::new());
        let serial = with_clips(seed);
        serial.run(256, 8, &mut off);
        let parallel = with_clips(seed);
        parallel
            .harness
            .enable_graph_for_test(pool.clone(), 3, Some(3));
        parallel.run(256, 8, &mut on);
        assert_eq!(on.0, off.0, "seed {seed}");
        let plain = {
            let mut d = Fnv::new();
            build(seed, 2).run(256, 8, &mut d);
            d.0
        };
        heard |= plain != off.0;
    }
    assert!(heard, "the clips changed the mix");
}

#[test]
fn installing_and_retiring_a_schedule_allocates_nothing_on_the_audio_thread() {
    let buffer = constant(300_000, 0.5);
    let first = schedule(true, &[(input(1, 0.0, 4.0, &buffer), buffer.clone())]);
    let second = schedule(
        true,
        &[
            (input(1, 0.0, 4.0, &buffer), buffer.clone()),
            (input(2, 1.0, 2.0, &buffer), buffer.clone()),
        ],
    );
    let track = track_with(first.clone());
    let harness = playing_at(&track, 0);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..3 {
        harness.render_into(&mut scratch);
    }
    let mut next = second;
    let mut spare = first;
    for _ in 0..4 {
        // The GUI side publishes (and allocates); only the blocks are counted.
        track.set_clip_schedule(next.clone());
        std::mem::swap(&mut next, &mut spare);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        harness.render_into(&mut scratch); // installs the schedule and retires the old
        harness.render_into(&mut scratch);
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        assert_eq!(before, after, "a block allocated or freed");
        harness.collect_retired();
    }
}

/// `schedule`'s first clip swapped: it now plays `buffer`, fading in from `from`.
fn swapped(
    mut schedule: ClipSchedule,
    buffer: &Arc<AudioBuffer>,
    from: Option<&Arc<AudioBuffer>>,
    serial: u32,
) -> ClipSchedule {
    schedule.clips[0].buffer = Some(buffer.clone());
    schedule.clips[0].swap = Some(Swap {
        from: from.cloned(),
        from_reversed: false,
        from_gain: schedule.clips[0].clip.gain,
        from_shift: 0,
        serial,
    });
    schedule
}

fn fade_gain(done: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * done as f32 / RAMP as f32).cos()
}

/// Plays a clip of `old` for a few blocks, then swaps in `new` and returns the next block.
fn block_after_swap(old: &Arc<AudioBuffer>, new: &Arc<AudioBuffer>, from_old: bool) -> Vec<f32> {
    let base = schedule(false, &[(input(1, 0.0, 4.0, old), old.clone())]);
    let track = track_with(base.clone());
    let harness = playing_at(&track, 0);
    for _ in 0..3 {
        block_left(&harness, &track, BLOCK);
    }
    track.set_clip_schedule(swapped(base, new, from_old.then_some(old), 1));
    block_left(&harness, &track, BLOCK)
}

#[test]
fn a_buffer_change_fades_in_over_3_ms() {
    let (old, new) = (constant(300_000, 0.25), constant(300_000, 0.5));
    for (from_old, from_level) in [(false, 0.0), (true, 0.25)] {
        let left = block_after_swap(&old, &new, from_old);
        for (f, &got) in left.iter().enumerate().take(RAMP) {
            let g = fade_gain(f);
            let want = g * 0.5 + (1.0 - g) * from_level;
            assert!(
                (got - want).abs() < 1e-6,
                "frame {f}: {got}, expected {want}"
            );
        }
        for (f, &got) in left.iter().enumerate().skip(RAMP) {
            assert!(
                (got - 0.5).abs() < 1e-6,
                "frame {f} plays the new buffer alone"
            );
        }
    }
}

#[test]
fn the_fade_touches_only_the_swapped_clip() {
    let (old, new) = (constant(300_000, 0.25), constant(300_000, 0.5));
    let other = ramp(300_000);
    let base = schedule(
        false,
        &[
            (input(1, 0.0, 1.0, &old), old.clone()),
            (input(2, 1.0, 2.0, &other), other.clone()),
        ],
    );
    let play = |schedule: ClipSchedule| {
        let track = track_with(schedule);
        let harness = playing_at(&track, 0);
        let mut left = Vec::new();
        while left.len() < 3 * BEAT as usize / 2 {
            left.extend(block_left(&harness, &track, BLOCK));
        }
        left
    };
    let plain = play(base.clone());
    let faded = play(swapped(base, &new, None, 1));
    let b_start = BEAT as usize + RAMP;
    assert_eq!(
        plain[b_start..],
        faded[b_start..],
        "the other clip is untouched"
    );
    assert!(plain[..RAMP] != faded[..RAMP], "the swapped clip fades");
}

#[test]
fn a_clip_without_a_swap_plays_bit_identically() {
    // The expected samples come from the player before it knew swaps: two crossfading
    // clips, the reference law, to the bit.
    let (a, b) = (ramp(100_000), constant(100_000, 0.125));
    let mut second = input(2, 1.5, 2.0, &b);
    second.fade_in = ClipFade::default();
    let schedule = schedule(true, &[(input(1, 1.0, 1.0, &a), a), (second, b)]);
    assert!(schedule.clips.iter().all(|c| c.swap.is_none()));
    let track = track_with(schedule.clone());
    let harness = playing_at(&track, BEAT - 600);
    let left = block_left(&harness, &track, 4_096);
    assert_reference(&schedule, &left, BEAT as i64 - 600, RAMP, "no swap");
    // A swap that has run its course changes nothing either.
    let done = swapped(
        schedule.clone(),
        schedule.clips[0].buffer.as_ref().unwrap(),
        None,
        1,
    );
    let track = track_with(done.clone());
    let harness = playing_at(&track, BEAT - 600);
    let after = block_left(&harness, &track, 4_096);
    assert!(
        left[600 + RAMP..] == after[600 + RAMP..],
        "past the fade the output is the same"
    );
}

#[test]
fn a_fade_in_progress_allocates_and_frees_nothing_on_the_audio_thread() {
    let (old, new) = (constant(300_000, 0.25), constant(300_000, 0.5));
    let base = schedule(true, &[(input(1, 0.0, 4.0, &old), old.clone())]);
    let track = track_with(base.clone());
    let harness = playing_at(&track, 0);
    let mut scratch = BlockScratch::new(BLOCK);
    for _ in 0..3 {
        harness.render_into(&mut scratch);
    }
    for serial in 1..5 {
        let (from, to) = if serial % 2 == 1 {
            (&old, &new)
        } else {
            (&new, &old)
        };
        track.set_clip_schedule(swapped(base.clone(), to, Some(from), serial));
        harness.render_into(&mut scratch); // installs it; the old schedule is retired
        harness.collect_retired();
        track.set_clip_schedule(swapped(base.clone(), to, Some(from), serial + 100));
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        harness.render_into(&mut scratch); // installs it and starts the fade
        harness.render_into(&mut scratch);
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        assert_eq!(before, after, "a block allocated or freed");
        harness.collect_retired();
    }
}

/// Offline CPU benchmark, run by hand:
/// `cargo test --release bench_mix_callback_clips -- --ignored --nocapture --test-threads=1`.
/// One track playing a 12-beat clip through the clip player, and through the clip player
/// with a crossfade-heavy stack (a clip every half beat, four deep, every edge a crossfade). Batches alternate
/// within the process; µs per 256-frame block, the median of seven.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_clips() {
    // 12 beats at 120 BPM and 48 kHz.
    const SAMPLE_FRAMES: usize = 12 * 24_000;
    let source = Arc::new(AudioBuffer {
        samples: crate::audio::test_signal::stereo(SAMPLE_FRAMES),
        frames: SAMPLE_FRAMES,
    });
    let single = track_with(schedule(
        true,
        &[(input(1, 0.0, 12.0, &source), source.clone())],
    ));
    let stack: Vec<_> = (0..24)
        .map(|k| (input(k + 1, 0.5 * k as f64, 2.0, &source), source.clone()))
        .collect();
    let heavy = track_with(schedule(true, &stack));
    let one_clip = schedule(true, &[(input(1, 0.0, 12.0, &source), source.clone())]);
    // The same clip carrying a swap whose fade is long over.
    let swap_done = track_with(swapped(one_clip.clone(), &source, None, 1));
    let variants = [
        ("clip player, one clip", single),
        ("clip player, one clip, swap done", swap_done),
        ("clip player, crossfade-heavy stack", heavy),
    ];
    let harnesses: Vec<_> = variants
        .iter()
        .map(|(_, track)| {
            let harness = MixHarness::new(vec![track.clone()]);
            harness.song_end_beats.set(12.0);
            harness.playing.store(true, Ordering::Relaxed);
            harness
        })
        .collect();
    let mut scratch = BlockScratch::new(256);
    for harness in &harnesses {
        for _ in 0..200 {
            harness.render_into(&mut scratch);
        }
    }
    const BATCH: usize = 1000;
    let mut times: Vec<Vec<f64>> = vec![Vec::new(); variants.len()];
    for _ in 0..7 {
        for (i, harness) in harnesses.iter().enumerate() {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                harness.render_into(&mut scratch);
            }
            times[i].push(start.elapsed().as_secs_f64() * 1e6 / BATCH as f64);
        }
    }
    for ((name, _), mut t) in variants.iter().zip(times) {
        t.sort_by(|a, b| a.total_cmp(b));
        println!(
            "[bench] {name}: {:.2} µs per 256-frame block (median of 7 x {BATCH})",
            t[3]
        );
    }
    // A fresh swap met every other block, so half the blocks are inside a fade (the publish
    // itself is outside the clock).
    let fading = track_with(one_clip.clone());
    let harness = MixHarness::new(vec![fading.clone()]);
    harness.song_end_beats.set(12.0);
    harness.playing.store(true, Ordering::Relaxed);
    let mut serial = 0;
    let mut fade_times = Vec::new();
    for _ in 0..7 {
        let mut spent = 0.0;
        for n in 0..BATCH {
            if n % 2 == 0 {
                serial += 1;
                fading.set_clip_schedule(swapped(one_clip.clone(), &source, Some(&source), serial));
            }
            let start = std::time::Instant::now();
            harness.render_into(&mut scratch);
            spent += start.elapsed().as_secs_f64();
            if n % 2 == 1 {
                harness.collect_retired();
            }
        }
        fade_times.push(spent * 1e6 / BATCH as f64);
    }
    fade_times.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] clip player, one clip, a fade in every other block: {:.2} µs per 256-frame block (median of 7 x {BATCH})",
        fade_times[3]
    );
}

/// The track's left channel over `blocks` blocks of `BLOCK` frames.
fn left_over(harness: &MixHarness, track: &TrackHandle, blocks: usize) -> Vec<u32> {
    (0..blocks)
        .flat_map(|_| block_left(harness, track, BLOCK))
        .map(f32::to_bits)
        .collect()
}

/// `clip_mix` cuts a clip to its audio at the map it resolves with; a slower installed map
/// doubles the span, so the player is asked for frames past the audio's end.
#[test]
fn a_clip_plays_its_audio_to_the_last_frame_and_then_silence_also_under_a_slower_map() {
    let dir = test_tmp::TestDir::new("clip_to_its_end");
    let path = dir.join("a.wav");
    let source = crate::audio::test_signal::stereo(48_000);
    wav_writer::write_wav_f32(&path, 2, 48_000, &source).unwrap();
    let input_of_stretch = stretch::StretchInput {
        interleaved: &source,
        channels: 2,
        sample_rate: 48_000,
    };
    let mono = onsets::mono_of(&source, 2);
    let onsets = onsets::detect(&mono, 48_000, &onsets::Config::DEFAULT);
    let stretched = stretch::stretch_offline(&input_of_stretch, 1.5, &onsets, &|| false);
    for (ratio, audio) in [(1.0, &source), (1.5, &stretched.unwrap().samples)] {
        let ratio_q = clip_mix::ratio_q(ratio);
        let buffer = crate::decoded_audio::render(&path, 48_000, ratio_q).unwrap();
        for (slower, reversed) in [(false, false), (true, false), (false, true), (true, true)] {
            let clip = (input(1, 0.0, 64.0, &buffer), buffer.clone());
            let mut played = schedule(false, &[clip]);
            played.clips[0].reversed = reversed;
            let track = track_with(played);
            let harness = playing_at(&track, 0);
            if slower {
                let map = crate::tempo_map::TempoMap::flat(60.0);
                super::tempo_map_tests::install(&harness, map);
            }
            let left = left_over(&harness, &track, audio.len() / BLOCK);
            let mut heard: Vec<f32> = audio.iter().step_by(2).copied().collect();
            if reversed {
                heard.reverse();
            }
            for (f, got) in left.into_iter().enumerate().skip(RAMP) {
                let want = heard.get(f).copied().unwrap_or(0.0);
                let got = f32::from_bits(got);
                let case = (ratio, slower, reversed);
                assert_eq!(got, want, "{case:?}, frame {f}");
            }
        }
    }
}

#[test]
fn a_schedule_from_another_map_plays_bit_for_bit_what_the_installed_one_would() {
    let buffer = ramp(400_000);
    let clips: Vec<_> = (0..6)
        .map(|i| {
            (
                input(i + 1, 0.5 + i as f64 * 1.75, 1.5, &buffer),
                buffer.clone(),
            )
        })
        .collect();
    let play = |generation: u64| {
        let mut sched = schedule(true, &clips);
        sched.map_generation = generation;
        let track = track_with(sched);
        let harness = playing_at(&track, 0);
        left_over(&harness, &track, 160)
    };
    let matched = play(0);
    assert!(
        matched.iter().any(|&b| f32::from_bits(b) != 0.0),
        "the clips sounded"
    );
    assert!(
        play(7) == matched,
        "resolved again from the clips' beats, the same frames"
    );
}

#[test]
fn a_clip_starts_on_the_frame_the_installed_ramp_map_gives_its_beat() {
    use super::tempo_map_tests::{frame_of, install, ramp_map};
    let buffer = ramp(400_000);
    let map = ramp_map();
    // Resolved by the flat 120 (generation 0): the player resolves it again from the map.
    let track = track_with(schedule(
        false,
        &[(input(1, 2.0, 4.0, &buffer), buffer.clone())],
    ));
    let harness = playing_at(&track, 0);
    install(&harness, map.clone());
    let left = left_over(&harness, &track, 700);
    let first = left
        .iter()
        .position(|&b| f32::from_bits(b) != 0.0)
        .expect("it played");
    assert_eq!(first as i64, frame_of(&map, 2.0));
    // Four beats at the 135 BPM the map has where the clip starts: its seconds length,
    // whatever the map does after.
    let start_secs = map.seconds_at(2.0);
    let end = crate::time::frame_at_seconds(start_secs + 4.0 * 60.0 / 135.0, 48_000.0) as usize;
    assert!(
        left[end - 1] != 0 && left.get(end).is_none_or(|&b| b == 0),
        "and keeps its seconds length"
    );
}

#[test]
fn a_mismatched_schedule_resolves_like_the_gui_on_a_ramp() {
    use super::tempo_map_tests::{install, ramp_map};
    let buffer = ramp(1_200_000);
    let map = ramp_map();
    let clips: Vec<_> = (0..5)
        .map(|i| {
            (
                input(i + 1, 0.5 + i as f64 * 2.75, 3.5, &buffer),
                buffer.clone(),
            )
        })
        .collect();
    let play = |matched: bool| {
        // What the GUI publishes for the ramp, claiming the generation the install gets, or
        // not: the same clips, so only the audio thread's own resolve can tell them apart.
        let mut sched = schedule_on(&map, true, &clips);
        sched.map_generation = if matched { 1 } else { 0 };
        let track = track_with(sched);
        let harness = playing_at(&track, 0);
        install(&harness, map.clone());
        left_over(&harness, &track, 300)
    };
    let matched = play(true);
    assert!(
        matched.iter().any(|&b| f32::from_bits(b) != 0.0),
        "the clips sounded"
    );
    assert!(play(false) == matched, "bit for bit the GUI's frames");
}
