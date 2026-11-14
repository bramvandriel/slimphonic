//! Reading chord names: everything [`Chord::name`] writes, plus the common ways people
//! write chords.
//!
//! A name is a root, a quality, modifiers, then an optional "/bass". What it reads:
//! - Root and bass: a capital letter A to G with at most one accidental ("b", "#", "♭",
//!   "♯"). The root takes its accidental greedily: "C#5" is a C# power chord, the
//!   augmented C is "C(#5)", "C+" or "Caug".
//! - Quality: minor "m", "min", "mi", "-"; major seventh "maj", "Maj", "M", "ma7", "Δ"
//!   ("Δ" alone is maj7; "maj" or "M" alone is the major triad); "dim", "°", "o";
//!   "aug", "+"; half-diminished "ø" (with or without 7, or "m7b5", "min7b5"); then a
//!   number: 5 (power), 6, 6/9 or 69, 7, 9, 11, 13 (an 11 or 13 brings the kind's 9, an
//!   11 the 11, a minor 13 its 11); "mMaj7" and "m(maj7)"; "q3" (or "q", "quartal") and
//!   "q4" (or "quartal4") for stacked fourths.
//! - Modifiers, in any order, with optional whitespace, parentheses and commas between:
//!   "sus2", "sus4", bare "sus" (= sus4), "sus2sus4"; alterations b5 #5 b9 #9 #11 b13
//!   ("+" and "-" as accidentals too: "7+5", "7-9"); "add9", "add11", "add13", "add2",
//!   "add4", "add6", "addb9", "add#11"; a bare 9, 11 or 13 ("7(13)") also adds;
//!   "no5", "omit3", "no root"; "alt", read as a dominant seventh with b5 #5 b9 #9 (the
//!   altered scale's tones bar the 11: with no fifth, #11 and b13 are the same pitches as
//!   b5 and #5).
//!
//! The pitches are built from all that, and the result is the chord's canonical form on
//! that root over that bass ([`Chord::canonical`]): "Cmaj7#5" is the augmented major 7th,
//! "C9sus4" the 11 without its third. A slash bass is kept as written, sounding or not.

use crate::chord::absolute;
use crate::identify::best_on_root;
use crate::table::{Alteration, Alterations, Mask, FIFTH, ROOT};
use crate::Chord;

/// Why a chord name could not be read, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParseError {
    /// Byte offset into the text where reading stopped.
    pub position: usize,
    pub reason: &'static str,
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} (at byte {})", self.reason, self.position)
    }
}

impl std::error::Error for ParseError {}

const fn bit(i: u8) -> Mask {
    1 << i
}

const THIRDS: Mask = bit(3) | bit(4);

/// What has been read so far, as intervals above the root.
#[derive(Default)]
struct Built {
    base: Mask,
    seventh: Option<u8>,
    sus2: bool,
    sus4: bool,
    alterations: Alterations,
    adds: Mask,
    removes: Mask,
    rootless: bool,
}

impl Built {
    fn tones(&self) -> Mask {
        let mut tones = self.base;
        if self.sus2 || self.sus4 {
            tones &= !THIRDS;
            if self.sus2 {
                tones |= bit(2);
            }
            if self.sus4 {
                tones |= bit(5);
            }
        }
        if self.alterations.replaces_fifth() {
            tones &= !FIFTH;
        }
        tones &= !self.removes;
        tones |= self.alterations.intervals() | self.adds;
        if self.rootless {
            tones & !ROOT
        } else {
            tones | ROOT
        }
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn error(&self, reason: &'static str) -> ParseError {
        ParseError {
            position: self.at,
            reason,
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        if self.rest().starts_with(token) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn eat_any(&mut self, tokens: &[&str]) -> bool {
        tokens.iter().any(|t| self.eat(t))
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn skip_ws(&mut self) {
        let trimmed = self.rest().trim_start();
        self.at = self.text.len() - trimmed.len();
    }

    fn skip_separators(&mut self) {
        loop {
            self.skip_ws();
            if !self.eat_any(&["(", ")", ","]) {
                return;
            }
        }
    }

    /// A letter A to G with at most one accidental, as a pitch class.
    fn note(&mut self) -> Option<u8> {
        let base: i32 = match self.peek()? {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        self.at += 1;
        let acc = if self.eat_any(&["#", "♯"]) {
            1
        } else if self.eat_any(&["b", "♭"]) {
            -1
        } else {
            0
        };
        Some((base + acc).rem_euclid(12) as u8)
    }

    /// Consecutive ASCII digits as a number, `None` when there are none.
    fn number(&mut self) -> Result<Option<u16>, ParseError> {
        let start = self.at;
        let digits = self.rest().bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Ok(None);
        }
        if digits > 2 {
            return Err(self.error("a chord number has at most two digits"));
        }
        let value = self.text[start..start + digits]
            .bytes()
            .fold(0u16, |v, b| v * 10 + u16::from(b - b'0'));
        self.at += digits;
        Ok(Some(value))
    }

    fn at_major_mark(&self) -> bool {
        let rest = self.rest();
        let ma_digit =
            rest.starts_with("ma") && rest[2..].starts_with(|c: char| c.is_ascii_digit());
        ma_digit
            || ["maj", "Maj", "MAJ", "M", "Δ"]
                .iter()
                .any(|t| rest.starts_with(t))
    }

    /// The major-seventh mark: `Some(true)` for "Δ" (a seventh on its own).
    fn major_mark(&mut self) -> Option<bool> {
        if self.eat("Δ") {
            return Some(true);
        }
        if !self.at_major_mark() {
            return None;
        }
        if !self.eat_any(&["maj", "Maj", "MAJ", "ma"]) {
            self.eat("M");
        }
        Some(false)
    }

    fn quality(&mut self) -> Result<Built, ParseError> {
        self.skip_ws();
        if self.eat_any(&["quartal4", "q4"]) {
            return Ok(Built {
                base: bit(0) | bit(3) | bit(5) | bit(10),
                seventh: Some(10),
                ..Built::default()
            });
        }
        if self.eat_any(&["quartal", "q3", "q"]) {
            return Ok(Built {
                base: bit(0) | bit(5) | bit(10),
                seventh: Some(10),
                ..Built::default()
            });
        }
        let mut triad = bit(0) | bit(4) | bit(7);
        let (mut marked, mut half, mut dim) = (false, false, false);
        if self.eat_any(&["ø", "Ø"]) {
            triad = bit(0) | bit(3) | bit(6);
            (marked, half) = (true, true);
        } else if self.eat_any(&["dim", "°"]) || (!self.rest().starts_with("omit") && self.eat("o"))
        {
            triad = bit(0) | bit(3) | bit(6);
            (marked, dim) = (true, true);
        } else if self.eat_any(&["aug", "+"]) {
            triad = bit(0) | bit(4) | bit(8);
            marked = true;
            // "C+5" is the augmented triad, not a power chord.
            if self.rest().starts_with('5')
                && !self.rest()[1..].starts_with(|c: char| c.is_ascii_digit())
            {
                self.at += 1;
            }
        } else if !self.at_major_mark() && self.eat_any(&["min", "mi", "m", "-"]) {
            triad = bit(0) | bit(3) | bit(7);
            marked = true;
        }
        self.skip_ws();
        // "m(maj7)": the bracket before a major mark belongs to the quality.
        if self.rest().starts_with('(') {
            let mut ahead = Parser {
                text: self.text,
                at: self.at + 1,
            };
            ahead.skip_ws();
            if ahead.at_major_mark() {
                self.at = ahead.at;
            }
        }
        let major = self.major_mark();
        self.skip_ws();
        let seventh = if major.is_some() {
            11
        } else if dim {
            9
        } else {
            10
        };
        let mut built = Built {
            base: triad,
            ..Built::default()
        };
        let number_at = self.at;
        let number = if self.eat_any(&["6/9", "69"]) {
            Some(69)
        } else {
            self.number()?
        };
        let with_seventh = |b: &mut Built| {
            b.base |= bit(seventh);
            b.seventh = Some(seventh);
        };
        match number {
            None if major == Some(true) || half => with_seventh(&mut built),
            None => {}
            Some(5) if !marked && major.is_none() => built.base = bit(0) | bit(7),
            Some(5) => {
                return Err(ParseError {
                    position: number_at,
                    reason: "a power chord (5) takes no quality",
                })
            }
            Some(6) => built.base |= bit(9),
            Some(69) => built.base |= bit(9) | bit(2),
            Some(7) => with_seventh(&mut built),
            Some(9) => {
                with_seventh(&mut built);
                built.base |= bit(2);
            }
            Some(11) => {
                with_seventh(&mut built);
                built.base |= bit(2) | bit(5);
            }
            Some(13) => {
                with_seventh(&mut built);
                built.base |= bit(2) | bit(9);
                if triad & bit(3) != 0 {
                    built.base |= bit(5);
                }
            }
            Some(_) => {
                return Err(ParseError {
                    position: number_at,
                    reason: "a chord number is 5, 6, 6/9, 7, 9, 11 or 13",
                })
            }
        }
        Ok(built)
    }

    /// An accidental for an alteration or an added degree: -1, 0 or 1.
    fn accidental(&mut self) -> i8 {
        if self.eat_any(&["#", "♯", "+"]) {
            1
        } else if self.eat_any(&["b", "♭", "-"]) {
            -1
        } else {
            0
        }
    }

    fn degree_number(&mut self, reason: &'static str) -> Result<u16, ParseError> {
        self.skip_ws();
        self.number()?.ok_or_else(|| self.error(reason))
    }

    fn modifiers(&mut self, b: &mut Built) -> Result<(), ParseError> {
        loop {
            self.skip_separators();
            let start = self.at;
            if self.rest().is_empty() || self.rest().starts_with('/') {
                return Ok(());
            }
            if self.eat("alt") {
                b.alterations = b
                    .alterations
                    .with(Alteration::FlatFive)
                    .with(Alteration::SharpFive)
                    .with(Alteration::FlatNine)
                    .with(Alteration::SharpNine);
                if b.seventh.is_none() {
                    b.base |= bit(10);
                    b.seventh = Some(10);
                }
            } else if self.eat("sus") {
                if self.eat("2") {
                    b.sus2 = true;
                    if self.eat_any(&["sus4", "4"]) {
                        b.sus4 = true;
                    }
                } else if self.eat("4") {
                    b.sus4 = true;
                    if self.eat_any(&["sus2", "2"]) {
                        b.sus2 = true;
                    }
                } else {
                    b.sus4 = true;
                }
            } else if self.eat("add") {
                self.skip_ws();
                let at = self.at;
                let acc = self.accidental();
                let n = self.degree_number("expected a degree after \"add\"")?;
                b.adds |= added(acc, n).ok_or(ParseError {
                    position: at,
                    reason: "can add 2, 4, 6, 9, 11, 13, b9, #9, #11 or b13",
                })?;
            } else if self.eat_any(&["omit", "no"]) {
                self.skip_ws();
                if self.eat("root") {
                    b.rootless = true;
                    continue;
                }
                let at = self.at;
                let n = self.degree_number("expected a degree or \"root\" after \"no\"")?;
                let removed = match n {
                    1 => {
                        b.rootless = true;
                        0
                    }
                    3 => THIRDS,
                    5 => bit(6) | FIFTH | bit(8),
                    7 => bit(10) | bit(11) | b.seventh.map_or(0, bit),
                    9 => bit(2),
                    11 => bit(5),
                    13 => bit(9),
                    _ => {
                        return Err(ParseError {
                            position: at,
                            reason: "can leave out 1, 3, 5, 7, 9, 11 or 13",
                        })
                    }
                };
                b.removes |= removed;
            } else if self.rest().starts_with(['#', '♯', '+', 'b', '♭', '-']) {
                let acc = self.accidental();
                let n = self.degree_number("expected a degree after an accidental")?;
                let a = match (acc, n) {
                    (-1, 5) => Alteration::FlatFive,
                    (1, 5) => Alteration::SharpFive,
                    (-1, 9) => Alteration::FlatNine,
                    (1, 9) => Alteration::SharpNine,
                    (1, 11) => Alteration::SharpEleven,
                    (-1, 13) => Alteration::FlatThirteen,
                    _ => {
                        return Err(ParseError {
                            position: start,
                            reason: "an alteration is b5, #5, b9, #9, #11 or b13",
                        })
                    }
                };
                b.alterations = b.alterations.with(a);
            } else if let Some(n) = self.number()? {
                b.adds |= added(0, n).ok_or(ParseError {
                    position: start,
                    reason: "an added degree is 2, 4, 6, 9, 11 or 13",
                })?;
            } else {
                return Err(self.error("unexpected text in the chord name"));
            }
        }
    }
}

/// The interval an added degree sounds.
fn added(acc: i8, degree: u16) -> Option<Mask> {
    let interval = match (acc, degree) {
        (0, 2 | 9) => 2,
        (0, 4 | 11) => 5,
        (0, 6 | 13) => 9,
        (-1, 2 | 9) => 1,
        (1, 2 | 9) => 3,
        (1, 4 | 11) => 6,
        (-1, 6 | 13) => 8,
        _ => return None,
    };
    Some(bit(interval))
}

/// Reads a chord name (the module's documentation lists what it accepts) into its
/// canonical chord. Never panics; an error names the byte offset and the reason.
pub fn parse(text: &str) -> Result<Chord, ParseError> {
    let mut p = Parser { text, at: 0 };
    p.skip_ws();
    if p.rest().is_empty() {
        return Err(p.error("an empty chord name"));
    }
    let root = p
        .note()
        .ok_or_else(|| p.error("expected a root note, A to G"))?;
    let quality_at = p.at;
    let mut built = p.quality()?;
    p.modifiers(&mut built)?;
    let mut bass = root;
    if p.eat("/") {
        p.skip_ws();
        bass = p
            .note()
            .ok_or_else(|| p.error("expected a bass note after \"/\""))?;
        p.skip_ws();
        if !p.rest().is_empty() {
            return Err(p.error("unexpected text after the bass"));
        }
    }
    let tones = built.tones();
    best_on_root(
        root,
        absolute(tones, root),
        bass,
        None,
        built.rootless,
        false,
    )
    .map(|a| a.chord)
    .ok_or(ParseError {
        position: quality_at,
        reason: "no chord in the table has these tones",
    })
}
