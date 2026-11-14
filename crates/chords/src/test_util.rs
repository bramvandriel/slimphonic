//! Test helpers: notes from names, a reading in one line.

use crate::*;

/// MIDI notes from names like "C4 Eb4 G4" (C4 is 60; sharps and flats one each).
pub fn notes(text: &str) -> Vec<u8> {
    text.split_whitespace()
        .map(|n| {
            let (letter, rest) = n.split_at(1);
            let mut pc: i32 = match letter {
                "C" => 0,
                "D" => 2,
                "E" => 4,
                "F" => 5,
                "G" => 7,
                "A" => 9,
                "B" => 11,
                _ => panic!("bad note {n}"),
            };
            let digits = rest.trim_start_matches(['#', 'b']);
            pc += rest.matches('#').count() as i32 - rest.matches('b').count() as i32;
            let octave: i32 = digits.parse().expect("octave");
            (12 * (octave + 1) + pc) as u8
        })
        .collect()
}

/// The reading of `text` without a key, default options.
pub fn read(text: &str) -> Reading {
    identify(&notes(text), None, Options::default()).expect("a reading")
}

pub fn read_in(text: &str, key: Key) -> Reading {
    identify(&notes(text), Some(key), Options::default()).expect("a reading")
}

/// The chord as (root, kind, alterations, omissions, bass), for asserts.
pub fn chord(
    root: u8,
    kind: Kind,
    alterations: &[Alteration],
    omissions: &[u8],
    bass: u8,
) -> Chord {
    Chord {
        root,
        kind,
        alterations: Alterations::of(alterations),
        omissions: omissions.iter().fold(0, |m, i| m | 1 << i),
        bass,
    }
}
