//! What sounds between two slurred notes (the first forms of the plan's rule 7b): an imitation
//! per instrument family, laid over the plain slur as a level dip, a brightness lift and a pitch
//! offset that follow the frames since the slur. Saxophone: a key change. Trumpet, horn, tuba: a
//! lip flip between neighbouring partials of one valve combination, the partials in between
//! passing when there are some (a pitch staircase), a valve break between two combinations. The
//! trombone's slide positions stand in for combinations: the same position slurs as the brass
//! do, another dips softly, with no scoop and no glide. Every
//! amount is a pure function of the two keys, the target's strike count and the frames since
//! the slur, read on the engine's grid: the same bits however the block is cut. Breath is never
//! touched; only the sound dips.

use crate::voice::Law;
use xorshift::{seed, XorShift64Star};

/// Whose transition a slur gets.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Family {
    /// The plain slur of rule 7.
    #[default]
    Plain,
    Saxophone,
    /// The brass with valves: each has its own fingering table.
    Trumpet,
    Horn,
    Tuba,
    /// Slide positions, not valves.
    Trombone,
}

/// Per family: false plays the plain slur, so a family whose transition does not convince is
/// switched off here.
const SAXOPHONE_ON: bool = true;
const BRASS_ON: bool = true;

/// Tags the seed, so these draws are not another module's.
const TAG: u64 = 0x5749_4e44_5452_414e;
/// The most partials that can pass (the horn's open series has ten, eight lie between its ends).
const MAX_PASS: usize = 8;
/// Lengths in ms: the key change's minimum and its natural growth per semitone and cap, the
/// flip's, the valve break's and a passing partial's minimum.
const KEY_MIN_MS: f64 = 30.0;
const KEY_PER_SEMITONE_MS: f64 = 5.0;
const KEY_MAX_MS: f64 = 60.0;
const FLIP_MIN_MS: f64 = 6.0;
const BREAK_MIN_MS: f64 = 8.0;
const PASS_MIN_MS: f64 = 8.0;
/// The natural length of a flip and a valve break, and of a passing partial (this plus 0..5).
const SHORT_MS: f64 = 10.0;
/// How far below the target the passing partials sound, and the flip's and the break's dips, dB.
const PASS_DB: f64 = 6.0;
const FLIP_DB: f64 = 3.0;
const BREAK_DB: f64 = 4.0;
/// The trombone's soft dip between two positions: its length and depth.
const SLIDE_MS: f64 = 30.0;
const SLIDE_DB: f64 = 3.0;
/// The flip's scoop and the break's blip, semitones at their start.
const SCOOP: f64 = 0.4;
const BLIP: f64 = 0.25;
/// The key change's dip (dB: this plus a share per semitone, capped) and its tilt lift (per
/// semitone, capped).
const KEY_DIP_DB: (f64, f64, f64) = (0.8, 0.4, 4.0);
const KEY_LIFT: (f64, f64) = (0.04, 0.25);

/// One brass instrument's data: its open series in sounding MIDI notes (a valved one leaves a
/// flat seventh partial out, making its neighbours a flip; the trombone keeps it), and the valve
/// combination of each sounding note from `first` up (bit 0 the first valve, bit 1 the second,
/// bit 2 the third), the nearest open partial above it reached with the fewest valves.
struct Brass {
    open: &'static [u8],
    first: u8,
    fingering: &'static [u8],
}

/// VSCO 2's trumpet is a B-flat: its lowest recorded note sounds F3, which a C trumpet cannot
/// play. Notes from E3 to D6; C#6 and D6 lie within two semitones of the top root.
const TRUMPET: Brass = Brass {
    open: &[58, 65, 70, 74, 77, 82, 84, 86],
    first: 52,
    fingering: &[
        7, 5, 6, 3, 1, 2, 0, 7, 5, 6, 3, 1, 2, 0, 6, 3, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 6, 3, 1, 2,
        0, 3, 1, 2, 0,
    ],
};

/// The F horn on its F side (the recordings do not say whether they are a B-flat/F double's):
/// notes from B1, the lowest its three valves reach, to F5, the top root.
const HORN: Brass = Brass {
    open: &[41, 48, 53, 57, 60, 65, 67, 69, 72, 77],
    first: 35,
    fingering: &[
        7, 5, 6, 3, 1, 2, 0, 7, 5, 6, 3, 1, 2, 0, 6, 3, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 6, 3, 1, 2,
        0, 2, 0, 2, 0, 1, 2, 0, 6, 3, 1, 2, 0,
    ],
};

/// The B-flat tuba (most recorded roots sit on its open partials, D#2 does not), three valves:
/// notes from E1 to D4.
const TUBA: Brass = Brass {
    open: &[34, 41, 46, 50, 53, 58, 60, 62],
    first: 28,
    fingering: &[
        7, 5, 6, 3, 1, 2, 0, 7, 5, 6, 3, 1, 2, 0, 6, 3, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 6, 3, 1, 2,
        0, 2, 0, 2, 0,
    ],
};

/// The tenor trombone: the open series of B-flat (2nd to 7th partial) and, as valve
/// combinations, the slide positions 1 to 7 (each a semitone lower), from E2 + 1 = F2 to G4.
const TROMBONE: Brass = Brass {
    open: &[46, 53, 58, 62, 65, 68],
    first: 41,
    fingering: &[
        5, 6, 3, 1, 2, 0, 7, 5, 6, 3, 1, 2, 0, 6, 3, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 1, 2,
    ],
};

impl Family {
    fn brass(self) -> Option<&'static Brass> {
        match self {
            Family::Trumpet => Some(&TRUMPET),
            Family::Horn => Some(&HORN),
            Family::Tuba => Some(&TUBA),
            Family::Trombone => Some(&TROMBONE),
            Family::Plain | Family::Saxophone => None,
        }
    }
}

/// Semitones a valve combination lowers a partial by (valves of 2, 1 and 3 semitones).
fn lowering(valves: u8) -> u8 {
    2 * (valves & 1) + (valves >> 1 & 1) + 3 * (valves >> 2 & 1)
}

impl Brass {
    fn fingering(&self, note: u8) -> Option<u8> {
        self.fingering
            .get(usize::from(note.checked_sub(self.first)?))
            .copied()
    }
}

/// One transition: the length, depths and pitch path of a slur, as `at` frames after it began.
#[derive(Clone, Copy, Default)]
pub(crate) struct Transition {
    at: u64,
    /// 0: no transition.
    len: u64,
    pub(crate) dip_db: f64,
    /// The tilt added at the deepest point.
    lift: f64,
    /// The pitch offset at the start, decaying to 0 over `len`: the flip's scoop, the break's blip.
    scoop: f64,
    /// Passing partials: each plays `hop` frames at its offset in semitones from the target.
    passing: [f64; MAX_PASS],
    count: usize,
    hop: u64,
    /// The pitch moves at once, whatever the Glide.
    pub(crate) no_glide: bool,
}

impl Transition {
    /// The transition of a slur from key `from` to `to` at frame `at`; none (the plain slur)
    /// for a family that is off or a key it knows nothing of. Its length is `clamp(natural,
    /// min, max(glide, min))`; passing partials that do not fit shorten to their minimum, then
    /// the ones nearest the start note drop, and with none left it is the flip.
    pub(crate) fn new(family: Family, from: u8, to: u8, strikes: u32, at: u64, law: &Law) -> Self {
        let on = match family {
            Family::Plain => false,
            Family::Saxophone => SAXOPHONE_ON,
            Family::Trumpet | Family::Horn | Family::Tuba | Family::Trombone => BRASS_ON,
        };
        let mut rng = XorShift64Star::new(seed(&[TAG, from.into(), to.into(), strikes.into()]));
        let (spread, depth) = (
            f64::from(rng.next_f32()),
            0.85 + 0.3 * f64::from(rng.next_f32()),
        );
        let glide = law.glide_cells_frames();
        let fit = |natural: f64, min: f64| {
            law.frames(natural)
                .clamp(law.frames(min), glide.max(law.frames(min)))
        };
        if !on || from == to {
            return Self::default();
        }
        let this = Self {
            at,
            ..Self::default()
        };
        let toward = f64::from(i8::from(to > from) - i8::from(to < from));
        if family == Family::Saxophone {
            let semis = f64::from(from.abs_diff(to));
            let (base, per, cap) = KEY_DIP_DB;
            return Self {
                len: fit(
                    (KEY_MIN_MS + KEY_PER_SEMITONE_MS * semis).min(KEY_MAX_MS),
                    KEY_MIN_MS,
                ),
                dip_db: (base + per * semis).min(cap) * depth,
                lift: (KEY_LIFT.0 * semis).min(KEY_LIFT.1),
                ..this
            };
        }
        let Some(brass) = family.brass() else {
            return Self::default();
        };
        let (Some(a), Some(b)) = (brass.fingering(from), brass.fingering(to)) else {
            return Self::default();
        };
        // What a change of combination sounds like: a valve break, or the slide's soft dip.
        let change = if family == Family::Trombone {
            Self {
                len: law.frames(SLIDE_MS),
                dip_db: SLIDE_DB * depth,
                no_glide: true,
                ..this
            }
        } else {
            Self {
                len: fit(SHORT_MS, BREAK_MIN_MS),
                dip_db: BREAK_DB * depth,
                scoop: BLIP * toward,
                ..this
            }
        };
        let open = brass.open;
        let place = |note: u8, valves| open.iter().position(|&p| p == note + lowering(valves));
        let (Some(i), Some(j)) = (place(from, a), place(to, b)) else {
            return change;
        };
        if a != b {
            return change;
        }
        let flip = Self {
            len: fit(SHORT_MS, FLIP_MIN_MS),
            dip_db: FLIP_DB * depth,
            scoop: -SCOOP * toward,
            ..this
        };
        // The partials strictly between, from the start note's side; those that do not fit
        // shorten to the minimum, then the ones nearest the start drop.
        let between = i.abs_diff(j) - 1;
        let budget = glide.max(law.frames(FLIP_MIN_MS));
        let hop = law
            .frames(SHORT_MS + 5.0 * spread)
            .min(budget / between.max(1) as u64)
            .max(law.frames(PASS_MIN_MS));
        let kept = (budget / hop).min(between as u64) as usize;
        if kept == 0 {
            return flip;
        }
        let mut passing = [0.0; MAX_PASS];
        for (slot, step) in passing.iter_mut().zip(between - kept + 1..=between) {
            let at = if j > i { i + step } else { i - step };
            *slot = f64::from(open[at] - lowering(a)) - f64::from(to);
        }
        Self {
            len: kept as u64 * hop,
            dip_db: PASS_DB * depth,
            passing,
            count: kept,
            hop,
            ..this
        }
    }

    /// The dip in dB (0 or negative), the tilt added and the pitch offset in semitones at frame
    /// `now`.
    pub(crate) fn at(&self, now: u64) -> (f64, f64, f64) {
        let t = now.saturating_sub(self.at);
        if t >= self.len {
            return (0.0, 0.0, 0.0);
        }
        let shape = (t.min(self.len - t) as f64 * 4.0 / self.len as f64).min(1.0);
        let step = (t / self.hop.max(1)) as usize;
        let semis = match self.passing.get(step).filter(|_| step < self.count) {
            Some(&s) => s,
            None => self.scoop * (1.0 - t as f64 / self.len as f64),
        };
        (-self.dip_db * shape, self.lift * shape, semis)
    }

    /// Whether the pitch steps through partials, which a glide would smear.
    pub(crate) fn steps(&self) -> bool {
        self.count > 0
    }
}

#[cfg(test)]
mod transition_tests;
