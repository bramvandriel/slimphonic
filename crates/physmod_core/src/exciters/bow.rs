//! Bows: the elasto-plastic friction bow (Dupont et al., as written out
//! by Willemsen, Bilbao & Serafin, DAFx-19 — definitions (4)-(9) there,
//! parameters from their Table 1) and the Eco engine's PASP
//! reflection-coefficient table bow.

use super::ContactPort;
use std::f64::consts::PI;

use crate::xorshift::XorShift64Star;

/// Elasto-plastic constants, verified against Willemsen et al. 2019,
/// Table 1: s1 = 0.001 sqrt(s0) kg/s, s2 = 0.4 kg/s, mu_C = 0.3,
/// mu_S = 0.8, v_S = 0.1 m/s, z_ba = 0.7 f_C / s0. Two deviations, both
/// from the phase-0 playability map:
/// - The bristle stiffness s0 is not the paper's fixed 1e4 N/m but set
///   per note so the bristles' corner s0 / (2 pi 2 R_s) sits at
///   `bristle_corner` x f0. Bristles act as a spring in series with the
///   string's point impedance 2 R_s; with a fixed s0 that low-pass falls
///   below the fundamental above ~650 Hz on the Init string and the bow
///   stops gripping (no Helmholtz motion at all at 2 kHz). Scaled, the
///   playable window is the same, in Schelleng units, at every pitch.
///   At A3 on the Init string the paper's 1e4 N/m is a corner of 1.5 f0.
/// - The paper's friction noise s3 = 0.02 f_N defaults to off: white
///   force noise every sample breaks up Helmholtz motion at high force,
///   and the plan puts bow noise in the Mechanics layer (4.5) instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrictionParams {
    /// Bristle corner as a multiple of f0 (sets s0, see above).
    pub bristle_corner: f64,
    pub s2: f64,
    pub mu_static: f64,
    pub mu_coulomb: f64,
    pub stribeck_velocity: f64,
    /// z_ba as a fraction of f_C / s0.
    pub breakaway_fraction: f64,
    /// s3 / f_N: friction noise relative to the normal force (paper: 0.02).
    pub noise: f64,
}

impl Default for FrictionParams {
    fn default() -> Self {
        Self {
            bristle_corner: 3.0,
            s2: 0.4,
            mu_static: 0.8,
            mu_coulomb: 0.3,
            stribeck_velocity: 0.1,
            breakaway_fraction: 0.7,
            noise: 0.0,
        }
    }
}

/// Bow force ramps up over this on note-on (plan 4.3)...
pub const BOW_ATTACK_S: f64 = 0.010;
/// ...and lifts over this on note-off.
pub const BOW_LIFT_S: f64 = 0.020;
/// Newton iterations allowed per sample before a solve counts as
/// non-converged (plan 4.3).
pub const MAX_ITERATIONS: u32 = 10;
/// Residual tolerance on the bow-point velocity equation, m/s.
pub const TOLERANCE: f64 = 1e-9;

/// Linear bow-force envelope: 10 ms in, 20 ms out.
#[derive(Clone, Copy, Debug, Default)]
struct Envelope {
    level: f64,
    lifting: bool,
}

impl Envelope {
    fn tick(&mut self, k: f64) -> f64 {
        if self.lifting {
            self.level = (self.level - k / BOW_LIFT_S).max(0.0);
        } else {
            self.level = (self.level + k / BOW_ATTACK_S).min(1.0);
        }
        self.level
    }
}

/// Solver counters, a readout in the plugin and test 10's measure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BowStats {
    pub solves: u64,
    pub non_converged: u64,
    pub iterations: u64,
}

/// The elasto-plastic bow. Discretised as in Willemsen et al.: the
/// force acts at time n with the centred string velocity, z advances by
/// the trapezoid rule, and the two unknowns (v, z) are solved each
/// sample. Here z is eliminated exactly (see `bristle_step`), which
/// leaves one scalar Newton-Raphson in the relative velocity, safeguarded
/// by a bisection bracket (plan 4.3).
#[derive(Clone, Copy, Debug)]
pub struct ElastoPlasticBow {
    pub friction: FrictionParams,
    /// Bristle stiffness (N/m) and damping (kg/s) for this note.
    s0: f64,
    s1: f64,
    /// Target normal force, N (Schelleng-relative knob resolved by the
    /// caller, see [`crate::playability`]).
    pub force: f64,
    /// Bow velocity, m/s.
    pub speed: f64,
    envelope: Envelope,
    z: f64,
    r: f64,
    v: f64,
    rng: XorShift64Star,
    stats: BowStats,
    last_force: f64,
}

impl ElastoPlasticBow {
    /// `wave_impedance` and `f0` are the bowed string's, for s0.
    pub fn new(
        force: f64,
        speed: f64,
        friction: FrictionParams,
        wave_impedance: f64,
        f0: f64,
        seed: u64,
    ) -> Self {
        let s0 = friction.bristle_corner * 2.0 * PI * f0 * 2.0 * wave_impedance;
        Self {
            friction,
            s0,
            s1: 0.001 * s0.sqrt(),
            force,
            speed,
            envelope: Envelope::default(),
            z: 0.0,
            r: 0.0,
            v: -speed,
            rng: XorShift64Star::new(seed),
            stats: BowStats::default(),
            last_force: 0.0,
        }
    }

    pub fn lift(&mut self) {
        self.envelope.lifting = true;
    }

    pub fn is_active(&self) -> bool {
        !(self.envelope.lifting && self.envelope.level == 0.0)
    }

    pub fn stats(&self) -> BowStats {
        self.stats
    }

    /// Relative velocity (string minus bow) at the last solve, m/s.
    pub fn relative_velocity(&self) -> f64 {
        self.v
    }

    /// Friction force the bow applied at the last solve (N, on the string).
    pub fn last_force(&self) -> f64 {
        self.last_force
    }

    /// |z_ss(v)| and its v-derivative: one exponential per velocity.
    fn stribeck(&self, v: f64, f_c: f64, f_s: f64) -> (f64, f64) {
        let p = &self.friction;
        let e = (-(v / p.stribeck_velocity).powi(2)).exp();
        let a = (f_c + (f_s - f_c) * e) / self.s0;
        let da_dv = (f_s - f_c) / self.s0 * e * (-2.0 * v / p.stribeck_velocity.powi(2));
        (a, da_dv)
    }

    /// z at the next step for a given relative velocity v — the trapezoid
    /// rule `2 (z - z_prev) / k = r(v, z) + r_prev` solved exactly — with
    /// r there and dz/dv. That equation is continuous and strictly
    /// decreasing in z (slope <= -2/k), so it has one root: the stick
    /// (alpha = 0) and plastic (alpha = 1) regions have closed forms, and
    /// only the elasto-plastic transition needs a bracketed Newton solve.
    fn bristle_step(&self, v: f64, k: f64, f_c: f64, f_s: f64, z_ba: f64) -> (f64, f64, f64) {
        // q z = r(v, z) + c, the trapezoid rule rearranged.
        let q = 2.0 / k;
        let c = self.r + q * self.z;
        if v == 0.0 {
            return (c / q, 0.0, 1.0 / q);
        }
        let s = v.signum();
        let av = v.abs();
        let (a, da_dv) = self.stribeck(v, f_c, f_s);
        // Stick: r = v, independent of z.
        let z0 = (v + c) / q;
        if z0.signum() != s || z0.abs() <= z_ba {
            return (z0, v, 1.0 / q);
        }
        // Fully plastic: r = v - |v| z / a, linear in z.
        let z1 = (v + c) / (av / a + q);
        let finish = |z: f64, alpha: f64, alpha_z: f64, alpha_a: f64| {
            let r = v - av * alpha * z / a;
            let dr_dz = -av * (alpha_z * z + alpha) / a;
            let dr_dv =
                1.0 - s * alpha * z / a - av * z * (alpha_a * da_dv / a - alpha * da_dv / (a * a));
            (z, r, -dr_dv / (dr_dz - q))
        };
        if z1.signum() == s && z1.abs() >= a {
            return finish(z1, 1.0, 0.0, 0.0);
        }
        // Transition: the root lies strictly between s z_ba and s a.
        let width = a - z_ba;
        let adhesion = |z: f64| {
            let theta = PI * (z - s * 0.5 * (a + z_ba)) / width;
            let (sin, cos) = theta.sin_cos();
            (
                0.5 * (1.0 + s * sin),
                0.5 * s * cos * PI / width,
                0.5 * s * cos * PI * (s * z_ba - z) / (width * width),
            )
        };
        let (mut lo, mut hi) = if s > 0.0 { (z_ba, a) } else { (-a, -z_ba) };
        // Warm start from the previous z when it is inside the bracket.
        let mut z = if self.z > lo && self.z < hi {
            self.z
        } else {
            0.5 * (lo + hi)
        };
        for _ in 0..40 {
            let (alpha, alpha_z, _) = adhesion(z);
            let g = v - av * alpha * z / a - q * z + c;
            if g > 0.0 {
                lo = z;
            } else {
                hi = z;
            }
            let slope = -av * (alpha_z * z + alpha) / a - q;
            let mut next = z - g / slope;
            if !(next > lo && next < hi) {
                next = 0.5 * (lo + hi);
            }
            let done = (next - z).abs() <= 1e-12 * a;
            z = next;
            if done {
                break;
            }
        }
        let (alpha, alpha_z, alpha_a) = adhesion(z);
        finish(z, alpha, alpha_z, alpha_a)
    }

    /// One sample; returns the force on the string (N, upward).
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        let level = self.envelope.tick(k);
        let f_n = self.force * level;
        if f_n <= 1e-9 {
            self.z = 0.0;
            self.r = 0.0;
            self.v = port.v_free - self.speed * level;
            self.last_force = 0.0;
            return 0.0;
        }
        let p = self.friction;
        let f_c = p.mu_coulomb * f_n;
        let f_s = p.mu_static * f_n;
        let s0 = self.s0;
        let z_ba = p.breakaway_fraction * f_c / s0;
        // Viscous and bristle damping only act while the bow is on.
        let s1 = self.s1 * level;
        let s2 = p.s2 * level;
        let noise = p.noise * f_n * self.rng.next_bipolar();
        let w = port.v_free - self.speed;
        let zeta = port.zeta_v;
        // Residual of the bow-point velocity equation v = w - zeta f(v).
        let eval = |me: &Self, v: f64| {
            let (z, r, dz_dv) = me.bristle_step(v, k, f_c, f_s, z_ba);
            let f = s0 * z + s1 * r + s2 * v + noise;
            let g = v - w + zeta * f;
            let dg = 1.0 + zeta * ((s0 + 2.0 * s1 / k) * dz_dv + s2);
            (g, dg, z, r, f)
        };
        // Newton from the previous solution; every evaluation tightens a
        // sign bracket (g -> -inf / +inf as v -> -inf / +inf, so g > 0
        // always has a root below it), and a step that leaves the bracket
        // is replaced by bisection, or by an expanding probe while one
        // side is still open.
        let mut v = self.v;
        let mut e = eval(self, v);
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        let mut probe = e.0.abs().max(1e-6);
        let mut iterations = 0;
        let converged = loop {
            if e.0 > 0.0 {
                hi = v;
            } else {
                lo = v;
            }
            if lo > hi {
                std::mem::swap(&mut lo, &mut hi);
            }
            if e.0.abs() < TOLERANCE {
                break true;
            }
            if iterations >= MAX_ITERATIONS {
                break false;
            }
            iterations += 1;
            let newton = if e.1 > 0.0 { v - e.0 / e.1 } else { f64::NAN };
            v = if newton > lo && newton < hi {
                newton
            } else if lo.is_finite() && hi.is_finite() {
                0.5 * (lo + hi)
            } else {
                probe *= 2.0;
                if e.0 > 0.0 {
                    v - probe
                } else {
                    v + probe
                }
            };
            e = eval(self, v);
        };
        self.stats.solves += 1;
        self.stats.iterations += iterations as u64;
        let (_, _, mut z, r, f) = e;
        if !converged {
            self.stats.non_converged += 1;
            let a = f_s / s0;
            z = z.clamp(-a, a);
        }
        self.z = z;
        self.r = r;
        self.v = v;
        self.last_force = -f;
        -f
    }
}

/// The Eco bow (plan 4.4): PASP's bow-string scattering junction. The
/// velocity it adds to both outgoing waves is rho(dv) dv, dv the bow
/// velocity minus the incoming waves' sum, with the smooth reflection
/// table of STK's bowed string, rho = min(1, (x / 4 + 3/4)^-4), scaled
/// to physical units so that x = 1 is the breakaway dv = mu_S f_N / 2R.
/// A table evaluated at the exact friction curve has a slip-speed jump
/// at breakaway that, with no delay in the junction loop, chatters at
/// the sample rate (tried in phase 0); this curve is continuous there and
/// rho <= 1, so the junction never adds more than the bow's own work.
#[derive(Clone, Copy, Debug)]
pub struct TableBow {
    pub friction: FrictionParams,
    pub force: f64,
    pub speed: f64,
    envelope: Envelope,
    relative_velocity: f64,
}

impl TableBow {
    pub fn new(force: f64, speed: f64, friction: FrictionParams) -> Self {
        Self {
            friction,
            force,
            speed,
            envelope: Envelope::default(),
            relative_velocity: 0.0,
        }
    }

    pub fn lift(&mut self) {
        self.envelope.lifting = true;
    }

    pub fn is_active(&self) -> bool {
        !(self.envelope.lifting && self.envelope.level == 0.0)
    }

    /// String minus bow velocity at the junction after the last sample.
    pub fn relative_velocity(&self) -> f64 {
        self.relative_velocity
    }

    /// One sample; `port.zeta_v` is 1 / (2 R) at a waveguide junction.
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        let level = self.envelope.tick(k);
        let f_n = self.force * level;
        let two_r = 1.0 / port.zeta_v;
        let dv = self.speed * level - port.v_free;
        let adv = dv.abs();
        self.relative_velocity = -dv;
        if f_n <= 0.0 || adv < 1e-15 {
            return 0.0;
        }
        let breakaway = self.friction.mu_static * f_n / two_r;
        let rho = (0.25 * adv / breakaway + 0.75).powi(-4).min(1.0);
        self.relative_velocity = -dv * (1.0 - rho);
        two_r * rho * dv
    }
}
