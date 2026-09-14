//! Two small, general-purpose delay-based DSP primitives — extracted
//! from `plugins/slimphony_delay/src/dsp.rs` into their own crate the
//! moment a second consumer (`plugins/slimphony_reverb`'s own FDN
//! engine, whose delay lines and modulation LFOs are built from exactly
//! these two things) needed them too, per this project's own "a widget/
//! behavior shared by more than one [plugin] belongs in a shared
//! function, not copy-pasted" convention (`CLAUDE.md`, and `plans/
//! J.StyleGuideAndTips.md` section 7's DSP-crate equivalent). Same
//! "small, focused, no-`std`-surprises DSP crate" shape `crates/biquad`/
//! `crates/mix_law` already established.

/// A circular audio buffer read back with linear-interpolated
/// fractional delay — the one primitive a delay line or a feedback-loop
/// tap is built from, whether that's a single stereo Delay effect's own
/// two lines or one channel of an 8-line FDN reverb.
pub struct DelayLine {
    buffer: Vec<f32>,
    write_pos: usize,
}

impl DelayLine {
    pub fn new(capacity_samples: usize) -> Self {
        Self { buffer: vec![0.0; capacity_samples.max(4)], write_pos: 0 }
    }

    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.write_pos = 0;
    }

    /// The sample `delay_samples` behind the most recent `write` —
    /// linearly interpolated between the two nearest integer taps.
    /// Clamped to this line's own capacity (minus a little headroom for
    /// the interpolation's own lookahead sample) rather than trusting
    /// the caller, so a delay time briefly requesting more than this
    /// line was sized for reads stale-but-valid buffer content instead
    /// of panicking or wrapping into not-yet-written territory.
    pub fn read(&self, delay_samples: f32) -> f32 {
        let len = self.buffer.len() as f32;
        let delay_samples = delay_samples.clamp(0.0, len - 2.0);
        // `rem_euclid` is mathematically guaranteed to land in `[0,
        // len)`, but at large buffer sizes (several thousand samples —
        // routine for a reverb's own tank/early-reflection lines, rare
        // for a short delay effect's) `f32`'s own relative precision
        // occasionally rounds the *true* result (`len` minus a tiny
        // epsilon) up to exactly `len` — caught by a reverb plugin's own
        // long-running tests, which write/read continuously for a full
        // second or more at ~8000+ sample capacities, something no
        // existing delay-effect test ever ran long/large enough to hit.
        // The explicit `.min(len - 1.0)` guarantees `i0` (and therefore
        // `i1`, via its own modulo wrap) always lands in bounds
        // regardless of that rounding, rather than trusting `rem_euclid`
        // alone.
        let read_pos = (self.write_pos as f32 - delay_samples).rem_euclid(len).min(len - 1.0);
        let i0 = read_pos.floor() as usize;
        let frac = read_pos - i0 as f32;
        let i1 = (i0 + 1) % self.buffer.len();
        self.buffer[i0] * (1.0 - frac) + self.buffer[i1] * frac
    }

    pub fn write(&mut self, sample: f32) {
        self.buffer[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % self.buffer.len();
    }

    /// This line's own fixed capacity, in samples — the largest
    /// `delay_samples` `read` can honor before its own clamp kicks in.
    /// Exposed so a caller (an FDN's own modulation depth, say) can size
    /// itself safely against a line it didn't itself construct.
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }
}

/// A plain sine LFO — delay-time modulation (tape-style wow/flutter,
/// or an FDN reverb's own anti-metallic-ringing modulation) and nothing
/// else; `tick` both returns the current sample and advances the phase,
/// matching `biquad::OnePoleSmoother::tick`'s own shape so both read the
/// same way at a `process()` call site.
pub struct Lfo {
    phase: f32,
}

impl Lfo {
    /// `initial_phase_radians` lets multiple LFOs be started out of
    /// phase with each other — e.g. two channels' modulation started 90°
    /// apart for stereo width in the wobble rather than moving in
    /// lockstep, or an FDN's several modulated lines each started at a
    /// different phase so their detuning doesn't all peak at once.
    pub fn new(initial_phase_radians: f32) -> Self {
        Self { phase: initial_phase_radians.rem_euclid(std::f32::consts::TAU) }
    }

    #[inline]
    pub fn tick(&mut self, rate_hz: f32, sample_rate: f32) -> f32 {
        let v = self.phase.sin();
        self.phase = (self.phase + std::f32::consts::TAU * rate_hz / sample_rate).rem_euclid(std::f32::consts::TAU);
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
        // Halfway between the two most recent writes (10.0 then 0.0
        // before it, 1 and 2 samples back respectively) should land
        // exactly on their average.
        assert!((line.read(1.5) - 5.0).abs() < 1e-4);
    }

    #[test]
    fn delay_line_wraps_around_its_own_capacity() {
        let mut line = DelayLine::new(4);
        for i in 0..20 {
            line.write(i as f32);
        }
        // Only the last 4 writes (16, 17, 18, 19) are still in the
        // buffer; asking for anything further back reads old,
        // wrapped-around content, not a panic.
        assert!((line.read(1.0) - 19.0).abs() < 1e-5);
        let _ = line.read(3.9); // must not panic near the capacity edge
    }

    #[test]
    fn read_never_panics_at_large_capacities_over_a_long_continuous_run() {
        // Regression test for a real bug: `rem_euclid` is mathematically
        // guaranteed to land in `[0, len)`, but at large buffer sizes
        // (thousands of samples — routine for a reverb's own tank/
        // early-reflection lines) `f32`'s own relative precision can
        // round the *true* result up to exactly `len`, indexing one
        // past the buffer's own end. Only showed up in a reverb
        // plugin's own tests (long continuous runs, ~8000+ sample
        // capacities) — no existing short-delay-effect test ran long or
        // large enough to hit it before this one was written directly
        // against the primitive itself.
        let capacity = 8216;
        let mut line = DelayLine::new(capacity);
        for i in 0..96_000 {
            line.write((i as f32 * 0.037).sin());
            for delay in [1.0f32, 336.0, 2736.0, capacity as f32 - 2.0, capacity as f32 - 0.001] {
                let v = line.read(delay);
                assert!(v.is_finite(), "read({delay}) at write {i} produced a non-finite value");
            }
        }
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
            assert!((-1.0..=1.0).contains(&v), "a sine LFO should never leave [-1, 1], got {v}");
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
        assert!(saw_a_difference, "two LFOs started 90 degrees apart should visibly diverge while ticking");
    }
}
