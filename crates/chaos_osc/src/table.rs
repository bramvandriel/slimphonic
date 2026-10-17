//! Iterated maps played as per-cycle breakpoint waveforms.
//!
//! A map's iterates come one at a time, with no time of their own, so each
//! channel keeps a ring of [`SLOTS`] breakpoints and the oscillator reads
//! the ring once per note period, Catmull-Rom interpolated (C1, so the
//! spectrum falls off at 12 dB/octave above the breakpoint rate). The
//! period is exactly 1/f0 at freedom 0.
//!
//! Fresh iterates replace breakpoints half a cycle ahead of the reader (so
//! the curve under it never changes mid-segment). How many per cycle is the
//! freedom: at 0, one breakpoint every 4 cycles (a slowly evolving, tuned
//! wave); at 1, every breakpoint every cycle (the raw iterate stream, a
//! noisy band around SLOTS·f0), and the cycle length then also wanders by
//! up to ±6 %, driven by the map itself.
//!
//! A note starts from one of [`MAP_STARTS`] stored starts (a map state on
//! the attractor and the full table its last iterates filled), nudged, at
//! a random point of the cycle, so a reset iterates nothing.

use crate::output::{OutputStage, Stats, StatsAcc, StereoBalance};
use crate::ChaosOsc;
use xorshift::XorShift64Star;

pub const SLOTS: usize = 16;
/// Breakpoints replaced per segment at freedom 0 (one per 4 cycles).
const MIN_REPLACE: f64 = 1.0 / (4.0 * SLOTS as f64);
const MAX_CYCLE_JITTER: f64 = 0.06;
/// Stored starts per map.
const MAP_STARTS: usize = 256;
/// Iterates skipped between two stored starts, on top of the [`SLOTS`]
/// each start's own table takes, so no two share an iterate.
const START_SPACING: usize = 7;

pub trait Map: Default + Copy + Send + Sync + 'static {
    /// A fresh start in the attractor's basin.
    fn seed(&mut self, rng: &mut XorShift64Star);
    /// The next iterate's X/Y.
    fn step(&mut self) -> (f64, f64);
    /// True when the state has left the attractor's basin; must also hold
    /// whenever `step`'s X/Y would not be finite, so `advance` can skip
    /// computing them.
    fn diverged(&self) -> bool;
    /// Moves the state by about 1e-6: two notes from one stored start then
    /// part ways at the map's own rate.
    fn nudge(&mut self, rng: &mut XorShift64Star);
    /// One iterate whose X/Y is not wanted, for maps whose output costs
    /// more than the iterate itself.
    #[inline]
    fn advance(&mut self) {
        self.step();
    }
}

/// One iterate of `map`, reseeded from `rng` (and the mean returned) if it
/// left the basin: the escape guard of the maps. It needs no fade, since
/// the mean only becomes one breakpoint the curve passes through.
fn iterate<M: Map>(map: &mut M, rng: &mut XorShift64Star, stats: &Stats) -> (f64, f64) {
    let (l, r) = map.step();
    if map.diverged() || !l.is_finite() || !r.is_finite() {
        map.seed(rng);
        return (stats.mean[0], stats.mean[1]);
    }
    (l, r)
}

/// A stored start: the map's state and the table its last iterates filled.
#[derive(Clone, Copy)]
struct MapStart<M> {
    map: M,
    table: [[f64; SLOTS]; 2],
}

/// Map `M`'s one-time measurements: its output's normalization and the
/// starts a reset picks from.
pub struct MapCalib<M: Map> {
    pub(crate) stats: Stats,
    starts: Box<[MapStart<M>]>,
}

/// Measures map `M` (mean and spread over 100 000 iterates) and stores its
/// starts, one run on from a warm-up. Only [`crate::prepare`] calls it.
pub fn calibrate<M: Map>() -> MapCalib<M> {
    #[cfg(test)]
    crate::count_calibration();
    let stats = measure::<M>();
    let mut rng = XorShift64Star::new(11);
    let mut map = M::default();
    map.seed(&mut rng);
    for _ in 0..1000 {
        iterate(&mut map, &mut rng, &stats);
    }
    let starts = (0..MAP_STARTS)
        .map(|_| {
            for _ in 0..START_SPACING {
                iterate(&mut map, &mut rng, &stats);
            }
            let mut table = [[0.0; SLOTS]; 2];
            let [left, right] = &mut table;
            for (l_slot, r_slot) in left.iter_mut().zip(right) {
                let (l, r) = iterate(&mut map, &mut rng, &stats);
                (*l_slot, *r_slot) = stats.norm(l, r);
            }
            MapStart { map, table }
        })
        .collect();
    MapCalib { stats, starts }
}

fn measure<M: Map>() -> Stats {
    let mut m = M::default();
    m.seed(&mut XorShift64Star::new(7));
    let mut acc = StatsAcc::default();
    for i in 0..101_000 {
        let (l, r) = m.step();
        if m.diverged() {
            m.seed(&mut XorShift64Star::new(i));
        } else if i >= 1000 {
            acc.add(l, r);
        }
    }
    acc.finish()
}

#[derive(Clone, Copy)]
pub struct TableOsc<M: Map> {
    map: M,
    rng: XorShift64Star,
    calib: &'static MapCalib<M>,
    table: [[f64; SLOTS]; 2],
    fs: f64,
    f0: f64,
    m: f64,
    phase: f64,
    segment: usize,
    replace_acc: f64,
    cycle_mul: f64,
    out: OutputStage,
}

impl<M: Map> TableOsc<M> {
    /// Not started yet: [`ChaosOsc::reset`] picks the start.
    pub(crate) fn new(fs: f64, calib: &'static MapCalib<M>, balance: StereoBalance) -> Self {
        Self {
            map: M::default(),
            rng: XorShift64Star::new(1),
            calib,
            table: [[0.0; SLOTS]; 2],
            fs,
            f0: 220.0,
            m: 0.0,
            phase: 0.0,
            segment: 0,
            replace_acc: 0.0,
            cycle_mul: 1.0,
            out: OutputStage::new(fs, balance),
        }
    }

    fn write_slot(&mut self, slot: usize) {
        let stats = &self.calib.stats;
        let (l, r) = iterate(&mut self.map, &mut self.rng, stats);
        let (l, r) = stats.norm(l, r);
        self.table[0][slot] = l;
        self.table[1][slot] = r;
    }
}

#[inline]
fn catmull_rom(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let a = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
    let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
    let c = 0.5 * (p2 - p0);
    ((a * t + b) * t + c) * t + p1
}

impl<M: Map> ChaosOsc for TableOsc<M> {
    fn set_note(&mut self, f0: f64) {
        self.f0 = f0.max(1.0);
    }

    fn set_freedom(&mut self, m: f64) {
        if m.is_finite() {
            self.m = m.clamp(0.0, 1.0);
            self.out.set_freedom(self.m);
        }
    }

    fn reset(&mut self, seed: u64) {
        self.rng = XorShift64Star::new(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x7ab1e);
        let start = &self.calib.starts[self.rng.next_below(MAP_STARTS as u32) as usize];
        self.map = start.map;
        self.table = start.table;
        self.map.nudge(&mut self.rng);
        // Anywhere in the stored cycle: the nudge only shows once new
        // iterates arrive, and two notes from one start should differ at
        // once.
        self.phase = self.rng.next_f32() as f64;
        self.segment = ((self.phase * SLOTS as f64) as usize).min(SLOTS - 1);
        self.replace_acc = 0.0;
        self.cycle_mul = 1.0;
        self.out.reset();
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        self.phase += self.f0 / self.fs * self.cycle_mul;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
            // The map itself decides how long the next cycle is, at the top
            // of the freedom range only.
            let j = self.m * self.m * self.m;
            self.cycle_mul = 1.0 + MAX_CYCLE_JITTER * j * self.table[0][0].clamp(-1.0, 1.0);
        }
        let pos = self.phase * SLOTS as f64;
        let i = (pos as usize).min(SLOTS - 1);
        let t = pos - i as f64;
        if i != self.segment {
            self.segment = i;
            let rate = MIN_REPLACE + (1.0 - MIN_REPLACE) * self.m * self.m;
            self.replace_acc += rate;
            if self.replace_acc >= 1.0 {
                self.replace_acc -= 1.0;
                self.write_slot((i + SLOTS / 2) % SLOTS);
            }
        }
        let at = |k: usize| (i + SLOTS + k - 1) % SLOTS;
        let mut v = [0.0; 2];
        for (c, out) in v.iter_mut().enumerate() {
            let tab = &self.table[c];
            *out = catmull_rom(tab[at(0)], tab[at(1)], tab[at(2)], tab[at(3)], t);
        }
        self.out.process(v[0], v[1])
    }
}
