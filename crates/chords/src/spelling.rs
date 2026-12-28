//! Letter spelling of notes: the one table the app's note names and the chord names share.
//!
//! A key is spelt when its scale is heptatonic: its degrees sit on consecutive letters from
//! the tonic's letter. A pitch class outside the key, or a key that would need a double
//! accidental, falls back to plain sharps (note names) or the key's direction (chord names).

/// Every pitch class in sharps, C first.
pub const SHARP_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Every pitch class in flats, C first.
pub const FLAT_NAMES: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
];

const LETTERS: [char; 7] = ['C', 'D', 'E', 'F', 'G', 'A', 'B'];
const LETTER_PITCH: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

/// One spelt pitch class: a letter (0 is C, 6 is B) and an accidental (-1, 0 or 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spelt {
    pub letter: u8,
    pub accidental: i8,
}

impl Spelt {
    /// The pitch class it sounds, 0 to 11.
    pub fn pitch_class(self) -> u8 {
        (LETTER_PITCH[self.letter as usize % 7] + i32::from(self.accidental)).rem_euclid(12) as u8
    }

    /// The pitch class in sharps (`flats` false) or flats.
    pub fn plain(pc: u8, flats: bool) -> Spelt {
        let pc = i32::from(pc % 12);
        if let Some(l) = LETTER_PITCH.iter().position(|&p| p == pc) {
            return Spelt {
                letter: l as u8,
                accidental: 0,
            };
        }
        // A black key: the sharp of the letter below or the flat of the letter above.
        let below = LETTER_PITCH.iter().rposition(|&p| p < pc).unwrap_or(0);
        if flats {
            Spelt {
                letter: below as u8 + 1,
                accidental: -1,
            }
        } else {
            Spelt {
                letter: below as u8,
                accidental: 1,
            }
        }
    }

    pub fn letter_char(self) -> char {
        LETTERS[self.letter as usize % 7]
    }

    pub fn accidental_str(self) -> &'static str {
        match self.accidental {
            1 => "#",
            -1 => "b",
            _ => "",
        }
    }

    /// `note`'s name in this spelling, with its octave (C4 is MIDI 60). The octave belongs to
    /// the letter: Cb4 is MIDI 59.
    pub fn with_octave(self, note: u8) -> String {
        let octave = (i32::from(note) - i32::from(self.accidental)).div_euclid(12) - 1;
        format!("{self}{octave}")
    }
}

impl core::fmt::Display for Spelt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}{}", self.letter_char(), self.accidental_str())
    }
}

/// A heptatonic key to spell in: its tonic's pitch class and the seven intervals of its
/// scale above the tonic, ascending (the app turns a pentatonic or blues scale into its
/// parent scale's seven).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpellingKey {
    pub tonic: u8,
    pub intervals: [u8; 7],
}

impl SpellingKey {
    pub const fn new(tonic: u8, intervals: [u8; 7]) -> SpellingKey {
        SpellingKey {
            tonic: tonic % 12,
            intervals,
        }
    }

    pub const fn major(tonic: u8) -> SpellingKey {
        SpellingKey::new(tonic, [0, 2, 4, 5, 7, 9, 11])
    }

    pub const fn natural_minor(tonic: u8) -> SpellingKey {
        SpellingKey::new(tonic, [0, 2, 3, 5, 7, 8, 10])
    }

    /// Each pitch class's spelling in this key, `None` for a class outside it. Degrees sit
    /// on consecutive letters from the tonic's letter; the tonic is spelt sharp or flat by
    /// whichever gives fewer accidentals (a tie takes sharps). `None` when either tonic
    /// spelling would need a double accidental.
    pub fn letters(self) -> Option<[Option<Spelt>; 12]> {
        let root = i32::from(self.tonic % 12);
        // Candidate tonic letters: a natural tonic has one; a black key can be the sharp
        // of the letter below or the flat of the letter above.
        let candidates = match LETTER_PITCH.iter().position(|&p| p == root) {
            Some(l) => [Some(l), None],
            None => {
                let below = LETTER_PITCH.iter().position(|&p| p == root - 1)?;
                [Some(below), Some((below + 1) % 7)]
            }
        };
        let mut best: Option<(i32, [Option<Spelt>; 12])> = None;
        for root_letter in candidates.into_iter().flatten() {
            let mut table = [None; 12];
            let mut cost = 0;
            let mut valid = true;
            for (degree, &interval) in self.intervals.iter().enumerate() {
                let letter = (root_letter + degree) % 7;
                let pc = (root + i32::from(interval)).rem_euclid(12);
                let mut acc = (pc - LETTER_PITCH[letter]).rem_euclid(12);
                if acc > 6 {
                    acc -= 12;
                }
                if acc.abs() > 1 {
                    valid = false;
                    break;
                }
                cost += acc.abs();
                table[pc as usize] = Some(Spelt {
                    letter: letter as u8,
                    accidental: acc as i8,
                });
            }
            // Candidates run sharp first, so a strict `<` keeps sharps on a tie.
            if valid && best.as_ref().is_none_or(|(c, _)| cost < *c) {
                best = Some((cost, table));
            }
        }
        best.map(|(_, table)| table)
    }
}

/// How a chord name spells its root and bass: by a key, in sharps or in flats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spelling {
    /// The key's spelling for a pitch class in it; outside it, flats when the key spells
    /// nothing sharp (C major, the flat keys) and sharps otherwise. A key that cannot be
    /// spelt without a double accidental spells in sharps.
    Key(SpellingKey),
    Sharps,
    Flats,
}

impl Spelling {
    /// `pc`'s spelling, never with a double accidental.
    pub fn spell(self, pc: u8) -> Spelt {
        let pc = pc % 12;
        match self {
            Spelling::Sharps => Spelt::plain(pc, false),
            Spelling::Flats => Spelt::plain(pc, true),
            Spelling::Key(key) => match key.letters() {
                Some(table) => table[pc as usize].unwrap_or_else(|| {
                    let sharp_key = table.iter().flatten().any(|s| s.accidental > 0);
                    Spelt::plain(pc, !sharp_key)
                }),
                None => Spelt::plain(pc, false),
            },
        }
    }
}

/// The share of the sounding time that must lie in the scale for names to follow the key: low
/// enough that a few jazzy notes do not turn every name into plain sharps.
pub const IN_SCALE_SHARE: f32 = 0.8;
/// With fewer named areas than this the names always follow the key, so they do not flip with
/// every note added.
const MIN_AREAS_JUDGED: usize = 8;

/// Whether note and chord names are spelt by the key: `secs` is how long each pitch class sounds
/// in `areas` named areas (`pitch_detect::sounding_time` gives both).
pub fn names_follow_key(secs: &[f32; 12], areas: usize, key: SpellingKey) -> bool {
    let inside = key.intervals.iter().map(|step| (key.tonic + step) % 12);
    let inside: f32 = inside.map(|pc| secs[usize::from(pc)]).sum();
    areas < MIN_AREAS_JUDGED || inside >= IN_SCALE_SHARE * secs.iter().sum::<f32>()
}

/// `note`'s name with its octave (`Spelt::with_octave`), spelt for `key`, or in sharps for
/// `None` and for a note outside the key.
pub fn note_name(note: u8, key: Option<SpellingKey>) -> String {
    let pc = note % 12;
    let spelled = key
        .and_then(SpellingKey::letters)
        .and_then(|t| t[pc as usize]);
    let spelled = spelled.unwrap_or_else(|| Spelt::plain(pc, false));
    spelled.with_octave(note)
}
