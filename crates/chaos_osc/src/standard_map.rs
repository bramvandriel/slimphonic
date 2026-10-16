//! The Chirikov standard map: p' = p + K·sin θ, θ' = θ + p' (mod 2π),
//! K = 1.5, with p kept mod 2π too (the map is periodic in p). At this K
//! the phase space mixes a chaotic sea with regular islands, so a seed that
//! lands in an island gives a nearly periodic, more tonal sequence. Output
//! is (sin θ, sin p): continuous on the torus, so the wrap never jumps.
//!
//! Probably more useful as a modulator than as audio (stepping through a
//! scale's degrees with sin θ as the index), but rendered as an oscillator
//! here to compare.

use crate::output::Stats;
use crate::table::{measure, Map};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;
use xorshift::XorShift64Star;

const K: f64 = 1.5;

#[derive(Default, Clone, Copy)]
pub struct StandardMap {
    theta: f64,
    p: f64,
}

#[inline]
fn wrap(v: f64) -> f64 {
    v - TAU * ((v + PI) / TAU).floor()
}

impl Map for StandardMap {
    fn seed(&mut self, rng: &mut XorShift64Star) {
        self.theta = TAU * rng.next_f32() as f64;
        self.p = TAU * (rng.next_f32() as f64 - 0.5);
    }

    #[inline]
    fn step(&mut self) -> (f64, f64) {
        self.p = wrap(self.p + K * self.theta.sin());
        self.theta = wrap(self.theta + self.p);
        (self.theta.sin(), self.p.sin())
    }

    fn diverged(&self) -> bool {
        !(self.theta.is_finite() && self.p.is_finite())
    }

    fn stats() -> &'static Stats {
        static S: OnceLock<Stats> = OnceLock::new();
        S.get_or_init(measure::<StandardMap>)
    }
}
