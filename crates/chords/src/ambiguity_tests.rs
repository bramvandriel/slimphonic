//! The ambiguity catalogue: where two readings are defensible, the one a jazz musician
//! reads first, and why.

use crate::test_util::*;
use crate::*;
use Alteration::*;
use Kind as K;

const C: u8 = 0;
const E: u8 = 4;
const F: u8 = 5;
const GB: u8 = 6;
const G: u8 = 7;
const A: u8 = 9;

fn reads_as(text: &str, expected: Chord) -> Reading {
    let r = read(text);
    assert!(!r.fallback, "{text}");
    assert_eq!(r.chord, expected, "{text}");
    r
}

fn has_alternate(r: &Reading, root: u8, kind: Kind) -> &Alternate {
    r.alternates
        .iter()
        .find(|a| a.chord.root == root && a.chord.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} on {root} among {:?}", r.alternates))
}

#[test]
fn c6_and_am7_are_told_apart_by_the_bass() {
    let c6 = reads_as("C4 E4 G4 A4", chord(C, K::Sixth, &[], &[], C));
    assert_eq!(c6.why.bass_role, 0);
    assert_eq!(has_alternate(&c6, A, K::Minor7).why.bass_role, 1);
    reads_as("A3 C4 E4 G4", chord(A, K::Minor7, &[], &[], A));
}

#[test]
fn an_inverted_sixth_with_a_chord_tone_in_the_bass_is_the_minor_seventh_by_prior() {
    // E-G-C-A: the E is C6's third and Am7's fifth, one bass class, so the prior decides.
    let r = reads_as("E3 G3 C4 A4", chord(A, K::Minor7, &[], &[], E));
    let c6 = has_alternate(&r, C, K::Sixth);
    assert_eq!((r.why.bass_role, c6.why.bass_role), (1, 1));
    assert_eq!(
        (r.why.prior, c6.why.prior),
        (Prior::Seventh, Prior::SixthOrAdd)
    );
}

#[test]
fn cm6_and_am7b5_are_told_apart_by_the_bass() {
    reads_as("C4 Eb4 G4 A4", chord(C, K::MinorSixth, &[], &[], C));
    reads_as("A3 C4 Eb4 G4", chord(A, K::HalfDiminished7, &[], &[], A));
}

#[test]
fn a_diminished_seventh_is_rooted_on_its_bass() {
    reads_as("C4 Eb4 Gb4 A4", chord(C, K::Diminished7, &[], &[], C));
    reads_as("Eb4 Gb4 A4 C5", chord(3, K::Diminished7, &[], &[], 3));
    reads_as("A3 Eb4 C5 Gb5", chord(A, K::Diminished7, &[], &[], A));
}

#[test]
fn an_augmented_triad_is_rooted_on_its_bass() {
    reads_as("C4 E4 G#4", chord(C, K::Augmented, &[], &[], C));
    reads_as("E4 G#4 C5", chord(E, K::Augmented, &[], &[], E));
    reads_as("G#3 C4 E4", chord(8, K::Augmented, &[], &[], 8));
}

#[test]
fn csus4_and_fsus2_are_told_apart_by_the_bass() {
    reads_as("C4 F4 G4", chord(C, K::Sus4, &[], &[], C));
    reads_as("F3 G3 C4", chord(F, K::Sus2, &[], &[], F));
    // G in the bass: stacked fourths, rooted on the bass.
    reads_as("G3 C4 F4", chord(G, K::Quartal, &[], &[], G));
}

#[test]
fn seven_sus4_is_its_own_kind_not_an_eleven_with_gaps() {
    let r = reads_as("C4 F4 G4 Bb4", chord(C, K::Dominant7Sus4, &[], &[], C));
    assert_eq!(r.why.omissions + r.why.optional_omissions, 0);
    // Stacked fourths without the fifth are quartal, not a 7sus4 missing its fifth.
    reads_as("C4 F4 Bb4", chord(C, K::Quartal, &[], &[], C));
}

#[test]
fn add9_has_a_third_and_sus2_has_none() {
    reads_as("C4 D4 E4 G4", chord(C, K::Add9, &[], &[], C));
    reads_as("C4 E4 G4 D5", chord(C, K::Add9, &[], &[], C));
    reads_as("C4 D4 G4", chord(C, K::Sus2, &[], &[], C));
    reads_as("C4 G4 D5", chord(C, K::Sus2, &[], &[], C));
}

#[test]
fn a_sixth_stays_a_sixth_until_a_seventh_sounds_and_makes_it_a_thirteen() {
    reads_as("C4 E4 G4 A4", chord(C, K::Sixth, &[], &[], C));
    reads_as("C4 E4 G4 D5 A5", chord(C, K::SixNine, &[], &[], C));
    // With the seventh: a 13, its 9 optional.
    let r = reads_as("C4 E4 G4 Bb4 A5", chord(C, K::Dominant13, &[], &[2], C));
    assert_eq!((r.why.omissions, r.why.optional_omissions), (0, 1));
    reads_as("C3 Bb3 E4 A4", chord(C, K::Dominant13, &[], &[2, 7], C));
    reads_as("C4 E4 G4 Bb4 D5 A5", chord(C, K::Dominant13, &[], &[], C));
    reads_as("C4 E4 G4 B4 D5 A5", chord(C, K::Major13, &[], &[], C));
}

#[test]
fn tritone_substitutes_share_their_notes_and_the_bass_picks_the_root() {
    let c = reads_as("C4 E4 Gb4 Bb4", chord(C, K::Dominant7, &[FlatFive], &[], C));
    has_alternate(&c, GB, K::Dominant7);
    reads_as(
        "Gb3 Bb3 C4 E4",
        chord(GB, K::Dominant7, &[FlatFive], &[], GB),
    );
    let c7_sharp9 = reads_as(
        "C4 E4 Bb4 D#5",
        chord(C, K::Dominant7, &[SharpNine], &[7], C),
    );
    assert_eq!(c7_sharp9.why.alterations, 1);
}

#[test]
fn a_rootless_voicing_is_read_only_with_the_option() {
    // The tritone E-Bb: no rooted chord explains it.
    let off = identify(&notes("E4 Bb4"), None, Options::default()).unwrap();
    assert!(off.fallback);
    assert_eq!(off.chord.root, E);
    let on = identify(&notes("E4 Bb4"), None, Options { rootless: true }).unwrap();
    assert!(!on.fallback);
    assert_eq!(on.why.missing_root, 1);
    assert_eq!(on.chord.kind, K::Dominant7);
    assert_ne!(on.chord.omissions & 1, 0, "the root is marked omitted");
    assert_eq!(on.chord.pitch_classes(), (1 << E) | (1 << 10));
}

#[test]
fn a_sounding_root_wins_over_a_rootless_reading_even_with_the_option() {
    // E-G-Bb-D is C9 without its root, and Em7b5 with one: the sounding root wins.
    for rootless in [false, true] {
        let r = identify(&notes("E3 G3 Bb3 D4"), None, Options { rootless }).unwrap();
        assert_eq!(r.chord, chord(E, K::HalfDiminished7, &[], &[], E));
    }
}

#[test]
fn the_key_breaks_a_tie_between_tritone_substitutes_over_a_shared_bass() {
    // E is C7b5's third and Gb7b5's seventh: one bass class, everything else equal.
    let notes = "E3 Bb3 C4 Gb4";
    let no_key = read(notes);
    let in_f = read_in(notes, Key::major(F));
    assert_eq!(in_f.chord, chord(C, K::Dominant7, &[FlatFive], &[], E));
    assert_eq!(in_f.why.root_outside_key, 0);
    let in_b = read_in(notes, Key::major(11));
    assert_eq!(in_b.chord, chord(GB, K::Dominant7, &[FlatFive], &[], E));
    assert_eq!(in_b.why.root_outside_key, 0);
    // Without a key the fixed order picks the root nearer above the bass.
    assert_eq!(no_key.chord.root, GB);
}

#[test]
fn the_key_breaks_a_tie_between_rootless_readings() {
    let rootless = Options { rootless: true };
    let no_key = identify(&notes("E4 Bb4"), None, rootless).unwrap();
    assert_eq!(no_key.chord.root, GB);
    let in_c = identify(&notes("E4 Bb4"), Some(Key::major(C)), rootless).unwrap();
    assert_eq!(in_c.chord.root, C);
    assert_eq!(in_c.chord.kind, K::Dominant7);
}

#[test]
fn the_key_never_overrides_the_bass() {
    // In F major Gb is outside the key and C inside, but Gb in the bass is the root.
    let r = read_in("Gb3 Bb3 C4 E4", Key::major(F));
    assert_eq!(r.chord, chord(GB, K::Dominant7, &[FlatFive], &[], GB));
    assert_eq!(r.why.root_outside_key, 1);
    let r = read_in("A3 C4 E4 G4", Key::major(C));
    assert_eq!(r.chord.kind, K::Minor7);
}

#[test]
fn role_of_names_every_tone_of_a_thirteen_chord() {
    let c13 = read("C4 E4 G4 Bb4 D5 A5").chord;
    assert_eq!(c13.role_of(60), Role::Root);
    assert_eq!(c13.role_of(64), Role::Third);
    assert_eq!(c13.role_of(67), Role::Fifth);
    assert_eq!(c13.role_of(70), Role::Seventh);
    assert_eq!(c13.role_of(74), Role::Degree(9, false));
    assert_eq!(c13.role_of(81), Role::Degree(13, false));
    assert_eq!(c13.role_of(65), Role::NotInChord);
    assert_eq!(c13.role_of(61), Role::NotInChord);
    // Altered tones, octave-free.
    let alt = chord(C, K::Dominant13, &[FlatNine, SharpEleven], &[2], C);
    assert_eq!(alt.role_of(1), Role::Degree(9, true));
    assert_eq!(alt.role_of(18), Role::Degree(11, true));
    let sharp_nine = chord(C, K::Dominant7, &[SharpNine, FlatThirteen], &[], C);
    assert_eq!(sharp_nine.role_of(63), Role::Degree(9, true));
    assert_eq!(sharp_nine.role_of(68), Role::Degree(13, true));
    assert_eq!(
        chord(C, K::Dominant7, &[FlatFive], &[], C).role_of(66),
        Role::Fifth
    );
    assert_eq!(
        chord(C, K::Diminished7, &[], &[], C).role_of(69),
        Role::Seventh
    );
    // An omitted fifth does not sound; a rootless chord keeps its root.
    assert_eq!(
        chord(C, K::Dominant7, &[], &[7], C).role_of(67),
        Role::NotInChord
    );
    assert_eq!(
        chord(C, K::Dominant7, &[], &[0, 7], E).role_of(72),
        Role::Root
    );
}

#[test]
fn notes_in_lists_every_note_of_the_chord_in_the_range() {
    let c = chord(C, K::Major, &[], &[], C);
    assert_eq!(c.notes_in(60..=72).collect::<Vec<_>>(), [60, 64, 67, 72]);
    assert_eq!(c.notes_in(61..=63).count(), 0);
    assert_eq!(c.notes_in(120..=255).collect::<Vec<_>>(), [120, 124, 127]);
    assert_eq!(
        c.notes_in(core::ops::RangeInclusive::new(72, 60)).count(),
        0
    );
    let am7 = chord(A, K::Minor7, &[], &[], C);
    assert_eq!(am7.notes_in(0..=11).collect::<Vec<_>>(), [0, 4, 7, 9]);
}

#[test]
fn no_notes_give_no_reading() {
    assert!(identify(&[], None, Options::default()).is_none());
    assert!(identify(&[128, 200, 255], None, Options { rootless: true }).is_none());
}

#[test]
fn one_pitch_class_falls_back_to_the_bass() {
    for text in ["C4", "C3 C4 C5 C4"] {
        let r = read(text);
        assert!(r.fallback);
        assert_eq!(r.chord.root, C);
        assert_eq!(r.chord.pitch_classes(), 1);
        assert!(r.alternates.is_empty());
    }
}

#[test]
fn a_cluster_no_kind_explains_falls_back_to_the_bass_with_what_explains_most() {
    let r = read("C4 C#4 D4 G4");
    assert!(r.fallback);
    assert_eq!(r.chord, chord(C, K::Sus2, &[], &[], C));
    assert_eq!(r.why.unexplained, 1);
}

#[test]
fn duplicates_and_octaves_do_not_change_the_reading() {
    let plain = read("C4 E4 G4 Bb4");
    for text in [
        "C4 E4 G4 Bb4 E5 C6",
        "C3 C4 G4 E5 Bb5 G6 E4",
        "C4 C4 E4 E4 G4 Bb4 Bb4",
    ] {
        assert_eq!(read(text), plain, "{text}");
    }
}

#[test]
fn notes_above_127_are_ignored() {
    let with_junk = identify(&[200, 64, 67, 60, 128], None, Options::default()).unwrap();
    assert_eq!(with_junk, read("C4 E4 G4"));
}
