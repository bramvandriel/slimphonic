//! The chord vocabulary: every kind as interval masks above its root, and the alterations
//! that are generated on top of a kind rather than listed as kinds of their own.
//!
//! Intervals are semitones above the root, one bit each in a 12-bit mask:
//! 0 root, 1 b9, 2 9, 3 minor third (or #9), 4 major third, 5 11, 6 b5 (or #11),
//! 7 fifth, 8 #5 (or b13), 9 6 or 13, 10 minor seventh, 11 major seventh.

/// A 12-bit set of pitch classes or intervals, bit `n` for `n` semitones.
pub type Mask = u16;

/// Every pitch class: the low 12 bits.
pub const ALL_PITCH_CLASSES: Mask = 0x0FFF;

pub(crate) const fn mask(intervals: &[u8]) -> Mask {
    let mut m = 0;
    let mut i = 0;
    while i < intervals.len() {
        m |= 1 << intervals[i];
        i += 1;
    }
    m
}

pub(crate) const ROOT: Mask = 1;
pub(crate) const MAJOR_THIRD: Mask = 1 << 4;
pub(crate) const FIFTH: Mask = 1 << 7;
pub(crate) const SEVENTHS: Mask = (1 << 10) | (1 << 11);

/// The broad sound of a kind, for naming and for the roles of its tones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Major,
    Dominant,
    Minor,
    Diminished,
    Augmented,
    Suspended,
    Power,
    Quartal,
}

/// How readily a reading of this kind is chosen when everything before it in the
/// score ties, most likely first (the declaration order is the comparison order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Prior {
    #[default]
    Triad,
    Seventh,
    SixthOrAdd,
    Extended,
    Suspended,
    Power,
    Quartal,
}

/// One alteration, generated on top of a kind: a bit of [`Alterations`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alteration {
    FlatFive,
    SharpFive,
    FlatNine,
    SharpNine,
    SharpEleven,
    FlatThirteen,
}

impl Alteration {
    pub const ALL: [Alteration; 6] = [
        Alteration::FlatFive,
        Alteration::SharpFive,
        Alteration::FlatNine,
        Alteration::SharpNine,
        Alteration::SharpEleven,
        Alteration::FlatThirteen,
    ];

    /// The interval above the root it sounds.
    pub const fn interval(self) -> u8 {
        match self {
            Alteration::FlatFive | Alteration::SharpEleven => 6,
            Alteration::SharpFive | Alteration::FlatThirteen => 8,
            Alteration::FlatNine => 1,
            Alteration::SharpNine => 3,
        }
    }

    /// Whether it takes the fifth's place (the fifth is then neither sounding nor omitted).
    pub const fn replaces_fifth(self) -> bool {
        matches!(self, Alteration::FlatFive | Alteration::SharpFive)
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of [`Alteration`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Alterations(u8);

impl Alterations {
    pub const NONE: Alterations = Alterations(0);

    pub const fn of(list: &[Alteration]) -> Alterations {
        let mut bits = 0;
        let mut i = 0;
        while i < list.len() {
            bits |= list[i].bit();
            i += 1;
        }
        Alterations(bits)
    }

    pub const fn contains(self, a: Alteration) -> bool {
        self.0 & a.bit() != 0
    }

    pub const fn with(self, a: Alteration) -> Alterations {
        Alterations(self.0 | a.bit())
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn len(self) -> u8 {
        self.0.count_ones() as u8
    }

    /// The raw bits, one per [`Alteration`] in [`Alteration::ALL`]'s order.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The set with these bits; bits beyond the six alterations are dropped.
    pub const fn from_bits(bits: u8) -> Alterations {
        Alterations(bits & 0x3F)
    }

    pub fn iter(self) -> impl Iterator<Item = Alteration> {
        Alteration::ALL
            .into_iter()
            .filter(move |a| self.contains(*a))
    }

    /// The intervals the alterations sound.
    pub fn intervals(self) -> Mask {
        self.iter().fold(0, |m, a| m | 1 << a.interval())
    }

    /// Whether a fifth alteration takes the fifth's place.
    pub const fn replaces_fifth(self) -> bool {
        self.contains(Alteration::FlatFive) || self.contains(Alteration::SharpFive)
    }

    /// Whether every alteration here is also in `other`.
    pub const fn is_subset_of(self, other: Alterations) -> bool {
        self.0 & !other.0 == 0
    }
}

/// One row of the table, all masks as intervals above the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Every tone of the kind, sounding or omittable.
    pub tones: Mask,
    /// Tones that may be absent at no cost (the 9 under an 11 or a 13).
    pub optional: Mask,
    /// Tones that may be absent at a cost of one omission each (the fifth).
    pub omittable: Mask,
    pub family: Family,
    pub prior: Prior,
    /// The alterations a reading of this kind may carry.
    pub alterable: Alterations,
}

macro_rules! kinds {
    ($($kind:ident,)*) => {
        /// A chord kind: one row of the table.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Kind {
            $($kind,)*
        }

        impl Kind {
            /// Every kind, in table order (`ALL[k as usize] == k`).
            pub const ALL: [Kind; [$(Kind::$kind,)*].len()] = [$(Kind::$kind,)*];
        }
    };
}

kinds! {
    Major,
    Minor,
    Diminished,
    Augmented,
    Sus2,
    Sus4,
    Sus2Sus4,
    Power,
    Sixth,
    MinorSixth,
    SixNine,
    MinorSixNine,
    Add9,
    MinorAdd9,
    Add11,
    MinorAdd11,
    Major7,
    Dominant7,
    Minor7,
    MinorMajor7,
    HalfDiminished7,
    Diminished7,
    DiminishedMajor7,
    AugmentedMajor7,
    Dominant7Sus4,
    Dominant7Sus2,
    Major7Sus4,
    Major7Sus2,
    Major9,
    Dominant9,
    Minor9,
    MinorMajor9,
    Major11,
    Dominant11,
    Minor11,
    Major13,
    Dominant13,
    Minor13,
    Dominant13Sus4,
    Quartal,
    Quartal4,
}

use Alteration::*;

const NO_ALTERATIONS: Alterations = Alterations::NONE;
const DOMINANT_ALL: Alterations = Alterations::of(&[
    FlatFive,
    SharpFive,
    FlatNine,
    SharpNine,
    SharpEleven,
    FlatThirteen,
]);

const fn row(
    tones: &[u8],
    optional: &[u8],
    omittable: &[u8],
    family: Family,
    prior: Prior,
    alterable: Alterations,
) -> Shape {
    Shape {
        tones: mask(tones),
        optional: mask(optional),
        omittable: mask(omittable),
        family,
        prior,
        alterable,
    }
}

impl Kind {
    /// This kind's row of the table.
    pub const fn shape(self) -> Shape {
        use Family as F;
        use Prior as P;
        match self {
            Kind::Major => row(
                &[0, 4, 7],
                &[],
                &[7],
                F::Major,
                P::Triad,
                Alterations::of(&[SharpFive]),
            ),
            Kind::Minor => row(
                &[0, 3, 7],
                &[],
                &[7],
                F::Minor,
                P::Triad,
                Alterations::of(&[FlatFive]),
            ),
            Kind::Diminished => row(
                &[0, 3, 6],
                &[],
                &[],
                F::Diminished,
                P::Triad,
                NO_ALTERATIONS,
            ),
            Kind::Augmented => row(&[0, 4, 8], &[], &[], F::Augmented, P::Triad, NO_ALTERATIONS),
            Kind::Sus2 => row(
                &[0, 2, 7],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Sus4 => row(
                &[0, 5, 7],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Sus2Sus4 => row(
                &[0, 2, 5, 7],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Power => row(&[0, 7], &[], &[], F::Power, P::Power, NO_ALTERATIONS),
            Kind::Sixth => row(
                &[0, 4, 7, 9],
                &[],
                &[],
                F::Major,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::MinorSixth => row(
                &[0, 3, 7, 9],
                &[],
                &[],
                F::Minor,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::SixNine => row(
                &[0, 2, 4, 7, 9],
                &[],
                &[7],
                F::Major,
                P::SixthOrAdd,
                Alterations::of(&[SharpEleven]),
            ),
            Kind::MinorSixNine => row(
                &[0, 2, 3, 7, 9],
                &[],
                &[7],
                F::Minor,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::Add9 => row(
                &[0, 2, 4, 7],
                &[],
                &[7],
                F::Major,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::MinorAdd9 => row(
                &[0, 2, 3, 7],
                &[],
                &[7],
                F::Minor,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::Add11 => row(
                &[0, 4, 5, 7],
                &[],
                &[7],
                F::Major,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::MinorAdd11 => row(
                &[0, 3, 5, 7],
                &[],
                &[7],
                F::Minor,
                P::SixthOrAdd,
                NO_ALTERATIONS,
            ),
            Kind::Major7 => row(
                &[0, 4, 7, 11],
                &[],
                &[7],
                F::Major,
                P::Seventh,
                Alterations::of(&[SharpFive, SharpEleven]),
            ),
            Kind::Dominant7 => row(
                &[0, 4, 7, 10],
                &[],
                &[7],
                F::Dominant,
                P::Seventh,
                DOMINANT_ALL,
            ),
            Kind::Minor7 => row(
                &[0, 3, 7, 10],
                &[],
                &[7],
                F::Minor,
                P::Seventh,
                Alterations::of(&[FlatFive, FlatThirteen]),
            ),
            Kind::MinorMajor7 => row(
                &[0, 3, 7, 11],
                &[],
                &[7],
                F::Minor,
                P::Seventh,
                NO_ALTERATIONS,
            ),
            Kind::HalfDiminished7 => row(
                &[0, 3, 6, 10],
                &[],
                &[],
                F::Diminished,
                P::Seventh,
                NO_ALTERATIONS,
            ),
            Kind::Diminished7 => row(
                &[0, 3, 6, 9],
                &[],
                &[],
                F::Diminished,
                P::Seventh,
                NO_ALTERATIONS,
            ),
            Kind::DiminishedMajor7 => row(
                &[0, 3, 6, 11],
                &[],
                &[],
                F::Diminished,
                P::Seventh,
                NO_ALTERATIONS,
            ),
            Kind::AugmentedMajor7 => row(
                &[0, 4, 8, 11],
                &[],
                &[],
                F::Augmented,
                P::Seventh,
                NO_ALTERATIONS,
            ),
            Kind::Dominant7Sus4 => row(
                &[0, 5, 7, 10],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                Alterations::of(&[FlatNine, FlatThirteen]),
            ),
            Kind::Dominant7Sus2 => row(
                &[0, 2, 7, 10],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Major7Sus4 => row(
                &[0, 5, 7, 11],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Major7Sus2 => row(
                &[0, 2, 7, 11],
                &[],
                &[],
                F::Suspended,
                P::Suspended,
                NO_ALTERATIONS,
            ),
            Kind::Major9 => row(
                &[0, 2, 4, 7, 11],
                &[],
                &[7],
                F::Major,
                P::Extended,
                Alterations::of(&[SharpFive, SharpEleven]),
            ),
            Kind::Dominant9 => row(
                &[0, 2, 4, 7, 10],
                &[],
                &[7],
                F::Dominant,
                P::Extended,
                Alterations::of(&[FlatFive, SharpFive, SharpEleven, FlatThirteen]),
            ),
            Kind::Minor9 => row(
                &[0, 2, 3, 7, 10],
                &[],
                &[7],
                F::Minor,
                P::Extended,
                Alterations::of(&[FlatFive, FlatThirteen]),
            ),
            Kind::MinorMajor9 => row(
                &[0, 2, 3, 7, 11],
                &[],
                &[7],
                F::Minor,
                P::Extended,
                NO_ALTERATIONS,
            ),
            // The third of an 11 chord is usually left out: optional, like the 9.
            Kind::Major11 => row(
                &[0, 2, 4, 5, 7, 11],
                &[2, 4],
                &[7],
                F::Major,
                P::Extended,
                NO_ALTERATIONS,
            ),
            Kind::Dominant11 => row(
                &[0, 2, 4, 5, 7, 10],
                &[2, 4],
                &[7],
                F::Dominant,
                P::Extended,
                Alterations::of(&[FlatNine, FlatThirteen]),
            ),
            Kind::Minor11 => row(
                &[0, 2, 3, 5, 7, 10],
                &[2],
                &[7],
                F::Minor,
                P::Extended,
                Alterations::of(&[FlatFive]),
            ),
            Kind::Major13 => row(
                &[0, 2, 4, 7, 9, 11],
                &[2],
                &[7],
                F::Major,
                P::Extended,
                Alterations::of(&[SharpEleven]),
            ),
            Kind::Dominant13 => row(
                &[0, 2, 4, 7, 9, 10],
                &[2],
                &[7],
                F::Dominant,
                P::Extended,
                Alterations::of(&[FlatFive, FlatNine, SharpNine, SharpEleven]),
            ),
            Kind::Minor13 => row(
                &[0, 2, 3, 5, 7, 9, 10],
                &[2, 5],
                &[7],
                F::Minor,
                P::Extended,
                NO_ALTERATIONS,
            ),
            Kind::Dominant13Sus4 => row(
                &[0, 2, 5, 7, 9, 10],
                &[2],
                &[],
                F::Suspended,
                P::Suspended,
                Alterations::of(&[FlatNine]),
            ),
            Kind::Quartal => row(
                &[0, 5, 10],
                &[],
                &[],
                F::Quartal,
                P::Quartal,
                NO_ALTERATIONS,
            ),
            Kind::Quartal4 => row(
                &[0, 3, 5, 10],
                &[],
                &[],
                F::Quartal,
                P::Quartal,
                NO_ALTERATIONS,
            ),
        }
    }

    /// Whether the kind names a 13 (the "13 without a 7" score term reads it).
    pub const fn has_thirteenth(self) -> bool {
        matches!(
            self,
            Kind::Major13 | Kind::Dominant13 | Kind::Minor13 | Kind::Dominant13Sus4
        )
    }
}
