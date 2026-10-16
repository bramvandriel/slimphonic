//! Continuous chaotic flows played as oscillators, by phase-time
//! integration.
//!
//! Each flow names a plane (p, q) its orbit turns around (`Flow::plane`),
//! with the angular speed ω = (p·q̇ − q·ṗ)/(p² + q²). Advancing the model by
//! Δt = Δφ/ω each sample, with Δφ = 2π·f0/fs, makes the plane's angle
//! advance by exactly Δφ per sample (to first order: ω is taken once per
//! sample, at its start), so every orbit lasts one note period: the pitch is
//! exact and only the shape (radius, lobe, wobble) stays chaotic. What that
//! leaves over (ω changing within a sample, the floor on ω, the integrator's
//! own error) is measured as the angle actually turned and fed back into
//! the next samples' Δφ, so no error accumulates.
//!
//! Freedom λ blends the speed toward plain time scaling: Δt = Δφ /
//! (ω^(1−λ)·ω̄^λ), with ω̄ the mean angular speed measured once per flow
//! (`calibrate`), and fades the feedback out (its weight is 1 − λ, and the
//! lag it keeps is held within ±2π·(1 − λ), so a jump back to λ = 0 never
//! works off a whole cycle at once); at λ = 1 the flow runs freely at the
//! mean time scale, its pitch wandering with the orbit's own speed. The
//! blend is taken as ω·(ω̄/ω)^λ, its factor (an `ln` and an `exp`, about
//! 50 ns) refreshed every `BLEND_EVERY` samples rather than every sample;
//! between refreshes ω still moves the speed, and the feedback absorbs
//! the rest (the pitch is not exact between 0 and 1 anyway).
//!
//! The tuned output is the plane itself (it turns once per period); as λ
//! rises it crossfades to the flow's raw X/Y (`Flow::raw_out`), which for
//! the double-scroll systems adds the untuned lobe switches.
//!
//! The model steps per sample are small (Δφ is 0.014 rad at 110 Hz), so the
//! audio path integrates with the midpoint rule (two evaluations of F, one
//! shared with the next sample); calibration uses RK4. Each flow's
//! `h_max` keeps a step a small share of an orbit (Lorenz 0.02 of its
//! 0.75 orbit time, Rössler 0.08 of 5.86, Chua 0.03 of 1.47: 37-73 steps
//! per orbit), an accuracy bound inside the midpoint rule's stability
//! (|h·λ| ≤ 2 on the real axis; the fastest local rates give about 0.5 for
//! Lorenz, 1.2 at Rössler's z spike, 0.2 for Chua). On average one step
//! per sample covers the notes up to 1.3 kHz (Lorenz), 650 Hz (Rössler)
//! and 980 Hz (Chua) at 48 kHz; above that a sample takes more, up to
//! `MAX_SUBSTEPS`, which caps the CPU of very high notes (or of FM bending
//! a high note up). Past the cap the steps grow: the pitch stays exact
//! (the lag feedback carries it), only the shape loses accuracy, and a
//! step too large to be stable ends at the escape guard.
//!
//! A reset integrates nothing: it starts from one of the calibration's
//! stored points. The escape guard (`Flow::in_bounds`, bounds several
//! times the attractor's extent, or a non-finite state) reseeds from the
//! next stored point, with the lag cleared, and the output crossfades into
//! it over 2 ms (`OutputStage::crossfade_from_last`), so it never clicks.

use crate::output::{OutputStage, Stats, StatsAcc};
use crate::ChaosOsc;
use std::f64::consts::{PI, TAU};
use xorshift::XorShift64Star;

pub type State = [f64; 4];

/// ω is held at least this share of the mean, so a pass near the plane's
/// centre (or a moment turning backwards) cannot stall or reverse the
/// oscillator.
const MIN_OMEGA_SHARE: f64 = 0.25;
/// Most substeps per sample: 8 keeps steps within `h_max` on average up to
/// 10 kHz (Lorenz), 5.2 kHz (Rössler) and 7.8 kHz (Chua), so only very
/// high notes, or FM bending a high note up, get coarser steps rather
/// than unbounded CPU.
const MAX_SUBSTEPS: f64 = 8.0;
/// Start points kept from the calibration run, spread over the attractor:
/// a note starts from one of them, with no integration of its own.
const START_POINTS: usize = 256;
/// Orbits between two kept start points, so they spread over the whole
/// 2000-orbit calibration run (every region the attractor visits, in
/// proportion), and with a fractional part of 1 − 1/φ, so they also fall
/// all along the orbit's angle, never in step with it.
const START_SPACING_ORBITS: f64 = 7.381_966;
/// How far a start is moved off its stored point, per coordinate: two
/// notes from one point part ways at the attractor's own rate.
const START_NUDGE: f64 = 1e-6;
/// How fast leftover lag is fed back: this many times per cycle.
const LAG_RATE: f64 = 4.0;
/// Samples between two refreshes of the Freedom blend's factor: a quarter
/// of its cost, and at 1760 Hz still under a sixth of a cycle.
const BLEND_EVERY: u32 = 4;

pub trait Flow: Default + Copy + Send + 'static {
    fn deriv(&self, s: &State) -> State;
    /// The rotation plane at `s`, given `ds` = `deriv(s)`: (p, q, ṗ, q̇).
    fn plane(&self, s: &State, ds: &State) -> (f64, f64, f64, f64);
    /// The free-running X/Y pair.
    fn raw_out(&self, s: &State) -> (f64, f64);
    /// A point in the basin of the attractor.
    fn start(&self) -> State;
    /// The largest model-time step that stays accurate (see the top of the
    /// file).
    fn h_max(&self) -> f64;
    /// False once the state has left the attractor's neighbourhood: bounds
    /// several times its extent, which a step only crosses when it is too
    /// large to be stable.
    fn in_bounds(&self, s: &State) -> bool;
    /// Called after each step, for flows that keep angles wrapped.
    fn tidy(&self, _s: &mut State) {}
}

/// A flow's one-time measurements (see [`calibrate`]).
#[derive(Clone, Copy, Debug)]
pub struct Calib {
    /// Mean angular speed, signed (which way the plane turns); 2π/|ω̄| is
    /// the mean orbit time.
    pub omega: f64,
    pub raw: Stats,
    pub plane: Stats,
    /// Points on the attractor a reset starts from.
    pub points: [State; START_POINTS],
}

#[inline]
fn wrap_pi(mut d: f64) -> f64 {
    if d > PI {
        d -= TAU;
    } else if d <= -PI {
        d += TAU;
    }
    d
}

#[inline]
fn add(a: &State, b: &State, k: f64) -> State {
    [
        a[0] + k * b[0],
        a[1] + k * b[1],
        a[2] + k * b[2],
        a[3] + k * b[3],
    ]
}

/// One RK4 step of `h` (model time), `k1` = F(s) given.
#[inline]
fn rk4_step<F: Flow>(f: &F, s: &mut State, k1: &State, h: f64) {
    let k2 = f.deriv(&add(s, k1, 0.5 * h));
    let k3 = f.deriv(&add(s, &k2, 0.5 * h));
    let k4 = f.deriv(&add(s, &k3, h));
    for i in 0..4 {
        s[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
    }
    f.tidy(s);
}

/// One midpoint step of `h`, `k1` = F(s) given.
#[inline]
fn midpoint_step<F: Flow>(f: &F, s: &mut State, k1: &State, h: f64) {
    let k2 = f.deriv(&add(s, k1, 0.5 * h));
    *s = add(s, &k2, h);
    f.tidy(s);
}

/// The angle from plane point (p0, q0) to (p1, q1), radians: from the cross
/// and dot products, with asin's series for the usual small angles (atan2
/// only for big ones).
#[inline]
fn turned_between(p0: f64, q0: f64, p1: f64, q1: f64) -> f64 {
    let cross = p0 * q1 - q0 * p1;
    let dot = p0 * p1 + q0 * q1;
    let norm = ((p0 * p0 + q0 * q0) * (p1 * p1 + q1 * q1)).sqrt();
    if dot > 0.0 && cross.abs() < 0.5 * norm {
        let s = cross / norm;
        s * (1.0 + s * s * (1.0 / 6.0 + s * s * (3.0 / 40.0)))
    } else {
        cross.atan2(dot)
    }
}

/// Integrates `f` for about 2000 orbits from its start (after a warm-up)
/// and measures what [`Calib`] holds. Only [`crate::prepare`] calls it.
pub fn calibrate<F: Flow>(f: &F) -> Calib {
    #[cfg(test)]
    crate::count_calibration();
    let h = f.h_max() * 0.5;
    let mut s = f.start();
    for _ in 0..(200.0 / h) as usize {
        let k1 = f.deriv(&s);
        rk4_step(f, &mut s, &k1, h);
    }
    let angle = |s: &State| {
        let (p, q, _, _) = f.plane(s, &f.deriv(s));
        q.atan2(p)
    };
    let mut last = angle(&s);
    let (mut turned, mut t, mut steps) = (0.0f64, 0.0, 0usize);
    let mut raw = StatsAcc::default();
    let mut plane = StatsAcc::default();
    // The start points, kept as the run passes them.
    let mut points = [s; START_POINTS];
    let mut kept = 0;
    while turned.abs() < 2000.0 * TAU && steps < 4_000_000 {
        let k1 = f.deriv(&s);
        rk4_step(f, &mut s, &k1, h);
        t += h;
        steps += 1;
        let a = angle(&s);
        let d = wrap_pi(a - last);
        last = a;
        turned += d;
        let (l, r) = f.raw_out(&s);
        raw.add(l, r);
        let (p, q, _, _) = f.plane(&s, &f.deriv(&s));
        plane.add(p, q);
        if kept < START_POINTS && turned.abs() >= (kept + 1) as f64 * START_SPACING_ORBITS * TAU {
            points[kept] = s;
            kept += 1;
        }
    }
    Calib {
        omega: turned / t,
        raw: raw.finish(),
        plane: plane.finish(),
        points,
    }
}

#[derive(Clone, Copy)]
pub struct FlowOsc<F: Flow> {
    flow: F,
    calib: &'static Calib,
    s: State,
    /// F(s) and the plane (p, q, ṗ, q̇) at the current state.
    ds: State,
    plane: (f64, f64, f64, f64),
    fs: f64,
    f0: f64,
    m: f64,
    /// The Freedom blend's factor (ω̄/ω)^λ, and samples until its next
    /// refresh.
    blend: f64,
    blend_countdown: u32,
    /// How far (radians) the orbit is behind the note's phase.
    lag: f64,
    /// Escapes so far: which stored point the next one reseeds from.
    escapes: u32,
    out: OutputStage,
}

impl<F: Flow> FlowOsc<F> {
    /// Not started yet: [`ChaosOsc::reset`] picks the start point.
    pub(crate) fn new(fs: f64, calib: &'static Calib) -> Self {
        Self {
            flow: F::default(),
            calib,
            s: calib.points[0],
            ds: [0.0; 4],
            plane: (1.0, 0.0, 0.0, 0.0),
            fs,
            f0: 220.0,
            m: 0.0,
            blend: 1.0,
            blend_countdown: 0,
            lag: 0.0,
            escapes: 0,
            out: OutputStage::new(fs),
        }
    }

    /// Puts the state far outside the attractor, so the next sample
    /// escapes (the escape guard's test).
    #[cfg(test)]
    pub(crate) fn throw_off_the_attractor(&mut self) {
        self.s = [1e6; 4];
    }

    /// The leftover lag, for the tests.
    #[cfg(test)]
    pub(crate) fn lag(&self) -> f64 {
        self.lag
    }

    fn settle(&mut self) {
        self.ds = self.flow.deriv(&self.s);
        self.plane = self.flow.plane(&self.s, &self.ds);
    }

    /// The angular speed this sample advances at (see the top of the file).
    #[inline]
    fn omega_eff(&mut self) -> f64 {
        let mean = self.calib.omega.abs();
        let lambda = self.m;
        if lambda >= 1.0 {
            return mean;
        }
        let (p, q, dp, dq) = self.plane;
        let w = (p * dq - q * dp) / (p * p + q * q + 1e-12) * self.calib.omega.signum();
        let w = w.max(MIN_OMEGA_SHARE * mean);
        if lambda <= 0.0 {
            return w;
        }
        if self.blend_countdown == 0 {
            self.blend_countdown = BLEND_EVERY;
            self.blend = (lambda * (mean / w).ln()).exp();
        }
        self.blend_countdown -= 1;
        w * self.blend
    }
}

impl<F: Flow> ChaosOsc for FlowOsc<F> {
    fn set_note(&mut self, f0: f64) {
        self.f0 = f0.max(1.0);
    }

    fn set_freedom(&mut self, m: f64) {
        if !m.is_finite() {
            return;
        }
        let m = m.clamp(0.0, 1.0);
        if m != self.m {
            self.m = m;
            self.blend_countdown = 0;
        }
    }

    fn reset(&mut self, seed: u64) {
        let mut rng = XorShift64Star::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5eed);
        let mut s = self.calib.points[rng.next_below(START_POINTS as u32) as usize];
        for v in s.iter_mut() {
            *v += START_NUDGE * (rng.next_f32() as f64 - 0.5);
        }
        self.s = s;
        self.settle();
        self.lag = 0.0;
        self.blend_countdown = 0;
        self.out.reset();
    }

    #[inline]
    fn next(&mut self) -> (f32, f32) {
        let cycles = self.f0 / self.fs;
        let free = self.m;
        // Leftover lag is worked off over about a quarter cycle, and not at
        // all when running free. The clamp is asymmetric because model time
        // only runs forward: a lead can at most stop the orbit for a sample
        // (−1 cycle's worth: Δφ = 0, never backwards), while a lag may run
        // it up to 3x as fast for a moment (+2 cycles' worth), which bounds
        // both the pitch blip and the substeps it costs.
        let catch_up =
            (self.lag * (LAG_RATE * cycles).min(1.0)).clamp(-TAU * cycles, 2.0 * TAU * cycles);
        let dphi = TAU * cycles + (1.0 - free) * catch_up;
        let dt = dphi / self.omega_eff();
        let f = self.flow;
        let n = (dt / f.h_max()).ceil().clamp(1.0, MAX_SUBSTEPS);
        let h = dt / n;
        for i in 0..n as usize {
            let k1 = if i == 0 { self.ds } else { f.deriv(&self.s) };
            midpoint_step(&f, &mut self.s, &k1, h);
        }
        let escaped = !f.in_bounds(&self.s) || !self.s.iter().all(|v| v.is_finite());
        if escaped {
            self.escapes = self.escapes.wrapping_add(1);
            self.s = self.calib.points[self.escapes as usize % START_POINTS];
            self.lag = 0.0;
            self.out.crossfade_from_last();
        }
        let (p0, q0) = (self.plane.0, self.plane.1);
        self.settle();
        let (p, q) = (self.plane.0, self.plane.1);
        if !escaped {
            let turned = turned_between(p0, q0, p, q) * self.calib.omega.signum();
            // Only as much lag is kept as the feedback could still work
            // off: none at all when running free.
            let keep = TAU * (1.0 - free);
            self.lag = (self.lag + TAU * cycles - turned).clamp(-keep, keep);
        }

        let c = self.calib;
        let (pl, pr) = c.plane.norm(p, q);
        if free <= 0.0 {
            return self.out.process(pl, pr);
        }
        let (rl, rr) = f.raw_out(&self.s);
        let (rl, rr) = c.raw.norm(rl, rr);
        self.out
            .process(pl + free * (rl - pl), pr + free * (rr - pr))
    }
}
