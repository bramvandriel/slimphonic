//! Chord names in one house style.
//!
//! A name is the root, the kind's symbol ([`Kind::symbol`], the one table), the
//! alterations in the order b5 #5 b9 #9 #11 b13, each costly omission as "(no5)", a
//! rootless voicing as "(no root)", then "/E" when the bass is not the root:
//! "Cmaj7#11/E", "F#m7b5", "Bb13b9", "G7(no5)".
//!
//! Alterations follow the symbol directly. They go in parentheses, comma-separated, only
//! when the symbol is empty (a major triad): written straight after the root, "C#5" would
//! read as a C# power chord, so that chord is "C(#5)".
//!
//! Optional omissions (a 13 without its 9, an 11 without its third) are not shown: the
//! name stands for the kind, and [`crate::parse`] reads it with every optional tone.

use crate::spelling::Spelling;
use crate::table::{Alteration, Kind, Mask, ROOT};
use crate::Chord;

impl Kind {
    /// The kind's symbol in the house style, written after the root.
    pub const fn symbol(self) -> &'static str {
        match self {
            Kind::Major => "",
            Kind::Minor => "m",
            Kind::Diminished => "dim",
            Kind::Augmented => "aug",
            Kind::Sus2 => "sus2",
            Kind::Sus4 => "sus4",
            Kind::Sus2Sus4 => "sus2sus4",
            Kind::Power => "5",
            Kind::Sixth => "6",
            Kind::MinorSixth => "m6",
            Kind::SixNine => "6/9",
            Kind::MinorSixNine => "m6/9",
            Kind::Add9 => "add9",
            Kind::MinorAdd9 => "madd9",
            Kind::Add11 => "add11",
            Kind::MinorAdd11 => "madd11",
            Kind::Major7 => "maj7",
            Kind::Dominant7 => "7",
            Kind::Minor7 => "m7",
            Kind::MinorMajor7 => "mMaj7",
            Kind::HalfDiminished7 => "m7b5",
            Kind::Diminished7 => "dim7",
            Kind::DiminishedMajor7 => "dimMaj7",
            Kind::AugmentedMajor7 => "maj7#5",
            Kind::Dominant7Sus4 => "7sus4",
            Kind::Dominant7Sus2 => "7sus2",
            Kind::Major7Sus4 => "maj7sus4",
            Kind::Major7Sus2 => "maj7sus2",
            Kind::Major9 => "maj9",
            Kind::Dominant9 => "9",
            Kind::Minor9 => "m9",
            Kind::MinorMajor9 => "mMaj9",
            Kind::Major11 => "maj11",
            Kind::Dominant11 => "11",
            Kind::Minor11 => "m11",
            Kind::Major13 => "maj13",
            Kind::Dominant13 => "13",
            Kind::Minor13 => "m13",
            Kind::Dominant13Sus4 => "13sus4",
            // Stacked fourths, by how many notes: C F Bb and C F Bb Eb.
            Kind::Quartal => "q3",
            Kind::Quartal4 => "q4",
        }
    }
}

impl Alteration {
    pub const fn symbol(self) -> &'static str {
        match self {
            Alteration::FlatFive => "b5",
            Alteration::SharpFive => "#5",
            Alteration::FlatNine => "b9",
            Alteration::SharpNine => "#9",
            Alteration::SharpEleven => "#11",
            Alteration::FlatThirteen => "b13",
        }
    }
}

/// The degree a tone of `kind` at `interval` above the root is called by in "(noN)".
pub(crate) const fn degree_of(kind: Kind, interval: u8) -> u8 {
    match interval {
        0 => 1,
        1 | 2 => 9,
        3 | 4 => 3,
        5 => 11,
        6..=8 => 5,
        9 if matches!(kind, Kind::Diminished7) => 7,
        9 => 13,
        _ => 7,
    }
}

/// The degrees "(noN)" names, in the order they are written.
const DEGREES: [u8; 6] = [3, 5, 7, 9, 11, 13];

impl Chord {
    /// The chord's name in the house style (the module's documentation), its root and
    /// bass spelt by `spelling` with at most one accidental.
    pub fn name(&self, spelling: Spelling) -> String {
        let mut out = spelling.spell(self.root).to_string();
        let symbol = self.kind.symbol();
        out.push_str(symbol);
        if !self.alterations.is_empty() {
            let bracket = symbol.is_empty();
            if bracket {
                out.push('(');
            }
            for (i, a) in self.alterations.iter().enumerate() {
                if bracket && i > 0 {
                    out.push(',');
                }
                out.push_str(a.symbol());
            }
            if bracket {
                out.push(')');
            }
        }
        let shape = self.kind.shape();
        let shown: Mask = self.omissions & shape.tones & !shape.optional & !ROOT;
        for degree in DEGREES {
            if (1..12u8).any(|i| shown & (1 << i) != 0 && degree_of(self.kind, i) == degree) {
                out.push_str("(no");
                out.push_str(match degree {
                    3 => "3",
                    5 => "5",
                    7 => "7",
                    9 => "9",
                    11 => "11",
                    _ => "13",
                });
                out.push(')');
            }
        }
        if self.omissions & ROOT != 0 {
            out.push_str("(no root)");
        }
        if self.bass % 12 != self.root % 12 {
            out.push('/');
            out.push_str(&spelling.spell(self.bass).to_string());
        }
        out
    }
}
