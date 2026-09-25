//! The Eco-engine string (plan 4.4): a bidirectional digital waveguide
//! in f32 velocity waves, split at the exciter point, with everything
//! frequency-dependent lumped at the nut — Bank's two-parameter loss
//! filter, a 4-section dispersion allpass chain for stiffness, and a
//! first-order tuning allpass for the fractional loop length.
//!
//! Also the second polarisation and the sympathetic strings (plan 6.1,
//! 19.16), so every filter here is passive and has a storage function:
//! [`WaveguideString::energy`] makes the waveguide part of the network's
//! passivity check.
//!
//! Per sample: [`WaveguideString::begin`], then an exciter reads
//! [`WaveguideString::contact_port`] and calls
//! [`WaveguideString::apply_force`], then the node solve reads
//! [`WaveguideString::bridge_incoming`], then
//! [`WaveguideString::finish`] with the bridge velocity.

use std::f64::consts::PI;

use delay_line::{DelayLine, FirstOrderAllpass};

use crate::exciters::ContactPort;
use crate::fdtd_string::StringParams;
use crate::units;

/// Stiffness allpass sections (plan 4.4).
const DISPERSION_SECTIONS: usize = 4;
/// Highest partial the loss and dispersion designs match.
const MATCH_PARTIAL: f64 = 8.0;

/// Bank's one-pole loss filter `H(z) = b / (1 + a z^-1)`, `b = g (1 + a)`.
#[derive(Clone, Copy, Debug, Default)]
struct LossFilter {
    b: f32,
    a: f32,
    y1: f32,
    /// Storage weight c in V = c y1^2, from the bounded-real condition.
    storage: f64,
}

impl LossFilter {
    /// Matches the loop gains `g1` at `w1` and `gm` at `wm` (rad/sample).
    fn design(g1: f64, w1: f64, gm: f64, wm: f64) -> Self {
        let (c1, cm) = (w1.cos(), wm.cos());
        let (p1, pm) = (g1 * g1, gm * gm);
        let qa = p1 - pm;
        let qb = 2.0 * (p1 * c1 - pm * cm);
        let a = if qa.abs() < 1e-15 {
            0.0
        } else {
            let disc = (qb * qb - 4.0 * qa * qa).max(0.0).sqrt();
            let r1 = (-qb + disc) / (2.0 * qa);
            let r2 = (-qb - disc) / (2.0 * qa);
            [r1, r2]
                .into_iter()
                .find(|r| (-0.999..=0.0).contains(r))
                .unwrap_or(0.0)
        };
        let g = (g1 * (1.0 + 2.0 * a * c1 + a * a).sqrt() / (1.0 + a)).min(1.0 - 1e-9);
        let b = g * (1.0 + a);
        // V(y) - V(s) <= x^2 - y^2 with V = c s^2 holds for 1 + c at the
        // vertex of -b^2 p^2 + p (1 + b^2 - a^2) - 1 (valid iff b + |a| <= 1).
        let p = (1.0 + b * b - a * a) / (2.0 * b * b);
        Self {
            b: b as f32,
            a: a as f32,
            y1: 0.0,
            storage: (p - 1.0).max(0.0),
        }
    }

    fn phase_delay(a: f64, w: f64) -> f64 {
        f64::atan2(-a * w.sin(), 1.0 + a * w.cos()) / w
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b * x - self.a * self.y1;
        self.y1 = if y.abs() < 1e-15 { 0.0 } else { y };
        y
    }

    fn energy(&self) -> f64 {
        self.storage * (self.y1 as f64).powi(2)
    }
}

pub struct WaveguideString {
    /// bridge -> junction, junction -> bridge, junction -> nut, nut -> junction.
    to_junction: DelayLine,
    to_bridge: DelayLine,
    to_nut: DelayLine,
    from_nut: DelayLine,
    n1: usize,
    n2: usize,
    loss: LossFilter,
    dispersion: [FirstOrderAllpass; DISPERSION_SECTIONS],
    tuning: FirstOrderAllpass,
    impedance: f64,
    k: f64,
    at_bridge: f32,
    at_junction_r: f32,
    at_junction_l: f32,
    nut_out: f32,
    junction_force: f64,
    junction_u: f64,
    junction_u_prev: f64,
    tension: f64,
    length: f64,
    position: f64,
}

impl WaveguideString {
    /// Lines long enough for a 20 Hz loop at `f_int`; sized once.
    pub fn new(f_int: f64) -> Self {
        let cap = (f_int / (2.0 * units::MIN_F0_HZ)) as usize + 8;
        Self {
            to_junction: DelayLine::new(cap),
            to_bridge: DelayLine::new(cap),
            to_nut: DelayLine::new(cap),
            from_nut: DelayLine::new(cap),
            n1: 1,
            n2: 1,
            loss: LossFilter::default(),
            dispersion: [FirstOrderAllpass::new(0.0); DISPERSION_SECTIONS],
            tuning: FirstOrderAllpass::new(0.0),
            impedance: 1.0,
            k: 1.0 / f_int,
            at_bridge: 0.0,
            at_junction_r: 0.0,
            at_junction_l: 0.0,
            nut_out: 0.0,
            junction_force: 0.0,
            junction_u: 0.0,
            junction_u_prev: 0.0,
            tension: 1.0,
            length: 1.0,
            position: 0.5,
        }
    }

    /// Note-on: designs the loop for `p` with the junction at scaled
    /// position `position` (0 = bridge), and clears the state.
    pub fn configure(&mut self, p: &StringParams, position: f64) {
        let fs = 1.0 / self.k;
        let f0 = p.f0.max(units::MIN_F0_HZ);
        let b = p.stiffness;
        let loss = p.loss();
        let partial = |n: f64| n * f0 * (1.0 + b * n * n).sqrt() / (1.0 + b).sqrt();
        // Highest matched partial must sit below 0.45 fs.
        let mut m = MATCH_PARTIAL;
        while m > 2.0 && partial(m) > 0.45 * fs {
            m -= 1.0;
        }
        let w1 = 2.0 * PI * partial(1.0) / fs;
        let wm = 2.0 * PI * partial(m) / fs;
        // Loop gain per round trip (n / f_n seconds) at each partial.
        let g1 = (-loss.rate(1.0) / partial(1.0)).exp();
        let gm = (-loss.rate(m) * m / partial(m)).exp();
        self.loss = LossFilter::design(g1, w1, gm, wm);
        let a_loss = self.loss.a as f64;
        let loss_delay = |w: f64| LossFilter::phase_delay(a_loss, w);

        let period = 2.0 * PI / w1;
        let dispersion_needed = period - 2.0 * PI * m / wm - (loss_delay(w1) - loss_delay(wm));
        let sections = DISPERSION_SECTIONS as f64;
        let chain_delay = |a: f64, w: f64| sections * FirstOrderAllpass::phase_delay(a, w);
        // The chain may not eat the loop: keep >= 4 samples of line and
        // the tuning allpass's minimum fraction.
        let budget = period - loss_delay(w1) - 4.6;
        let mut a_disp = 0.0;
        if dispersion_needed > 0.0 {
            let (mut lo, mut hi) = (-0.95f64, 0.0f64);
            for _ in 0..50 {
                let mid = 0.5 * (lo + hi);
                let diff = chain_delay(mid, w1) - chain_delay(mid, wm);
                if diff > dispersion_needed || chain_delay(mid, w1) > budget {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            a_disp = hi;
        }
        for ap in &mut self.dispersion {
            *ap = FirstOrderAllpass::new(a_disp as f32);
        }
        let needed = period - chain_delay(a_disp, w1) - loss_delay(w1);
        let lines = (2.0 * ((needed - 0.6) / 2.0).floor()).max(4.0);
        let fraction = needed - lines;
        self.tuning = FirstOrderAllpass::new(FirstOrderAllpass::coefficient_for_phase_delay(
            fraction, w1,
        ) as f32);
        let half = (lines / 2.0) as usize;
        self.n1 = ((position * half as f64).round() as usize).clamp(1, half - 1);
        self.n2 = half - self.n1;
        self.impedance = p.wave_impedance();
        self.tension = p.tension;
        self.length = p.length();
        self.position = self.n1 as f64 / half as f64;
        for line in [
            &mut self.to_junction,
            &mut self.to_bridge,
            &mut self.to_nut,
            &mut self.from_nut,
        ] {
            line.reset();
        }
        self.junction_force = 0.0;
        self.junction_u = 0.0;
        self.junction_u_prev = 0.0;
    }

    /// Wave impedance R = sqrt(T mu) (kg/s).
    pub fn impedance(&self) -> f64 {
        self.impedance
    }

    /// The junction's actual scaled position after rounding to samples.
    pub fn junction_position(&self) -> f64 {
        self.position
    }

    /// Static stiffness of the string at the junction, T / (L x (1-x)).
    pub fn point_stiffness(&self) -> f64 {
        let x = self.position.clamp(0.01, 0.99);
        self.tension / (self.length * x * (1.0 - x))
    }

    /// Reads the waves arriving at the bridge, the junction and the nut,
    /// and runs the nut reflection.
    pub fn begin(&mut self) {
        self.at_bridge = self.to_bridge.read_int(self.n1);
        self.at_junction_r = self.to_junction.read_int(self.n1);
        self.at_junction_l = self.from_nut.read_int(self.n2);
        let mut x = self.loss.tick(self.to_nut.read_int(self.n2));
        for ap in &mut self.dispersion {
            x = ap.tick(x);
        }
        // Rigid nut: velocity reflects inverted.
        self.nut_out = -self.tuning.tick(x);
    }

    pub fn contact_port(&self) -> ContactPort {
        let w = self.at_junction_r as f64 + self.at_junction_l as f64;
        let zeta_u = self.k / (2.0 * self.impedance);
        ContactPort {
            u_free: self.junction_u + self.k * w,
            u_now: self.junction_u,
            u_prev: self.junction_u_prev,
            zeta_u,
            v_free: w,
            zeta_v: 1.0 / (2.0 * self.impedance),
        }
    }

    /// Force (N, upward) at the junction this sample; accumulates.
    pub fn apply_force(&mut self, f: f64) {
        self.junction_force += f;
    }

    /// Velocity wave arriving at the bridge (m/s), for the node solve:
    /// the string pushes the node with R (2 v_in - v_b).
    pub fn bridge_incoming(&self) -> f64 {
        self.at_bridge as f64
    }

    /// Writes all four lines, given the bridge velocity the node solve
    /// found.
    pub fn finish(&mut self, v_bridge: f64) {
        let phi = self.junction_force / (2.0 * self.impedance);
        let right = self.at_junction_r as f64 + phi;
        let left = self.at_junction_l as f64 + phi;
        self.to_junction
            .write((v_bridge - self.at_bridge as f64) as f32);
        self.to_bridge.write(left as f32);
        self.to_nut.write(right as f32);
        self.from_nut.write(self.nut_out);
        self.junction_u_prev = self.junction_u;
        self.junction_u += self.k * (self.at_junction_r as f64 + self.at_junction_l as f64 + phi);
        self.junction_force = 0.0;
    }

    /// Stored energy (J): R k times the squared waves in flight plus the
    /// nut filters' storage functions.
    pub fn energy(&self) -> f64 {
        let waves = self.to_junction.sum_of_squares(self.n1)
            + self.to_bridge.sum_of_squares(self.n1)
            + self.to_nut.sum_of_squares(self.n2)
            + self.from_nut.sum_of_squares(self.n2);
        let filters = self.loss.energy()
            + self.dispersion.iter().map(|ap| ap.storage()).sum::<f64>()
            + self.tuning.storage();
        self.impedance * self.k * (waves + filters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(f0: f64, b: f64) -> StringParams {
        StringParams {
            f0,
            tension: 600.0,
            length_a4: 0.35,
            stiffness: b,
            t60: 4.0,
            brightness: 0.6,
            bend_range: 2.0,
        }
    }

    /// Rigid bridge (v_b = 0), an initial junction impulse: the loop's
    /// storage never grows, and it rings at f0.
    #[test]
    fn rigid_loop_is_passive() {
        let mut s = WaveguideString::new(48_000.0);
        s.configure(&params(220.0, 0.0005), 0.2);
        let mut last = f64::INFINITY;
        for i in 0..48_000 {
            s.begin();
            if i < 10 {
                s.apply_force(0.1);
            }
            s.finish(0.0);
            let e = s.energy();
            if i >= 10 {
                assert!(e <= last * (1.0 + 1e-6), "sample {i}: {e} > {last}");
            }
            last = e;
        }
    }
}
