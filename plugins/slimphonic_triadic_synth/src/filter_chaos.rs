//! Filter Chaos (plan 20261102 section 8): three light imperfections on the
//! filter, one knob, on `analog_character::Feature`'s law (off at 0, one
//! straight line to its strongest at 1). At 0 the filter is today's, bit
//! for bit: nothing here runs.
//!
//! - **Cutoff slop and drift** per voice: each note's cutoff a little off
//!   and wandering slowly (LP, HP, BP and the comb's low-pass; a comb's
//!   tuning stays on the note).
//! - **Resonance-loop saturation** (the MS-20's diode clipper, the
//!   Polivoks's integrators against their rails): a smooth soft clip on
//!   the SVF's band-pass state, transparent to small signals, its ceiling
//!   falling with Chaos ("starve") and lopsided toward 1 (even harmonics).
//! - **Self-oscillation**: the clip bounds the resonance, so the damping
//!   may go below zero at the top of Resonance: k = 1/q − r·(R/100)⁴·
//!   (1/8 + [`K_NEGATIVE`]), r rising with Chaos, so the knob never steps.
//!   A filter with no input stays silent (Bram: silent until fed).
//!
//! The clip is a nonlinearity inside the filter's feedback loop, so it is
//! not band-limited (the comb's soft clip is the same exception, see this
//! plugin's `CLAUDE.md`): a smooth curve, no oversampling.

use analog_character::{DriftRate, Feature};

use crate::params::filter_q;

/// The filter's numbers, by feature: off below `start`, rising in one
/// straight line to `max` at Chaos 1. Bram tunes these by ear.
pub(crate) struct FilterCalibration {
    /// Each note's cutoff off by up to this share (fixed for the note).
    pub(crate) cutoff_slop: Feature,
    /// The cutoff's slow drift, as a share (its spread).
    pub(crate) cutoff_drift: Feature,
    /// The band-pass state's soft clip: its gain into the curve (0: no
    /// clip, the state passes as it is).
    pub(crate) clip_drive: Feature,
    /// How lopsided the clip is: the positive side driven by 1 + this, the
    /// negative by 1 − this.
    pub(crate) clip_asymmetry: Feature,
    /// How far the damping may go: the share r of the way past zero at
    /// Resonance 100 (1: to −`K_NEGATIVE`).
    pub(crate) resonance_reach: Feature,
    /// The drift's time constant, seconds.
    pub(crate) drift_secs: f64,
}

pub(crate) const FILTER_CALIBRATION: FilterCalibration = FilterCalibration {
    // Raised 2026-11-04 (Bram: audible but not wild): slop 0.06 -> 0.12
    // (about two semitones), drift 0.04 -> 0.15, a faster drift (4 -> 2.5
    // s), clip drive 1.6 -> 2.5 (more and the clip holds a self-oscillation
    // under -40 dBFS), asymmetry 0.35 -> 0.5.
    cutoff_slop: Feature::new(0.0, 0.12),
    cutoff_drift: Feature::new(0.0, 0.15),
    clip_drive: Feature::new(0.0, 2.5),
    clip_asymmetry: Feature::new(0.6, 0.5),
    resonance_reach: Feature::new(0.0, 1.0),
    drift_secs: 2.5,
};

/// How far below zero the damping reaches at full reach: enough to start
/// an oscillation within a few cycles, small enough that the clip holds it.
const K_NEGATIVE: f64 = 0.05;

/// Filter Chaos's settings for a block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FilterChaos {
    /// Chaos above 0: the filter takes the paths below.
    pub(crate) on: bool,
    pub(crate) slop: f64,
    pub(crate) drift: f64,
    pub(crate) drift_rate: DriftRate,
    /// The SVF's damping, 1/q lowered toward self-oscillation.
    pub(crate) k: f64,
    /// The band-pass state's clip drive per side.
    pub(crate) drive_pos: f64,
    pub(crate) drive_neg: f64,
}

impl FilterChaos {
    /// At Filter Chaos `chaos` and Filter Resonance `resonance` (0..100).
    pub(crate) fn new(chaos: f64, resonance: f64, sample_rate: f64) -> Self {
        let c = if chaos > 0.0 { chaos.min(1.0) } else { 0.0 };
        let k = &FILTER_CALIBRATION;
        let r = (resonance / 100.0).clamp(0.0, 1.0);
        let drive = k.clip_drive.at(c);
        let asym = k.clip_asymmetry.at(c);
        Self {
            on: c > 0.0,
            slop: k.cutoff_slop.at(c),
            drift: k.cutoff_drift.at(c),
            drift_rate: DriftRate::new(k.drift_secs, sample_rate),
            k: 1.0 / filter_q(resonance)
                - k.resonance_reach.at(c) * r.powi(4) * (0.125 + K_NEGATIVE),
            drive_pos: drive * (1.0 + asym),
            drive_neg: drive * (1.0 - asym),
        }
    }

    /// The cutoff's factor for a voice whose note drew `slop` (-1..1) and
    /// whose drift stands at `drift` (spread 1).
    #[inline]
    pub(crate) fn cutoff_factor(&self, slop: f64, drift: f64) -> f64 {
        1.0 + self.slop * slop + self.drift * drift.clamp(-2.5, 2.5)
    }

    /// The band-pass state through the soft clip: x/√(1 + (d·x)²), the
    /// slope 1 at 0 and the ceiling 1/d, each side with its own drive.
    #[inline]
    pub(crate) fn clip(&self, x: f64) -> f64 {
        let d = if x >= 0.0 {
            self.drive_pos
        } else {
            self.drive_neg
        };
        if d <= 0.0 {
            return x;
        }
        x / (1.0 + d * d * x * x).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off at 0; the damping moves continuously with the knob (no step as
    /// it leaves 0), at the top of both below zero; the clip is the
    /// identity off and bounded on.
    #[test]
    fn filter_chaos_moves_continuously_and_bounds_its_clip() {
        let off = FilterChaos::new(0.0, 100.0, 48_000.0);
        assert!(!off.on);
        assert_eq!(off.k, 1.0 / filter_q(100.0));
        assert_eq!(off.clip(3.7), 3.7);
        let tiny = FilterChaos::new(1e-6, 100.0, 48_000.0);
        assert!((tiny.k - off.k).abs() < 1e-5);
        let full = FilterChaos::new(1.0, 100.0, 48_000.0);
        assert!(full.k < 0.0, "self-oscillating damping {}", full.k);
        // Resonance 0 never reaches past zero.
        assert!(FilterChaos::new(1.0, 0.0, 48_000.0).k > 1.0);
        for x in [-100.0, -1.0, 0.0, 0.5, 100.0] {
            assert!(full.clip(x).abs() <= 1.0 / full.drive_neg.min(full.drive_pos) + 1e-9);
        }
        assert!(full.clip(10.0) < -full.clip(-10.0), "lopsided at 1");
    }
}
