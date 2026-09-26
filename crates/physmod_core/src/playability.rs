//! The Schelleng-relative *Bow force* knob (plan 19.6): the knob picks a
//! point inside the playable window at the current bowing position,
//! F = F_min (F_max / F_min)^knob, so its whole travel plays at every
//! position. Schelleng's scaling (F_max ~ 1/beta, F_min ~ 1/beta^2,
//! both ~ bow speed and string impedance) with constants measured by the
//! spike's playability maps (`examples/spike.rs`, `playability` and
//! `windows`).
//!
//! Measured on the instrument's engine (waveguide + elasto-plastic bow,
//! `spike windows`, phase 2): the constants are not constant in beta —
//! c_min rises from ~0.18 at beta 0.06 to 0.56 at 0.12 and 0.65-0.75 at
//! 0.25, and c_max (5.8 at 0.06) does not follow 1/beta — so each
//! template has a small table over beta, the tightest over 110, 220 and
//! 440 Hz, set 10 % inside, interpolated in log beta.

use crate::bridge::Template;

/// Which bow the window is for: the two models' playable regions differ
/// (the table bow needs several times the force).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BowModel {
    ElastoPlastic,
    Table,
}

/// Schelleng constants: F_min = c_min R_s v_b / beta^2 and
/// F_max = c_max R_s v_b / beta.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BowWindow {
    pub c_min: f64,
    pub c_max: f64,
}

/// The bowing positions the tables are measured at.
const BETAS: [f64; 3] = [0.06, 0.12, 0.25];
/// Measured windows are narrowed by this much on each side.
const INSIDE: f64 = 0.1;

/// (c_min, c_max) per template at [`BETAS`], engine C at v_b = 0.12 m/s
/// (`spike windows`, `windows.txt`), before narrowing.
fn measured(template: Template) -> [(f64, f64); 3] {
    match template {
        Template::Upright => [(0.178, 5.81), (0.563, 18.04), (0.753, 7.46)],
        Template::Rounded => [(0.178, 5.81), (0.563, 19.18), (0.753, 16.54)],
        Template::Violin => [(0.178, 5.81), (0.563, 14.29), (0.650, 18.03)],
    }
}

const TABLE_C_MIN: f64 = 3.2;
const TABLE_C_MAX: f64 = 33.0;

impl BowModel {
    /// The window at bowing position `beta` on `template`. The table
    /// bow's constants are phase 0's (measured at beta 0.12 and 0.25 on
    /// Rounded; it has no window at 0.06).
    pub fn window(self, template: Template, beta: f64) -> BowWindow {
        match self {
            BowModel::Table => BowWindow {
                c_min: TABLE_C_MIN,
                c_max: TABLE_C_MAX,
            },
            BowModel::ElastoPlastic => {
                let table = measured(template);
                let x = beta.clamp(BETAS[0], BETAS[2]).ln();
                let i = if x <= BETAS[1].ln() { 0 } else { 1 };
                let t = (x - BETAS[i].ln()) / (BETAS[i + 1].ln() - BETAS[i].ln());
                let lerp_log = |a: f64, b: f64| (a.ln() + (b.ln() - a.ln()) * t).exp();
                BowWindow {
                    c_min: lerp_log(table[i].0, table[i + 1].0) * (1.0 + INSIDE),
                    c_max: lerp_log(table[i].1, table[i + 1].1) * (1.0 - INSIDE),
                }
            }
        }
    }
}

/// The window never closes below this ratio (close to the bridge the two
/// limits approach each other; the knob then spans a narrow band around
/// their geometric mean instead of inverting).
const MIN_WINDOW_RATIO: f64 = 1.2;

/// (F_min, F_max) in newtons at bowing position `beta` (fraction of the
/// string from the bridge) on `template`, string wave impedance `r_s`
/// (kg/s) and bow speed `v_b` (m/s).
pub fn force_window(
    model: BowModel,
    template: Template,
    beta: f64,
    r_s: f64,
    v_b: f64,
) -> (f64, f64) {
    let beta = beta.clamp(0.01, 0.5);
    let w = model.window(template, beta);
    let f_min = w.c_min * r_s * v_b / (beta * beta);
    let f_max = w.c_max * r_s * v_b / beta;
    if f_max / f_min >= MIN_WINDOW_RATIO {
        (f_min, f_max)
    } else {
        let mid = (f_min * f_max).sqrt();
        let half = MIN_WINDOW_RATIO.sqrt();
        (mid / half, mid * half)
    }
}

/// Bow force (N) for knob position 0..1.
pub fn schelleng_force(
    model: BowModel,
    template: Template,
    knob: f64,
    beta: f64,
    r_s: f64,
    v_b: f64,
) -> f64 {
    let (lo, hi) = force_window(model, template, beta, r_s, v_b);
    lo * (hi / lo).powf(knob.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_spans_the_window_monotonically() {
        let (m, t) = (BowModel::ElastoPlastic, Template::Rounded);
        let (lo, hi) = force_window(m, t, 0.12, 2.4, 0.2);
        assert!(lo < hi);
        assert!((schelleng_force(m, t, 0.0, 0.12, 2.4, 0.2) - lo).abs() < 1e-12);
        assert!((schelleng_force(m, t, 1.0, 0.12, 2.4, 0.2) - hi).abs() < 1e-9);
        let mut last = 0.0;
        for i in 0..=10 {
            let f = schelleng_force(m, t, i as f64 / 10.0, 0.12, 2.4, 0.2);
            assert!(f > last);
            last = f;
        }
    }

    #[test]
    fn the_tables_hit_their_measured_points_and_stay_open() {
        for t in [Template::Upright, Template::Rounded, Template::Violin] {
            for (beta, (c_min, c_max)) in BETAS.into_iter().zip(measured(t)) {
                let w = BowModel::ElastoPlastic.window(t, beta);
                assert!((w.c_min / (c_min * 1.1) - 1.0).abs() < 1e-12);
                assert!((w.c_max / (c_max * 0.9) - 1.0).abs() < 1e-12);
            }
            for beta in [0.05, 0.08, 0.12, 0.18, 0.3] {
                let (lo, hi) = force_window(BowModel::ElastoPlastic, t, beta, 2.4, 0.12);
                assert!(hi / lo >= MIN_WINDOW_RATIO - 1e-12, "{t:?} {beta}");
            }
        }
    }
}
