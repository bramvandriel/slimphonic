//! Chord names: the house style per kind, alterations, omissions, spelling, and the round
//! trip through `parse`.

use crate::test_util::chord;
use crate::*;
use Alteration::*;

const C_MAJOR: Spelling = Spelling::Key(SpellingKey::major(0));
const G_MAJOR: Spelling = Spelling::Key(SpellingKey::major(7));

/// Every kind's name on C (in flats) and on F# (in G major), in table order.
const KIND_NAMES: [(Kind, &str, &str); 41] = [
    (Kind::Major, "C", "F#"),
    (Kind::Minor, "Cm", "F#m"),
    (Kind::Diminished, "Cdim", "F#dim"),
    (Kind::Augmented, "Caug", "F#aug"),
    (Kind::Sus2, "Csus2", "F#sus2"),
    (Kind::Sus4, "Csus4", "F#sus4"),
    (Kind::Sus2Sus4, "Csus2sus4", "F#sus2sus4"),
    (Kind::Power, "C5", "F#5"),
    (Kind::Sixth, "C6", "F#6"),
    (Kind::MinorSixth, "Cm6", "F#m6"),
    (Kind::SixNine, "C6/9", "F#6/9"),
    (Kind::MinorSixNine, "Cm6/9", "F#m6/9"),
    (Kind::Add9, "Cadd9", "F#add9"),
    (Kind::MinorAdd9, "Cmadd9", "F#madd9"),
    (Kind::Add11, "Cadd11", "F#add11"),
    (Kind::MinorAdd11, "Cmadd11", "F#madd11"),
    (Kind::Major7, "Cmaj7", "F#maj7"),
    (Kind::Dominant7, "C7", "F#7"),
    (Kind::Minor7, "Cm7", "F#m7"),
    (Kind::MinorMajor7, "CmMaj7", "F#mMaj7"),
    (Kind::HalfDiminished7, "Cm7b5", "F#m7b5"),
    (Kind::Diminished7, "Cdim7", "F#dim7"),
    (Kind::DiminishedMajor7, "CdimMaj7", "F#dimMaj7"),
    (Kind::AugmentedMajor7, "Cmaj7#5", "F#maj7#5"),
    (Kind::Dominant7Sus4, "C7sus4", "F#7sus4"),
    (Kind::Dominant7Sus2, "C7sus2", "F#7sus2"),
    (Kind::Major7Sus4, "Cmaj7sus4", "F#maj7sus4"),
    (Kind::Major7Sus2, "Cmaj7sus2", "F#maj7sus2"),
    (Kind::Major9, "Cmaj9", "F#maj9"),
    (Kind::Dominant9, "C9", "F#9"),
    (Kind::Minor9, "Cm9", "F#m9"),
    (Kind::MinorMajor9, "CmMaj9", "F#mMaj9"),
    (Kind::Major11, "Cmaj11", "F#maj11"),
    (Kind::Dominant11, "C11", "F#11"),
    (Kind::Minor11, "Cm11", "F#m11"),
    (Kind::Major13, "Cmaj13", "F#maj13"),
    (Kind::Dominant13, "C13", "F#13"),
    (Kind::Minor13, "Cm13", "F#m13"),
    (Kind::Dominant13Sus4, "C13sus4", "F#13sus4"),
    (Kind::Quartal, "Cq3", "F#q3"),
    (Kind::Quartal4, "Cq4", "F#q4"),
];

#[test]
fn every_kind_names_itself_in_the_house_style_on_c_and_on_f_sharp() {
    assert_eq!(KIND_NAMES.len(), Kind::ALL.len());
    for (i, (kind, on_c, on_f_sharp)) in KIND_NAMES.into_iter().enumerate() {
        assert_eq!(Kind::ALL[i], kind, "table order");
        assert_eq!(chord(0, kind, &[], &[], 0).name(Spelling::Flats), on_c);
        assert_eq!(chord(6, kind, &[], &[], 6).name(G_MAJOR), on_f_sharp);
        // Each name reads back as that kind with every tone sounding.
        assert_eq!(parse(on_c), Ok(chord(0, kind, &[], &[], 0)), "{on_c}");
        assert_eq!(parse(on_f_sharp), Ok(chord(6, kind, &[], &[], 6)));
    }
}

#[test]
fn alterations_follow_the_symbol_in_the_stated_order() {
    let all = chord(
        0,
        Kind::Dominant7,
        &[
            FlatThirteen,
            SharpEleven,
            SharpNine,
            FlatNine,
            SharpFive,
            FlatFive,
        ],
        &[],
        0,
    );
    assert_eq!(all.name(Spelling::Flats), "C7b5#5b9#9#11b13");
    let cases: [(Kind, &[Alteration], &str); 8] = [
        (Kind::Dominant7, &[FlatNine], "C7b9"),
        (Kind::Dominant7, &[SharpNine, FlatThirteen], "C7#9b13"),
        (Kind::Major7, &[SharpEleven], "Cmaj7#11"),
        (Kind::Dominant13, &[FlatNine, SharpEleven], "C13b9#11"),
        (Kind::Minor7, &[FlatThirteen], "Cm7b13"),
        (Kind::Dominant7Sus4, &[FlatNine], "C7sus4b9"),
        (Kind::SixNine, &[SharpEleven], "C6/9#11"),
        (Kind::Dominant9, &[FlatFive], "C9b5"),
    ];
    for (kind, alterations, name) in cases {
        let c = chord(0, kind, alterations, &[], 0);
        assert_eq!(c.name(Spelling::Flats), name);
        assert_eq!(parse(name), Ok(c), "{name}");
    }
}

#[test]
fn an_alteration_on_a_major_triad_is_bracketed_so_it_never_joins_the_root() {
    let c = chord(0, Kind::Major, &[SharpFive], &[], 0);
    assert_eq!(c.name(Spelling::Flats), "C(#5)");
    let two = chord(0, Kind::Major, &[FlatFive, FlatNine], &[], 0);
    assert_eq!(two.name(Spelling::Flats), "C(b5,b9)");
    // The plain form is another chord: C# as a power chord.
    assert_eq!(parse("C#5"), Ok(chord(1, Kind::Power, &[], &[], 1)));
    assert_eq!(parse("C(#5)"), Ok(chord(0, Kind::Augmented, &[], &[], 0)));
}

#[test]
fn costly_omissions_are_named_and_optional_ones_are_not() {
    let no5 = chord(0, Kind::Dominant7, &[], &[7], 0);
    assert_eq!(no5.name(Spelling::Flats), "C7(no5)");
    assert_eq!(parse("C7(no5)"), Ok(no5));
    let alt_no5 = chord(0, Kind::Dominant7, &[FlatNine], &[7], 4);
    assert_eq!(alt_no5.name(Spelling::Flats), "C7b9(no5)/E");
    assert_eq!(parse("C7b9(no5)/E"), Ok(alt_no5));
    // A 13 without its 9 is still that 13; the name shows the kind.
    let no9 = chord(0, Kind::Dominant13, &[], &[2], 0);
    assert_eq!(no9.name(Spelling::Flats), "C13");
    let eleven_no3 = chord(0, Kind::Dominant11, &[], &[4], 0);
    assert_eq!(eleven_no3.name(Spelling::Flats), "C11");
    // Not canonical, but every shown degree is named in order.
    let odd = chord(0, Kind::Dominant7, &[], &[4, 7, 10], 0);
    assert_eq!(odd.name(Spelling::Flats), "C7(no3)(no5)(no7)");
    let rootless = chord(0, Kind::Dominant9, &[], &[0], 4);
    assert_eq!(rootless.name(Spelling::Flats), "C9(no root)/E");
    assert_eq!(parse("C9(no root)/E"), Ok(rootless));
}

#[test]
fn root_and_bass_follow_the_keys_spelling_without_double_accidentals() {
    let ab_major = Spelling::Key(SpellingKey::major(8));
    let a_major = Spelling::Key(SpellingKey::major(9));
    let db = chord(1, Kind::Major7, &[], &[], 5);
    assert_eq!(db.name(ab_major), "Dbmaj7/F");
    // F is outside A major, whose direction is sharps: plain F.
    assert_eq!(db.name(a_major), "C#maj7/F");
    let a_in_a = chord(1, Kind::Minor7, &[], &[], 5);
    assert_eq!(a_in_a.name(a_major), "C#m7/F");
    assert_eq!(chord(5, Kind::Major, &[], &[], 1).name(a_major), "F/C#");
    assert_eq!(db.name(Spelling::Flats), "Dbmaj7/F");
    assert_eq!(
        chord(10, Kind::Dominant7, &[], &[], 10).name(C_MAJOR),
        "Bb7"
    );
    for root in 0..12 {
        for tonic in 0..12 {
            for spelling in [
                Spelling::Flats,
                Spelling::Key(SpellingKey::major(tonic)),
                Spelling::Key(SpellingKey::natural_minor(tonic)),
                Spelling::Key(SpellingKey::new(tonic, [0, 2, 3, 5, 7, 8, 11])),
            ] {
                let s = spelling.spell(root);
                assert_eq!(s.pitch_class(), root);
                let name = chord(root, Kind::Minor7, &[], &[], root).name(spelling);
                assert!(!name.contains("##") && !name.contains("bb"), "{name}");
            }
        }
    }
}

#[test]
fn an_inversion_names_its_bass() {
    let first = chord(0, Kind::Major, &[], &[], 4);
    assert_eq!(first.name(Spelling::Flats), "C/E");
    let seventh = chord(2, Kind::Minor7, &[], &[], 0);
    assert_eq!(seventh.name(C_MAJOR), "Dm7/C");
    let foreign = chord(0, Kind::Major, &[], &[], 2);
    assert_eq!(foreign.name(Spelling::Flats), "C/D");
    assert_eq!(parse("C/D"), Ok(foreign));
}

/// `c` with every optional tone sounding: what its name reads back as.
pub(crate) fn filled(c: Chord) -> Chord {
    Chord {
        omissions: c.omissions & !c.kind.shape().optional,
        ..c
    }
}

#[test]
fn every_chord_on_every_root_names_and_parses_back_to_itself() {
    let mut spellings = vec![Spelling::Flats];
    for tonic in [0, 2, 3, 6, 8, 9, 11] {
        spellings.push(Spelling::Key(SpellingKey::major(tonic)));
        spellings.push(Spelling::Key(SpellingKey::natural_minor(tonic)));
    }
    let (mut exact, mut with_optional_omissions) = (0, 0);
    for root in 0..12 {
        for c in all_chords(root) {
            let expected = filled(c);
            assert!(expected.is_canonical(), "{c:?} filled is not canonical");
            for &s in &spellings {
                let name = c.name(s);
                assert_eq!(parse(&name), Ok(expected), "{name} from {c:?}");
            }
            if expected == c {
                exact += 1;
            } else {
                with_optional_omissions += 1;
            }
        }
    }
    println!(
        "round trip: {exact} chords exactly, {with_optional_omissions} with optional \
         omissions read back as their kind"
    );
    assert!(exact > 12 * 400);
}

#[test]
fn a_parsed_name_named_again_parses_to_the_same_chord() {
    for text in [
        "C9sus4",
        "Cmaj7#5",
        "C7alt",
        "Cø",
        "C+7",
        "Bbm6/9",
        "F#13#11/A#",
        "Ebsus2sus4",
        "G7(b9,#9)",
        "Am(maj7)",
        "Dbadd9/F",
        "Calt",
    ] {
        let first = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let name = first.name(Spelling::Flats);
        let again = parse(&name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(again, filled(first), "{text} -> {name}");
        assert_eq!(again.name(Spelling::Flats), name);
    }
}
