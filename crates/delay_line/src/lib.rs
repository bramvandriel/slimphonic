//! Two small delay-based DSP primitives, extracted from the Delay plugin
//! once the Reverb's FDN needed the same delay lines and LFOs.

/// Below this magnitude a written value is flushed to exact `0.0`, the
/// same technique as `biquad`'s `DENORMAL_FLOOR`: a feedback line ringing
/// out passes through the denormal range on its way to zero. Applied in
/// `write`, so every consumer is protected without remembering to flush
/// its own feedback state.
const DENORMAL_FLOOR: f32 = 1e-15;

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        x
    }
}

/// A circular buffer read back with linear-interpolated fractional delay:
/// the primitive behind a delay effect's lines and an FDN's channels.
pub struct DelayLine {
    buffer: Vec<f32>,
    write_pos: usize,
}

impl DelayLine {
    pub fn new(capacity_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; capacity_samples.max(4)],
            write_pos: 0,
        }
    }

    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.write_pos = 0;
    }

    /// The sample `delay_samples` behind the most recent write, linearly
    /// interpolated; clamped to the capacity (minus interpolation
    /// headroom), so a too-long request reads stale-but-valid content.
    pub fn read(&self, delay_samples: f32) -> f32 {
        let len = self.buffer.len() as f32;
        let delay_samples = delay_samples.clamp(0.0, len - 2.0);
        // `rem_euclid` lands in `[0, len)` mathematically, but at several
        // thousand samples `f32` occasionally rounds the true result up to
        // exactly `len` (caught by the reverb's long-running tests). The
        // explicit `.min(len - 1.0)` keeps `i0`/`i1` in bounds.
        let read_pos = (self.write_pos as f32 - delay_samples)
            .rem_euclid(len)
            .min(len - 1.0);
        let i0 = read_pos.floor() as usize;
        let frac = read_pos - i0 as f32;
        let i1 = (i0 + 1) % self.buffer.len();
        self.buffer[i0] * (1.0 - frac) + self.buffer[i1] * frac
    }

    pub fn write(&mut self, sample: f32) {
        self.buffer[self.write_pos] = flush_denormal(sample);
        self.write_pos = (self.write_pos + 1) % self.buffer.len();
    }

    /// The fixed capacity in samples, so a caller can size modulation
    /// depth against a line it didn't construct.
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }
}

/// A plain sine LFO for delay-time modulation; `tick` returns the
/// current sample and advances the phase.
pub struct Lfo {
    phase: f32,
}

impl Lfo {
    /// `initial_phase_radians` lets several LFOs start out of phase (two
    /// channels 90° apart, an FDN's lines spread out).
    pub fn new(initial_phase_radians: f32) -> Self {
        Self {
            phase: initial_phase_radians.rem_euclid(std::f32::consts::TAU),
        }
    }

    #[inline]
    pub fn tick(&mut self, rate_hz: f32, sample_rate: f32) -> f32 {
        let v = self.phase.sin();
        self.phase = (self.phase + std::f32::consts::TAU * rate_hz / sample_rate)
            .rem_euclid(std::f32::consts::TAU);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_line_reads_back_an_exact_integer_delay() {
        let mut line = DelayLine::new(16);
        for i in 0..16 {
            line.write(i as f32);
        }
        // The most recent write (15.0) is 1 sample behind the write
        // cursor; the one before that (14.0) is 2 samples behind, etc.
        assert!((line.read(1.0) - 15.0).abs() < 1e-5);
        assert!((line.read(2.0) - 14.0).abs() < 1e-5);
    }

    #[test]
    fn delay_line_interpolates_fractional_delays_linearly() {
        let mut line = DelayLine::new(16);
        line.write(0.0);
        line.write(10.0);
        // Halfway between the two most recent writes reads their average.
        assert!((line.read(1.5) - 5.0).abs() < 1e-4);
    }

    #[test]
    fn delay_line_wraps_around_its_own_capacity() {
        let mut line = DelayLine::new(4);
        for i in 0..20 {
            line.write(i as f32);
        }
        // Only the last 4 writes remain; further back reads wrapped
        // content, not a panic.
        assert!((line.read(1.0) - 19.0).abs() < 1e-5);
        let _ = line.read(3.9); // must not panic near the capacity edge
    }

    #[test]
    fn read_never_panics_at_large_capacities_over_a_long_continuous_run() {
        // `rem_euclid` can round up to exactly `len` at large capacities,
        // indexing one past the end; only the reverb's tests ran long
        // enough to hit it.
        let capacity = 8216;
        let mut line = DelayLine::new(capacity);
        for i in 0..96_000 {
            line.write((i as f32 * 0.037).sin());
            for delay in [
                1.0f32,
                336.0,
                2736.0,
                capacity as f32 - 2.0,
                capacity as f32 - 0.001,
            ] {
                let v = line.read(delay);
                assert!(
                    v.is_finite(),
                    "read({delay}) at write {i} produced a non-finite value"
                );
            }
        }
    }

    #[test]
    fn write_flushes_a_below_floor_value_to_exact_zero() {
        // A value already far below the denormal floor, the magnitude a
        // ringing-out feedback loop reaches on its way to zero.
        let mut line = DelayLine::new(4);
        line.write(1e-20);
        assert_eq!(line.read(1.0), 0.0, "a value below the denormal floor should have been flushed to exact zero, not stored as a denormal");
    }

    #[test]
    fn a_decaying_feedback_loop_through_the_line_settles_to_exact_zero() {
        // The shape a feedback line uses: read, scale by feedback < 1,
        // write back, until well past where a denormal would linger.
        let mut line = DelayLine::new(4);
        line.write(1.0);
        for _ in 0..500 {
            let fed_back = line.read(1.0) * 0.5;
            line.write(fed_back);
        }
        assert_eq!(line.read(1.0), 0.0, "a feedback loop built on DelayLine should settle to exact zero, not linger as a denormal");
    }

    #[test]
    fn lfo_produces_a_correct_frequency() {
        // One full cycle of a 1Hz LFO at a 100Hz sample rate should
        // return to (near) its starting value after exactly 100 ticks.
        let mut lfo = Lfo::new(0.0);
        let first = lfo.tick(1.0, 100.0);
        for _ in 0..99 {
            lfo.tick(1.0, 100.0);
        }
        let after_one_cycle = lfo.tick(1.0, 100.0);
        assert!((first - after_one_cycle).abs() < 1e-3, "expected the LFO to return to ~its starting value after one full cycle: {first} vs {after_one_cycle}");
    }

    #[test]
    fn lfo_stays_within_its_own_amplitude() {
        let mut lfo = Lfo::new(0.7);
        for _ in 0..10_000 {
            let v = lfo.tick(3.3, 48_000.0);
            assert!(
                (-1.0..=1.0).contains(&v),
                "a sine LFO should never leave [-1, 1], got {v}"
            );
        }
    }

    #[test]
    fn two_lfos_offset_at_construction_stay_out_of_phase() {
        let mut lfo_a = Lfo::new(0.0);
        let mut lfo_b = Lfo::new(std::f32::consts::FRAC_PI_2);
        let mut saw_a_difference = false;
        for _ in 0..50 {
            let a = lfo_a.tick(2.0, 48_000.0);
            let b = lfo_b.tick(2.0, 48_000.0);
            if (a - b).abs() > 0.05 {
                saw_a_difference = true;
            }
        }
        assert!(
            saw_a_difference,
            "two LFOs started 90 degrees apart should visibly diverge while ticking"
        );
    }
}
