//! The McGill Billboard chord vocabulary (CC0, `testdata/billboard_chord_labels.txt`) as
//! parse fixtures: every label the table can express is read, named and parsed back.

use crate::chord::absolute;
use crate::identify::best_on_root;
use crate::name_tests::filled;
use crate::*;

const LABELS: &str = include_str!("../testdata/billboard_chord_labels.txt");

/// Labels the table cannot express today. A table change that expresses more lowers it:
/// update the number then.
const INEXPRESSIBLE: usize = 112;

/// A Harte label read as (root, sounding intervals above it, bass interval), or `None`
/// for "N" (no chord) and "X" (unknown). Test-only: just enough Harte syntax for the
/// vocabulary (shorthands, added and `*`-omitted degrees, a bass degree, which sounds).
fn harte(label: &str) -> Option<(u8, Mask, u8)> {
    if label == "N" || label == "X" {
        return None;
    }
    let (root_text, rest) = label.split_once(':').unwrap_or_else(|| {
        let at = label.find('/').unwrap_or(label.len());
        (&label[..at], &label[at..])
    });
    let mut chars = root_text.chars();
    let letter = chars.next().expect("a root");
    let mut root: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => panic!("root of {label}"),
    };
    root += accidentals(chars.as_str());
    let root = root.rem_euclid(12) as u8;
    let (body, bass) = match rest.split_once('/') {
        Some((body, bass)) => (body, Some(bass)),
        None => (rest, None),
    };
    let (shorthand, list) = match body.split_once('(') {
        Some((s, list)) => (s, Some(list.trim_end_matches(')'))),
        None => (body, None),
    };
    let base: &[&str] = match shorthand {
        "" if list.is_some() => &["1"],
        "" | "maj" => &["1", "3", "5"],
        "min" => &["1", "b3", "5"],
        "dim" => &["1", "b3", "b5"],
        "aug" => &["1", "3", "#5"],
        "maj7" => &["1", "3", "5", "7"],
        "min7" => &["1", "b3", "5", "b7"],
        "7" => &["1", "3", "5", "b7"],
        "dim7" => &["1", "b3", "b5", "bb7"],
        "hdim7" => &["1", "b3", "b5", "b7"],
        "minmaj7" => &["1", "b3", "5", "7"],
        "maj6" => &["1", "3", "5", "6"],
        "min6" => &["1", "b3", "5", "6"],
        "9" => &["1", "3", "5", "b7", "9"],
        "maj9" => &["1", "3", "5", "7", "9"],
        "min9" => &["1", "b3", "5", "b7", "9"],
        "11" => &["1", "3", "5", "b7", "9", "11"],
        "min11" => &["1", "b3", "5", "b7", "9", "11"],
        "13" => &["1", "3", "5", "b7", "9", "11", "13"],
        "maj13" => &["1", "3", "5", "7", "9", "11", "13"],
        "min13" => &["1", "b3", "5", "b7", "9", "11", "13"],
        "sus2" => &["1", "2", "5"],
        "sus4" => &["1", "4", "5"],
        "1" => &["1"],
        "5" => &["1", "5"],
        other => panic!("shorthand {other:?} in {label}"),
    };
    let mut set: Mask = base.iter().fold(0, |m, d| m | 1 << degree(d));
    for d in list.into_iter().flat_map(|l| l.split(',')) {
        match d.strip_prefix('*') {
            Some(omitted) => set &= !(1 << degree(omitted)),
            None => set |= 1 << degree(d),
        }
    }
    let bass = bass.map_or(0, degree);
    Some((root, set | 1 << bass, bass))
}

fn accidentals(text: &str) -> i32 {
    text.chars()
        .map(|c| match c {
            '#' => 1,
            'b' => -1,
            _ => panic!("accidental {c:?}"),
        })
        .sum()
}

/// A Harte degree ("b3", "#11", "bb7") as an interval above the root.
fn degree(text: &str) -> u8 {
    let digits = text.trim_start_matches(['b', '#']);
    let n: i32 = digits.parse().unwrap_or_else(|_| panic!("degree {text:?}"));
    let natural = [0, 2, 4, 5, 7, 9, 11][((n - 1) % 7) as usize];
    (natural + accidentals(&text[..text.len() - digits.len()])).rem_euclid(12) as u8
}

#[test]
fn every_billboard_label_the_table_can_express_is_named_and_parsed_back() {
    let labels: Vec<&str> = LABELS
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect();
    assert!(labels.len() > 900, "{} labels", labels.len());
    let (mut expressed, mut no_chord) = (0, 0);
    let mut inexpressible = Vec::new();
    for label in &labels {
        let Some((root, rel, bass)) = harte(label) else {
            no_chord += 1;
            continue;
        };
        let bass_pc = (root + bass) % 12;
        let rootless = rel & 1 == 0;
        let Some(read) = best_on_root(root, absolute(rel, root), bass_pc, None, rootless, false)
        else {
            inexpressible.push(*label);
            continue;
        };
        let c = read.chord;
        assert_eq!(c.pitch_classes(), absolute(rel, root), "{label}");
        for spelling in [Spelling::Flats, Spelling::Key(SpellingKey::major(root))] {
            let name = c.name(spelling);
            assert_eq!(parse(&name), Ok(filled(c)), "{label} named {name}");
        }
        expressed += 1;
    }
    println!(
        "Billboard: {} labels, {expressed} expressed, {no_chord} no-chord, {} inexpressible:",
        labels.len(),
        inexpressible.len()
    );
    for label in &inexpressible {
        println!("  {label}");
    }
    assert_eq!(inexpressible.len(), INEXPRESSIBLE);
}

#[test]
fn the_harte_reader_reads_the_shapes_the_vocabulary_uses() {
    assert_eq!(harte("C:maj"), Some((0, 0b1001_0001, 0)));
    assert_eq!(harte("A:min7/b3"), Some((9, 0b0100_1000_1001, 3)));
    assert_eq!(harte("Eb:sus4(b7,9)"), Some((3, 0b0100_1010_0101, 0)));
    assert_eq!(harte("G:maj(*3)"), Some((7, 0b1000_0001, 0)));
    assert_eq!(harte("D:1/1"), Some((2, 1, 0)));
    assert_eq!(harte("N"), None);
}
