//! Reading chord names: the variants people write, and errors that never panic.

use crate::name_tests::filled;
use crate::test_util::chord;
use crate::*;
use Alteration::*;

/// Each variant reads as `house` does; a variant that leaves an optional tone out (a 13
/// written "7(13)", without its 9) reads as that kind too.
fn same(variants: &[&str], house: &str) {
    let expected = parse(house).unwrap_or_else(|e| panic!("{house}: {e}"));
    for v in variants {
        assert_eq!(
            parse(v).map(filled),
            Ok(expected),
            "{v} should read as {house}"
        );
    }
}

#[test]
fn each_listed_variant_reads_as_the_house_name() {
    same(
        &["CM7", "CΔ", "CΔ7", "Cma7", "CMaj7", "C maj7", "Cmaj 7"],
        "Cmaj7",
    );
    same(&["CM", "Cmaj"], "C");
    same(&["Cmin", "Cmi", "C-"], "Cm");
    same(&["Cmin7", "Cmi7", "C-7", "Cm 7"], "Cm7");
    same(
        &["Cø", "Cø7", "CØ", "Cmin7b5", "C-7b5", "Cm7(b5)", "Cm7♭5"],
        "Cm7b5",
    );
    same(&["C°", "Co", "Cdim"], "Cdim");
    same(&["C°7", "Co7"], "Cdim7");
    same(&["C+", "Caug", "C(#5)", "C+5", "C(♯5)"], "Caug");
    same(&["C+7", "Caug7", "C7#5", "C7+5", "C7(#5)"], "C7#5");
    same(&["Cmaj7(#5)", "C+maj7", "CaugMaj7", "C+Δ7"], "Cmaj7#5");
    same(&["Csus", "Csus4"], "Csus4");
    same(&["C7sus", "C7sus4"], "C7sus4");
    same(&["Csus24", "Csus4sus2", "Csus42"], "Csus2sus4");
    same(
        &["CmMaj7", "Cmmaj7", "Cm(maj7)", "CminMaj7", "C-Δ7", "CmM7"],
        "CmMaj7",
    );
    same(&["C69", "C6add9", "C6(9)"], "C6/9");
    same(&["Cm69", "Cm6add9"], "Cm6/9");
    same(&["C(add9)", "Cadd2", "C add 9"], "Cadd9");
    same(&["Cm(add9)", "Cmadd2"], "Cmadd9");
    same(&["C7b9", "C7-9", "C7(b9)", "C7♭9", "C7(-9)"], "C7b9");
    same(&["C7(b9,#9)", "C7 b9 #9", "C7(b9)(#9)", "C7♭9♯9"], "C7b9#9");
    same(&["C7(13)", "C7add13"], "C13");
    same(&["C7(omit5)", "C7no5", "C7 (no 5)"], "C7(no5)");
    same(&["C9sus4", "C9sus"], "C11");
    same(&["C/E", "C / E", " C/E "], "C/E");
    same(&["Db/F", "D♭/F", "C#/E#", "C♯/F"], "Db/F");
    same(&["Cq", "Cquartal"], "Cq3");
    same(&["Cquartal4"], "Cq4");
}

#[test]
fn alt_reads_as_a_dominant_seventh_with_both_fifths_and_both_ninths() {
    let alt = chord(
        0,
        Kind::Dominant7,
        &[FlatFive, SharpFive, FlatNine, SharpNine],
        &[],
        0,
    );
    assert_eq!(parse("C7alt"), Ok(alt));
    assert_eq!(parse("Calt"), Ok(alt));
    assert_eq!(
        parse("C7alt").map(|c| c.name(Spelling::Flats)).as_deref(),
        Ok("C7b5#5b9#9")
    );
    // Without a fifth, #11 and b13 are the same pitches.
    assert_eq!(parse("C7(b9,#9,#11,b13)(no5)"), Ok(alt));
}

#[test]
fn the_special_signs_read_as_stated() {
    assert_eq!(parse("Csus"), Ok(chord(0, Kind::Sus4, &[], &[], 0)));
    assert_eq!(
        parse("Bø"),
        Ok(chord(11, Kind::HalfDiminished7, &[], &[], 11))
    );
    assert_eq!(parse("B°"), Ok(chord(11, Kind::Diminished, &[], &[], 11)));
    assert_eq!(parse("Ab+"), Ok(chord(8, Kind::Augmented, &[], &[], 8)));
    assert_eq!(parse("FΔ"), Ok(chord(5, Kind::Major7, &[], &[], 5)));
    assert_eq!(parse("F-"), Ok(chord(5, Kind::Minor, &[], &[], 5)));
}

#[test]
fn a_parsed_chord_is_canonical() {
    for text in [
        "Cmaj7#5",
        "C(#5)",
        "Cm(b5)",
        "C9sus4",
        "C6/Am",
        "Am7/C",
        "C7b9#9(no5)",
    ] {
        if let Ok(c) = parse(text) {
            assert!(c.is_canonical(), "{text}: {c:?}");
        }
    }
    assert_eq!(parse("Cm(b5)"), Ok(chord(0, Kind::Diminished, &[], &[], 0)));
}

fn error_at(text: &str) -> usize {
    match parse(text) {
        Ok(c) => panic!("{text:?} read as {c:?}"),
        Err(e) => {
            assert!(!e.reason.is_empty());
            assert!(e.position <= text.len(), "{text:?}: {e}");
            e.position
        }
    }
}

#[test]
fn garbage_empty_text_and_lone_accidentals_give_an_error_with_a_position() {
    assert_eq!(error_at(""), 0);
    assert_eq!(error_at("   "), 3);
    assert_eq!(error_at("#"), 0);
    assert_eq!(error_at("b"), 0);
    assert_eq!(error_at("♭"), 0);
    assert_eq!(error_at("H7"), 0);
    assert_eq!(error_at("hello"), 0);
    assert_eq!(error_at("Cxyz"), 1);
    assert_eq!(error_at("C7/"), 3);
    assert_eq!(error_at("C7/9"), 3);
    assert_eq!(error_at("C/E7"), 3);
    assert_eq!(error_at("C8"), 1);
    assert_eq!(error_at("C7#13"), 2);
    assert_eq!(error_at("C7add"), 5);
    assert_eq!(error_at("C7add8"), 5);
    assert_eq!(error_at("C7no4"), 4);
    assert_eq!(error_at("C123"), 1);
    assert_eq!(error_at("Cm5"), 2);
    // Every tone a 7 with an 11 and a 13 but no 9: no kind on C has that.
    assert_eq!(error_at("C7(11,13)"), 1);
}

#[test]
fn a_ten_thousand_character_input_gives_an_error_and_never_panics() {
    let long = format!("C{}", "z".repeat(9_999));
    assert_eq!(long.len(), 10_000);
    assert_eq!(error_at(&long), 1);
    let digits = format!("C{}", "7".repeat(9_999));
    assert_eq!(error_at(&digits), 1);
    let brackets = format!("C7{}x", "(".repeat(9_997));
    assert_eq!(error_at(&brackets), 9_999);
    let accidentals = "♯".repeat(3_333);
    assert_eq!(error_at(&accidentals), 0);
}

#[test]
fn any_short_string_over_the_name_alphabet_reads_or_errors_without_panicking() {
    let alphabet: Vec<char> = "CEbB#♭♯m7953+-ø°Δ(),/ adsuoltMjq".chars().collect();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..50_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let len = (seed % 9) as usize;
        let text: String = (0..len)
            .map(|i| alphabet[((seed >> (i * 6)) % alphabet.len() as u64) as usize])
            .collect();
        match parse(&text) {
            Ok(c) => assert!(c.is_canonical(), "{text:?}"),
            Err(e) => assert!(e.position <= text.len(), "{text:?}: {e}"),
        }
    }
}
