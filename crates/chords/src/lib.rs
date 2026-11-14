//! Chord identification: which chord a set of simultaneously sounding notes forms, with a
//! jazz vocabulary and awareness of the song's key, and the inverse (a chord's pitch
//! classes, each note's role, the notes of a chord in a range).
//!
//! The vocabulary is one table of kinds ([`Kind::shape`]); alterations are generated on top
//! of a kind. Every sounding pitch class is tried as the root, each fitting kind is scored
//! ([`Score`], compared field by field) and the lowest score wins. When nothing explains
//! every note the bass is the root and the reading is flagged [`Reading::fallback`].

mod chord;
mod identify;
mod table;

pub use chord::{all_chords, Chord, Role};
pub use identify::{identify, Alternate, Alternates, Key, Options, Reading, Score};
pub use table::{Alteration, Alterations, Family, Kind, Mask, Prior, Shape, ALL_PITCH_CLASSES};

#[cfg(test)]
mod ambiguity_tests;
#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod test_util;
