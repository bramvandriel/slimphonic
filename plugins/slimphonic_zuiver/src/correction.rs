//! What the shifter is asked for at each estimate: the ratio that moves the heard pitch to
//! its target.
//!
//! PLACEHOLDER (U4a): the nearest enabled note of Notes, at full strength, clamped, with no
//! Speed, Amount, Humanize, Vibrato or Hold. U4b replaces the body of [`ratio_for`] with the
//! correction of plan 2.5 (and its input becomes `pitch_detect::follow`'s note choice); U4c
//! adds the MIDI target set. Nothing else reads the notes mask to choose a target, so the
//! signature is what they keep.

use pitch_detect::Estimate;

/// The correction the ratio is limited to in Fast, in cents each way (plan D-L).
pub const FAST_MAX_CENTS: f32 = 400.0;
/// Precise has no clamp of its own; its shifter holds the ratio to its range.
pub const PRECISE_MAX_CENTS: f32 = 2400.0;

/// Pitch classes, bit 0 = C.
pub const ALL_NOTES: u32 = 0xFFF;

/// What a correction reads from the parameters, taken once per chunk.
#[derive(Clone, Copy, Debug)]
pub struct CorrectionParams {
    /// The set of notes to pull to (bit 0 = C), already masked to 12 bits.
    pub notes: u32,
    pub max_cents: f32,
}

/// The pitch class of a MIDI note number.
fn pitch_class(note: i32) -> u32 {
    note.rem_euclid(12) as u32
}

/// The distance in cents from `hz` to the nearest note in `notes`, signed (positive: the
/// note is above); `None` for an empty set.
pub fn cents_to_nearest_note(hz: f32, notes: u32) -> Option<f32> {
    let notes = notes & ALL_NOTES;
    if notes == 0 || !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let centre = midi.round() as i32;
    // Every pitch class is within six semitones, so a non-empty set always has a note here.
    (centre - 6..=centre + 6)
        .filter(|&n| notes >> pitch_class(n) & 1 == 1)
        .map(|n| (n as f32 - midi) * 100.0)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

/// The shifter's ratio for one estimate: 1 for an unvoiced one or an empty set.
pub fn ratio_for(estimate: &Estimate, params: &CorrectionParams) -> f32 {
    if !estimate.voiced {
        return 1.0;
    }
    match cents_to_nearest_note(estimate.f0_hz, params.notes) {
        Some(cents) => 2f32.powf(cents.clamp(-params.max_cents, params.max_cents) / 1200.0),
        None => 1.0,
    }
}
