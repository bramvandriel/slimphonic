//! A chord as one reading of a set of pitch classes, and its inverse.

use crate::table::{Alteration, Alterations, Kind, Mask, ALL_PITCH_CLASSES, FIFTH, ROOT};

/// A chord: a kind on a root, with its alterations, its omitted tones and its bass.
///
/// Every chord the table can produce has exactly one representation ([`Chord::canonical`]):
/// an alteration that gives another kind's pitch set is that kind (a major triad with #5 is
/// the augmented triad).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// Pitch class of the root, 0 (C) to 11 (B).
    pub root: u8,
    pub kind: Kind,
    pub alterations: Alterations,
    /// The kind's tones that do not sound, as intervals above the root; bit 0 marks a
    /// rootless voicing. A fifth replaced by b5 or #5 is not an omission.
    pub omissions: Mask,
    /// Pitch class of the lowest note, 0 to 11.
    pub bass: u8,
}

/// What a note is in a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Root,
    Third,
    /// The fifth, perfect, flattened or sharpened.
    Fifth,
    /// The seventh, minor or major (the diminished seventh's bb7 too).
    Seventh,
    /// An extension: 9, 11 or 13 (a sixth is a 13), and whether it is altered.
    Degree(u8, bool),
    NotInChord,
}

/// Rotates an absolute pitch-class set to intervals above `root`.
pub(crate) const fn relative(set: Mask, root: u8) -> Mask {
    let r = (root % 12) as u32;
    let set = set & ALL_PITCH_CLASSES;
    ((set >> r) | (set << (12 - r))) & ALL_PITCH_CLASSES
}

/// Rotates intervals above `root` to absolute pitch classes.
pub(crate) const fn absolute(intervals: Mask, root: u8) -> Mask {
    relative(intervals, (12 - root % 12) % 12)
}

impl Chord {
    /// The sounding intervals above the root.
    pub fn intervals(&self) -> Mask {
        let shape = self.kind.shape();
        let mut tones = shape.tones;
        if self.alterations.replaces_fifth() {
            tones &= !FIFTH;
        }
        (tones & !self.omissions) | self.alterations.intervals()
    }

    /// The chord's sounding pitch classes as a 12-bit set (bit 0 is C): the inverse of
    /// [`crate::identify`].
    pub fn pitch_classes(&self) -> Mask {
        absolute(self.intervals(), self.root)
    }

    /// What `note` (a MIDI note; only its pitch class counts) is in this chord. The root is
    /// the root even in a rootless voicing; an omitted tone is [`Role::NotInChord`].
    pub fn role_of(&self, note: u8) -> Role {
        let interval = (note % 12 + 12 - self.root % 12) % 12;
        if interval == 0 {
            return Role::Root;
        }
        if self.intervals() & (1 << interval) == 0 {
            return Role::NotInChord;
        }
        if let Some(a) = self.alterations.iter().find(|a| a.interval() == interval) {
            return match a {
                Alteration::FlatFive | Alteration::SharpFive => Role::Fifth,
                Alteration::FlatNine | Alteration::SharpNine => Role::Degree(9, true),
                Alteration::SharpEleven => Role::Degree(11, true),
                Alteration::FlatThirteen => Role::Degree(13, true),
            };
        }
        match interval {
            3 | 4 => Role::Third,
            6..=8 => Role::Fifth,
            10 | 11 => Role::Seventh,
            9 if self.kind == Kind::Diminished7 => Role::Seventh,
            9 => Role::Degree(13, false),
            2 => Role::Degree(9, false),
            5 => Role::Degree(11, false),
            _ => Role::NotInChord,
        }
    }

    /// Every MIDI note in `range` (notes above 127 never) whose pitch class sounds in the
    /// chord, lowest first.
    pub fn notes_in(&self, range: core::ops::RangeInclusive<u8>) -> impl Iterator<Item = u8> {
        let set = self.pitch_classes();
        let (low, high) = (*range.start(), (*range.end()).min(127));
        (low..=high).filter(move |n| set & (1 << (n % 12)) != 0)
    }

    /// The one representation of this chord's pitch set on its root over its bass (the
    /// best-scoring kind there); `None` when no kind on that root explains the set (a
    /// #11 with no fifth to sit beside, for instance).
    pub fn canonical(&self) -> Option<Chord> {
        let set = self.pitch_classes();
        let rootless = self.omissions & ROOT != 0;
        crate::identify::best_on_root(self.root % 12, set, self.bass % 12, None, rootless, false)
            .map(|c| c.chord)
    }

    /// Whether this is the one representation of its pitch set on its root.
    pub fn is_canonical(&self) -> bool {
        self.canonical() == Some(*self)
    }
}

/// Every canonical chord the table produces on `root` with the root sounding: each kind
/// with each set of its legal alterations, each legal set of omissions (at most one that
/// costs an omission) and each sounding pitch class as the bass. Every (pitch set, bass)
/// appears once.
pub fn all_chords(root: u8) -> impl Iterator<Item = Chord> {
    let root = root % 12;
    Kind::ALL.into_iter().flat_map(move |kind| {
        let shape = kind.shape();
        let droppable = shape.optional | shape.omittable;
        (0..64u8)
            .map(Alterations::from_bits)
            .filter(move |a| a.is_subset_of(shape.alterable))
            .flat_map(move |alterations| {
                subsets(droppable)
                    .filter(move |o| (o & shape.omittable).count_ones() <= 1)
                    .flat_map(move |omissions| {
                        let chord = Chord {
                            root,
                            kind,
                            alterations,
                            omissions,
                            bass: root,
                        };
                        let set = chord.pitch_classes();
                        (0..12u8)
                            .filter(move |b| set & (1 << b) != 0)
                            .map(move |bass| Chord { bass, ..chord })
                            .filter(|c| c.is_canonical())
                    })
            })
    })
}

/// Every subset of `mask`, the empty set first.
fn subsets(mask: Mask) -> impl Iterator<Item = Mask> {
    let mut next = Some(0u16);
    core::iter::from_fn(move || {
        let current = next?;
        next = if current == mask {
            None
        } else {
            Some((current.wrapping_sub(mask)) & mask)
        };
        Some(current)
    })
}
