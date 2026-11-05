//! What the three clip modes do to the value under them (`ClipMode`): the one combining rule
//! the tempo row and the knob lanes share, the Add and Multiply axes, and the per-clip
//! evaluation of an Add or Multiply lane (neutral outside each clip's own length, overlaps
//! sum or multiply; no blend, no hold, no lead-in).

use super::tempo::factor_of_percent;
use super::PlacedAutomationClip;
use super::PlacedAutomationTrack;

/// A factor this close to 1 is 1: a neutral multiplication changes nothing.
pub(super) const EXACT_FACTOR: f32 = 1e-6;

/// `factor`, or exactly 1 when it is within [`EXACT_FACTOR`] of it.
pub(crate) fn snap_factor(factor: f32) -> f32 {
    if (factor - 1.0).abs() < EXACT_FACTOR {
        1.0
    } else {
        factor
    }
}

/// `base x multipliers + adds`: Multiply first, then Add, so an LFO's wobble sits on a
/// ducked value and not the other way round. `multipliers` is the product of the covering
/// Multiply clips' factors. Neither clamps nor converts units: the knob caller works in
/// 0..100 % of rotation and clamps, the tempo caller in BPM (no Add) and keeps its bounds.
pub(crate) fn combine(base: f64, multipliers: f32, adds: f64) -> f64 {
    base * f64::from(snap_factor(multipliers)) + adds
}

/// The stored value at which Add and Multiply change nothing: +0 % and x1.
pub(crate) const NEUTRAL_PERCENT: f32 = 50.0;

/// The offset, in % of rotation, of a point on an Add clip's axis: 0..100 % is -50..+50 %.
pub(crate) fn add_offset_of_percent(percent: f32) -> f32 {
    percent - NEUTRAL_PERCENT
}

/// Whether `clip` covers `beat` (its own length: it is neutral outside).
fn covers(clip: &PlacedAutomationClip, beat: f32) -> bool {
    beat >= clip.start_beats && beat < clip.end_beats()
}

/// The product of the factors of the clips covering `beat`; a near-neutral factor counts
/// as 1 and a product near 1 is 1. Shared by the tempo row's adjustments and Multiply lanes.
pub(crate) fn multiply_at(clips: &[PlacedAutomationClip], beat: f32) -> f32 {
    let mut factor = 1.0_f32;
    for clip in clips.iter().filter(|c| covers(c, beat)) {
        if let Some(value) = clip.value_at(beat) {
            let f = factor_of_percent(value);
            if (f - 1.0).abs() >= EXACT_FACTOR {
                factor *= f;
            }
        }
    }
    snap_factor(factor)
}

/// The sum of the Add offsets (% of rotation) of the clips covering `beat`; 0 outside all.
pub(crate) fn add_at(clips: &[PlacedAutomationClip], beat: f32) -> f32 {
    let mut sum = 0.0_f32;
    for clip in clips.iter().filter(|c| covers(c, beat)) {
        if let Some(value) = clip.value_at(beat) {
            sum += add_offset_of_percent(value);
        }
    }
    sum
}

/// An Add lane's offset at `beat` (see [`add_at`]).
pub(crate) fn evaluate_add(track: &PlacedAutomationTrack, beat: f32) -> f32 {
    add_at(&track.clips, beat)
}

/// A Multiply lane's factor at `beat` (see [`multiply_at`]).
pub(crate) fn evaluate_multiply(track: &PlacedAutomationTrack, beat: f32) -> f32 {
    multiply_at(&track.clips, beat)
}
