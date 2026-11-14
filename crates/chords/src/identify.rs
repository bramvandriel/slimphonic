//! Naming the chord a set of sounding notes forms: candidates, the score, the fallback.

use crate::chord::{relative, Chord, Role};
use crate::table::{Alteration, Alterations, Kind, Mask, FIFTH, MAJOR_THIRD, ROOT, SEVENTHS};

/// A key: its tonic and its scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// Pitch class of the tonic, 0 (C) to 11 (B).
    pub tonic: u8,
    /// The scale's pitch classes as a 12-bit set, bit 0 is C (not relative to the tonic).
    pub degrees: Mask,
}

impl Key {
    pub const fn new(tonic: u8, degrees: Mask) -> Key {
        Key {
            tonic: tonic % 12,
            degrees: degrees & 0x0FFF,
        }
    }

    pub const fn major(tonic: u8) -> Key {
        Key::new(tonic, crate::chord::absolute(0b1010_1011_0101, tonic % 12))
    }

    pub const fn natural_minor(tonic: u8) -> Key {
        Key::new(tonic, crate::chord::absolute(0b0101_1010_1101, tonic % 12))
    }
}

/// How [`identify`] reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Options {
    /// Also consider roots that do not sound (rootless voicings). A sounding root still
    /// wins: a missing root is the score's second term.
    pub rootless: bool,
}

/// Why a reading won, compared field by field in declaration order (smaller wins).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Score {
    /// Sounding pitch classes the chord does not explain (only a fallback has any).
    pub unexplained: u8,
    /// 1 when the root does not sound.
    pub missing_root: u8,
    /// The bass's role: 0 root, 1 third, fifth or seventh, 2 an extension.
    pub bass_role: u8,
    /// Tones left out that cost an omission (the fifth, a 13's seventh).
    pub omissions: u8,
    /// Tones left out that the kind marks optional (the 9 of a 13, the third of an 11).
    pub optional_omissions: u8,
    pub alterations: u8,
    /// 1 for a 13 chord whose seventh is left out. No row of the table lets a 13 drop its
    /// seventh today (a sixth is read instead); the term guards a row that would.
    pub thirteen_without_seventh: u8,
    pub prior: crate::table::Prior,
    /// With a key: sounding pitch classes outside its scale.
    pub non_diatonic: u8,
    /// With a key: 1 when the root is outside its scale.
    pub root_outside_key: u8,
    /// The fixed last order: the root's distance above the bass, then the table order.
    pub order: u16,
}

/// One reading with its score.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Alternate {
    pub chord: Chord,
    pub why: Score,
}

/// Up to [`Alternates::CAPACITY`] other readings, best first, without a heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Alternates {
    items: [Alternate; Alternates::CAPACITY],
    len: u8,
}

impl Alternates {
    pub const CAPACITY: usize = 8;

    const EMPTY: Alternates = Alternates {
        items: [Alternate {
            chord: Chord {
                root: 0,
                kind: Kind::Power,
                alterations: Alterations::NONE,
                omissions: 0,
                bass: 0,
            },
            why: Score {
                unexplained: 0,
                missing_root: 0,
                bass_role: 0,
                omissions: 0,
                optional_omissions: 0,
                alterations: 0,
                thirteen_without_seventh: 0,
                prior: crate::table::Prior::Triad,
                non_diatonic: 0,
                root_outside_key: 0,
                order: 0,
            },
        }; Alternates::CAPACITY],
        len: 0,
    };

    fn push(&mut self, item: Alternate) {
        if let Some(slot) = self.items.get_mut(self.len as usize) {
            *slot = item;
            self.len += 1;
        }
    }
}

impl core::ops::Deref for Alternates {
    type Target = [Alternate];

    fn deref(&self) -> &[Alternate] {
        &self.items[..self.len as usize]
    }
}

/// The chord a set of sounding notes forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reading {
    pub chord: Chord,
    /// The other readings that explain every note, best first (one per root).
    pub alternates: Alternates,
    /// No kind explains the notes (or only one pitch class sounds): the bass is the root
    /// and `chord` is the kind on it that explains the most.
    pub fallback: bool,
    pub why: Score,
}

/// One kind fitted to a set of intervals above a candidate root.
struct Fit {
    alterations: Alterations,
    omissions: Mask,
    unexplained: u8,
    penalized: u8,
    optional: u8,
}

/// Fits `kind` to `rel` (sounding intervals above the root): the alterations are read
/// from what sounds, so a kind fits one set in exactly one way.
fn fit(kind: Kind, rel: Mask, allow_unexplained: bool) -> Option<Fit> {
    let shape = kind.shape();
    let allowed = shape.alterable;
    let has_fifth = rel & FIFTH != 0;
    let sounds = |i: u8| rel & (1 << i) != 0;
    let free = |i: u8| shape.tones & (1 << i) == 0;
    let mut alterations = Alterations::NONE;
    // Pitch class 6 is a #11 beside a sounding fifth and a b5 in its place; 8 likewise a
    // b13 or a #5. Reading them any other way would let an omitted fifth pass as an
    // alteration and an inversion read as a rooted chord with gaps.
    if sounds(6) && free(6) {
        if has_fifth && allowed.contains(Alteration::SharpEleven) {
            alterations = alterations.with(Alteration::SharpEleven);
        } else if !has_fifth && allowed.contains(Alteration::FlatFive) {
            alterations = alterations.with(Alteration::FlatFive);
        }
    }
    if sounds(8) && free(8) {
        if has_fifth && allowed.contains(Alteration::FlatThirteen) {
            alterations = alterations.with(Alteration::FlatThirteen);
        } else if !has_fifth && allowed.contains(Alteration::SharpFive) {
            alterations = alterations.with(Alteration::SharpFive);
        }
    }
    if sounds(1) && free(1) && allowed.contains(Alteration::FlatNine) {
        alterations = alterations.with(Alteration::FlatNine);
    }
    // A #9 sits beside a sounding major third, never in its place.
    if sounds(3) && free(3) && rel & MAJOR_THIRD != 0 && allowed.contains(Alteration::SharpNine) {
        alterations = alterations.with(Alteration::SharpNine);
    }
    let mut tones = shape.tones;
    if alterations.replaces_fifth() {
        tones &= !FIFTH;
    }
    let extra = rel & !(tones | alterations.intervals());
    if extra != 0 && !allow_unexplained {
        return None;
    }
    let missing = tones & !rel;
    let dropped = missing & !ROOT;
    if dropped & !(shape.optional | shape.omittable) != 0 {
        return None;
    }
    let penalized = (dropped & shape.omittable).count_ones() as u8;
    if penalized > 1 {
        return None;
    }
    Some(Fit {
        alterations,
        omissions: missing,
        unexplained: extra.count_ones() as u8,
        penalized,
        optional: (dropped & shape.optional).count_ones() as u8,
    })
}

fn bass_class(role: Role) -> u8 {
    match role {
        Role::Root => 0,
        Role::Third | Role::Fifth | Role::Seventh => 1,
        Role::Degree(..) => 2,
        Role::NotInChord => 3,
    }
}

/// The best reading with its root on `root`: every kind fitted, the lowest score kept.
/// Within one root the key terms are equal for every kind, so the winner does not depend
/// on the key; this is what makes [`Chord::canonical`] key-free.
pub(crate) fn best_on_root(
    root: u8,
    set: Mask,
    bass: u8,
    key: Option<Key>,
    rootless: bool,
    allow_unexplained: bool,
) -> Option<Alternate> {
    let rel = relative(set, root);
    let root_sounds = rel & ROOT != 0;
    if !root_sounds && !rootless {
        return None;
    }
    let mut best: Option<Alternate> = None;
    for kind in Kind::ALL {
        let Some(f) = fit(kind, rel, allow_unexplained) else {
            continue;
        };
        let chord = Chord {
            root,
            kind,
            alterations: f.alterations,
            omissions: f.omissions,
            bass,
        };
        let sounding = chord.pitch_classes();
        let (non_diatonic, root_outside_key) = match key {
            Some(k) => (
                (sounding & !k.degrees).count_ones() as u8,
                u8::from(k.degrees & (1 << root) == 0),
            ),
            None => (0, 0),
        };
        let why = Score {
            unexplained: f.unexplained,
            missing_root: u8::from(!root_sounds),
            bass_role: bass_class(chord.role_of(bass)),
            omissions: f.penalized,
            optional_omissions: f.optional,
            alterations: f.alterations.len(),
            thirteen_without_seventh: u8::from(
                kind.has_thirteenth() && f.omissions & SEVENTHS & kind.shape().tones != 0,
            ),
            prior: kind.shape().prior,
            non_diatonic,
            root_outside_key,
            order: u16::from((root + 12 - bass) % 12) * 64 + kind as u16,
        };
        if best.is_none_or(|b| why < b.why) {
            best = Some(Alternate { chord, why });
        }
    }
    best
}

/// Names the chord that `notes` (MIDI notes sounding together, any order, duplicates and
/// octaves allowed; notes above 127 are ignored) form. The lowest note is the bass.
/// `None` when no note sounds.
pub fn identify(notes: &[u8], key: Option<Key>, opts: Options) -> Option<Reading> {
    let mut set: Mask = 0;
    let mut lowest = u8::MAX;
    for &n in notes.iter().filter(|&&n| n <= 127) {
        set |= 1 << (n % 12);
        lowest = lowest.min(n);
    }
    if set == 0 {
        return None;
    }
    let bass = lowest % 12;
    let mut found = [None::<Alternate>; 12];
    if set.count_ones() > 1 {
        for (root, slot) in (0..12u8).zip(found.iter_mut()) {
            *slot = best_on_root(root, set, bass, key, opts.rootless, false);
        }
    }
    found.sort_unstable_by(|a, b| match (a, b) {
        (Some(a), Some(b)) => a.why.cmp(&b.why),
        (Some(_), None) => core::cmp::Ordering::Less,
        (None, Some(_)) => core::cmp::Ordering::Greater,
        (None, None) => core::cmp::Ordering::Equal,
    });
    let mut readings = found.iter().flatten();
    let Some(best) = readings.next() else {
        return Some(fallback(set, bass, key));
    };
    let mut alternates = Alternates::EMPTY;
    for a in readings {
        alternates.push(*a);
    }
    Some(Reading {
        chord: best.chord,
        alternates,
        fallback: false,
        why: best.why,
    })
}

/// The bass as the root, under the kind on it that explains the most sounding notes; the
/// bare root when none fits.
fn fallback(set: Mask, bass: u8, key: Option<Key>) -> Reading {
    let best = best_on_root(bass, set, bass, key, false, true).unwrap_or_else(|| {
        let chord = Chord {
            root: bass,
            kind: Kind::Power,
            alterations: Alterations::NONE,
            omissions: FIFTH,
            bass,
        };
        Alternate {
            chord,
            why: Score {
                unexplained: (set.count_ones() - 1) as u8,
                omissions: 1,
                prior: Kind::Power.shape().prior,
                order: Kind::Power as u16,
                ..Score::default()
            },
        }
    });
    Reading {
        chord: best.chord,
        alternates: Alternates::EMPTY,
        fallback: true,
        why: best.why,
    }
}
