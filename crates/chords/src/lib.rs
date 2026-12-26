//! Chord identification: which chord a set of simultaneously sounding notes forms, with a
//! jazz vocabulary and awareness of the song's key, and the inverse (a chord's pitch
//! classes, each note's role, the notes of a chord in a range).
//!
//! The vocabulary is one table of kinds ([`Kind::shape`]); alterations are generated on top
//! of a kind. Every sounding pitch class is tried as the root, each fitting kind is scored
//! ([`Score`], compared field by field) and the lowest score wins. When nothing explains
//! every note the bass is the root and the reading is flagged [`Reading::fallback`].
//!
//! Names: [`Chord::name`] writes one house style, [`parse`] reads it and the common
//! variants back; [`Spelling`] and [`note_name`] spell notes by a key, for chord names and
//! note names alike.

mod chord;
mod identify;
mod name;
mod parse;
mod spelling;
mod table;

pub use chord::{all_chords, Chord, Role};
pub use identify::{identify, Alternate, Alternates, Key, Options, Reading, Score};
pub use parse::{parse, ParseError};
pub use spelling::{
    names_follow_key, note_name, Spelling, SpellingKey, Spelt, FLAT_NAMES, IN_SCALE_SHARE,
    SHARP_NAMES,
};
pub use table::{Alteration, Alterations, Family, Kind, Mask, Prior, Shape, ALL_PITCH_CLASSES};

#[cfg(test)]
mod ambiguity_tests;
#[cfg(test)]
mod billboard_tests;
#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod name_tests;
#[cfg(test)]
mod parse_tests;
#[cfg(test)]
mod spelling_tests;
#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod test_util;
