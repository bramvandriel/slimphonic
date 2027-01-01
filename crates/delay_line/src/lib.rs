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

/// Sum of squares of `x` in `f64`, four partial sums at a time.
fn squares(x: &[f32]) -> f64 {
    let mut acc = [0.0f64; 4];
    let (chunks, rest) = x.as_chunks::<4>();
    for c in chunks {
        for (a, v) in acc.iter_mut().zip(c) {
            let v = *v as f64;
            *a += v * v;
        }
    }
    let rest: f64 = rest.iter().map(|v| (*v as f64).powi(2)).sum();
    (acc[0] + acc[1]) + (acc[2] + acc[3]) + rest
}

/// A circular buffer read back with linear-interpolated fractional delay:
/// the primitive behind a delay effect's lines and an FDN's channels.
pub struct DelayLine {
    buffer: Vec<f32>,
    write_pos: usize,
    /// Writes since the last `reset`: a read further back is 0, so a reset costs no memset
    /// (hosts reset on the audio thread, and a long delay's lines are megabytes).
    written: usize,
}

impl DelayLine {
    pub fn new(capacity_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; capacity_samples.max(4)],
            write_pos: 0,
            written: 0,
        }
    }

    pub fn reset(&mut self) {
        self.write_pos = 0;
        self.written = 0;
    }

    /// The sample `delay_samples` behind the most recent write, linearly
    /// interpolated between the two whole delays around it. The range is
    /// `1..=capacity - 2` like `read_int` (`1` = the most recent write): a
    /// shorter request would blend in a slot not yet written, a longer one
    /// reads stale-but-valid content. The split is in integers so the
    /// fraction stays exact however far the write cursor has run.
    pub fn read(&self, delay_samples: f32) -> f32 {
        // `max` then `min` (not `clamp`) so a NaN lands on 1.0.
        let d = delay_samples.max(1.0).min((self.buffer.len() - 2) as f32);
        let whole = d as usize;
        let frac = d - whole as f32;
        self.read_int(whole) * (1.0 - frac) + self.read_int(whole + 1) * frac
    }

    /// The sample exactly `delay_samples` writes back (`1` = the most
    /// recent write), without interpolation: a waveguide whose loop is
    /// tuned by an allpass needs integer taps only, and skips `read`'s
    /// float index arithmetic. Clamped to the capacity like `read`.
    pub fn read_int(&self, delay_samples: usize) -> f32 {
        let len = self.buffer.len();
        let delay = delay_samples.clamp(1, len);
        if delay > self.written {
            return 0.0;
        }
        // write_pos < len and delay in 1..=len, so one conditional wrap is
        // enough: `%` costs an integer division on every tap, and a
        // waveguide reads several taps per sample.
        let i = self.write_pos + len - delay;
        self.buffer[if i >= len { i - len } else { i }]
    }

    /// Fractional delay by third-order (4-point) Lagrange interpolation.
    /// Unlike `read`'s linear interpolation its magnitude response barely
    /// depends on the fractional part, so a delay that glides (a coupling
    /// segment being dragged) doesn't also sweep a lowpass. The 4 points
    /// straddle the target, so below 2 samples (where the newest point
    /// would be the not-yet-written sample) it falls back to linear.
    /// Clamped to the capacity minus the interpolation headroom.
    pub fn read_lagrange3(&self, delay_samples: f32) -> f32 {
        let len = self.buffer.len();
        let max = (len - 3) as f32;
        // `max` then `min` (not `clamp`) so a NaN lands on 1.0; a NaN would
        // floor to index 0 and underflow `i - 1` below.
        let d = delay_samples.max(1.0).min(max);
        if d < 2.0 {
            let f = d - 1.0;
            return self.read_int(1) * (1.0 - f) + self.read_int(2) * f;
        }
        let i = d.floor() as usize;
        let f = d - i as f32;
        // Points at delays i-1, i, i+1, i+2 (offsets -1..2 from i).
        let hm1 = -f * (f - 1.0) * (f - 2.0) / 6.0;
        let h0 = (f + 1.0) * (f - 1.0) * (f - 2.0) / 2.0;
        let h1 = -(f + 1.0) * f * (f - 2.0) / 2.0;
        let h2 = (f + 1.0) * f * (f - 1.0) / 6.0;
        hm1 * self.read_int(i - 1)
            + h0 * self.read_int(i)
            + h1 * self.read_int(i + 1)
            + h2 * self.read_int(i + 2)
    }

    /// Sum of squares of the `len` most recent writes, in `f64`: the
    /// stored energy of a waveguide section of that length (times its
    /// impedance and time step), for passivity checks.
    pub fn sum_of_squares(&self, len: usize) -> f64 {
        let len = len.min(self.buffer.len()).min(self.written);
        let w = self.write_pos;
        // The newest `len` writes: one contiguous run, or two across the
        // wrap. Four accumulators break the add chain's latency.
        let (head, tail) = if len <= w {
            (&self.buffer[w - len..w], &[][..])
        } else {
            let wrapped = len - w;
            (
                &self.buffer[..w],
                &self.buffer[self.buffer.len() - wrapped..],
            )
        };
        squares(head) + squares(tail)
    }

    pub fn write(&mut self, sample: f32) {
        self.buffer[self.write_pos] = flush_denormal(sample);
        self.write_pos += 1;
        if self.write_pos == self.buffer.len() {
            self.write_pos = 0;
        }
        self.written += 1;
    }

    /// The fixed capacity in samples, so a caller can size modulation
    /// depth against a line it didn't construct.
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }
}

/// A first-order allpass `H(z) = (a + z^-1) / (1 + a z^-1)`, the
/// standard way to tune a waveguide loop to a fractional length (and, in
/// a chain, to add stiffness dispersion). Realised as `y = a x + s`,
/// `s' = x - a y`: that form is lossless with the storage function
/// [`FirstOrderAllpass::storage`], so a passivity check can account for
/// the energy it holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct FirstOrderAllpass {
    a: f32,
    s: f32,
}

impl FirstOrderAllpass {
    /// `a` is clamped to `(-0.999, 0.999)` so the filter stays stable.
    pub fn new(a: f32) -> Self {
        Self {
            a: a.clamp(-0.999, 0.999),
            s: 0.0,
        }
    }

    /// Phase delay in samples of the allpass with coefficient `a` at
    /// `omega` (radians per sample, `0 < omega < pi`).
    pub fn phase_delay(a: f64, omega: f64) -> f64 {
        // arg H = -omega + 2 atan(a sin w / (1 + a cos w)) ... written
        // directly as the phase of the numerator minus the denominator.
        let (s, c) = omega.sin_cos();
        let num = f64::atan2(-s, a + c);
        let den = f64::atan2(-a * s, 1.0 + a * c);
        let phase = num - den;
        -phase / omega
    }

    /// d(phase delay)/da at `omega`, for Newton's method.
    fn phase_delay_slope(a: f64, omega: f64) -> f64 {
        let (s, c) = omega.sin_cos();
        let d_num = s / ((a + c).powi(2) + s * s);
        let d_den = -s / ((1.0 + a * c).powi(2) + (a * s).powi(2));
        -(d_num - d_den) / omega
    }

    /// The coefficient whose phase delay at `omega` is `delay` samples:
    /// Thiran's low-frequency estimate `a = (1 - D) / (1 + D)`, polished
    /// by a few Newton steps (phase delay falls monotonically as `a`
    /// rises). A handful of transcendental calls, cheap enough to retune
    /// a held note. `delay` is clamped to what `a` in `(-0.999, 0.999)`
    /// can reach.
    pub fn coefficient_for_phase_delay(delay: f64, omega: f64) -> f64 {
        const LIMIT: f64 = 0.999;
        let lo_delay = Self::phase_delay(LIMIT, omega);
        let hi_delay = Self::phase_delay(-LIMIT, omega);
        let delay = delay.clamp(lo_delay, hi_delay);
        let mut a = ((1.0 - delay) / (1.0 + delay)).clamp(-LIMIT, LIMIT);
        let (mut lo, mut hi) = (-LIMIT, LIMIT);
        for _ in 0..8 {
            let err = Self::phase_delay(a, omega) - delay;
            if err.abs() < 1e-12 {
                break;
            }
            // Delay too long -> a must rise.
            if err > 0.0 {
                lo = a;
            } else {
                hi = a;
            }
            let slope = Self::phase_delay_slope(a, omega);
            let next = a - err / slope;
            a = if next > lo && next < hi && slope < 0.0 {
                next
            } else {
                0.5 * (lo + hi)
            };
        }
        a
    }

    /// Changes the coefficient keeping the state (a held note's retune).
    /// The storage function's weight changes with `a`; a passivity check
    /// accounts for the difference.
    pub fn set_coefficient(&mut self, a: f32) {
        self.a = a.clamp(-0.999, 0.999);
    }

    pub fn coefficient(&self) -> f32 {
        self.a
    }

    pub fn reset(&mut self) {
        self.s = 0.0;
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let y = self.a * x + self.s;
        self.s = flush_denormal(x - self.a * y);
        y
    }

    /// Stored energy `s^2 / (1 - a^2)`, in the signal's squared units:
    /// with it, `x^2 - y^2` equals the change in storage exactly.
    pub fn storage(&self) -> f64 {
        let a = self.a as f64;
        let s = self.s as f64;
        s * s / (1.0 - a * a)
    }
}

/// A Schroeder all-pass section, `y[n] = -g x[n] + x[n-D] + g y[n-D]`:
/// exactly flat in magnitude at every frequency (for `|g| < 1`), so it
/// smears a repeat's transient without boosting or ringing any band.
/// Stored in the one-buffer form `w[n] = x[n] + g w[n-D]`,
/// `y[n] = -g w[n] + w[n-D]`.
pub struct SchroederAllpass {
    buffer: Vec<f32>,
    index: usize,
}

impl SchroederAllpass {
    pub fn new(length_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; length_samples.max(1)],
            index: 0,
        }
    }

    pub fn process(&mut self, input: f32, g: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let w = input + g * delayed;
        self.buffer[self.index] = w;
        self.index = (self.index + 1) % self.buffer.len();
        delayed - g * w
    }

    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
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

    /// Moves the phase on by `frames` ticks at once: a plugin the host let
    /// sleep catching its LFO up on the time it slept.
    pub fn advance(&mut self, frames: u64, rate_hz: f32, sample_rate: f32) {
        if sample_rate <= 0.0 || !rate_hz.is_finite() {
            return;
        }
        let tau = std::f64::consts::TAU;
        let step = tau * rate_hz as f64 / sample_rate as f64;
        self.phase = (self.phase as f64 + step * frames as f64).rem_euclid(tau) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `advance` lands where the phase is after that many ticks' time
    /// (exactly, where a second of `f32` ticks drifts by about 1e-2).
    #[test]
    fn an_lfo_advanced_at_once_lands_on_the_phase_of_that_time() {
        let (mut ticked, mut advanced) = (Lfo::new(1.0), Lfo::new(1.0));
        for _ in 0..48_000 {
            ticked.tick(0.35, 48_000.0);
        }
        advanced.advance(48_000, 0.35, 48_000.0);
        let exact = (1.0 + std::f64::consts::TAU * 0.35).sin() as f32;
        assert!((advanced.tick(0.35, 48_000.0) - exact).abs() < 1e-5);
        assert!((ticked.tick(0.35, 48_000.0) - exact).abs() < 2e-2);
    }

    /// `read_int` and `sum_of_squares` agree with a plain modulo walk
    /// at every write position, across the wrap.
    #[test]
    fn integer_taps_and_sum_of_squares_across_the_wrap() {
        let mut line = DelayLine::new(7);
        let mut history = Vec::new();
        for n in 0..40 {
            let x = (n as f32 * 0.37).sin() + 0.1;
            line.write(x);
            history.push(x);
            for d in 1..=7usize.min(history.len()) {
                assert_eq!(line.read_int(d), history[history.len() - d], "{n} {d}");
            }
            for len in 0..=7usize.min(history.len()) {
                let naive: f64 = history[history.len() - len..]
                    .iter()
                    .map(|v| (*v as f64).powi(2))
                    .sum();
                assert!(
                    (line.sum_of_squares(len) - naive).abs() < 1e-12,
                    "{n} {len}"
                );
            }
        }
    }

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
    fn read_after_a_wrap_to_slot_zero_reads_slot_zero() {
        let mut line = DelayLine::new(48000);
        for i in 0..10 {
            line.write(i as f32 + 1.0);
        }
        // 10.001 back from the cursor is just before the first write (1.0).
        assert!((line.read(10.001) - 1.0).abs() < 1e-2);
    }

    #[test]
    fn read_equals_exact_linear_interpolation_across_laps_of_a_long_line() {
        let len = 70_000;
        let mut line = DelayLine::new(len);
        // A sawtooth of period 256 and slope 0.5, so every value stays under 128 and f32 holds
        // it to 1e-5; 1e-4 is far under the 0.002 a 1/256-sample fraction error makes at that slope.
        let saw = |k: usize| (k % 256) as f64 * 0.5;
        let delays = [
            1.0f32, 1.25, 2.5, 100.1, 1234.567, 40_000.3, 69_990.75, 69_998.0,
        ];
        for n in 0..(3 * len + 500) {
            line.write(saw(n) as f32);
            if n < len {
                continue;
            }
            for &d in &delays {
                let whole = d as usize;
                let frac = d as f64 - whole as f64;
                // The write `n` is delay 1; delay `whole` is write `n + 1 - whole`.
                let exact = saw(n + 1 - whole) * (1.0 - frac) + saw(n - whole) * frac;
                let got = line.read(d) as f64;
                assert!(
                    (got - exact).abs() <= 1e-4,
                    "read({d}) at write {n}: {got} vs {exact}"
                );
            }
        }
    }

    #[test]
    fn read_clamps_both_ends_of_its_range_to_written_samples() {
        let mut line = DelayLine::new(16);
        for i in 0..16 {
            line.write(i as f32);
        }
        assert_eq!(line.read(0.0), 15.0);
        assert_eq!(line.read(-3.0), 15.0);
        assert_eq!(line.read(14.0), 2.0);
        assert_eq!(line.read(1000.0), 2.0);
        assert_eq!(line.read(f32::NAN), 15.0);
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
    fn a_reset_line_reads_as_a_new_one() {
        let mut used = DelayLine::new(16);
        for _ in 0..40 {
            used.write(1.0);
        }
        used.reset();
        let mut new = DelayLine::new(16);
        for i in 0..24 {
            for delay in 1..=16 {
                assert_eq!(used.read_int(delay), new.read_int(delay), "{i}, {delay}");
            }
            assert_eq!(used.sum_of_squares(16), new.sum_of_squares(16), "{i}");
            used.write(i as f32);
            new.write(i as f32);
        }
    }

    #[test]
    fn read_int_matches_read_at_integer_delays() {
        let mut line = DelayLine::new(32);
        for i in 0..50 {
            line.write((i as f32 * 0.3).sin());
        }
        for d in 1..30 {
            assert_eq!(line.read_int(d), line.read(d as f32));
        }
    }

    #[test]
    fn lagrange3_is_exact_on_a_cubic_and_at_integer_delays() {
        // Lagrange-3 reproduces any cubic exactly, so reading a cubic
        // ramp at a fractional delay must land on the cubic itself.
        let mut line = DelayLine::new(64);
        let f = |t: f32| 0.001 * t * t * t - 0.02 * t * t + 0.3 * t;
        for i in 0..40 {
            line.write(f(i as f32));
        }
        let newest = 39.0f32;
        for &d in &[2.0f32, 2.25, 3.5, 7.75, 20.1] {
            let expected = f(newest + 1.0 - d);
            let got = line.read_lagrange3(d);
            assert!(
                (got - expected).abs() < 1e-3,
                "delay {d}: {got} vs {expected}"
            );
        }
        assert_eq!(line.read_lagrange3(5.0), line.read_int(5));
        // A NaN delay reads as the minimum delay instead of underflowing.
        assert_eq!(line.read_lagrange3(f32::NAN), line.read_lagrange3(1.0));
    }

    #[test]
    fn allpass_hits_its_requested_phase_delay_and_keeps_unit_gain() {
        let omega = 2.0 * std::f64::consts::PI * 440.0 / 48_000.0;
        for &delay in &[0.05f64, 0.6, 1.0, 1.4, 2.2, 5.0, 40.0] {
            let a = FirstOrderAllpass::coefficient_for_phase_delay(delay, omega);
            let got = FirstOrderAllpass::phase_delay(a, omega);
            assert!((got - delay).abs() < 1e-9, "{delay}: {got}");
        }
        // Energy balance: input energy minus output energy equals the
        // change in stored energy, sample by sample.
        let mut ap = FirstOrderAllpass::new(-0.4);
        let mut stored = ap.storage();
        for i in 0..200 {
            let x = if i < 20 { (i as f32 * 0.7).sin() } else { 0.0 };
            let y = ap.tick(x);
            let now = ap.storage();
            let balance = (x as f64).powi(2) - (y as f64).powi(2) - (now - stored);
            assert!(balance.abs() < 1e-5, "sample {i}: {balance}");
            stored = now;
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
