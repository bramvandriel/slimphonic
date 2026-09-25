//! Physical units and the per-note string geometry (plan section 3):
//! metres, kilograms, newtons, seconds. Everything here is note-on
//! arithmetic, never per sample.

use std::f64::consts::PI;

/// Shortest and longest speaking length the scale law may produce.
pub const MIN_LENGTH_M: f64 = 0.05;
pub const MAX_LENGTH_M: f64 = 2.5;
/// Lowest pitch any string may take; bounds the grid allocation
/// (`N <= f_int / 40`).
pub const MIN_F0_HZ: f64 = 20.0;
/// Natural log of 1000: the decay (in nepers) that a T60 measures.
pub const LN_1000: f64 = 6.907_755_278_982_137;

pub fn midi_to_hz(note: f64) -> f64 {
    440.0 * 2f64.powf((note - 69.0) / 12.0)
}

pub fn cents(ratio: f64) -> f64 {
    1200.0 * ratio.log2()
}

/// Speaking length L(f0) = L_A4 (440 / f0)^0.7, the piano-like scaling
/// law (A0 ~ 2 m, C8 ~ 5 cm at the default L_A4).
pub fn string_length(f0: f64, length_a4: f64) -> f64 {
    (length_a4 * (440.0 / f0).powf(0.7)).clamp(MIN_LENGTH_M, MAX_LENGTH_M)
}

/// Linear density mu = T / (2 L f0)^2 (kg/m): whatever mass makes a
/// string of this tension and length sound at f0.
pub fn linear_density(tension: f64, length: f64, f0: f64) -> f64 {
    let c = 2.0 * length * f0;
    tension / (c * c)
}

/// Wave impedance R_s = sqrt(T mu) = T / (2 L f0) (kg/s).
pub fn wave_impedance(tension: f64, length: f64, f0: f64) -> f64 {
    tension / (2.0 * length * f0)
}

/// Inharmonicity across the compass, B(f0) = B_A4 (f0 / 440)^slope
/// (plan 19.5: real pianos' B rises ~100x from bass to treble).
pub fn stiffness_at(f0: f64, b_a4: f64, slope: f64) -> f64 {
    b_a4 * (f0 / 440.0).powf(slope)
}

/// The *Brightness* knob (0..1) as the 8th partial's T60 relative to
/// the fundamental's, 5 %..95 % (plan 4.1).
pub fn brightness_to_t60_ratio(brightness: f64) -> f64 {
    0.05 + 0.9 * brightness.clamp(0.0, 1.0)
}

/// Frequency-independent and -dependent loss of the scaled PDE
/// `u_tt = ... - 2 sigma0 u_t + 2 sigma1 u_txx` (x in [0, 1]). Mode p
/// decays at `sigma0 + sigma1 (p pi)^2` nepers per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LossRates {
    pub sigma0: f64,
    pub sigma1: f64,
}

impl LossRates {
    /// From the fundamental's T60 (*Damping*) and *Brightness*: solves
    /// the two decay rates so partials 1 and 8 land on their T60s.
    /// sigma0 stays >= 0 because the 8th partial's T60 is at least 5 %
    /// of the fundamental's (the limit is 1/64).
    pub fn from_t60(t60_fundamental: f64, brightness: f64) -> Self {
        let t1 = t60_fundamental.max(1e-3);
        let t8 = t1 * brightness_to_t60_ratio(brightness);
        let r1 = LN_1000 / t1;
        let r8 = LN_1000 / t8;
        let sigma1 = (r8 - r1) / (63.0 * PI * PI);
        let sigma0 = (r1 - sigma1 * PI * PI).max(0.0);
        Self { sigma0, sigma1 }
    }

    /// Decay rate (nepers/s) of partial `n`.
    pub fn rate(&self, n: f64) -> f64 {
        self.sigma0 + self.sigma1 * (n * PI).powi(2)
    }

    pub fn t60(&self, n: f64) -> f64 {
        LN_1000 / self.rate(n)
    }
}

/// How far a held note's frequency-dependent loss may rise above its
/// note-on value (a Brightness or Damping move) before it is clamped:
/// the grid is allocated for it, so it costs a little resolution.
pub const SIGMA1_HEADROOM: f64 = 2.0;

/// Required grid points, N_req = clamp(2 ceil(20000 / f0) + 6, 12, 24)
/// (plan 4.1 bandwidth rule).
pub fn required_points(f0: f64) -> usize {
    (2 * (20_000.0 / f0).ceil() as usize + 6).clamp(12, 24)
}

/// Samples of storage a string (FDTD grid points or waveguide line) needs
/// at `f_int` for the lowest allowed pitch: N <= f_int / (2 MIN_F0_HZ).
pub fn max_string_samples(f_int: f64) -> usize {
    (f_int / (2.0 * MIN_F0_HZ)) as usize + 8
}

/// Smallest stable grid spacing for the explicit stiff-string scheme
/// with frequency-dependent loss (plan 4.1, Bilbao NSS):
/// h^2 >= (g^2 k^2 + 4 s1 k + sqrt((g^2 k^2 + 4 s1 k)^2 + 16 kappa^2 k^2)) / 2.
pub fn min_grid_spacing(gamma_max: f64, kappa_max: f64, sigma1: f64, k: f64) -> f64 {
    let a = gamma_max * gamma_max * k * k + 4.0 * sigma1 * k;
    ((a + (a * a + 16.0 * kappa_max * kappa_max * k * k).sqrt()) / 2.0).sqrt()
}

/// Everything the FDTD scheme needs to know about one note's grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSpec {
    /// Number of intervals; the grid has points 0..=n, point n the nut.
    pub n: usize,
    pub h: f64,
    /// Scaled wave speed, pre-warped so the discrete fundamental is f0.
    pub gamma: f64,
    pub kappa: f64,
    /// Courant number gamma k / h at the nominal pitch (< 1 by the bend
    /// headroom).
    pub lambda: f64,
    /// The largest gamma, sigma1 and kappa this grid is stable for
    /// *together*: a held note's runtime parameters are clamped to them
    /// ([`crate::fdtd_string::FdtdString::set_physical`]).
    pub gamma_max: f64,
    pub sigma1_max: f64,
    pub kappa_max: f64,
}

/// Stiffness-corrected scaled wave speed gamma = 2 f0 / sqrt(1 + B).
pub fn nominal_gamma(f0: f64, b: f64) -> f64 {
    2.0 * f0 / (1.0 + b).sqrt()
}

/// gamma pre-warped against the scheme's own numerical dispersion so the
/// fundamental of a rigid-bridge string on grid spacing `h` is exactly
/// `f0`. Lossless discrete dispersion of mode 1 on a simply supported
/// grid: (4/k^2) sin^2(w k/2) = g^2 s1 + kappa^2 s1^2 with
/// s1 = (4/h^2) sin^2(pi h/2), kappa = g sqrt(B)/pi.
pub fn prewarped_gamma(f0: f64, b: f64, h: f64, k: f64) -> f64 {
    let omega = 2.0 * PI * f0;
    let s1 = 4.0 / (h * h) * (PI * h / 2.0).sin().powi(2);
    let lhs = 4.0 / (k * k) * (omega * k / 2.0).sin().powi(2);
    (lhs / (s1 + b * s1 * s1 / (PI * PI))).sqrt()
}

/// The grid for one note at internal rate `f_int`: N from the stability
/// bound at gamma_max = gamma 2^(bend/12) (upward bends are then always
/// stable) and sigma1_max = [`SIGMA1_HEADROOM`] x sigma1, then gamma
/// pre-warped so the fundamental is exact on the rigid-bridge string.
/// Whether N is *enough* is [`fdtd_fits`]'s question.
pub fn grid_for(f0: f64, b: f64, bend_semitones: f64, sigma1: f64, f_int: f64) -> GridSpec {
    let k = 1.0 / f_int;
    let headroom = 2f64.powf(bend_semitones.max(0.0) / 12.0);
    let sigma1_max = SIGMA1_HEADROOM * sigma1.max(0.0);
    let mut gamma = nominal_gamma(f0, b);
    let mut n = 1usize;
    let (mut g_max, mut kappa_max) = (gamma, 0.0);
    // The pre-warped gamma is a hair above the nominal one, so N is
    // recomputed against it.
    for _ in 0..3 {
        g_max = gamma * headroom;
        kappa_max = g_max * b.sqrt() / PI;
        let h_min = min_grid_spacing(g_max, kappa_max, sigma1_max, k);
        n = ((1.0 / h_min).floor() as usize).max(1);
        gamma = prewarped_gamma(f0, b, 1.0 / n as f64, k);
    }
    let h = 1.0 / n as f64;
    GridSpec {
        n,
        h,
        gamma,
        kappa: gamma * b.sqrt() / PI,
        lambda: gamma * k / h,
        gamma_max: g_max,
        sigma1_max,
        kappa_max,
    }
}

/// Whether a note can use the FDTD engine at `f_host` (plan 21.3: no
/// oversampling): its stable grid has at least N_req points (and never
/// fewer than 5, the scheme's own minimum). Otherwise the note uses the
/// waveguide engine.
pub fn fdtd_fits(f0: f64, b: f64, bend_semitones: f64, sigma1: f64, f_host: f64) -> bool {
    grid_for(f0, b, bend_semitones, sigma1, f_host).n >= required_points(f0).max(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_string_impedance_matches_the_plan() {
        // Plan section 5: R_s = 1.95 kg/s at the defaults (600 N, 0.35 m).
        let r = wave_impedance(600.0, string_length(440.0, 0.35), 440.0);
        assert!((r - 1.948).abs() < 0.01, "{r}");
    }

    #[test]
    fn loss_rates_reproduce_their_t60s() {
        let l = LossRates::from_t60(4.0, 0.6);
        assert!((l.t60(1.0) - 4.0).abs() < 1e-9);
        assert!((l.t60(8.0) - 4.0 * brightness_to_t60_ratio(0.6)).abs() < 1e-9);
        assert!(l.sigma0 >= 0.0 && l.sigma1 >= 0.0);
    }

    #[test]
    fn grid_respects_the_stability_bound_at_full_bend() {
        let f_int = 48_000.0;
        for note in 24..=108 {
            let f0 = midi_to_hz(note as f64);
            let b = stiffness_at(f0, 0.0005, 0.9);
            let l = LossRates::from_t60(0.2, 1.0);
            let g = grid_for(f0, b, 2.0, l.sigma1, f_int);
            let g_max = g.gamma * 2f64.powf(2.0 / 12.0);
            let h_min = min_grid_spacing(g_max, g_max * b.sqrt() / PI, l.sigma1, 1.0 / f_int);
            assert!(g.h >= h_min, "note {note}: h {} < {h_min}", g.h);
        }
    }

    #[test]
    fn fdtd_ends_where_the_bandwidth_rule_says() {
        // Without oversampling (plan 21.3) a note stays on FDTD only while
        // its host-rate grid has N_req points.
        let s1 = LossRates::from_t60(4.0, 0.6).sigma1;
        assert!(fdtd_fits(220.0, 0.0005, 2.0, s1, 48_000.0));
        assert!(!fdtd_fits(2093.0, 0.001, 2.0, s1, 48_000.0));
        assert!(!fdtd_fits(midi_to_hz(120.0), 0.001, 2.0, s1, 48_000.0));
    }

    #[test]
    fn the_grid_is_stable_at_its_own_maxima() {
        let k = 1.0 / 48_000.0;
        for note in [36.0, 60.0, 84.0] {
            let f0 = midi_to_hz(note);
            let s1 = LossRates::from_t60(4.0, 0.6).sigma1;
            let g = grid_for(f0, 0.001, 2.0, s1, 48_000.0);
            let h_min = min_grid_spacing(g.gamma_max, g.kappa_max, g.sigma1_max, k);
            assert!(g.h >= h_min);
            assert!(g.gamma <= g.gamma_max && g.kappa <= g.kappa_max);
        }
    }
}
