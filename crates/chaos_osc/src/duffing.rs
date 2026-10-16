//! Duffing in Ueda's form: ẍ + δẋ + x³ = γ cos t (δ = 0.05, no linear
//! term), driven at the note: model time is scaled so one drive period
//! lasts 1/f0, and the drive's phase is the oscillator's own phasor, so it
//! is locked to the note by construction. Freedom raises the drive from
//! γ = 5.0 (periodic) to γ = 7.5 (Ueda's chaotic attractor; the drive's
//! line at f0 stays in it). Output: X = x, Y = ẋ (near quadrature).

use crate::output::{OutputStage, Stats, StatsAcc};
use crate::ChaosOsc;
use std::f64::consts::TAU;
use std::sync::OnceLock;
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

fn stats() -> &'static Stats {
    static S: OnceLock<Stats> = OnceLock::new();
    S.get_or_init(|| {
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
    })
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
    out: OutputStage,
}

impl DuffingOsc {
    pub fn new(fs: f64) -> Self {
        let mut d = Self {
            fs,
            f0: 220.0,
            gamma: GAMMA_TUNED,
            x: 1.0,
            v: 0.0,
            phase: 0.0,
            half_turn: (1.0, 0.0),
            last_sub: 0.0,
            out: OutputStage::new(fs),
        };
        d.reset(1);
        d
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

impl ChaosOsc for DuffingOsc {
    fn set_note(&mut self, f0: f64) {
        self.f0 = f0.max(1.0);
    }

    fn set_freedom(&mut self, m: f64) {
        self.gamma = GAMMA_TUNED + (GAMMA_FREE - GAMMA_TUNED) * m.clamp(0.0, 1.0);
    }

    fn reset(&mut self, seed: u64) {
        let mut rng = XorShift64Star::new(seed ^ 0xd0ff);
        self.x = 2.0 * (rng.next_f32() as f64 - 0.5);
        self.v = 2.0 * (rng.next_f32() as f64 - 0.5);
        self.phase = rng.next_f32() as f64;
        // Settle onto the attractor: 12 drive cycles (δ is small, so the
        // transient is long, but the start is already in its range).
        for _ in 0..12 * 16 {
            self.advance(1.0 / 16.0);
        }
        self.out.reset();
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        self.advance(self.f0 / self.fs);
        let (l, r) = stats().norm(self.x, self.v);
        self.out.process(l, r)
    }
}
