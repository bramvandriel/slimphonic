//! The project's swing: every second sixteenth of a pair played later, MIDI only and at
//! playback only (plans/20261015.Swing.md as Bram decided it on 2026-10-31: amount first,
//! notes shown as written everywhere, recorded notes stored un-swung, the Groovebox
//! following). One pure, monotonic warp of song beats, applied to the notes the engine is
//! handed (`SlimphonicApp::publish_midi_notes`) and undone on the notes a recording
//! captures; nothing on the audio thread changes.
//!
//! The warp itself (pairs of sixteenths from each bar line, Feel in milliseconds on top) is
//! `crates/swing`, shared with the bundled note effects; this module gives it the song's
//! meter and tempo map and applies it to the app's notes. A bundled plugin hears the same
//! value through the host's `com.slimphonic.swing` extension, from the one store `song_swing.rs`.
//!
//! Feel (Bram, 2026-10-31: swing and feel are the whole timing model; accent is out,
//! humanize and push/drag are solved elsewhere) is in the code and not on the knob yet, so
//! it stays 0 and is not saved.

use crate::tempo_map::TempoMap;
use crate::time_signature::TimeSignature;

#[cfg(test)]
use ::swing::FEEL_MAX_MS;
pub(crate) use ::swing::{SWING_MAX, SWING_MIN};

/// The project's swing: the crate's value, with the methods that read the app's meter,
/// tempo map and notes. Derefs to it for `amount` and `feel_ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Swing(::swing::Swing);

impl std::ops::Deref for Swing {
    type Target = ::swing::Swing;

    fn deref(&self) -> &::swing::Swing {
        &self.0
    }
}

impl Swing {
    pub(crate) const STRAIGHT: Self = Self(::swing::Swing::STRAIGHT);

    /// This swing with `amount` kept in range; `None` for a value that is no number.
    pub(crate) fn with_amount(self, amount: f32) -> Option<Self> {
        self.0.with_amount(amount).map(Self)
    }

    /// This swing with `feel_ms` kept in range; `None` for a value that is no number.
    #[cfg(test)]
    pub(crate) fn with_feel(self, feel_ms: f32) -> Option<Self> {
        self.0.with_feel(feel_ms).map(Self)
    }

    /// Where `beat` (song beats, as written) plays on `map`.
    pub(crate) fn warp(self, beat: f64, meter: TimeSignature, map: &TempoMap) -> f64 {
        self.0
            .warp(beat, meter.quarters_per_bar(), |b| map.bpm_at(b))
    }

    /// Where a note played at `beat` is written: `warp`'s inverse.
    pub(crate) fn unwarp(self, beat: f64, meter: TimeSignature, map: &TempoMap) -> f64 {
        self.0
            .unwarp(beat, meter.quarters_per_bar(), |b| map.bpm_at(b))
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

    /// The table `crates/swing` pins, taken before the warp moved there: the app's meter and
    /// tempo map reach the crate unchanged, so `warp`, `unwarp` and `apply` give the same bits.
    #[test]
    fn the_crates_pinned_table_holds_through_the_apps_meter_tempo_map_and_apply() {
        type Row = (f32, f32, (u32, u32), f64, f64, u64, u64);
        const PINNED: &[Row] = include!("../crates/swing/src/pinned_table.in");
        for &(amount, feel_ms, (num, den), bpm, beat, warp, unwarp) in PINNED {
            let s = Swing(::swing::Swing { amount, feel_ms });
            let (meter, map) = (TimeSignature::new(num, den), flat(bpm));
            assert_eq!(s.warp(beat, meter, &map).to_bits(), warp, "warp {beat}");
            assert_eq!(
                s.unwarp(beat, meter, &map).to_bits(),
                unwarp,
                "unwarp {beat}"
            );
            let mut notes = [crate::audio::CurvedNote::plain(
                crate::audio::PlacedMidiNote {
                    note: 60,
                    start_beat: beat as f32,
                    length_beats: 0.0,
                    velocity: 100,
                    release_velocity: 64,
                    expressions: Default::default(),
                    bypass: false,
                },
            )];
            s.apply(&mut notes, meter, &map);
            let expected = s.warp(f64::from(beat as f32), meter, &map) as f32;
            assert_eq!(
                notes[0].note.start_beat.to_bits(),
                expected.to_bits(),
                "{beat}"
            );
        }
    }
}
