//! The Schelleng-relative *Bow force* knob (plan 19.6): the knob picks a
//! point inside the playable window at the current bowing position,
//! F = F_min (F_max / F_min)^knob, so its whole travel plays at every
//! position. Schelleng's scaling (F_max ~ 1/beta, F_min ~ 1/beta^2,
//! both ~ bow speed and string impedance) with constants measured by the
//! phase-0 playability map (`examples/spike.rs`, `playability.txt`). The
//! measured F_min follows 1/beta^2 (c_min 0.18..0.34 over beta 0.06..0.25
//! for the elasto-plastic bow); F_max does not follow 1/beta (c_max 8..30),
//! so the smallest c_max bounds the knob: at beta >= 0.12 its travel
//! covers only the lower part of what plays.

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

impl BowModel {
    /// Measured on the Init string (A3, 600 N) at v_b = 0.12 m/s by the
    /// spike's playability map at beta 0.06, 0.12 and 0.25, and set a
    /// little inside the tightest (see `playability.txt`). The table bow
    /// has no window at 0.06; its constants come from 0.12 and 0.25.
    pub fn window(self) -> BowWindow {
        match self {
            BowModel::ElastoPlastic => BowWindow {
                c_min: 0.36,
                c_max: 8.0,
            },
            BowModel::Table => BowWindow {
                c_min: TABLE_C_MIN,
                c_max: TABLE_C_MAX,
            },
        }
    }
}

const TABLE_C_MIN: f64 = 3.2;
const TABLE_C_MAX: f64 = 33.0;

/// The window never closes below this ratio (close to the bridge the two
/// limits approach each other; the knob then spans a narrow band around
/// their geometric mean instead of inverting).
const MIN_WINDOW_RATIO: f64 = 1.2;

/// (F_min, F_max) in newtons at bowing position `beta` (fraction of the
/// string from the bridge), string wave impedance `r_s` (kg/s) and bow
/// speed `v_b` (m/s).
pub fn force_window(model: BowModel, beta: f64, r_s: f64, v_b: f64) -> (f64, f64) {
    let w = model.window();
    let beta = beta.clamp(0.01, 0.5);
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
pub fn schelleng_force(model: BowModel, knob: f64, beta: f64, r_s: f64, v_b: f64) -> f64 {
    let (lo, hi) = force_window(model, beta, r_s, v_b);
    lo * (hi / lo).powf(knob.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_spans_the_window_monotonically() {
        let m = BowModel::ElastoPlastic;
        let (lo, hi) = force_window(m, 0.12, 2.4, 0.2);
        assert!(lo < hi);
        assert!((schelleng_force(m, 0.0, 0.12, 2.4, 0.2) - lo).abs() < 1e-12);
        assert!((schelleng_force(m, 1.0, 0.12, 2.4, 0.2) - hi).abs() < 1e-9);
        let mut last = 0.0;
        for i in 0..=10 {
            let f = schelleng_force(m, i as f64 / 10.0, 0.12, 2.4, 0.2);
            assert!(f > last);
            last = f;
        }
    }
}
