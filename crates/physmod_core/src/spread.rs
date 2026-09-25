//! Cubic (4-point Lagrange) spreading J and its transpose, the readout
//! I = h J (plan section 3): an exciter at a fractional grid position
//! moves continuously when Position is dragged, even on a 12-point grid.
//! The same weights are used both ways, which is what makes the force a
//! string receives and the velocity an exciter reads energy-consistent.

/// Where on the grid a point object acts, and with what weights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    /// First of the four grid indices.
    pub start: usize,
    /// Interpolation weights `I_l`, summing to 1. The spreading weights
    /// are `I_l / h`.
    pub weights: [f64; 4],
}

impl Spread {
    /// Weights for scaled position `x` in [0, 1] on a grid of `n`
    /// intervals. The support is kept inside `lo..=hi` (both grid
    /// indices, `hi - lo >= 3`) by clamping the position, so an exciter
    /// never shares a point with a boundary or a node connection.
    pub fn at(x: f64, n: usize, lo: usize, hi: usize) -> Self {
        debug_assert!(hi >= lo + 3);
        // A non-finite position (never produced by a knob, but FFI- or
        // automation-sourced values are not trusted) lands mid-string.
        let x = if x.is_finite() { x } else { 0.5 };
        let pos = (x * n as f64).clamp(lo as f64 + 1.0, hi as f64 - 1.0 - 1e-9);
        let i = pos.floor() as usize;
        let f = pos - i as f64;
        // Points at i-1, i, i+1, i+2.
        let weights = [
            -f * (f - 1.0) * (f - 2.0) / 6.0,
            (f + 1.0) * (f - 1.0) * (f - 2.0) / 2.0,
            -(f + 1.0) * f * (f - 2.0) / 2.0,
            (f + 1.0) * f * (f - 1.0) / 6.0,
        ];
        Self {
            start: i - 1,
            weights,
        }
    }

    /// Interpolated value of `u` at the point (I^T u).
    #[inline]
    pub fn read(&self, u: &[f64]) -> f64 {
        let s = &u[self.start..self.start + 4];
        self.weights[0] * s[0]
            + self.weights[1] * s[1]
            + self.weights[2] * s[2]
            + self.weights[3] * s[3]
    }

    /// Adds `amount * I_l` to the four points; the caller folds 1/h and
    /// the scheme's force scaling into `amount`.
    #[inline]
    pub fn add(&self, u: &mut [f64], amount: f64) {
        let s = &mut u[self.start..self.start + 4];
        for (v, w) in s.iter_mut().zip(self.weights) {
            *v += amount * w;
        }
    }

    /// sum I_l^2: how strongly a force at this point moves the point
    /// itself (the scalar the contact and bow solves need).
    pub fn self_weight(&self) -> f64 {
        self.weights.iter().map(|w| w * w).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_sum_to_one_and_interpolate_a_cubic_exactly() {
        let n = 20;
        let u: Vec<f64> = (0..=n)
            .map(|l| {
                let x = l as f64 / n as f64;
                x * x * x - 0.5 * x
            })
            .collect();
        for &x in &[0.13, 0.5, 0.777, 0.31] {
            let s = Spread::at(x, n, 1, n - 1);
            assert!((s.weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
            assert!((s.read(&u) - (x * x * x - 0.5 * x)).abs() < 1e-12);
        }
    }

    #[test]
    fn support_stays_inside_the_allowed_range() {
        let n = 12;
        for &x in &[0.0, 0.01, 0.5, 0.99, 1.0, f64::NAN, f64::INFINITY] {
            let s = Spread::at(x, n, 1, n - 1);
            assert!(s.start >= 1 && s.start + 3 < n, "x {x}: {s:?}");
        }
    }
}
