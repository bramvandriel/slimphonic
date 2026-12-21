//! What sounds between two slurred notes (the first forms of the plan's rule 7b): an imitation
//! per instrument family, laid over the plain slur as a level dip, a brightness lift and a pitch
//! offset that follow the frames since the slur. Saxophone: a key change. Trumpet: a lip flip
//! between neighbouring partials of one valve combination, the partials in between passing
//! when there are some (a pitch staircase), a valve break between two combinations. Every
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
    Trumpet,
}

/// Per family: false plays the plain slur, so a family whose transition does not convince is
/// switched off here.
const SAXOPHONE_ON: bool = true;
const TRUMPET_ON: bool = true;

/// Tags the seed, so these draws are not another module's.
const TAG: u64 = 0x5749_4e44_5452_414e;
/// The most partials that can pass (the open series has seven).
const MAX_PASS: usize = 6;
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
/// The flip's scoop and the break's blip, semitones at their start.
const SCOOP: f64 = 0.4;
const BLIP: f64 = 0.25;
/// The key change's dip (dB: this plus a share per semitone, capped) and its tilt lift (per
/// semitone, capped).
const KEY_DIP_DB: (f64, f64, f64) = (0.8, 0.4, 4.0);
const KEY_LIFT: (f64, f64) = (0.04, 0.25);

/// The B-flat trumpet's open series in sounding MIDI notes from the second partial (Bb3), the
/// seventh (a flat Ab5) left out, so F5 to Bb5, both open, count as neighbours and make a flip.
/// VSCO 2's trumpet is a B-flat: its lowest recorded note sounds F3, which a C trumpet cannot
/// play.
const OPEN: [u8; 8] = [58, 65, 70, 74, 77, 82, 84, 86];
/// The lowest note of `FINGERING`: E3.
const FIRST: u8 = 52;
/// The primary valve combination of each sounding note from E3 to D6 (bit 0 the first valve,
/// bit 1 the second, bit 2 the third); C#6 and D6 lie within two semitones of the top root.
const FINGERING: [u8; 35] = [
    7, 5, 6, 3, 1, 2, 0, 7, 5, 6, 3, 1, 2, 0, 6, 3, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 6, 3, 1, 2, 0, 3,
    1, 2, 0,
];

/// Semitones a valve combination lowers a partial by (valves of 2, 1 and 3 semitones).
fn lowering(valves: u8) -> u8 {
    2 * (valves & 1) + (valves >> 1 & 1) + 3 * (valves >> 2 & 1)
}

fn fingering(note: u8) -> Option<u8> {
    FINGERING
        .get(usize::from(note.checked_sub(FIRST)?))
        .copied()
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
            Family::Trumpet => TRUMPET_ON,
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
        let (Some(a), Some(b)) = (fingering(from), fingering(to)) else {
            return Self::default();
        };
        let break_ = Self {
            len: fit(SHORT_MS, BREAK_MIN_MS),
            dip_db: BREAK_DB * depth,
            scoop: BLIP * toward,
            ..this
        };
        let place = |note: u8, valves| OPEN.iter().position(|&p| p == note + lowering(valves));
        let (Some(i), Some(j)) = (place(from, a), place(to, b)) else {
            return break_;
        };
        if a != b {
            return break_;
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
            *slot = f64::from(OPEN[at] - lowering(a)) - f64::from(to);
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
