//! Swing: every second sixteenth of a pair played later. One pure, strictly increasing warp
//! of song beats ([`Swing::warp`]) and its exact inverse ([`Swing::unwarp`]), shared by the
//! app (which warps the notes it hands the engine and unwarps the notes a recording
//! captures) and a bundled plugin (which warps the steps it plays on the audio thread).
//! Nothing here allocates or panics.
//!
//! Within each bar, sixteenths pair up from the bar's start: a pair's first sixteenth is
//! stretched to `amount` of the pair and its second squeezed into the rest, so the second
//! one's onset moves from 50 % of the pair (straight) to `amount` (66.7 % is triplet
//! swing, 75 % a dotted eighth and a sixteenth). Positions inside a sixteenth move in
//! proportion, so a note's start and end are warped alike and a legato pair stays legato.
//! A bar with an odd sixteenth left over (5/16, 7/16) plays that one straight; beats before
//! 0 are left as they are.
//!
//! Feel moves that same off-beat point by a fixed time on top: later is laid back, earlier
//! pushes. It is converted to beats at the tempo where the pair starts.
//!
//! The caller passes its meter as quarter notes per bar and its tempo as `bpm_at(beat)`, so
//! the crate needs neither the app's tempo map nor its time signature.

#[cfg(test)]
mod tests;

/// One swing unit: a sixteenth, in quarter-note beats.
const UNIT_BEATS: f64 = 0.25;
/// A pair of units.
const PAIR_BEATS: f64 = 2.0 * UNIT_BEATS;
/// The amount's range, in percent of a pair: straight to a dotted feel.
pub const SWING_MIN: f32 = 50.0;
pub const SWING_MAX: f32 = 75.0;
/// The most feel may move the off-beat, in milliseconds either way.
pub const FEEL_MAX_MS: f32 = 30.0;
/// However swing and feel combine, the off-beat stays this far (in pairs) inside its pair,
/// so the warp keeps rising.
const MID_MARGIN: f64 = 0.05;
const SECONDS_PER_MINUTE: f64 = 60.0;

/// A swing: an amount, and a feel on top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swing {
    /// Where a pair's second sixteenth starts, in percent of the pair:
    /// `SWING_MIN..=SWING_MAX`.
    pub amount: f32,
    /// How much later (positive, laid back) or earlier (negative, pushing) that
    /// sixteenth plays besides, in milliseconds: `-FEEL_MAX_MS..=FEEL_MAX_MS`.
    pub feel_ms: f32,
}

impl Default for Swing {
    fn default() -> Self {
        Self::STRAIGHT
    }
}

impl Swing {
    pub const STRAIGHT: Self = Self {
        amount: SWING_MIN,
        feel_ms: 0.0,
    };

    /// This swing with `amount` kept in range; `None` for a value that is no number.
    pub fn with_amount(self, amount: f32) -> Option<Self> {
        amount.is_finite().then(|| Self {
            amount: amount.clamp(SWING_MIN, SWING_MAX),
            ..self
        })
    }

    /// This swing with `feel_ms` kept in range; `None` for a value that is no number.
    pub fn with_feel(self, feel_ms: f32) -> Option<Self> {
        feel_ms.is_finite().then(|| Self {
            feel_ms: feel_ms.clamp(-FEEL_MAX_MS, FEEL_MAX_MS),
            ..self
        })
    }

    pub fn is_straight(self) -> bool {
        self.amount <= SWING_MIN && self.feel_ms == 0.0
    }

    /// Where the pair starting at `pair_start` plays its second sixteenth, in beats into the
    /// pair: the Feel is milliseconds, converted at the tempo where the pair starts.
    fn mid(self, pair_start: f64, bpm_at: &impl Fn(f64) -> f64) -> f64 {
        let swung = PAIR_BEATS * f64::from(self.amount.clamp(SWING_MIN, SWING_MAX)) / 100.0;
        let feel_secs = f64::from(self.feel_ms.clamp(-FEEL_MAX_MS, FEEL_MAX_MS)) / 1000.0;
        let feel = feel_secs * bpm_at(pair_start).max(1.0) / SECONDS_PER_MINUTE;
        (swung + feel).clamp(PAIR_BEATS * MID_MARGIN, PAIR_BEATS * (1.0 - MID_MARGIN))
    }

    /// Where `beat` (song beats, as written) plays, in a meter of `quarters_per_bar` quarter
    /// notes per bar at the tempo `bpm_at(beat)` (BPM).
    pub fn warp(self, beat: f64, quarters_per_bar: f64, bpm_at: impl Fn(f64) -> f64) -> f64 {
        self.map(beat, quarters_per_bar, |pair_start, x| {
            let mid = self.mid(pair_start, &bpm_at);
            if x < UNIT_BEATS {
                x * mid / UNIT_BEATS
            } else {
                mid + (x - UNIT_BEATS) * (PAIR_BEATS - mid) / UNIT_BEATS
            }
        })
    }

    /// Where a note played at `beat` is written: `warp`'s inverse, exact since the warp is
    /// strictly increasing.
    pub fn unwarp(self, beat: f64, quarters_per_bar: f64, bpm_at: impl Fn(f64) -> f64) -> f64 {
        self.map(beat, quarters_per_bar, |pair_start, x| {
            let mid = self.mid(pair_start, &bpm_at);
            if x < mid {
                x * UNIT_BEATS / mid
            } else {
                UNIT_BEATS + (x - mid) * UNIT_BEATS / (PAIR_BEATS - mid)
            }
        })
    }

    /// `f(pair start, offset)` applied to the offset inside `beat`'s pair; the beat itself
    /// where there is no whole pair (before the song, a bar's odd unit, straight swing).
    fn map(self, beat: f64, bar: f64, f: impl Fn(f64, f64) -> f64) -> f64 {
        if self.is_straight() || !beat.is_finite() || beat < 0.0 || bar.is_nan() || bar <= 0.0 {
            return beat;
        }
        let bar_start = (beat / bar).floor() * bar;
        let pair = ((beat - bar_start) / PAIR_BEATS).floor();
        let pair_start = bar_start + pair * PAIR_BEATS;
        if pair_start + PAIR_BEATS > bar_start + bar + 1e-9 {
            return beat;
        }
        pair_start + f(pair_start, beat - pair_start)
    }
}
