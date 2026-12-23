use super::*;
use crate::engine_tests::set;

const RATE: f64 = 48_000.0;

fn make(family: Family, from: u8, to: u8, strikes: u32, glide_ms: f64) -> Transition {
    let mut law = Law::new(&set(0.0), RATE);
    law.set_glide_secs(glide_ms / 1000.0);
    Transition::new(family, from, to, strikes, 0, &law)
}

#[test]
fn each_form_has_its_length_and_the_glide_is_the_longest_it_may_take() {
    use Family::{Saxophone as S, Trumpet as T};
    // (family, from, to, glide ms, length range in ms, passing partials kept): a key change
    // of 30 ms + 5 per semitone, a flip 10 ms, a valve break 10 ms, passing partials 10 to 15
    // each; Glide 0 gives each form its minimum (30, 6, 8; with no room for a passing
    // partial the flip), and a short glide shortens, then drops, the partials.
    for (family, from, to, glide, (lo, hi), count) in [
        (S, 48, 49, 60.0, (35.0, 35.0), 0),
        (S, 48, 60, 60.0, (60.0, 60.0), 0),
        (S, 48, 60, 40.0, (40.0, 40.0), 0),
        (S, 48, 60, 0.0, (30.0, 30.0), 0),
        (T, 58, 65, 60.0, (10.0, 10.0), 0),
        (T, 58, 65, 0.0, (6.0, 6.0), 0),
        (T, 58, 59, 60.0, (10.0, 10.0), 0),
        (T, 58, 59, 0.0, (8.0, 8.0), 0),
        (T, 55, 67, 60.0, (10.0, 15.0), 1),
        (T, 55, 67, 0.0, (6.0, 6.0), 0),
        (T, 58, 82, 60.0, (40.0, 60.0), 4),
        (T, 58, 82, 30.0, (24.0, 24.0), 3),
    ] {
        let t = make(family, from, to, 0, glide);
        let ms = t.len as f64 / RATE * 1000.0;
        let what = format!(
            "{family:?} {from} -> {to} glide {glide}: {ms} ms, {}",
            t.count
        );
        assert!(
            (lo - 0.05..=hi + 0.05).contains(&ms) && t.count == count,
            "{what}"
        );
    }
}

#[test]
fn the_partials_that_pass_are_those_between_the_nearest_the_target_kept() {
    // (from, to, glide ms, offsets from the target in semitones, in the order played): the
    // open series 65, 70, 74, 77 between Bb3 and Bb5 (three fit in 30 ms), the second valve
    // combination's own partials between G3 and G4 and between Ab3 and Ab4.
    for (from, to, glide, offsets) in [
        (58, 82, 30.0, vec![-12.0, -8.0, -5.0]),
        (82, 58, 30.0, vec![16.0, 12.0, 7.0]),
        (55, 67, 60.0, vec![-5.0]),
        (56, 68, 60.0, vec![-5.0]),
    ] {
        let t = make(Family::Trumpet, from, to, 0, glide);
        assert_eq!(&t.passing[..t.count], &offsets[..], "{from} -> {to}");
    }
}

#[test]
fn the_trombones_positions_follow_the_harmonic_series_of_b_flat() {
    // The keys nearest the 2nd to 7th partials of B-flat 1; a position lowers by a semitone
    // each, and a note is played on the nearest partial above it, the shortest slide.
    let partials: Vec<u8> = (2..=7)
        .map(|n| (34.0 + 12.0 * f64::from(n).log2()).round() as u8)
        .collect();
    let brass = Family::Trombone.brass().unwrap();
    assert_eq!(brass.open, &partials[..]);
    assert_eq!((brass.first, brass.fingering.len()), (41, 27));
    for (note, &valves) in (brass.first..).zip(brass.fingering) {
        let slide = (0..7).find(|p| partials.contains(&(note + p)));
        assert_eq!(Some(lowering(valves)), slide, "note {note}");
    }
}

#[test]
fn the_trombone_flips_in_one_position_and_dips_without_a_glide_in_another() {
    let t = make(Family::Trombone, 46, 53, 0, 60.0);
    assert!(t.scoop < 0.0 && !t.no_glide && t.count == 0);
    for glide in [0.0, 60.0] {
        let t = make(Family::Trombone, 46, 48, 0, glide);
        let ms = t.len as f64 / RATE * 1000.0;
        assert!((ms - 30.0).abs() < 0.05, "{ms} ms");
        assert!((2.5..=3.5).contains(&t.dip_db), "{}", t.dip_db);
        assert!(t.no_glide && t.scoop == 0.0 && t.count == 0 && t.lift == 0.0);
    }
    // A key outside the table: the plain slur.
    assert_eq!(make(Family::Trombone, 40, 48, 0, 60.0).len, 0);
}

#[test]
fn every_fingering_puts_its_note_on_an_open_partial() {
    for family in [Family::Trumpet, Family::Horn, Family::Tuba] {
        let brass = family.brass().unwrap();
        for (i, &valves) in brass.fingering.iter().enumerate() {
            let note = brass.first + i as u8;
            assert!(
                brass.open.contains(&(note + lowering(valves))),
                "{family:?} note {note}"
            );
        }
    }
}

#[test]
fn the_horn_and_the_tuba_slur_by_their_own_tables() {
    // (family, from, to, passing offsets from the target, the scoop's direction against the
    // slur's: -1 a flip, +1 a valve break): the horn's F2 and C3 are neighbours, F2 to F3
    // passes C3, C3 to D#3 changes valves; the tuba's Bb1 to Bb2 passes F2, F2 to G2 changes
    // valves.
    for (family, from, to, passing, scoop) in [
        (Family::Horn, 41, 48, vec![], -1.0),
        (Family::Horn, 41, 53, vec![-5.0], 0.0),
        (Family::Horn, 48, 51, vec![], 1.0),
        (Family::Horn, 60, 72, vec![-7.0, -5.0, -3.0], 0.0),
        (Family::Tuba, 58, 62, vec![-2.0], 0.0),
        (Family::Tuba, 34, 46, vec![-5.0], 0.0),
        (Family::Tuba, 41, 43, vec![], 1.0),
    ] {
        let t = make(family, from, to, 0, 60.0);
        let toward = if to > from { 1.0 } else { -1.0 };
        assert_eq!(
            &t.passing[..t.count],
            &passing[..],
            "{family:?} {from}-{to}"
        );
        assert_eq!(
            t.scoop.signum() * toward * f64::from(t.scoop != 0.0),
            scoop,
            "{family:?} {from}-{to}"
        );
    }
}

#[test]
fn the_depth_is_a_function_of_the_keys_and_the_strike_count() {
    let dip = |strikes| make(Family::Saxophone, 48, 55, strikes, 60.0).dip_db;
    assert_eq!(dip(3), dip(3));
    assert!((0..8).any(|s| dip(s) != dip(0)));
    // A key or a strike count the family has no form for gives the plain slur.
    assert_eq!(make(Family::Trumpet, 40, 60, 0, 60.0).len, 0);
    assert_eq!(make(Family::Plain, 48, 55, 0, 60.0).len, 0);
}
