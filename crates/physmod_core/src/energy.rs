//! Energy bookkeeping: the passivity check's sums and the runaway guard
//! (plan 5 / 19.3). Every component reports its own discrete energy
//! (`FdtdString::energy`, `WaveguideString::energy`, `ModalNode::energy`,
//! `Segment::energy`); this module adds the balance on top.

/// Per-voice energy balance: the strings' stored energy may never exceed
/// the work done on them (exciter work plus the port work flowing in
/// from the node) by more than the plan's margin. With exact discrete
/// energies the stored energy is that work minus losses, so a trip means
/// a real instability, not a heuristic threshold being crossed.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunawayGuard {
    work: f64,
    trips: u32,
}

/// Allowed excess over the injected work (plan 5: 1.1 W + 1e-9 J).
pub const RUNAWAY_FACTOR: f64 = 1.1;
pub const RUNAWAY_FLOOR_J: f64 = 1e-9;

impl RunawayGuard {
    pub fn reset(&mut self) {
        self.work = 0.0;
    }

    /// Work done on the voice's strings this step (J), either sign.
    #[inline]
    pub fn add_work(&mut self, joules: f64) {
        self.work += joules;
    }

    pub fn work(&self) -> f64 {
        self.work
    }

    /// Checks the stored energy against the balance; counts and returns
    /// `true` on a trip (the caller fades and resets the voice).
    pub fn check(&mut self, stored: f64) -> bool {
        let tripped = !stored.is_finite() || stored > RUNAWAY_FACTOR * self.work + RUNAWAY_FLOOR_J;
        if tripped {
            self.trips += 1;
        }
        tripped
    }

    pub fn trips(&self) -> u32 {
        self.trips
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_only_above_the_margin() {
        let mut g = RunawayGuard::default();
        g.add_work(1.0);
        assert!(!g.check(1.05));
        assert!(g.check(1.2));
        assert!(g.check(f64::NAN));
        assert_eq!(g.trips(), 2);
    }
}
