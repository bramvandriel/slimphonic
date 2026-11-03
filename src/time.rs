//! Song time: the one place beats, seconds and frames are converted into each other (constant
//! tempo; a tempo map will come through here too). `f64` throughout: `f32` loses frame
//! precision past 2^24 frames, about six minutes at 48 kHz.
//!
//! **The rounding rule.** Every *position* in frames (a note or expression event, a block
//! boundary, a seek, the loop and song end, a render stop, a count-in, a clip edge, a MIDI
//! clock tick) is the beat's exact frame **rounded half down**. A *length* is the difference
//! of two rounded edges ([`frames_between`]), never a rounded length, so butt-joined clips
//! never gap or overlap.
//!
//! Floor survives in one place: [`floor_frame_at_beat`], the lower bound of a *superset*
//! window that an exact test with [`frame_at_beat`] follows (`NoteSchedule::segment_range`,
//! the metronome's look-back). Rounded half down is never below the floor and at most one
//! frame above it, so a floor window that is widened by that frame where the test needs it
//! stays a superset of the exact one.
//!
//! The audio thread, the GUI and the app call these and nothing else:
//! `time_audit`'s `song_time_is_converted_only_in_time_rs` forbids tempo arithmetic elsewhere
//! (a justified exception, an LFO rate or a delay sync, is marked `// not song time: <why>`).

pub(crate) const SECONDS_PER_MINUTE: f64 = 60.0;

/// `x` rounded to the nearest integer, a tie going to the lower one.
#[inline]
pub(crate) fn round_half_down(x: f64) -> i64 {
    (x - 0.5).ceil() as i64
}

/// Seconds at `beat` (quarter notes) at `bpm`.
#[inline]
pub(crate) fn seconds_at_beat(beat: f64, bpm: f64) -> f64 {
    beat * SECONDS_PER_MINUTE / bpm
}

/// The beat (quarter notes) `secs` seconds are at `bpm`.
#[inline]
pub(crate) fn beat_at_seconds(secs: f64, bpm: f64) -> f64 {
    secs * bpm / SECONDS_PER_MINUTE
}

/// [`seconds_at_beat`] in `f32`, for drawing and readouts (never for a frame position).
#[inline]
pub(crate) fn seconds_at_beat_f32(beat: f32, bpm: f32) -> f32 {
    seconds_at_beat(f64::from(beat), f64::from(bpm)) as f32
}

/// [`beat_at_seconds`] in `f32`, for drawing and readouts.
#[inline]
pub(crate) fn beat_at_seconds_f32(secs: f32, bpm: f32) -> f32 {
    beat_at_seconds(f64::from(secs), f64::from(bpm)) as f32
}

/// The tempo at which `beats` last `secs`: a loop's or recording's tempo from its length.
#[inline]
pub(crate) fn bpm_spanning(beats: f64, secs: f64) -> f64 {
    beats * SECONDS_PER_MINUTE / secs
}

/// A quarter note in microseconds, the Standard MIDI File tempo meta event's unit.
#[inline]
pub(crate) fn micros_per_quarter(bpm: f64) -> u32 {
    round_half_down(seconds_at_beat(1.0, bpm) * 1e6) as u32
}

/// The frame `secs` seconds fall on at `sample_rate`: the rule's one rounding.
#[inline]
pub(crate) fn frame_at_seconds(secs: f64, sample_rate: f64) -> i64 {
    round_half_down(secs * sample_rate)
}

/// The frame of `beat`, as a position.
#[inline]
pub(crate) fn frame_at_beat(beat: f64, bpm: f64, sample_rate: f64) -> i64 {
    frame_at_seconds(seconds_at_beat(beat, bpm), sample_rate)
}

/// The frame of tick `tick` of `ppqn` ticks per quarter, multiplied out before the one
/// division so a tick that falls exactly on a frame is never rounded onto the wrong one.
#[inline]
pub(crate) fn frame_at_tick(tick: i64, ppqn: i64, bpm: f64, sample_rate: f64) -> i64 {
    round_half_down(tick as f64 * SECONDS_PER_MINUTE * sample_rate / (ppqn as f64 * bpm))
}

/// The exact (fractional) beat that `frame` is at.
#[inline]
pub(crate) fn beat_at_frame(frame: f64, bpm: f64, sample_rate: f64) -> f64 {
    beat_at_seconds(frame / sample_rate, bpm)
}

/// A length in frames: the difference of the two rounded edges.
#[inline]
pub(crate) fn frames_between(from_beat: f64, to_beat: f64, bpm: f64, sample_rate: f64) -> i64 {
    frame_at_beat(to_beat, bpm, sample_rate) - frame_at_beat(from_beat, bpm, sample_rate)
}

/// The floor of `beat`'s exact frame: only for a superset window (see the module doc), never
/// for a position.
#[inline]
pub(crate) fn floor_frame_at_beat(beat: f64, bpm: f64, sample_rate: f64) -> i64 {
    (seconds_at_beat(beat, bpm) * sample_rate).floor() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tie_rounds_down_and_everything_else_to_the_nearest() {
        assert_eq!(round_half_down(2.5), 2);
        assert_eq!(round_half_down(2.500001), 3);
        assert_eq!(round_half_down(2.4), 2);
        assert_eq!(round_half_down(-2.5), -3);
        assert_eq!(round_half_down(0.0), 0);
    }

    #[test]
    fn a_beat_on_a_frame_lands_on_it_and_lengths_are_edge_differences() {
        assert_eq!(frame_at_beat(1.0, 120.0, 48_000.0), 24_000);
        assert_eq!(frame_at_beat(0.5, 120.0, 48_000.0), 12_000);
        // 1/3 beat at 90 BPM, 44.1 kHz: 9800 frames exactly.
        let third = 1.0 / 3.0;
        assert_eq!(frame_at_beat(third, 90.0, 44_100.0), 9_800);
        let (a, b, c) = (0.3, 0.7, 1.1);
        assert_eq!(
            frames_between(a, b, 117.3, 48_000.0) + frames_between(b, c, 117.3, 48_000.0),
            frames_between(a, c, 117.3, 48_000.0)
        );
    }

    #[test]
    fn the_floor_window_is_never_above_the_position_and_at_most_one_below() {
        for i in 0..2000 {
            let beat = i as f64 * 0.0137;
            let pos = frame_at_beat(beat, 117.3, 48_000.0);
            let floor = floor_frame_at_beat(beat, 117.3, 48_000.0);
            assert!(floor <= pos && pos <= floor + 1, "{beat}: {floor} {pos}");
        }
    }

    #[test]
    fn a_tick_that_falls_on_a_frame_is_on_it() {
        assert_eq!(frame_at_tick(1, 24, 120.0, 48_000.0), 1_000);
        assert_eq!(frame_at_tick(24, 24, 125.0, 48_000.0), 23_040);
        let beat = beat_at_frame(23_040.0, 125.0, 48_000.0);
        assert!((beat - 1.0).abs() < 1e-12);
    }
}
