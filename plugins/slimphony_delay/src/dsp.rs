//! Pure DSP building blocks this plugin's `process()` is built from —
//! no CLAP/FFI dependency at all, verified standalone by this module's
//! own tests before any host-facing wiring touches them, the same
//! phasing convention `crates/resampling`/`crates/biquad` themselves
//! follow.

/// A circular audio buffer read back with linear-interpolated
/// fractional delay — the one primitive both channels' delay lines are
/// built from.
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
        let read_pos = (self.write_pos as f32 - delay_samples).rem_euclid(len);
        let i0 = read_pos.floor() as usize;
        let frac = read_pos - i0 as f32;
        let i1 = (i0 + 1) % self.buffer.len();
        self.buffer[i0] * (1.0 - frac) + self.buffer[i1] * frac
    }

    pub fn write(&mut self, sample: f32) {
        self.buffer[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % self.buffer.len();
    }
}

/// A single Freeverb-style allpass section — transcribed from `plugins/
/// slimphony_reverb/reverb.c`'s own `Allpass`/`allpass_process` (the
/// same structure, just carried over to Rust). "Allpass" by
/// convention/heritage rather than exactly by the textbook definition:
/// unlike a canonical allpass (whose numerator/denominator coefficients
/// mirror each other for a mathematically exact flat magnitude
/// response), this structure's `-input`/`+delayed` combination doesn't
/// quite satisfy that — it's stable (`feedback < 1` bounds the impulse
/// response to converge geometrically, standard BIBO stability), and
/// smears a signal's phase over time the way a real allpass does (which
/// is what turns a single hard repeat into something softer/more
/// diffuse — the actual property [`Diffuser`] wants), just without an
/// exactly-unity magnitude response at every frequency. `feedback` is a
/// per-call parameter here (reverb.c fixes it at a constant 0.5 for its
/// own two internal stages) so [`Diffuser`] can reuse that same
/// proven-stable value without hard-coding it twice.
struct Allpass {
    buffer: Vec<f32>,
    index: usize,
}

impl Allpass {
    fn new(length_samples: usize) -> Self {
        Self { buffer: vec![0.0; length_samples.max(1)], index: 0 }
    }

    fn process(&mut self, input: f32, feedback: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let output = -input + delayed;
        self.buffer[self.index] = input + delayed * feedback;
        self.index = (self.index + 1) % self.buffer.len();
        output
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
    }
}

/// The fixed allpass feedback coefficient both `Diffuser` stages use —
/// the same "standard, always-stable" value `reverb.c` itself picked,
/// carried over rather than re-derived (see `Allpass`'s own doc
/// comment for why it isn't user-adjustable here either).
const DIFFUSER_ALLPASS_FEEDBACK: f32 = 0.5;

/// Two cascaded [`Allpass`] stages — this plugin's own "Diffusion"
/// control's DSP: `process` blends between the dry input (Diffusion at
/// 0%) and the fully-smeared cascade output (100%), so the knob reads
/// as a smooth amount rather than an on/off switch. Tap lengths chosen
/// (same reasoning as `reverb.c`'s own choice of its 4 comb/2 allpass
/// lengths) to be mutually prime-ish at the 44.1kHz reference rate so
/// the two stages' own periodicities don't reinforce each other into an
/// audible resonance; scaled to the real sample rate at construction so
/// the character stays the same regardless of device rate.
pub struct Diffuser {
    stage1: Allpass,
    stage2: Allpass,
}

impl Diffuser {
    pub fn new(sample_rate: f32) -> Self {
        let scale = sample_rate / 44_100.0;
        Self { stage1: Allpass::new(((113.0 * scale) as usize).max(1)), stage2: Allpass::new(((191.0 * scale) as usize).max(1)) }
    }

    pub fn process(&mut self, input: f32, amount: f32) -> f32 {
        let diffused = self.stage2.process(self.stage1.process(input, DIFFUSER_ALLPASS_FEEDBACK), DIFFUSER_ALLPASS_FEEDBACK);
        let amount = amount.clamp(0.0, 1.0);
        input * (1.0 - amount) + diffused * amount
    }

    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
    }
}

/// The highest pre-gain [`soft_clip`] ever drives its internal `tanh`
/// with (at `drive == 1.0`) — high enough to sound obviously, warmly
/// saturated at full tilt without folding back on itself the way an
/// unbounded pre-gain eventually would.
const MAX_DRIVE_PRE_GAIN: f32 = 6.0;

/// Feedback-path saturation: a `tanh` soft clip, pre-gained by `drive`
/// (`0.0..=1.0`, this plugin's own Drive param normalized). Deliberately
/// **not** normalized back down by `tanh(pre_gain)` — an earlier version
/// of this function did that (to keep a full-scale input peaking at
/// unity regardless of drive), but that division is exactly what broke
/// the hard ceiling: at low-but-nonzero `pre_gain`, `1/tanh(pre_gain)`
/// itself runs well above 1.0 (e.g. ~1.31 for `pre_gain` just above
/// 1.0), so the "normalized" output could exceed unity for an
/// already-hot input — caught by this module's own tests, not
/// discovered live. Plain `tanh(x * pre_gain)` has no such reintroduced
/// gain: its range is exactly `[-1, 1]` for every `pre_gain > 0`,
/// full stop, which is what actually keeps a feedback loop built on
/// this self-limiting rather than able to run away, even before
/// `feedback` itself (always `< 1.0` — see `MAX_FEEDBACK`) does its own
/// part. The tradeoff is that even a "just barely driven" signal is
/// audibly compressed now rather than passed through near-unchanged —
/// correct, expected saturator behavior (real analog saturation isn't
/// loudness-matched across its own drive range either), not a
/// regression. Exactly `drive <= 0.0` is still a literal bypass, so a
/// user who wants zero coloring at all still gets it.
#[inline]
pub fn soft_clip(x: f32, drive: f32) -> f32 {
    if drive <= 0.0 {
        return x;
    }
    let pre_gain = 1.0 + drive.clamp(0.0, 1.0) * (MAX_DRIVE_PRE_GAIN - 1.0);
    (x * pre_gain).tanh()
}

/// A plain sine LFO — delay-time modulation (tape-style wow/flutter)
/// and nothing else; `tick` both returns the current sample and
/// advances the phase, matching `biquad::OnePoleSmoother::tick`'s own
/// shape so both read the same way at a `process()` call site.
pub struct Lfo {
    phase: f32,
}

impl Lfo {
    /// `initial_phase_radians` lets two LFOs be started out of phase
    /// with each other (this plugin's own L/R channels are started 90°
    /// apart — see `PluginInstance::new` — for a subtle stereo width to
    /// the modulation rather than both channels wobbling in lockstep).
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
    fn diffuser_at_zero_amount_is_a_clean_passthrough() {
        let mut d = Diffuser::new(44_100.0);
        for i in 0..500 {
            let x = (i as f32 * 0.037).sin();
            assert!((d.process(x, 0.0) - x).abs() < 1e-5, "0% diffusion should pass the input through unchanged, sample {i}");
        }
    }

    #[test]
    fn diffuser_at_full_amount_settles_and_does_not_diverge() {
        // This cascade (transcribed from `plugins/slimphony_reverb`'s
        // own Freeverb-style allpass, not a textbook-exact allpass — see
        // `Allpass`'s own doc comment) is stable (BIBO: `feedback < 1`
        // guarantees the impulse response converges geometrically) but
        // its magnitude response isn't perfectly flat at every
        // frequency, so a steady tone can genuinely settle at *some*
        // fixed gain other than exactly 1.0 — that's expected, not a
        // bug. What a bug *would* look like is that settled level
        // itself creeping up over time. With `feedback = 0.5` and tap
        // lengths of 113/191 samples, full settling takes on the order
        // of several thousand samples (each tap's own contribution
        // decays as `0.5^k`, not instantly) — so this compares two
        // equal-length windows taken *after* a long settling run,
        // rather than an "early" window that would still be mid-
        // transient and make a settled-but-elevated steady state look
        // like ongoing growth.
        let mut d = Diffuser::new(44_100.0);
        let tone = |i: i32| (i as f32 * 0.037).sin();
        for i in 0..20_000 {
            d.process(tone(i), 1.0);
        }
        let mut window_peak = |range: std::ops::Range<i32>| range.map(|i| d.process(tone(i), 1.0).abs()).fold(0.0f32, f32::max);
        let settled_peak_a = window_peak(20_000..25_000);
        let settled_peak_b = window_peak(25_000..30_000);
        assert!(settled_peak_a.is_finite() && settled_peak_b.is_finite(), "diffuser output should never become non-finite");
        assert!(
            (settled_peak_b - settled_peak_a).abs() <= 0.05,
            "two equal-length windows well after settling should read the same steady-state peak if this is actually stable, not still growing: {settled_peak_a} vs {settled_peak_b}"
        );
    }

    #[test]
    fn soft_clip_is_a_passthrough_at_zero_drive() {
        for x in [-1.0f32, -0.3, 0.0, 0.3, 1.0] {
            assert_eq!(soft_clip(x, 0.0), x);
        }
    }

    #[test]
    fn soft_clip_stays_bounded_at_exactly_unity_once_drive_is_actually_applied() {
        // `drive == 0.0` is a deliberate, literal passthrough (see
        // `soft_clip_is_a_passthrough_at_zero_drive`) — genuinely
        // unbounded by design, so it's excluded here. Any *positive*
        // drive routes through plain `tanh`, whose range is exactly
        // [-1, 1] with no renormalization to reintroduce gain past
        // that — this is the regression test for the bug caught while
        // building this: an earlier version normalized by
        // `tanh(pre_gain)`, which could push output up to ~1.3x at low
        // drive.
        for drive in [0.001f32, 0.25, 0.5, 0.75, 1.0] {
            for x in [-4.0f32, -1.0, 1.0, 4.0, 100.0] {
                let y = soft_clip(x, drive);
                assert!(y.abs() <= 1.0, "drive={drive} x={x} produced {y}, expected a hard [-1,1] ceiling");
            }
        }
    }

    #[test]
    fn soft_clip_is_monotonic_increasing_in_x() {
        // A saturator that isn't monotonic would fold loud transients
        // back down past quieter ones — audibly wrong, not just
        // theoretically. Sampled across the full drive range.
        for drive in [0.0f32, 0.5, 1.0] {
            let mut last = f32::NEG_INFINITY;
            let mut x = -2.0f32;
            while x <= 2.0 {
                let y = soft_clip(x, drive);
                assert!(y >= last, "soft_clip(x={x}, drive={drive}) = {y} is less than the previous sample's {last}");
                last = y;
                x += 0.05;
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
        // The plugin starts its L/R modulation LFOs 90 degrees apart
        // (see `PluginInstance::new`) for a bit of stereo width in the
        // wobble rather than both channels moving in lockstep — this
        // just confirms the phase offset survives ticking, not that the
        // two ever produce numerically identical output at the same
        // tick.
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
