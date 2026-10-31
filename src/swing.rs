//! The project's swing: every second sixteenth of a pair played later, MIDI only and at
//! playback only (plans/20261015.Swing.md as Bram decided it on 2026-10-31: amount first,
//! notes shown as written everywhere, recorded notes stored un-swung, the Groovebox
//! following). One pure, monotonic warp of song beats, applied to the notes the engine is
//! handed (`SlimphonicApp::publish_midi_notes`) and undone on the notes a recording
//! captures; nothing on the audio thread changes.
//!
//! Within each bar, sixteenths pair up from the bar's start: a pair's first sixteenth is
//! stretched to `amount` of the pair and its second squeezed into the rest, so the second
//! one's onset moves from 50 % of the pair (straight) to `amount` (66.7 % is triplet
//! swing, 75 % a dotted eighth and a sixteenth). Positions inside a sixteenth move in
//! proportion, so a note's start and end are warped alike and a legato pair stays legato.
//! A bar with an odd sixteenth left over (5/16, 7/16) plays that one straight.

use crate::time_signature::TimeSignature;

/// One swing unit: a sixteenth, in quarter-note beats.
const UNIT_BEATS: f64 = 0.25;
/// A pair of units.
const PAIR_BEATS: f64 = 2.0 * UNIT_BEATS;
/// The amount's range, in percent of a pair: straight to a dotted feel.
pub(crate) const SWING_MIN: f32 = 50.0;
pub(crate) const SWING_MAX: f32 = 75.0;

/// The project's swing. Only an amount today; accent and feel would join it here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Swing {
    /// Where a pair's second sixteenth starts, in percent of the pair:
    /// `SWING_MIN..=SWING_MAX`.
    pub(crate) amount: f32,
}

impl Default for Swing {
    fn default() -> Self {
        Self::STRAIGHT
    }
}

impl Swing {
    pub(crate) const STRAIGHT: Self = Self { amount: SWING_MIN };

    /// `amount` kept in range; `None` for a value that is no number.
    pub(crate) fn with_amount(amount: f32) -> Option<Self> {
        amount.is_finite().then(|| Self {
            amount: amount.clamp(SWING_MIN, SWING_MAX),
        })
    }

    pub(crate) fn is_straight(self) -> bool {
        self.amount <= SWING_MIN
    }

    /// The fraction of a pair the first unit takes, played.
    fn split(self) -> f64 {
        f64::from(self.amount.clamp(SWING_MIN, SWING_MAX)) / 100.0
    }

    /// Where `beat` (song beats, as written) plays.
    pub(crate) fn warp(self, beat: f64, meter: TimeSignature) -> f64 {
        self.map(beat, meter, |x, split| {
            let mid = PAIR_BEATS * split;
            if x < UNIT_BEATS {
                x * mid / UNIT_BEATS
            } else {
                mid + (x - UNIT_BEATS) * (PAIR_BEATS - mid) / UNIT_BEATS
            }
        })
    }

    /// Where a note played at `beat` is written: `warp`'s inverse, exact since the warp is
    /// strictly increasing.
    pub(crate) fn unwarp(self, beat: f64, meter: TimeSignature) -> f64 {
        self.map(beat, meter, |x, split| {
            let mid = PAIR_BEATS * split;
            if x < mid {
                x * UNIT_BEATS / mid
            } else {
                UNIT_BEATS + (x - mid) * UNIT_BEATS / (PAIR_BEATS - mid)
            }
        })
    }

    /// `f` applied to the offset inside `beat`'s pair; the beat itself where there is no
    /// whole pair (before the song, a bar's odd unit, straight swing).
    fn map(self, beat: f64, meter: TimeSignature, f: impl Fn(f64, f64) -> f64) -> f64 {
        let bar = meter.quarters_per_bar();
        if self.is_straight() || !beat.is_finite() || beat < 0.0 || bar <= 0.0 {
            return beat;
        }
        let bar_start = (beat / bar).floor() * bar;
        let pair = ((beat - bar_start) / PAIR_BEATS).floor();
        let pair_start = bar_start + pair * PAIR_BEATS;
        if pair_start + PAIR_BEATS > bar_start + bar + 1e-9 {
            return beat;
        }
        pair_start + f(beat - pair_start, self.split())
    }

    /// Every note's start and end moved to where they play.
    pub(crate) fn apply(self, notes: &mut [crate::audio::PlacedMidiNote], meter: TimeSignature) {
        if self.is_straight() {
            return;
        }
        for note in notes {
            let start = f64::from(note.start_beat);
            let end = start + f64::from(note.length_beats);
            let (start, end) = (self.warp(start, meter), self.warp(end, meter));
            note.start_beat = start as f32;
            note.length_beats = (end - start) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: TimeSignature = TimeSignature::COMMON;

    fn swing(amount: f32) -> Swing {
        Swing::with_amount(amount).unwrap()
    }

    /// Straight swing returns every beat exactly, not merely near it.
    #[test]
    fn straight_swing_moves_nothing() {
        for beat in [0.0, 0.1, 0.25, 0.3, 1.75, 17.13] {
            assert_eq!(Swing::STRAIGHT.warp(beat, FOUR), beat);
            assert_eq!(Swing::STRAIGHT.unwarp(beat, FOUR), beat);
        }
    }

    /// The pair's second sixteenth lands at the amount; the beat and the eighths stay.
    #[test]
    fn the_off_sixteenth_moves_to_the_amount_and_the_eighths_stay() {
        let s = swing(75.0);
        assert!((s.warp(0.25, FOUR) - 0.375).abs() < 1e-12);
        assert!((s.warp(4.75, FOUR) - 4.875).abs() < 1e-12);
        for beat in [0.0, 0.5, 1.0, 3.5, 4.0] {
            assert!((s.warp(beat, FOUR) - beat).abs() < 1e-12, "{beat}");
        }
        let triplet = swing(66.666_67);
        assert!((triplet.warp(0.25, FOUR) - 1.0 / 3.0).abs() < 1e-6);
    }

    /// The warp only ever moves forward and the unwarp takes it back exactly.
    #[test]
    fn the_warp_rises_and_unwarps_exactly() {
        let s = swing(62.0);
        let mut last = -1.0;
        for i in 0..=800 {
            let beat = i as f64 / 100.0;
            let played = s.warp(beat, FOUR);
            assert!(played > last, "rises at {beat}");
            last = played;
            assert!((s.unwarp(played, FOUR) - beat).abs() < 1e-9, "{beat}");
        }
    }

    /// In 7/16 the bar's odd seventh sixteenth plays straight; the pairs restart each bar.
    #[test]
    fn an_odd_meters_last_sixteenth_plays_straight() {
        let s = swing(75.0);
        let seven_sixteen = TimeSignature::new(7, 16);
        // Bar of 1.75 beats: pairs at 0, 0.5, 1.0; the unit at 1.5 is alone.
        assert!((s.warp(1.25, seven_sixteen) - 1.375).abs() < 1e-12);
        assert_eq!(s.warp(1.6, seven_sixteen), 1.6);
        assert!((s.warp(1.75 + 0.25, seven_sixteen) - (1.75 + 0.375)).abs() < 1e-12);
    }

    /// A note's start and end move alike: a legato pair stays legato.
    #[test]
    fn a_legato_pair_stays_legato() {
        let note = |start: f32, length: f32| crate::audio::PlacedMidiNote {
            note: 60,
            start_beat: start,
            length_beats: length,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        };
        let mut notes = [note(0.0, 0.25), note(0.25, 0.25)];
        swing(70.0).apply(&mut notes, FOUR);
        assert!((notes[0].start_beat + notes[0].length_beats - notes[1].start_beat).abs() < 1e-6);
        assert!((notes[1].start_beat - 0.35).abs() < 1e-6);
        assert!((notes[1].start_beat + notes[1].length_beats - 0.5).abs() < 1e-6);
    }

    #[test]
    fn an_amount_is_kept_in_range_and_a_non_number_refused() {
        assert_eq!(Swing::with_amount(90.0), Some(swing(75.0)));
        assert_eq!(Swing::with_amount(10.0), Some(Swing::STRAIGHT));
        assert_eq!(Swing::with_amount(f32::NAN), None);
    }
}
