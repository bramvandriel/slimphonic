//! The double pendulum: two unit masses on unit massless rods, g = 9.81,
//! no friction, the full equations of motion (state θ1, ω1, θ2, ω2;
//! Δ = θ2 − θ1):
//!
//! ω1' = (m2 l1 ω1² sinΔ cosΔ + m2 g sinθ2 cosΔ + m2 l2 ω2² sinΔ
//!        − (m1+m2) g sinθ1) / ((m1+m2) l1 − m2 l1 cos²Δ)
//! ω2' = (−m2 l2 ω2² sinΔ cosΔ + (m1+m2)(g sinθ1 cosΔ − l1 ω1² sinΔ
//!        − g sinθ2)) / ((l2/l1)((m1+m2) l1 − m2 l1 cos²Δ))
//!
//! Hamiltonian: no attractor, the energy is set by the start. It is chosen
//! below the first arm's flip-over (it swings while the second arm may
//! tumble), so the first arm's (θ1, ω1/√g) plane turns once per swing: the
//! tuning plane and the tuned output. Raw output is (sin θ1, sin θ2).

use crate::flow::{calibrate, Calib, Flow, State};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

const G: f64 = 9.81;

#[derive(Default, Clone, Copy)]
pub struct DoublePendulum;

impl Flow for DoublePendulum {
    const RK4: bool = true;

    #[inline]
    fn deriv(&self, s: &State) -> State {
        let [t1, w1, t2, w2] = *s;
        let d = t2 - t1;
        let (sd, cd) = d.sin_cos();
        let (s1, s2) = (t1.sin(), t2.sin());
        let den = 2.0 - cd * cd;
        let a1 = (w1 * w1 * sd * cd + G * s2 * cd + w2 * w2 * sd - 2.0 * G * s1) / den;
        let a2 = (-w2 * w2 * sd * cd + 2.0 * (G * s1 * cd - w1 * w1 * sd - G * s2)) / den;
        [w1, a1, w2, a2]
    }

    #[inline]
    fn plane(&self, s: &State, ds: &State) -> (f64, f64, f64, f64) {
        let k = 1.0 / G.sqrt();
        (s[0], s[1] * k, ds[0], ds[1] * k)
    }

    #[inline]
    fn raw_out(&self, s: &State) -> (f64, f64) {
        (s[0].sin(), s[2].sin())
    }

    fn start(&self) -> State {
        [1.6, 0.0, 2.2, 0.0]
    }

    fn h_max(&self) -> f64 {
        0.01
    }

    fn in_bounds(&self, s: &State) -> bool {
        s[1].abs() < 50.0 && s[3].abs() < 50.0 && s[0].abs() < 4.0
    }

    #[inline]
    fn tidy(&self, s: &mut State) {
        if s[2] > PI {
            s[2] -= TAU;
        } else if s[2] < -PI {
            s[2] += TAU;
        }
    }

    fn calib() -> &'static Calib {
        static C: OnceLock<Calib> = OnceLock::new();
        C.get_or_init(|| calibrate(&DoublePendulum))
    }
}
