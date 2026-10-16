//! Chua's circuit, dimensionless: ẋ = α(y − x − g(x)), ẏ = x − y + z,
//! ż = −βy, with the piecewise-linear diode g(x) = m1·x + ½(m0 − m1)(|x + 1|
//! − |x − 1|); α = 15.6, β = 28, m0 = −8/7, m1 = −5/7: the double scroll.
//!
//! In either scroll the fast turn is in y and ẏ (about √β), so (ẏ/√β, y)
//! is the tuning plane and the tuned output; x carries the scroll switches
//! and comes in with freedom (raw output x, y).

use crate::flow::{calibrate, Calib, Flow, State};
use std::sync::OnceLock;

const ALPHA: f64 = 15.6;
const BETA: f64 = 28.0;
const M0: f64 = -8.0 / 7.0;
const M1: f64 = -5.0 / 7.0;

#[inline]
fn diode(x: f64) -> f64 {
    M1 * x + 0.5 * (M0 - M1) * ((x + 1.0).abs() - (x - 1.0).abs())
}

#[derive(Default, Clone, Copy)]
pub struct Chua;

impl Flow for Chua {
    #[inline]
    fn deriv(&self, s: &State) -> State {
        let [x, y, z, _] = *s;
        [ALPHA * (y - x - diode(x)), x - y + z, -BETA * y, 0.0]
    }

    #[inline]
    fn plane(&self, s: &State, ds: &State) -> (f64, f64, f64, f64) {
        let k = 1.0 / BETA.sqrt();
        // ÿ = ẋ − ẏ + ż.
        (ds[1] * k, s[1], (ds[0] - ds[1] + ds[2]) * k, ds[1])
    }

    #[inline]
    fn raw_out(&self, s: &State) -> (f64, f64) {
        (s[0], s[1])
    }

    fn start(&self) -> State {
        [0.7, 0.0, 0.0, 0.0]
    }

    fn h_max(&self) -> f64 {
        0.03
    }

    fn in_bounds(&self, s: &State) -> bool {
        s[0].abs() < 20.0 && s[1].abs() < 20.0 && s[2].abs() < 40.0
    }

    fn calib() -> &'static Calib {
        static C: OnceLock<Calib> = OnceLock::new();
        C.get_or_init(|| calibrate(&Chua))
    }
}
