//! Which note is being sung: the note choice of a pitch tracker's estimates, with Hold's
//! hysteresis. Pure and free of plugin types, so the pitch corrector and a later
//! voice-to-MIDI controller pick notes by one rule.
//!
//! A note is a MIDI-style number, octave included (A4 = 69); a set of notes is 12 bits of
//! pitch classes, bit 0 = C, valid in every octave. Two sets steer the choice: `attract`
//! is where a fresh note may come from, `keep` is what may stay current once chosen
//! (a lingering note keeps but never attracts). The octave jump the tracker accepts
//! (guard 3) is a pitch step of about 1200 cents, which the same rule reads as a change to
//! the nearest note, an octave away: no separate signal is needed.

use crate::Estimate;

/// Hold's hysteresis at 100 %, in cents: the pitch has to pass the midpoint between the
/// current note and a better one by this much before the note changes.
pub const MAX_HYSTERESIS_CENTS: f32 = 45.0;

const ALL_CLASSES: u16 = 0xFFF;

/// The hysteresis in cents for Hold in 0..=1 (anything else is clamped; NaN is 0).
pub fn hysteresis_cents(hold: f32) -> f32 {
    if hold.is_finite() {
        hold.clamp(0.0, 1.0) * MAX_HYSTERESIS_CENTS
    } else {
        0.0
    }
}

/// What one estimate says about the note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Followed {
    /// The note being sung; `None` while unvoiced or when both sets are empty.
    pub current_note: Option<i32>,
    /// The pitch minus the note's, in cents (positive: sung above the note); 0 without a note.
    pub cents_from_note: f32,
    /// The note differs from the previous estimate's (a first note counts).
    pub note_changed: bool,
    /// This estimate is the first unvoiced one after a voiced one.
    pub voicing_ended: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Follow {
    current: Option<i32>,
    voiced: bool,
}

/// The pitch in MIDI note units; `None` for a pitch that is not a positive finite Hz.
fn midi_of(hz: f32) -> Option<f64> {
    (hz.is_finite() && hz > 0.0).then(|| 69.0 + 12.0 * (f64::from(hz) / 440.0).log2())
}

fn has(set: u16, note: i32) -> bool {
    (set & ALL_CLASSES) >> note.rem_euclid(12) & 1 == 1
}

/// The note of `set` nearest `midi`, the lower one on a tie.
fn nearest(midi: f64, set: u16) -> Option<i32> {
    let centre = midi.round() as i32;
    (centre - 6..=centre + 6)
        .filter(|&n| has(set, n))
        .min_by(|&a, &b| {
            (f64::from(a) - midi)
                .abs()
                .total_cmp(&(f64::from(b) - midi).abs())
        })
}

impl Follow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// One estimate. `hold` is 0..=1 (see [`hysteresis_cents`]).
    ///
    /// The current note stays while it is in `attract` or `keep` and no `attract` note is
    /// closer to the pitch by more than twice the hysteresis (the pitch has to pass the
    /// midpoint by the hysteresis). A note only in `keep` also has to be within half a
    /// semitone plus the hysteresis of the pitch, and with an empty `attract` that is the
    /// whole rule. Otherwise the nearest `attract` note is chosen.
    pub fn step(&mut self, estimate: &Estimate, attract: u16, keep: u16, hold: f32) -> Followed {
        let midi = estimate.voiced.then(|| midi_of(estimate.f0_hz)).flatten();
        let was_voiced = std::mem::replace(&mut self.voiced, midi.is_some());
        let before = self.current;
        let Some(midi) = midi else {
            self.current = None;
            return Followed {
                current_note: None,
                cents_from_note: 0.0,
                note_changed: before.is_some(),
                voicing_ended: was_voiced,
            };
        };
        let h = f64::from(hysteresis_cents(hold));
        let cents_to = |n: i32| (midi - f64::from(n)).abs() * 100.0;
        let fresh = nearest(midi, attract);
        let kept = before.filter(|&p| has(attract | keep, p)).filter(|&p| {
            let away = cents_to(p);
            let beaten = fresh.is_some_and(|n| cents_to(n) + 2.0 * h < away);
            let near_enough = has(attract, p) || away <= 50.0 + h;
            near_enough && !beaten
        });
        self.current = kept.or(fresh);
        Followed {
            current_note: self.current,
            cents_from_note: self
                .current
                .map_or(0.0, |n| ((midi - f64::from(n)) * 100.0) as f32),
            note_changed: self.current != before,
            voicing_ended: false,
        }
    }
}

/// The frequency of a note number in Hz.
pub fn note_hz(note: i32) -> f32 {
    (440.0 * 2f64.powf((f64::from(note) - 69.0) / 12.0)) as f32
}
