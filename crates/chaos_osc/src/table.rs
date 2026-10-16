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

use crate::output::{OutputStage, Stats, StatsAcc};
use crate::ChaosOsc;
use xorshift::XorShift64Star;

pub const SLOTS: usize = 16;
/// Breakpoints replaced per segment at freedom 0 (one per 4 cycles).
const MIN_REPLACE: f64 = 1.0 / (4.0 * SLOTS as f64);
const MAX_CYCLE_JITTER: f64 = 0.06;

pub trait Map: Default + Copy + Send + 'static {
    /// A fresh start in the attractor's basin.
    fn seed(&mut self, rng: &mut XorShift64Star);
    /// The next iterate's X/Y.
    fn step(&mut self) -> (f64, f64);
    /// True when the state has left the attractor's basin; must also hold
    /// whenever `step`'s X/Y would not be finite, so the warm-up can skip
    /// computing them.
    fn diverged(&self) -> bool;
    /// One iterate whose X/Y is not wanted (the warm-up), for maps whose
    /// output costs more than the iterate itself.
    #[inline]
    fn advance(&mut self) {
        self.step();
    }
}

/// The normalization for map `M`: mean and spread over 100 000 iterates.
/// Only [`crate::prepare`] calls it.
pub fn measure<M: Map>() -> Stats {
    #[cfg(test)]
    crate::count_calibration();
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
    stats: &'static Stats,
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
    /// Not started yet: [`ChaosOsc::reset`] seeds the map and fills the
    /// table.
    pub(crate) fn new(fs: f64, stats: &'static Stats) -> Self {
        Self {
            map: M::default(),
            rng: XorShift64Star::new(1),
            stats,
            table: [[0.0; SLOTS]; 2],
            fs,
            f0: 220.0,
            m: 0.0,
            phase: 0.0,
            segment: 0,
            replace_acc: 0.0,
            cycle_mul: 1.0,
            out: OutputStage::new(fs),
        }
    }

    fn iterate(&mut self) -> (f64, f64) {
        let (l, r) = self.map.step();
        if self.map.diverged() || !l.is_finite() || !r.is_finite() {
            self.map.seed(&mut self.rng);
            return (self.stats.mean[0], self.stats.mean[1]);
        }
        (l, r)
    }

    fn write_slot(&mut self, slot: usize) {
        let (l, r) = self.iterate();
        let (l, r) = self.stats.norm(l, r);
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
        self.m = m.clamp(0.0, 1.0);
    }

    fn reset(&mut self, seed: u64) {
        self.rng = XorShift64Star::new(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x7ab1e);
        self.map.seed(&mut self.rng);
        // `iterate` without its X/Y (see `Map::diverged`).
        for _ in 0..200 {
            self.map.advance();
            if self.map.diverged() {
                self.map.seed(&mut self.rng);
            }
        }
        for slot in 0..SLOTS {
            self.write_slot(slot);
        }
        self.phase = 0.0;
        self.segment = 0;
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
