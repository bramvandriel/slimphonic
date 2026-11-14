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
//!
//! Feel moves that same off-beat point by a fixed time on top (Bram, 2026-10-31: swing and
//! feel are the whole timing model; accent is out, humanize and push/drag are solved
//! elsewhere): later is laid back, earlier pushes. It is in the code and not on the knob
//! yet, so it stays 0 and is not saved.

use crate::tempo_map::TempoMap;
use crate::time_signature::TimeSignature;

/// One swing unit: a sixteenth, in quarter-note beats.
const UNIT_BEATS: f64 = 0.25;
/// A pair of units.
const PAIR_BEATS: f64 = 2.0 * UNIT_BEATS;
/// The amount's range, in percent of a pair: straight to a dotted feel.
pub(crate) const SWING_MIN: f32 = 50.0;
pub(crate) const SWING_MAX: f32 = 75.0;

/// The most feel may move the off-beat, in milliseconds either way.
pub(crate) const FEEL_MAX_MS: f32 = 30.0;
/// However swing and feel combine, the off-beat stays this far (in pairs) inside its pair,
/// so the warp keeps rising.
const MID_MARGIN: f64 = 0.05;

/// The project's swing: an amount, and a feel on top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Swing {
    /// Where a pair's second sixteenth starts, in percent of the pair:
    /// `SWING_MIN..=SWING_MAX`.
    pub(crate) amount: f32,
    /// How much later (positive, laid back) or earlier (negative, pushing) that
    /// sixteenth plays besides, in milliseconds: `-FEEL_MAX_MS..=FEEL_MAX_MS`.
    pub(crate) feel_ms: f32,
}

impl Default for Swing {
    fn default() -> Self {
        Self::STRAIGHT
    }
}

impl Swing {
    pub(crate) const STRAIGHT: Self = Self {
        amount: SWING_MIN,
        feel_ms: 0.0,
    };

    /// This swing with `amount` kept in range; `None` for a value that is no number.
    pub(crate) fn with_amount(self, amount: f32) -> Option<Self> {
        amount.is_finite().then(|| Self {
            amount: amount.clamp(SWING_MIN, SWING_MAX),
            ..self
        })
    }

    /// This swing with `feel_ms` kept in range; `None` for a value that is no number.
    #[cfg(test)]
    pub(crate) fn with_feel(self, feel_ms: f32) -> Option<Self> {
        feel_ms.is_finite().then(|| Self {
            feel_ms: feel_ms.clamp(-FEEL_MAX_MS, FEEL_MAX_MS),
            ..self
        })
    }

    pub(crate) fn is_straight(self) -> bool {
        self.amount <= SWING_MIN && self.feel_ms == 0.0
    }

    /// Where the pair starting at `pair_start` plays its second sixteenth, in beats into the
    /// pair: the Feel is milliseconds, converted at the song's tempo where the pair starts.
    fn mid(self, pair_start: f64, map: &TempoMap) -> f64 {
        let swung = PAIR_BEATS * f64::from(self.amount.clamp(SWING_MIN, SWING_MAX)) / 100.0;
        let feel = crate::time::beat_at_seconds(
            f64::from(self.feel_ms.clamp(-FEEL_MAX_MS, FEEL_MAX_MS)) / 1000.0,
            map.bpm_at(pair_start).max(1.0),
        );
        (swung + feel).clamp(PAIR_BEATS * MID_MARGIN, PAIR_BEATS * (1.0 - MID_MARGIN))
    }

    /// Where `beat` (song beats, as written) plays on `map`.
    pub(crate) fn warp(self, beat: f64, meter: TimeSignature, map: &TempoMap) -> f64 {
        self.map(beat, meter, |pair_start, x| {
            let mid = self.mid(pair_start, map);
            if x < UNIT_BEATS {
                x * mid / UNIT_BEATS
            } else {
                mid + (x - UNIT_BEATS) * (PAIR_BEATS - mid) / UNIT_BEATS
            }
        })
    }

    /// Where a note played at `beat` is written: `warp`'s inverse, exact since the warp is
    /// strictly increasing.
    pub(crate) fn unwarp(self, beat: f64, meter: TimeSignature, map: &TempoMap) -> f64 {
        self.map(beat, meter, |pair_start, x| {
            let mid = self.mid(pair_start, map);
            if x < mid {
                x * UNIT_BEATS / mid
            } else {
                UNIT_BEATS + (x - mid) * UNIT_BEATS / (PAIR_BEATS - mid)
            }
        })
    }

    /// `f(pair start, offset)` applied to the offset inside `beat`'s pair; the beat itself
    /// where there is no whole pair (before the song, a bar's odd unit, straight swing).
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
        pair_start + f(pair_start, beat - pair_start)
    }

    /// Every note's start and end moved to where they play, and its expression points
    /// with it: each point's absolute beat takes the same warp.
    pub(crate) fn apply(
        self,
        notes: &mut [crate::audio::CurvedNote],
        meter: TimeSignature,
        map: &TempoMap,
    ) {
        if self.is_straight() {
            return;
        }
        for curved in notes {
            let note = &mut curved.note;
            let start = f64::from(note.start_beat);
            let end = start + f64::from(note.length_beats);
            let (warped_start, warped_end) =
                (self.warp(start, meter, map), self.warp(end, meter, map));
            note.start_beat = warped_start as f32;
            note.length_beats = (warped_end - warped_start) as f32;
            for point in curved.curves.iter_mut().flatten() {
                let at = self.warp(start + f64::from(point.offset_beats), meter, map);
                point.offset_beats = (at - warped_start) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: TimeSignature = TimeSignature::COMMON;

    fn flat(bpm: f64) -> TempoMap {
        TempoMap::flat(bpm)
    }

    fn swing(amount: f32) -> Swing {
        Swing::STRAIGHT.with_amount(amount).unwrap()
    }

    /// Straight swing returns every beat exactly, not merely near it.
    #[test]
    fn straight_swing_moves_nothing() {
        for beat in [0.0, 0.1, 0.25, 0.3, 1.75, 17.13] {
            assert_eq!(Swing::STRAIGHT.warp(beat, FOUR, &flat(120.0)), beat);
            assert_eq!(Swing::STRAIGHT.unwarp(beat, FOUR, &flat(120.0)), beat);
        }
    }

    /// The pair's second sixteenth lands at the amount; the beat and the eighths stay.
    #[test]
    fn the_off_sixteenth_moves_to_the_amount_and_the_eighths_stay() {
        let s = swing(75.0);
        assert!((s.warp(0.25, FOUR, &flat(120.0)) - 0.375).abs() < 1e-12);
        assert!((s.warp(4.75, FOUR, &flat(120.0)) - 4.875).abs() < 1e-12);
        for beat in [0.0, 0.5, 1.0, 3.5, 4.0] {
            assert!(
                (s.warp(beat, FOUR, &flat(120.0)) - beat).abs() < 1e-12,
                "{beat}"
            );
        }
        let triplet = swing(66.666_67);
        assert!((triplet.warp(0.25, FOUR, &flat(120.0)) - 1.0 / 3.0).abs() < 1e-6);
    }

    /// The warp only ever moves forward and the unwarp takes it back exactly.
    #[test]
    fn the_warp_rises_and_unwarps_exactly() {
        let s = swing(62.0);
        let mut last = -1.0;
        for i in 0..=800 {
            let beat = i as f64 / 100.0;
            let played = s.warp(beat, FOUR, &flat(120.0));
            assert!(played > last, "rises at {beat}");
            last = played;
            assert!(
                (s.unwarp(played, FOUR, &flat(120.0)) - beat).abs() < 1e-9,
                "{beat}"
            );
        }
    }

    /// In 7/16 the bar's odd seventh sixteenth plays straight; the pairs restart each bar.
    #[test]
    fn an_odd_meters_last_sixteenth_plays_straight() {
        let s = swing(75.0);
        let seven_sixteen = TimeSignature::new(7, 16);
        // Bar of 1.75 beats: pairs at 0, 0.5, 1.0; the unit at 1.5 is alone.
        assert!((s.warp(1.25, seven_sixteen, &flat(120.0)) - 1.375).abs() < 1e-12);
        assert_eq!(s.warp(1.6, seven_sixteen, &flat(120.0)), 1.6);
        assert!((s.warp(1.75 + 0.25, seven_sixteen, &flat(120.0)) - (1.75 + 0.375)).abs() < 1e-12);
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
            bypass: false,
        };
        let mut curved = [note(0.0, 0.25), note(0.25, 0.25)].map(crate::audio::CurvedNote::plain);
        swing(70.0).apply(&mut curved, FOUR, &flat(120.0));
        let notes = curved.map(|c| c.note);
        assert!((notes[0].start_beat + notes[0].length_beats - notes[1].start_beat).abs() < 1e-6);
        assert!((notes[1].start_beat - 0.35).abs() < 1e-6);
        assert!((notes[1].start_beat + notes[1].length_beats - 0.5).abs() < 1e-6);
    }

    /// A note's expression points ride the same warp as the note.
    #[test]
    fn a_notes_points_move_with_it() {
        use crate::midi_clip::ExpressionPoint;
        let point = |offset_beats: f32, value: f32| ExpressionPoint {
            offset_beats,
            value,
        };
        let mut note = crate::audio::CurvedNote::plain(crate::audio::PlacedMidiNote {
            note: 60,
            start_beat: 0.25,
            length_beats: 0.25,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        });
        note.curves[0] = vec![point(0.0, 0.0), point(0.125, 1.0)];
        let mut notes = [note];
        let s = swing(70.0);
        s.apply(&mut notes, FOUR, &flat(120.0));
        let moved = &notes[0];
        let abs = |offset: f32| f64::from(moved.note.start_beat) + f64::from(offset);
        assert_eq!(moved.curves[0][0].offset_beats, 0.0);
        assert!(
            (abs(moved.curves[0][1].offset_beats) - s.warp(0.375, FOUR, &flat(120.0))).abs() < 1e-6
        );
        assert!(moved.curves[0][1].offset_beats > 0.0);
    }

    #[test]
    fn an_amount_is_kept_in_range_and_a_non_number_refused() {
        assert_eq!(Swing::STRAIGHT.with_amount(90.0), Some(swing(75.0)));
        assert_eq!(Swing::STRAIGHT.with_amount(10.0), Some(Swing::STRAIGHT));
        assert_eq!(Swing::STRAIGHT.with_amount(f32::NAN), None);
        assert_eq!(
            Swing::STRAIGHT.with_feel(99.0).unwrap().feel_ms,
            FEEL_MAX_MS
        );
    }

    /// Feel moves the off-beat by a fixed time on top of the swing: at 120 BPM 10 ms is
    /// 0.02 beats; the beat itself stays, and the warp still rises and unwarps.
    #[test]
    fn feel_moves_the_off_beat_by_a_fixed_time() {
        let laid_back = Swing::STRAIGHT.with_feel(10.0).unwrap();
        assert!(!laid_back.is_straight());
        assert!((laid_back.warp(0.25, FOUR, &flat(120.0)) - 0.27).abs() < 1e-9);
        assert!(
            (laid_back.warp(0.25, FOUR, &flat(60.0)) - 0.26).abs() < 1e-9,
            "a fixed time"
        );
        assert_eq!(laid_back.warp(0.5, FOUR, &flat(120.0)), 0.5);
        let both = swing(66.0).with_feel(-30.0).unwrap();
        let mut last = -1.0;
        for i in 0..=400 {
            let beat = i as f64 / 100.0;
            let played = both.warp(beat, FOUR, &flat(140.0));
            assert!(played > last);
            last = played;
            assert!((both.unwarp(played, FOUR, &flat(140.0)) - beat).abs() < 1e-9);
        }
    }

    /// On a ramp the Feel's milliseconds are beats at the tempo where the note's pair starts,
    /// and unwarp stays warp's exact inverse across the tempo change.
    #[test]
    fn feel_on_a_ramp_converts_at_the_tempo_of_the_notes_pair_and_round_trips() {
        let map = crate::tempo_map::test_ramp_map();
        let both = swing(62.0).with_feel(25.0).unwrap();
        for pair_start in [0.0, 2.0, 5.0, 8.5, 12.0, 20.0] {
            let at = pair_start + 0.25;
            let bpm = map.bpm_at(pair_start);
            let on_flat = both.warp(at, FOUR, &flat(bpm));
            assert!(
                (both.warp(at, FOUR, &map) - on_flat).abs() < 1e-12,
                "{pair_start}"
            );
        }
        let mut last = -1.0;
        for i in 0..=2000 {
            let beat = i as f64 / 100.0;
            let played = both.warp(beat, FOUR, &map);
            assert!(played > last, "{beat}");
            last = played;
            assert!(
                (both.unwarp(played, FOUR, &map) - beat).abs() < 1e-9,
                "{beat}"
            );
        }
    }
}
