//! Duffing in Ueda's form: ẍ + δẋ + x³ = γ cos t (δ = 0.05, no linear
//! term), driven at the note: model time is scaled so one drive period
//! lasts 1/f0, and the drive's phase is the oscillator's own phasor, so it
//! is locked to the note by construction. Freedom raises the drive from
//! γ = 5.0 (periodic) to γ = 7.5 (Ueda's chaotic attractor; the drive's
//! line at f0 stays in it). Output: X = x, Y = ẋ (near quadrature).

use crate::output::{OutputStage, Stats, StatsAcc};
use crate::ChaosOsc;
use std::f64::consts::TAU;
use xorshift::XorShift64Star;

const DELTA: f64 = 0.05;
const GAMMA_TUNED: f64 = 5.0;
const GAMMA_FREE: f64 = 7.5;
/// Model time per drive cycle (ω = 1).
const CYCLE: f64 = TAU;
const H_MAX: f64 = 0.06;
const MAX_SUBSTEPS: f64 = 8.0;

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

/// The normalization: x and ẋ over 2000 drive cycles mid-range. Only
/// [`crate::prepare`] calls it.
pub(crate) fn measure_stats() -> Stats {
    #[cfg(test)]
    crate::count_calibration();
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
    stats: &'static Stats,
    out: OutputStage,
}

impl DuffingOsc {
    /// Not started yet: [`ChaosOsc::reset`] picks the start and settles.
    pub(crate) fn new(fs: f64, stats: &'static Stats) -> Self {
        Self {
            fs,
            f0: 220.0,
            gamma: GAMMA_TUNED,
            x: 1.0,
            v: 0.0,
            phase: 0.0,
            half_turn: (1.0, 0.0),
            last_sub: 0.0,
            stats,
            out: OutputStage::new(fs),
        }
    }

    /// A reset's seed-dependent start, before [`settle`].
    pub(crate) fn start(&mut self, seed: u64) {
        let mut rng = XorShift64Star::new(seed ^ 0xd0ff);
        self.x = 2.0 * (rng.next_f32() as f64 - 0.5);
        self.v = 2.0 * (rng.next_f32() as f64 - 0.5);
        self.phase = rng.next_f32() as f64;
        self.out.reset();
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
        if !(self.x.abs() < 20.0 && self.v.abs() < 50.0) {
            self.x = 1.0;
            self.v = 0.0;
        }
    }
}

/// Most generators [`settle`] runs side by side.
pub(crate) const SETTLE_LANES: usize = 8;

/// Settles each of `oscs` onto the attractor from its start: 12 drive
/// cycles in 16 steps each (δ is small, so the transient is long, but the
/// start is already in its range). Exactly the arithmetic of `advance(1/16)`
/// 192 times per generator, bit for bit, but up to [`SETTLE_LANES`]
/// generators at once: one RK4 chain is latency-bound, so the CPU runs
/// several side by side for about the time of one.
pub(crate) fn settle(oscs: &mut [Option<&mut DuffingOsc>]) {
    const DP: f64 = 1.0 / 16.0;
    let h_total = CYCLE * DP;
    let n = (h_total / H_MAX).ceil().clamp(1.0, MAX_SUBSTEPS);
    let (h, sub) = (h_total / n, DP / n);
    let (rs, rc) = (std::f64::consts::PI * sub).sin_cos();
    let mut x = [0.0; SETTLE_LANES];
    let mut v = [0.0; SETTLE_LANES];
    let mut phase = [0.0; SETTLE_LANES];
    let mut gamma = [0.0; SETTLE_LANES];
    let mut k = 0;
    for o in oscs.iter().flatten() {
        (x[k], v[k], phase[k], gamma[k]) = (o.x, o.v, o.phase, o.gamma);
        k += 1;
    }
    for _ in 0..12 * 16 {
        let mut c = [0.0; SETTLE_LANES];
        let mut s = [0.0; SETTLE_LANES];
        for l in 0..k {
            (s[l], c[l]) = (TAU * phase[l]).sin_cos();
        }
        for _ in 0..n as usize {
            for l in 0..k {
                let (cm, sm) = (c[l] * rc - s[l] * rs, s[l] * rc + c[l] * rs);
                let (c1, s1) = (cm * rc - sm * rs, sm * rc + cm * rs);
                step(&mut x[l], &mut v[l], gamma[l], h, (c[l], cm, c1));
                (c[l], s[l]) = (c1, s1);
            }
        }
        for l in 0..k {
            phase[l] += DP;
            if phase[l] >= 1.0 {
                phase[l] -= 1.0;
            }
            if !(x[l].abs() < 20.0 && v[l].abs() < 50.0) {
                x[l] = 1.0;
                v[l] = 0.0;
            }
        }
    }
    for (l, o) in oscs.iter_mut().flatten().enumerate() {
        (o.x, o.v, o.phase) = (x[l], v[l], phase[l]);
        o.last_sub = sub;
        o.half_turn = (rc, rs);
    }
}

impl ChaosOsc for DuffingOsc {
    fn set_note(&mut self, f0: f64) {
        self.f0 = f0.max(1.0);
    }

    fn set_freedom(&mut self, m: f64) {
        self.gamma = GAMMA_TUNED + (GAMMA_FREE - GAMMA_TUNED) * m.clamp(0.0, 1.0);
    }

    fn reset(&mut self, seed: u64) {
        self.start(seed);
        settle(&mut [Some(self)]);
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        self.advance(self.f0 / self.fs);
        let (l, r) = self.stats.norm(self.x, self.v);
        self.out.process(l, r)
    }
}
