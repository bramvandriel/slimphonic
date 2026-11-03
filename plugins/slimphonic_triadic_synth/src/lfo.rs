//! The synth's one LFO type: a cursor running through a shape. The LFO ->
//! Voice (vibrato, filter, tremolo) is one global cursor; the LFO -> Osc's
//! cursors are built on the same type. Its shapes are the oscillators' own
//! clean functions (`chaos_osc::basic`, Chaos 0: at LFO rates analog
//! character cannot be heard), so no second waveform table exists; the
//! two noise shapes hash the cycle number with the oscillators' Noise hash.

use chaos_osc::basic::{hash_bipolar, smooth_noise, waveform_sample, BasicWave};

/// What an LFO cursor plays. Sine, Triangle and Saw rise through 0 at
/// phase 0; Square is mid-step there (the oscillators' PolyBLEP), high
/// for the first half cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LfoShape {
    Sine,
    Triangle,
    Saw,
    Square,
    /// One random value held through each cycle.
    SampleHold,
    /// Random values joined smoothly cycle to cycle (value noise).
    SmoothNoise,
}

/// A position on an LFO: the phase through the current cycle and how many
/// cycles have passed (the noise shapes' key), plus a salt that gives a
/// cursor its own noise values.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LfoCursor {
    phase: f64,
    cycle: u64,
    salt: u64,
}

impl LfoCursor {
    /// At phase 0 of cycle 0, its noise values keyed by `salt`.
    pub(crate) fn new(salt: u64) -> Self {
        Self {
            phase: 0.0,
            cycle: 0,
            salt,
        }
    }

    /// Moves on by `step` cycles (any size: a sleep's catch-up may cross
    /// many cycles at once).
    #[inline]
    pub(crate) fn advance(&mut self, step: f64) {
        self.phase += step;
        if self.phase >= 1.0 {
            let whole = self.phase.floor();
            self.phase -= whole;
            self.cycle = self.cycle.wrapping_add(whole as u64);
        }
    }

    /// The value of `shape` here, in [-1, 1]. `dt` is the cursor's step
    /// per evaluation: the oscillators' PolyBLEP softens a Saw's or a
    /// Square's jump over one step, so a stepped LFO does not click.
    #[inline]
    pub(crate) fn value(&self, shape: LfoShape, dt: f64) -> f64 {
        let key = self.cycle.wrapping_add(self.salt);
        let v = match shape {
            LfoShape::Sine => waveform_sample(BasicWave::Sine, self.phase, dt),
            LfoShape::Triangle => waveform_sample(BasicWave::Triangle, self.phase, dt),
            LfoShape::Saw => waveform_sample(BasicWave::Saw, self.phase, dt),
            LfoShape::Square => waveform_sample(BasicWave::Block, self.phase, dt),
            LfoShape::SampleHold => hash_bipolar(key),
            LfoShape::SmoothNoise => smooth_noise(key, self.phase),
        };
        v as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [LfoShape; 6] = [
        LfoShape::Sine,
        LfoShape::Triangle,
        LfoShape::Saw,
        LfoShape::Square,
        LfoShape::SampleHold,
        LfoShape::SmoothNoise,
    ];

    /// A cursor stepped `n` times by `step`, its values of `shape`.
    fn run(shape: LfoShape, step: f64, n: usize) -> Vec<f64> {
        let mut c = LfoCursor::new(7);
        (0..n)
            .map(|_| {
                let v = c.value(shape, step);
                c.advance(step);
                v
            })
            .collect()
    }

    #[test]
    fn every_shape_stays_in_range() {
        for shape in ALL {
            for v in run(shape, 0.003, 10_000) {
                assert!((-1.0..=1.0).contains(&v), "{shape:?}: {v}");
            }
        }
    }

    #[test]
    fn sample_and_hold_holds_one_value_per_cycle_and_changes_between() {
        let step = 0.01;
        let v = run(LfoShape::SampleHold, step, 1000);
        for cycle in v.chunks(100) {
            assert!(cycle.iter().all(|&x| x == cycle[0]));
        }
        assert!(v
            .chunks(100)
            .zip(v.chunks(100).skip(1))
            .any(|(a, b)| a[0] != b[0]));
    }

    #[test]
    fn smooth_noise_is_continuous_across_cycle_edges() {
        let step = 0.001;
        let v = run(LfoShape::SmoothNoise, step, 20_000);
        let biggest = v
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max);
        // A smoothstep's steepest slope is 1.5 per cycle times a jump of at
        // most 2: no step anywhere bigger than that over one `step`.
        assert!(biggest <= 3.0 * step + 1e-6, "jumped {biggest}");
    }

    #[test]
    fn a_long_step_crosses_cycles_like_many_short_ones() {
        let mut one = LfoCursor::new(3);
        one.advance(1234.25);
        let mut many = LfoCursor::new(3);
        for _ in 0..4937 {
            many.advance(0.25);
        }
        assert_eq!(one.cycle, many.cycle);
        assert!((one.phase - many.phase).abs() < 1e-9);
        assert_eq!(
            one.value(LfoShape::SampleHold, 0.25),
            many.value(LfoShape::SampleHold, 0.25)
        );
    }

    #[test]
    fn the_salt_gives_a_cursor_its_own_noise() {
        let a = LfoCursor::new(1).value(LfoShape::SampleHold, 0.01);
        let b = LfoCursor::new(2).value(LfoShape::SampleHold, 0.01);
        assert_ne!(a, b);
    }
}
