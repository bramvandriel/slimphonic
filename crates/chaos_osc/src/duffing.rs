//! Duffing in Ueda's form: ẍ + δẋ + x³ = γ cos t (δ = 0.05, no linear
//! term), driven at the note: model time is scaled so one drive period
//! lasts 1/f0, and the drive's phase is the oscillator's own phasor, so it
//! is locked to the note by construction. Freedom raises the drive from
//! γ = 5.0 (periodic) to γ = 7.5 (Ueda's chaotic attractor; the drive's
//! line at f0 stays in it). Output: X = x, Y = ẋ (near quadrature).
//!
//! δ is small, so a start off the attractor rings for many cycles before
//! it settles (and is not tuned meanwhile). A note therefore starts from a
//! stored point already on the attractor: [`calibrate`] keeps
//! [`STARTS_PER_LEVEL`] of them for each of [`START_LEVELS`] drives across
//! the freedom range, and a reset takes one, seed-chosen, at the drive
//! nearest its own.

use crate::output::{OutputStage, Stats, StatsAcc, StereoBalance};
use crate::ChaosOsc;
use std::f64::consts::TAU;
use xorshift::XorShift64Star;

const DELTA: f64 = 0.05;
const GAMMA_TUNED: f64 = 5.0;
const GAMMA_FREE: f64 = 7.5;
/// Model time per drive cycle (ω = 1).
const CYCLE: f64 = TAU;
/// The largest RK4 step: about 105 per drive cycle, an accuracy bound
/// (RK4's stability, |h·ω| < 2.8 with the cubic's local ω = √3·|x| ≲ 6,
/// would allow about 0.5). A sample is one step up to 460 Hz at 48 kHz.
const H_MAX: f64 = 0.06;
/// Most steps per sample: 8 keeps them within `H_MAX` up to 3.7 kHz. Above
/// it the steps grow; the pitch stays exact (the drive is the note's own
/// phasor), only the shape loses accuracy.
const MAX_SUBSTEPS: f64 = 8.0;
/// Drives the starts are stored at, evenly over the freedom range: the
/// nearest is at most 1/16 of the range (0.16 in γ) from any freedom's.
const START_LEVELS: usize = 9;
/// Starts per drive: [`START_RUNS`] runs from random points (Duffing has
/// coexisting attractors; each run settles on one), several points each.
const STARTS_PER_LEVEL: usize = 32;
const START_RUNS: usize = 4;
/// Drive cycles a run settles for before its points are kept: the
/// transient decays as e^(−δt/2), to 5e-4 of itself in 48 cycles.
const SETTLE_CYCLES: usize = 48;
/// RK4 steps per drive cycle in the calibration (h = 0.049 < `H_MAX`).
const STEPS_PER_CYCLE: usize = 128;
/// Steps between two kept points of a run: 1.38 cycles, so the points fall
/// at drive phases all over the cycle.
const START_SPACING_STEPS: usize = 177;
/// How far a start is moved off its stored point in x and ẋ.
const START_NUDGE: f64 = 1e-6;

#[inline]
fn deriv(x: f64, v: f64, drive: f64, gamma: f64) -> (f64, f64) {
    (v, gamma * drive - DELTA * v - x * x * x)
}

/// One RK4 step of model time `h`, the drive cos(2πp) being `c0`, `cm` and
/// `c1` at its start, middle and end.
#[inline]
fn step(x: &mut f64, v: &mut f64, gamma: f64, h: f64, (c0, cm, c1): (f64, f64, f64)) {
    let (k1x, k1v) = deriv(*x, *v, c0, gamma);
    let (k2x, k2v) = deriv(*x + 0.5 * h * k1x, *v + 0.5 * h * k1v, cm, gamma);
    let (k3x, k3v) = deriv(*x + 0.5 * h * k2x, *v + 0.5 * h * k2v, cm, gamma);
    let (k4x, k4v) = deriv(*x + h * k3x, *v + h * k3v, c1, gamma);
    *x += h / 6.0 * (k1x + 2.0 * k2x + 2.0 * k3x + k4x);
    *v += h / 6.0 * (k1v + 2.0 * k2v + 2.0 * k3v + k4v);
}

/// The drive at freedom `m`.
fn gamma_at(m: f64) -> f64 {
    GAMMA_TUNED + (GAMMA_FREE - GAMMA_TUNED) * m.clamp(0.0, 1.0)
}

/// A stored start: on the attractor, at drive phase `phase` (cycles).
#[derive(Clone, Copy, Debug, Default)]
struct Start {
    x: f64,
    v: f64,
    phase: f64,
}

/// Duffing's one-time measurements: the output's normalization and the
/// starts per drive level.
pub struct DuffingCalib {
    stats: Stats,
    starts: Box<[[Start; STARTS_PER_LEVEL]; START_LEVELS]>,
}

/// Measures the normalization and stores the starts. Only
/// [`crate::prepare`] calls it.
pub(crate) fn calibrate() -> DuffingCalib {
    #[cfg(test)]
    crate::count_calibration();
    DuffingCalib {
        stats: measure_stats(),
        starts: measure_starts(),
    }
}

/// The normalization: x and ẋ over 2000 drive cycles mid-range.
fn measure_stats() -> Stats {
    // Measured mid-range, so both ends sit near the target level.
    let gamma = 0.5 * (GAMMA_TUNED + GAMMA_FREE);
    let (mut x, mut v, mut p) = (1.0, 0.0, 0.0);
    let per_cycle = 200;
    let dp = 1.0 / per_cycle as f64;
    let mut acc = StatsAcc::default();
    for i in 0..per_cycle * 2000 {
        let drive = |q: f64| (TAU * q).cos();
        let stage = (drive(p), drive(p + 0.5 * dp), drive(p + dp));
        step(&mut x, &mut v, gamma, CYCLE * dp, stage);
        p = (p + dp).fract();
        if i > per_cycle * 100 {
            acc.add(x, v);
        }
    }
    acc.finish()
}

/// Per drive level, runs from random points settled onto the attractor and
/// sampled every [`START_SPACING_STEPS`]. The drive phase moves in steps of
/// 1/[`STEPS_PER_CYCLE`] cycle, so its cosines come from one table.
fn measure_starts() -> Box<[[Start; STARTS_PER_LEVEL]; START_LEVELS]> {
    const HALF_STEPS: usize = 2 * STEPS_PER_CYCLE;
    let cos: Vec<f64> = (0..HALF_STEPS)
        .map(|i| (TAU * i as f64 / HALF_STEPS as f64).cos())
        .collect();
    let h = CYCLE / STEPS_PER_CYCLE as f64;
    let mut rng = XorShift64Star::new(0xd0ff);
    let mut starts = Box::new([[Start::default(); STARTS_PER_LEVEL]; START_LEVELS]);
    for (level, level_starts) in starts.iter_mut().enumerate() {
        let gamma = gamma_at(level as f64 / (START_LEVELS - 1) as f64);
        for run in level_starts.chunks_mut(STARTS_PER_LEVEL / START_RUNS) {
            let mut x = 2.0 * (rng.next_f32() as f64 - 0.5);
            let mut v = 2.0 * (rng.next_f32() as f64 - 0.5);
            // The drive phase, in steps.
            let mut k = rng.next_below(STEPS_PER_CYCLE as u32) as usize;
            let advance = |x: &mut f64, v: &mut f64, k: &mut usize, steps: usize| {
                for _ in 0..steps {
                    let j = 2 * *k;
                    let stage = (cos[j], cos[j + 1], cos[(j + 2) % HALF_STEPS]);
                    step(x, v, gamma, h, stage);
                    *k = (*k + 1) % STEPS_PER_CYCLE;
                }
            };
            advance(&mut x, &mut v, &mut k, SETTLE_CYCLES * STEPS_PER_CYCLE);
            for start in run {
                advance(&mut x, &mut v, &mut k, START_SPACING_STEPS);
                *start = Start {
                    x,
                    v,
                    phase: k as f64 / STEPS_PER_CYCLE as f64,
                };
            }
        }
    }
    starts
}

#[derive(Clone, Copy)]
pub struct DuffingOsc {
    fs: f64,
    f0: f64,
    gamma: f64,
    x: f64,
    v: f64,
    /// The drive's phase, cycles in [0, 1).
    phase: f64,
    /// The half-substep rotation (cos, sin of π·sub) for the last substep
    /// size, so the drive between stages is a complex multiply, not a cos.
    half_turn: (f64, f64),
    last_sub: f64,
    calib: &'static DuffingCalib,
    /// Escapes so far: which stored start the next one reseeds from.
    escapes: u32,
    out: OutputStage,
}

impl DuffingOsc {
    /// Not started yet: [`ChaosOsc::reset`] picks the start.
    pub(crate) fn new(fs: f64, calib: &'static DuffingCalib, balance: StereoBalance) -> Self {
        Self {
            fs,
            f0: 220.0,
            gamma: GAMMA_TUNED,
            x: 1.0,
            v: 0.0,
            phase: 0.0,
            half_turn: (1.0, 0.0),
            last_sub: 0.0,
            calib,
            escapes: 0,
            out: OutputStage::new(fs, balance),
        }
    }

    /// The stored starts at the drive level nearest the current one.
    fn starts_here(&self) -> &'static [Start; STARTS_PER_LEVEL] {
        let m = (self.gamma - GAMMA_TUNED) / (GAMMA_FREE - GAMMA_TUNED);
        let level = (m * (START_LEVELS - 1) as f64).round() as usize;
        &self.calib.starts[level.min(START_LEVELS - 1)]
    }

    /// Puts the state far outside the attractor, so the next sample
    /// escapes (the escape guard's test).
    #[cfg(test)]
    pub(crate) fn throw_off_the_attractor(&mut self) {
        self.x = 1e6;
    }

    fn advance(&mut self, dp: f64) {
        let h_total = CYCLE * dp;
        let n = (h_total / H_MAX).ceil().clamp(1.0, MAX_SUBSTEPS);
        let (h, sub) = (h_total / n, dp / n);
        if sub != self.last_sub {
            self.last_sub = sub;
            let (s, c) = (std::f64::consts::PI * sub).sin_cos();
            self.half_turn = (c, s);
        }
        let (rc, rs) = self.half_turn;
        // The drive as a phasor, from the exact phase once per sample (so
        // no rounding accumulates), turned half a substep per RK stage.
        let (mut s, mut c) = (TAU * self.phase).sin_cos();
        for _ in 0..n as usize {
            let (cm, sm) = (c * rc - s * rs, s * rc + c * rs);
            let (c1, s1) = (cm * rc - sm * rs, sm * rc + cm * rs);
            step(&mut self.x, &mut self.v, self.gamma, h, (c, cm, c1));
            (c, s) = (c1, s1);
        }
        self.phase += dp;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        // The escape guard: several times the attractor's extent (|x| up
        // to 3.2, |ẋ| up to 5.7 over the drive range), crossed only by a
        // step too large to be stable. It reseeds from a stored start at
        // this drive, and the output crossfades into it.
        if !(self.x.abs() < 20.0 && self.v.abs() < 50.0) {
            self.escapes = self.escapes.wrapping_add(1);
            let start = self.starts_here()[self.escapes as usize % STARTS_PER_LEVEL];
            (self.x, self.v, self.phase) = (start.x, start.v, start.phase);
            self.out.crossfade_from_last();
        }
    }
}

impl ChaosOsc for DuffingOsc {
    fn set_note(&mut self, f0: f64) {
        self.f0 = f0.max(1.0);
    }

    fn set_freedom(&mut self, m: f64) {
        if m.is_finite() {
            self.gamma = gamma_at(m);
            self.out.set_freedom(m.clamp(0.0, 1.0));
        }
    }

    /// Starts at the stored drive level nearest the current freedom's.
    fn reset(&mut self, seed: u64) {
        let mut rng = XorShift64Star::new(seed ^ 0xd0ff);
        let start = self.starts_here()[rng.next_below(STARTS_PER_LEVEL as u32) as usize];
        self.x = start.x + START_NUDGE * (rng.next_f32() as f64 - 0.5);
        self.v = start.v + START_NUDGE * (rng.next_f32() as f64 - 0.5);
        self.phase = start.phase;
        self.out.reset();
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        self.advance(self.f0 / self.fs);
        let (l, r) = self.calib.stats.norm(self.x, self.v);
        self.out.process(l, r)
    }
}
