//! Energy bookkeeping: the runaway guards (plan 5 / 19.3). Every
//! component reports its own discrete energy (`FdtdString::energy`,
//! `WaveguideString::energy`, `ModalNode::energy`, `Segment::energy`);
//! this module adds the balance on top.

/// Per-voice energy balance, checked once per block: the change in the
/// voice's stored energy may not exceed the work done on it during that
/// block (exciter work, port work from the node, and "parameter work"
/// when a runtime change redefines the stored energy). The schemes are
/// exactly energy-consistent, so `dH = W - losses` with `losses >= 0`
/// and the check `dH <= W + tol` has no model-dependent threshold; `tol`
/// only absorbs f32 rounding in the waveguide lines and is relative, so
/// the check is the same at any level.
///
/// What it cannot see: growth that is slower than the voice's own
/// dissipation at that moment (an unstable mode still hidden under a
/// decaying note). Such a mode grows exponentially while the note decays,
/// so it is caught once it dominates — and a non-finite energy always
/// trips at once.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunawayGuard {
    last_stored: f64,
    block_work: f64,
    block_abs_work: f64,
    trips: u32,
}

/// Relative slack per block (f32 rounding of in-flight waves is ~1e-7 of
/// their energy per sample).
pub const RELATIVE_TOLERANCE: f64 = 1e-5;
/// Absolute slack (J), far below anything audible.
pub const ABSOLUTE_TOLERANCE_J: f64 = 1e-24;

impl RunawayGuard {
    /// Starts a new balance from `stored` joules (note-on: zero).
    pub fn reset(&mut self, stored: f64) {
        self.last_stored = stored;
        self.block_work = 0.0;
        self.block_abs_work = 0.0;
    }

    /// Work done on the voice this step (J), either sign.
    #[inline]
    pub fn add_work(&mut self, joules: f64) {
        self.block_work += joules;
        self.block_abs_work += joules.abs();
    }

    /// Checks this block's balance against the stored energy now, starts
    /// the next block, and counts and returns `true` on a trip.
    pub fn check(&mut self, stored: f64) -> bool {
        let tol = RELATIVE_TOLERANCE * (self.last_stored.max(stored) + self.block_abs_work)
            + ABSOLUTE_TOLERANCE_J;
        let tripped = !stored.is_finite()
            || !self.block_work.is_finite()
            || stored - self.last_stored > self.block_work + tol;
        if tripped {
            self.trips += 1;
        }
        self.reset(stored);
        tripped
    }

    /// The stored energy at the last check (J).
    pub fn stored(&self) -> f64 {
        self.last_stored
    }

    pub fn trips(&self) -> u32 {
        self.trips
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_only_when_a_block_gains_more_than_its_work() {
        let mut g = RunawayGuard::default();
        g.reset(0.0);
        g.add_work(1.0);
        assert!(!g.check(0.9)); // losses
        g.add_work(0.0);
        assert!(!g.check(0.8)); // decaying freely
        assert!(g.check(0.81)); // grew with no work done
        assert!(g.check(f64::NAN));
        assert_eq!(g.trips(), 2);
    }

    /// Slow growth under a large, decaying note is invisible to a
    /// cumulative balance but not to the per-block one once it outpaces
    /// the decay.
    #[test]
    fn per_block_balance_sees_growth_the_cumulative_one_misses() {
        let mut g = RunawayGuard::default();
        g.reset(0.0);
        g.add_work(1.0);
        assert!(!g.check(1.0));
        // Cumulative work stays 1 J; stored energy sags, then creeps up.
        let mut stored = 1.0;
        let mut tripped = false;
        for block in 0..200 {
            stored *= if block < 100 { 0.99 } else { 1.001 };
            tripped |= g.check(stored);
        }
        assert!(stored < 1.1, "a cumulative guard would still be quiet");
        assert!(tripped);
    }
}
