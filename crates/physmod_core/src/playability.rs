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
//!
//! The top is also capped by pitch (the phase-2a review): the bristles
//! hold the bow point compliantly through the stick phase, which flattens
//! the note with force, far more near the bridge (at beta 0.12 the old
//! window's centre played 60 cents flat). `pitch_cap` is the force at
//! which A3 plays 12 cents flat at 0.06 m/s, the Init patch's speed at A3
//! (`physics.rs`, `bow_pitch_across_the_force_knob`). Where that falls
//! below Schelleng's minimum (beta 0.06-0.12) the knob spans a narrow
//! band from the minimum up: speaking wins over pitch there.

use crate::bridge::Template;

/// Which bow the window is for: the two models' playable regions differ
/// (the table bow needs several times the force).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BowModel {
    #[default]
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
        // The Upright's: the same kind of low, stiff soundboard node.
        Template::Grand | Template::Harp => [(0.178, 5.81), (0.563, 18.04), (0.753, 7.46)],
    }
}

/// c_max-equivalents (F beta / (R_s v_b)) at which A3 plays 12 cents flat
/// at 0.06 m/s, per template at [`BETAS`] (Upright at beta 0.25 stays
/// within 6 cents up to its Schelleng top, so its measured c_max stands).
fn pitch_cap(template: Template) -> [f64; 3] {
    match template {
        Template::Upright => [2.78, 2.8, 7.46],
        Template::Rounded => [3.07, 3.0, 9.1],
        Template::Violin => [2.65, 2.77, 8.6],
        Template::Grand | Template::Harp => [2.78, 2.8, 7.46],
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
                let cap = pitch_cap(template);
                BowWindow {
                    c_min: lerp_log(table[i].0, table[i + 1].0) * (1.0 + INSIDE),
                    c_max: (lerp_log(table[i].1, table[i + 1].1) * (1.0 - INSIDE))
                        .min(lerp_log(cap[i], cap[i + 1])),
                }
            }
        }
    }
}

/// The window never closes below this ratio (close to the bridge the
/// pitch cap falls below Schelleng's minimum; the knob then spans a narrow
/// band from the minimum up instead of inverting).
const MIN_WINDOW_RATIO: f64 = 1.2;

/// The pitch cap's key tracking: above A3 the note flattens and then
/// breaks up (the out-of-mask power of test 7 at the instrument's bowing
/// point) at a lower relative force, about as (220 / f0)^0.6 (fitted to
/// MIDI 67..79 at beta 0.25 and the Init speed); below A3 it is left at
/// A3's (not measured there).
const PITCH_CAP_SLOPE: f64 = 0.6;
const PITCH_CAP_F0: f64 = 220.0;
/// The table bow's window moves down in the bass: below A3 its bottom as
/// (f0 / 220)^0.6, and below 314 Hz its top as f0 / 314 (30 % inside the
/// measured top at C2 and A3; a v127 stroke, faster, captured A3-C4 after
/// a second or two under the old top). Over the top the
/// bow captures the string, which then follows the bow and stops sounding
/// after a noisy onset (Bram's play test #5: a v127 cello C2 gave 170 ms
/// of raucous noise, then fell 27 dB); the constant window (measured at
/// A3) put a C2's whole Bow force travel above 0.3 over that top
/// (`tests/bughunt.rs` `diag_bow_window`). Lowered, the bottom plays a
/// louder, steadier Helmholtz stroke there than the old one did.
const TABLE_LOW_SLOPE: f64 = 0.6;
const TABLE_TOP_F0: f64 = 314.0;
/// ... and from 236 Hz up at 0.75 of it: over that a v115-v127 stroke
/// (the Key/Vel lean drives the force to the top) locked the Resonant
/// Cello's A#4 and C#5 onto their second mode, a squeak (Bram's play
/// test #6; `tests/bughunt.rs` `diag_bridge_squeak`).
const TABLE_TOP_TREBLE: f64 = 0.75;

/// (F_min, F_max) in newtons at bowing position `beta` (fraction of the
/// string from the bridge) on `template`, string wave impedance `r_s`
/// (kg/s) and bow speed `v_b` (m/s), for A3 (where the tables were
/// measured).
pub fn force_window(
    model: BowModel,
    template: Template,
    beta: f64,
    r_s: f64,
    v_b: f64,
) -> (f64, f64) {
    force_window_at(model, template, beta, r_s, v_b, PITCH_CAP_F0)
}

/// [`force_window`] for a string at `f0`: the pitch cap tracks the key.
pub fn force_window_at(
    model: BowModel,
    template: Template,
    beta: f64,
    r_s: f64,
    v_b: f64,
    f0: f64,
) -> (f64, f64) {
    let beta = beta.clamp(0.01, 0.5);
    let w = model.window(template, beta);
    let below_a3 = f0.min(PITCH_CAP_F0) / PITCH_CAP_F0;
    let (low, tracking) = if model == BowModel::ElastoPlastic {
        (
            1.0,
            (PITCH_CAP_F0 / f0.max(PITCH_CAP_F0)).powf(PITCH_CAP_SLOPE),
        )
    } else {
        (
            below_a3.powf(TABLE_LOW_SLOPE),
            (f0 / TABLE_TOP_F0).min(TABLE_TOP_TREBLE),
        )
    };
    let f_min = w.c_min * low * r_s * v_b / (beta * beta);
    let f_max = w.c_max * tracking * r_s * v_b / beta;
    (f_min, f_max.max(f_min * MIN_WINDOW_RATIO))
}

/// Bow force (N) for knob position 0..1, for A3.
pub fn schelleng_force(
    model: BowModel,
    template: Template,
    knob: f64,
    beta: f64,
    r_s: f64,
    v_b: f64,
) -> f64 {
    schelleng_force_at(model, template, knob, beta, r_s, v_b, PITCH_CAP_F0)
}

/// [`schelleng_force`] for a string at `f0`.
pub fn schelleng_force_at(
    model: BowModel,
    template: Template,
    knob: f64,
    beta: f64,
    r_s: f64,
    v_b: f64,
    f0: f64,
) -> f64 {
    let (lo, hi) = force_window_at(model, template, beta, r_s, v_b, f0);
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
        for t in Template::ALL {
            for (beta, (c_min, c_max)) in BETAS.into_iter().zip(measured(t)) {
                let w = BowModel::ElastoPlastic.window(t, beta);
                assert!((w.c_min / (c_min * 1.1) - 1.0).abs() < 1e-12);
                let cap = pitch_cap(t)[BETAS.iter().position(|&b| b == beta).unwrap()];
                assert!((w.c_max / (c_max * 0.9).min(cap) - 1.0).abs() < 1e-12);
            }
            for beta in [0.05, 0.08, 0.12, 0.18, 0.3] {
                let (lo, hi) = force_window(BowModel::ElastoPlastic, t, beta, 2.4, 0.12);
                assert!(hi / lo >= MIN_WINDOW_RATIO - 1e-12, "{t:?} {beta}");
            }
        }
    }
}
