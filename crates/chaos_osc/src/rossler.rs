//! Rössler: ẋ = −y − z, ẏ = x + ay, ż = b + z(x − c) (a = b = 0.2,
//! c = 5.7). Phase-coherent in (x, y), which is both the tuning plane and
//! the output (x and y about 90° apart, mono-safe). The z spikes are left
//! out of the output, so no oversampling is needed.

use crate::flow::{calibrate, Calib, Flow, State};
use std::sync::OnceLock;

const A: f64 = 0.2;
const B: f64 = 0.2;
const C: f64 = 5.7;

#[derive(Default, Clone, Copy)]
pub struct Rossler;

impl Flow for Rossler {
    #[inline]
    fn deriv(&self, s: &State) -> State {
        let [x, y, z, _] = *s;
        [-y - z, x + A * y, B + z * (x - C), 0.0]
    }

    #[inline]
    fn plane(&self, s: &State, ds: &State) -> (f64, f64, f64, f64) {
        (s[0], s[1], ds[0], ds[1])
    }

    #[inline]
    fn raw_out(&self, s: &State) -> (f64, f64) {
        (s[0], s[1])
    }

    fn start(&self) -> State {
        [1.0, 1.0, 0.0, 0.0]
    }

    fn h_max(&self) -> f64 {
        0.08
    }

    fn in_bounds(&self, s: &State) -> bool {
        s[0].abs() < 60.0 && s[1].abs() < 60.0 && s[2].abs() < 120.0
    }

    fn calib() -> &'static Calib {
        static CAL: OnceLock<Calib> = OnceLock::new();
        CAL.get_or_init(|| calibrate(&Rossler))
    }
}
