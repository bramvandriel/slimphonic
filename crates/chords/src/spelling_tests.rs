//! The letter spelling, moved here from the app's note names with its tests.

use crate::*;

const HARMONIC_MINOR: [u8; 7] = [0, 2, 3, 5, 7, 8, 11];
const UNSPELLABLE: SpellingKey = SpellingKey::new(0, [0, 4, 5, 6, 7, 9, 11]);

/// The pitch-class name of middle C plus `pc`, spelt in `key`.
fn name_in(key: SpellingKey, pc: u8) -> String {
    let name = note_name(60 + pc, Some(key));
    name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-')
        .to_string()
}

#[test]
fn note_names_are_spelt_by_the_key() {
    assert_eq!(name_in(SpellingKey::major(2), 1), "C#");
    assert_eq!(name_in(SpellingKey::major(1), 1), "Db");
    assert_eq!(name_in(SpellingKey::major(5), 10), "Bb");
    assert_eq!(name_in(SpellingKey::natural_minor(9), 8), "G#");
    assert_eq!(name_in(SpellingKey::major(4), 3), "D#");
    assert_eq!(name_in(SpellingKey::major(0), 1), "C#");
    assert_eq!(name_in(SpellingKey::major(1), 0), "C");
}

#[test]
fn names_follow_the_key_with_few_areas_or_four_fifths_of_the_time_in_the_scale() {
    // Seconds on D, in D minor, and on C#, outside it.
    for (inside, outside, areas, expected) in [
        (0.0, 5.0, 7, true),
        (0.0, 5.0, 8, false),
        (8.0, 2.0, 8, true),
        (7.9, 2.1, 8, false),
        (0.0, 0.0, 8, true),
    ] {
        let mut secs = [0.0; 12];
        (secs[2], secs[1]) = (inside, outside);
        let follow = names_follow_key(&secs, areas, Key::natural_minor(2).degrees);
        assert_eq!(follow, expected, "{inside} {outside} {areas}");
    }
}

#[test]
fn a_tie_between_sharp_and_flat_roots_takes_sharps() {
    assert_eq!(name_in(SpellingKey::major(6), 6), "F#");
    assert_eq!(name_in(SpellingKey::major(6), 5), "E#");
    assert_eq!(name_in(SpellingKey::natural_minor(1), 1), "C#");
}

#[test]
fn note_name_stays_in_sharps_and_the_octave_follows_the_letter() {
    assert_eq!(note_name(61, None), "C#4");
    assert_eq!(note_name(61, Some(SpellingKey::major(1))), "Db4");
    assert_eq!(
        note_name(60, Some(SpellingKey::new(1, HARMONIC_MINOR))),
        "B#3"
    );
    assert_eq!(note_name(59, Some(SpellingKey::major(6))), "B3");
}

#[test]
fn a_key_needing_a_double_accidental_is_not_spelt() {
    // A second degree four semitones up would be D##: the whole key falls back to sharps.
    assert_eq!(UNSPELLABLE.letters(), None);
    assert_eq!(note_name(66, Some(UNSPELLABLE)), "F#4");
    // G# harmonic minor would need F##, so it is spelt as Ab harmonic minor.
    assert_eq!(name_in(SpellingKey::new(8, HARMONIC_MINOR), 11), "Cb");
}

#[test]
fn note_name_matches_established_app_conventions() {
    // Scientific pitch: middle C = 60 = "C4".
    assert_eq!(note_name(60, None), "C4");
    assert_eq!(note_name(72, None), "C5");
    assert_eq!(note_name(63, None), "D#4");
    assert_eq!(note_name(0, None), "C-1");
    assert_eq!(note_name(127, None), "G9");
}

#[test]
fn every_spelt_key_spells_each_degree_on_its_own_letter_with_at_most_one_accidental() {
    for tonic in 0..12 {
        for key in [
            SpellingKey::major(tonic),
            SpellingKey::natural_minor(tonic),
            SpellingKey::new(tonic, HARMONIC_MINOR),
        ] {
            let Some(table) = key.letters() else {
                continue;
            };
            let spelt: Vec<Spelt> = table.iter().flatten().copied().collect();
            assert_eq!(spelt.len(), 7, "{key:?}");
            let mut letters: Vec<u8> = spelt.iter().map(|s| s.letter).collect();
            letters.sort_unstable();
            letters.dedup();
            assert_eq!(letters.len(), 7, "{key:?}");
            for (pc, s) in table.iter().enumerate() {
                if let Some(s) = s {
                    assert_eq!(s.pitch_class() as usize, pc);
                    assert!(s.accidental.abs() <= 1);
                }
            }
        }
    }
}

#[test]
fn chord_spelling_follows_the_key_inside_it_and_its_direction_outside() {
    let ab = Spelling::Key(SpellingKey::major(8));
    assert_eq!(ab.spell(1).to_string(), "Db");
    let a = Spelling::Key(SpellingKey::major(9));
    assert_eq!(a.spell(1).to_string(), "C#");
    // Outside the key: C major and the flat keys use flats, the sharp keys sharps.
    assert_eq!(
        Spelling::Key(SpellingKey::major(0)).spell(10).to_string(),
        "Bb"
    );
    assert_eq!(
        Spelling::Key(SpellingKey::major(5)).spell(1).to_string(),
        "Db"
    );
    assert_eq!(a.spell(3).to_string(), "D#");
    assert_eq!(Spelling::Flats.spell(6).to_string(), "Gb");
    assert_eq!(Spelling::Key(UNSPELLABLE).spell(10).to_string(), "A#");
}
