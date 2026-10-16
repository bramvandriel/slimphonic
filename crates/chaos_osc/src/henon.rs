//! Hénon: x' = 1 − a·x² + y, y' = b·x (a = 1.4, b = 0.3). Its y is only x
//! one iterate late (comb-filter stereo), so the two channels are two
//! copies of the map, started apart: X of the first, X of the second.

use crate::output::Stats;
use crate::table::{measure, Map};
use std::sync::OnceLock;
use xorshift::XorShift64Star;

const A: f64 = 1.4;
const B: f64 = 0.3;

#[derive(Default, Clone, Copy)]
pub struct Henon {
    x: [f64; 2],
    y: [f64; 2],
}

impl Map for Henon {
    fn seed(&mut self, rng: &mut XorShift64Star) {
        // Near the attractor (its basin is small: |x| beyond ~1.5 escapes).
        for c in 0..2 {
            self.x[c] = 0.6 * (rng.next_f32() as f64 - 0.5);
            self.y[c] = 0.1 * (rng.next_f32() as f64 - 0.5);
        }
    }

    #[inline]
    fn step(&mut self) -> (f64, f64) {
        for c in 0..2 {
            let x = 1.0 - A * self.x[c] * self.x[c] + self.y[c];
            self.y[c] = B * self.x[c];
            self.x[c] = x;
        }
        (self.x[0], self.x[1])
    }

    fn diverged(&self) -> bool {
        !(self.x[0].abs() < 10.0 && self.x[1].abs() < 10.0)
    }

    fn stats() -> &'static Stats {
        static S: OnceLock<Stats> = OnceLock::new();
        S.get_or_init(measure::<Henon>)
    }
}
