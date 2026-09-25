//! The FDTD stiff string (plan 4.1): Bilbao's explicit scheme for
//! `u_tt = g^2 u_xx - kappa^2 u_xxxx - 2 s0 u_t + 2 s1 u_txx + J F/(mu L)`
//! in scaled space x in [0, 1], with u in metres and F in newtons.
//!
//! Grid points 0..=N. Point N is the nut: rigid and simply supported
//! (u = 0, u_xx = 0). Point 0 is the bridge end: it carries half a cell
//! of string mass, is moment-free (u_xx = 0) and is rigidly tied to a
//! bridge node, which pushes on it with a connection force the caller
//! solves for (see [`FdtdString::port`]). Writing point 0 as a half-cell
//! mass is what makes the string's energy exact with a moving end: the
//! stiffness operator stays symmetric in the trapezoid-weighted inner
//! product, so the connection force's power is the only energy that
//! crosses the boundary.
//!
//! Per sample: [`FdtdString::compute_free`] (the vectorised interior
//! update), then any exciter reads [`FdtdString::contact_port`] and
//! calls [`FdtdString::apply_force`], then the node solve reads
//! [`FdtdString::port`] and calls [`FdtdString::set_bridge`], then
//! [`FdtdString::advance`].

use crate::exciters::ContactPort;
use crate::spread::Spread;
use crate::units::{self, GridSpec, LossRates};

/// Physical description of one string for one note.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StringParams {
    pub f0: f64,
    /// N, constant per string object.
    pub tension: f64,
    /// L at A4 (m); L(f0) follows [`units::string_length`].
    pub length_a4: f64,
    /// Inharmonicity B at this note (already slope-scaled).
    pub stiffness: f64,
    /// T60 of the fundamental, s.
    pub t60: f64,
    pub brightness: f64,
    /// Upward bend headroom (semitones) the grid is allocated for.
    pub bend_range: f64,
}

impl StringParams {
    pub fn length(&self) -> f64 {
        units::string_length(self.f0, self.length_a4)
    }

    pub fn wave_impedance(&self) -> f64 {
        units::wave_impedance(self.tension, self.length(), self.f0)
    }

    pub fn loss(&self) -> LossRates {
        LossRates::from_t60(self.t60, self.brightness)
    }
}

pub struct FdtdString {
    u_next: Vec<f64>,
    u: Vec<f64>,
    u_prev: Vec<f64>,
    n: usize,
    k: f64,
    grid: GridSpec,
    loss: LossRates,
    /// mu * L (kg): converts the scaled energy to joules.
    mu_l: f64,
    // Interior update coefficients, already divided by (1 + s0 k).
    c0: f64,
    c1: f64,
    c2: f64,
    d0: f64,
    d1: f64,
    /// Unscaled pieces, needed at the boundary rows.
    lambda2: f64,
    mu2: f64,
    s: f64,
    inv_a: f64,
    decay_prev: f64,
    /// Displacement change at an interior point per newton of force per
    /// unit interpolation weight.
    force_gain: f64,
    /// Point 0's next value before the connection force.
    bridge_free: f64,
}

impl FdtdString {
    /// Buffers for the longest grid at internal rate `f_int`
    /// (N <= f_int / 40 at the 20 Hz floor); sized once, never grown.
    pub fn new(f_int: f64) -> Self {
        let cap = (f_int / (2.0 * units::MIN_F0_HZ)) as usize + 8;
        Self {
            u_next: vec![0.0; cap],
            u: vec![0.0; cap],
            u_prev: vec![0.0; cap],
            n: 0,
            k: 1.0 / f_int,
            grid: GridSpec {
                n: 0,
                h: 1.0,
                gamma: 0.0,
                kappa: 0.0,
                lambda: 0.0,
            },
            loss: LossRates {
                sigma0: 0.0,
                sigma1: 0.0,
            },
            mu_l: 1.0,
            c0: 0.0,
            c1: 0.0,
            c2: 0.0,
            d0: 0.0,
            d1: 0.0,
            lambda2: 0.0,
            mu2: 0.0,
            s: 0.0,
            inv_a: 1.0,
            decay_prev: 0.0,
            force_gain: 0.0,
            bridge_free: 0.0,
        }
    }

    /// Note-on: sets the grid and clears the state. No allocation (the
    /// grid is clamped to the buffers).
    pub fn configure(&mut self, p: &StringParams) {
        let f_int = 1.0 / self.k;
        let loss = p.loss();
        let f0 = p.f0.max(units::MIN_F0_HZ);
        let mut grid = units::grid_for(f0, p.stiffness, p.bend_range, loss.sigma1, f_int);
        grid.n = grid.n.clamp(4, self.u.len() - 2);
        grid.h = 1.0 / grid.n as f64;
        self.grid = grid;
        self.loss = loss;
        self.n = grid.n;
        let length = p.length();
        self.mu_l = units::linear_density(p.tension, length, f0) * length;
        self.set_coefficients();
        for buf in [&mut self.u_next, &mut self.u, &mut self.u_prev] {
            buf.fill(0.0);
        }
    }

    fn set_coefficients(&mut self) {
        let k = self.k;
        let h = self.grid.h;
        let lambda2 = (self.grid.gamma * k / h).powi(2);
        let mu2 = (self.grid.kappa * k / (h * h)).powi(2);
        let s = 2.0 * self.loss.sigma1 * k / (h * h);
        let a = 1.0 + self.loss.sigma0 * k;
        let inv_a = 1.0 / a;
        self.lambda2 = lambda2;
        self.mu2 = mu2;
        self.s = s;
        self.inv_a = inv_a;
        self.decay_prev = 1.0 - self.loss.sigma0 * k;
        self.c0 = (2.0 - 2.0 * lambda2 - 6.0 * mu2 - 2.0 * s) * inv_a;
        self.c1 = (lambda2 + 4.0 * mu2 + s) * inv_a;
        self.c2 = -mu2 * inv_a;
        self.d0 = (-self.decay_prev + 2.0 * s) * inv_a;
        self.d1 = -s * inv_a;
        self.force_gain = k * k / (self.mu_l * h) * inv_a;
    }

    pub fn grid(&self) -> GridSpec {
        self.grid
    }

    pub fn points(&self) -> usize {
        self.n
    }

    /// The time step 1 / f_int.
    pub fn time_step(&self) -> f64 {
        self.k
    }

    /// Interior and nut-side update without exciter or connection force,
    /// plus point 0's free value. The interior loop runs over equal-length
    /// slices so it compiles to bounds-check-free SIMD.
    pub fn compute_free(&mut self) {
        let n = self.n;
        let (c0, c1, c2, d0, d1) = (self.c0, self.c1, self.c2, self.d0, self.d1);
        let u = &self.u;
        let up = &self.u_prev;
        // Interior points 2..=n-2: every neighbour index is in 0..=n.
        let len = n - 3;
        let (um2, um1, u0, u1, u2) = (
            &u[0..len],
            &u[1..len + 1],
            &u[2..len + 2],
            &u[3..len + 3],
            &u[4..len + 4],
        );
        let (pm1, p0, p1) = (&up[1..len + 1], &up[2..len + 2], &up[3..len + 3]);
        let out = &mut self.u_next[2..len + 2];
        for i in 0..len {
            out[i] = c0 * u0[i]
                + c1 * (u1[i] + um1[i])
                + c2 * (u2[i] + um2[i])
                + d0 * p0[i]
                + d1 * (p1[i] + pm1[i]);
        }
        // Point 1: bending ghost u_{-1} = 2 u_0 - u_1 (moment-free end).
        let ghost = 2.0 * u[0] - u[1];
        self.u_next[1] = c0 * u[1]
            + c1 * (u[2] + u[0])
            + c2 * (u[3] + ghost)
            + d0 * up[1]
            + d1 * (up[2] + up[0]);
        // Point n-1: u_n = 0 and the simply supported ghost u_{n+1} = -u_{n-1}.
        let l = n - 1;
        self.u_next[l] =
            c0 * u[l] + c1 * u[l - 1] + c2 * (u[l - 2] - u[l]) + d0 * up[l] + d1 * up[l - 1];
        self.u_next[n] = 0.0;
        // Point 0 (half cell): see the module doc comment.
        let (lambda2, mu2, s) = (self.lambda2, self.mu2, self.s);
        let d_now = u[1] - u[0];
        let d_prev = up[1] - up[0];
        self.bridge_free = (2.0 * u[0] - self.decay_prev * up[0] + 2.0 * lambda2 * d_now
            - 2.0 * mu2 * (u[2] - 2.0 * u[1] + u[0])
            + 2.0 * s * (d_now - d_prev))
            * self.inv_a;
    }

    /// Where an exciter at scaled position `x` acts; the support stays
    /// clear of point 0 (the node connection) and the nut. Overlapping
    /// contacts (a joint solve, plan 17B) are a phase-2 matter.
    pub fn spread_at(&self, x: f64) -> Spread {
        Spread::at(x, self.n, 1, self.n - 1)
    }

    /// The linear relation an exciter solves against (after
    /// `compute_free`, before `apply_force`).
    pub fn contact_port(&self, spread: &Spread) -> ContactPort {
        let zeta_u = self.force_gain * spread.self_weight();
        let u_free = spread.read(&self.u_next);
        let u_prev = spread.read(&self.u_prev);
        ContactPort {
            u_free,
            u_now: spread.read(&self.u),
            u_prev,
            zeta_u,
            v_free: (u_free - u_prev) / (2.0 * self.k),
            zeta_v: zeta_u / (2.0 * self.k),
        }
    }

    /// Adds force `f` (N, upward positive) at `spread`.
    pub fn apply_force(&mut self, spread: &Spread, f: f64) {
        spread.add(&mut self.u_next, self.force_gain * f);
    }

    /// Point 0's next value is `c + e F` for a connection force F (N,
    /// from the node onto the string).
    pub fn port(&self) -> (f64, f64) {
        let e = 2.0 * self.k * self.k / (self.mu_l * self.grid.h) * self.inv_a;
        (self.bridge_free, e)
    }

    pub fn set_bridge(&mut self, u_b: f64) {
        self.u_next[0] = u_b;
    }

    /// Rotates the three time levels (pointer swaps, no copies).
    pub fn advance(&mut self) {
        std::mem::swap(&mut self.u_prev, &mut self.u);
        std::mem::swap(&mut self.u, &mut self.u_next);
    }

    /// Discrete energy (J) between the two current time levels; exactly
    /// conserved by the scheme up to loss and boundary work.
    pub fn energy(&self) -> f64 {
        let n = self.n;
        let h = self.grid.h;
        let k = self.k;
        let u = &self.u;
        let up = &self.u_prev;
        let g2 = self.grid.gamma * self.grid.gamma;
        let kap2 = self.grid.kappa * self.grid.kappa;
        let s1 = self.loss.sigma1;
        let v0 = (u[0] - up[0]) / k;
        let mut kinetic = 0.5 * h * v0 * v0;
        for l in 1..n {
            let v = (u[l] - up[l]) / k;
            kinetic += h * v * v;
        }
        let mut tension = 0.0;
        let mut loss_term = 0.0;
        for l in 0..n {
            let d = (u[l + 1] - u[l]) / h;
            let dp = (up[l + 1] - up[l]) / h;
            tension += h * d * dp;
            let dv = (d - dp) / k;
            loss_term += h * dv * dv;
        }
        let mut bending = 0.0;
        for l in 1..n {
            let w = (u[l + 1] - 2.0 * u[l] + u[l - 1]) / (h * h);
            let wp = (up[l + 1] - 2.0 * up[l] + up[l - 1]) / (h * h);
            bending += h * w * wp;
        }
        self.mu_l
            * (0.5 * kinetic - 0.5 * s1 * k * loss_term + 0.5 * g2 * tension + 0.5 * kap2 * bending)
    }

    /// Current displacement field (points 0..=N), for tests and probes.
    pub fn displacement(&self) -> &[f64] {
        &self.u[..=self.n]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(f0: f64) -> StringParams {
        StringParams {
            f0,
            tension: 600.0,
            length_a4: 0.35,
            stiffness: 0.0005,
            t60: 4.0,
            brightness: 0.6,
            bend_range: 2.0,
        }
    }

    /// Rigid bridge, a raised-cosine initial velocity: energy only falls.
    #[test]
    fn energy_is_non_increasing_with_a_rigid_bridge() {
        let mut s = FdtdString::new(48_000.0);
        s.configure(&params(220.0));
        let n = s.points();
        for l in 1..n {
            let x = l as f64 / n as f64;
            if (0.2..0.4).contains(&x) {
                s.u[l] = 1e-3 * (1.0 - ((x - 0.2) / 0.2 * std::f64::consts::TAU).cos());
            }
        }
        let mut last = f64::INFINITY;
        for i in 0..20_000 {
            s.compute_free();
            s.set_bridge(0.0);
            s.advance();
            let e = s.energy();
            assert!(e >= 0.0);
            assert!(
                e <= last * (1.0 + 1e-12) + 1e-18,
                "sample {i}: {e} > {last}"
            );
            last = e;
        }
    }
}
