//! Two logistic maps, x' = r·x(1 − x), one per channel: r = 3.9 on the
//! left, 3.9 + Δr on the right (Δr = 0.004), started apart, so the two
//! channels run the same law but never the same sequence.

use crate::table::Map;
use xorshift::XorShift64Star;

const R: f64 = 3.9;
const DELTA_R: f64 = 0.004;

#[derive(Default, Clone, Copy)]
pub struct Logistic {
    l: f64,
    r: f64,
}

impl Map for Logistic {
    fn seed(&mut self, rng: &mut XorShift64Star) {
        self.l = 0.1 + 0.8 * rng.next_f32() as f64;
        self.r = 0.1 + 0.8 * rng.next_f32() as f64;
    }

    #[inline]
    fn step(&mut self) -> (f64, f64) {
        self.l = R * self.l * (1.0 - self.l);
        self.r = (R + DELTA_R) * self.r * (1.0 - self.r);
        (self.l, self.r)
    }

    fn nudge(&mut self, rng: &mut XorShift64Star) {
        // The attractor keeps well inside (0, 1) at r = 3.9 (0.097..0.975).
        self.l += 1e-6 * (rng.next_f32() as f64 - 0.5);
        self.r += 1e-6 * (rng.next_f32() as f64 - 0.5);
    }

    fn diverged(&self) -> bool {
        // Exactly 0 or 1 would be a fixed point (silence), not chaos.
        !(self.l > 1e-9 && self.l < 1.0 && self.r > 1e-9 && self.r < 1.0)
    }
}
