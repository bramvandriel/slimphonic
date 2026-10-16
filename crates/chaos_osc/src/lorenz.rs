//! Lorenz: ẋ = σ(y − x), ẏ = x(ρ − z) − y, ż = xy − βz (σ = 10, ρ = 28,
//! β = 8/3).
//!
//! Raw x and y are lobe-switching telegraph noise (most of their energy
//! below f0/2), so the tuned output is lobe-local: the plane (u − 12,
//! z − 27) with u = √(x² + y²), in which every loop of either wing turns
//! once around (√(2β(ρ−1)), ρ−1). Freedom crossfades to raw x/y.

use crate::flow::{calibrate, Calib, Flow, State};
use std::sync::OnceLock;

const SIGMA: f64 = 10.0;
const RHO: f64 = 28.0;
const BETA: f64 = 8.0 / 3.0;

#[derive(Default, Clone, Copy)]
pub struct Lorenz;

impl Flow for Lorenz {
    #[inline]
    fn deriv(&self, s: &State) -> State {
        let [x, y, z, _] = *s;
        [SIGMA * (y - x), x * (RHO - z) - y, x * y - BETA * z, 0.0]
    }

    #[inline]
    fn plane(&self, s: &State, ds: &State) -> (f64, f64, f64, f64) {
        let u = (s[0] * s[0] + s[1] * s[1]).sqrt().max(1e-9);
        let du = (s[0] * ds[0] + s[1] * ds[1]) / u;
        // √(2β(ρ − 1)) = 12.
        (u - 12.0, s[2] - (RHO - 1.0), du, ds[2])
    }

    #[inline]
    fn raw_out(&self, s: &State) -> (f64, f64) {
        (s[0], s[1])
    }

    fn start(&self) -> State {
        [1.0, 1.0, 20.0, 0.0]
    }

    fn h_max(&self) -> f64 {
        0.02
    }

    fn in_bounds(&self, s: &State) -> bool {
        s[0].abs() < 100.0 && s[1].abs() < 100.0 && s[2].abs() < 150.0
    }

    fn calib() -> &'static Calib {
        static C: OnceLock<Calib> = OnceLock::new();
        C.get_or_init(|| calibrate(&Lorenz))
    }
}
