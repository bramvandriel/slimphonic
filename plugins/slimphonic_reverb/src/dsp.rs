//! Pure DSP building blocks for the reverb, no CLAP dependency.
//! Signal order: predelay, a per-channel allpass pre-diffuser, an
//! 8-channel feedback delay network (`Tank`: Householder-mixed, each
//! line damped by HF+LF shelves and lightly modulated), width-blended
//! to stereo with a fixed early-reflection cluster (balanced by
//! Distance) and an optional shimmer return (a pitch-shifted tail fed
//! back into the tank). v1 uses a simple 2-stage allpass input diffuser
//! rather than a multi-channel Hadamard network; the tank's mixing does
//! the heavy lifting for density.

use delay_line::{DelayLine, Lfo};

/// A Freeverb-style allpass, the same structure (and non-textbook
/// caveat) as `slimphonic_delay::dsp::Allpass`; a diffusion choice, not a
/// general primitive, so not in `crates/delay_line`.
struct Allpass {
    buffer: Vec<f32>,
    index: usize,
}

impl Allpass {
    fn new(length_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; length_samples.max(1)],
            index: 0,
        }
    }

    fn process(&mut self, input: f32, feedback: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let output = -input + delayed;
        self.buffer[self.index] = input + delayed * feedback;
        self.index = (self.index + 1) % self.buffer.len();
        output
    }
}

const DIFFUSER_ALLPASS_FEEDBACK: f32 = 0.5;

/// Two cascaded [`Allpass`] stages per channel; `amount` blends between
/// passthrough and the fully smeared cascade.
pub struct InputDiffuser {
    stage1: Allpass,
    stage2: Allpass,
}

impl InputDiffuser {
    pub fn new(sample_rate: f32, tap1_ms: f32, tap2_ms: f32) -> Self {
        let ms_to_samples = |ms: f32| ((ms * 0.001 * sample_rate) as usize).max(1);
        Self {
            stage1: Allpass::new(ms_to_samples(tap1_ms)),
            stage2: Allpass::new(ms_to_samples(tap2_ms)),
        }
    }

    pub fn process(&mut self, input: f32, amount: f32) -> f32 {
        let diffused = self.stage2.process(
            self.stage1.process(input, DIFFUSER_ALLPASS_FEEDBACK),
            DIFFUSER_ALLPASS_FEEDBACK,
        );
        let amount = amount.clamp(0.0, 1.0);
        input * (1.0 - amount) + diffused * amount
    }
}

/// Parallel delay lines in the tank; 8 is the FDN literature's sweet
/// spot, and the tap tables are built around it. The Householder mix is
/// O(N) regardless.
pub const NUM_CHANNELS: usize = 8;

/// Base delay lengths in ms (scaled by Size): eight distinct primes
/// across a ~2.3x range, so no two lines share a factor or sit close
/// (which reads as metallic ringing). Picked once and left alone.
const BASE_DELAY_MS: [f32; NUM_CHANNELS] = [23.0, 29.0, 31.0, 37.0, 41.0, 43.0, 47.0, 53.0];

/// Per-line modulation-rate multipliers, all different so the LFOs never
/// lock into a shared period.
const MOD_RATE_MULT: [f32; NUM_CHANNELS] = [1.00, 1.13, 0.91, 1.27, 0.79, 1.41, 0.87, 1.19];

/// The most read-delay wobble modulation adds at 100% Depth, small enough
/// to read as lush rather than vibrato.
const MAX_MOD_DEPTH_MS: f32 = 2.2;

/// Fixed shelf corners for both damping filters (only the amount is a
/// knob), away from the midrange so 100% reads as darker, not muffled.
const HF_DAMPING_FREQ_HZ: f32 = 4_500.0;
const LF_DAMPING_FREQ_HZ: f32 = 180.0;

/// The shelf gain, in dB, at Damping = 100%. Always a *cut* (damping
/// only ever removes energy, never adds it back) — see `damping_gain_db`.
const MAX_DAMPING_CUT_DB: f32 = -22.0;

/// A `0.0..=1.0` Damping amount to the shelf gain in dB (`<= 0`); shared
/// by `decay_time_at_freq` and the running filters so they can't drift.
pub fn damping_gain_db(amount: f32) -> f32 {
    amount.clamp(0.0, 1.0) * MAX_DAMPING_CUT_DB
}

/// One tank line: its [`DelayLine`], [`Lfo`] and HF+LF damping pair.
struct TankLine {
    delay: DelayLine,
    lfo: Lfo,
    hf_damp: biquad::Biquad,
    lf_damp: biquad::Biquad,
    base_delay_samples: f32,
    /// This line's entry from [`MOD_RATE_MULT`].
    mod_rate_mult: f32,
}

impl TankLine {
    fn new(sample_rate: f32, base_delay_ms: f32, lfo_phase: f32, mod_rate_mult: f32) -> Self {
        let base_delay_samples = base_delay_ms * 0.001 * sample_rate;
        // Headroom for the largest possible size scale (`MAX_SIZE`) plus
        // modulation depth plus interpolation lookahead.
        let capacity =
            (base_delay_samples * MAX_SIZE + MAX_MOD_DEPTH_MS * 0.001 * sample_rate + 8.0) as usize;
        Self {
            delay: DelayLine::new(capacity),
            lfo: Lfo::new(lfo_phase),
            hf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            lf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            base_delay_samples,
            mod_rate_mult,
        }
    }

    fn set_damping(&mut self, hf_damping: f32, lf_damping: f32, sample_rate: f32) {
        let hf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::HighShelf,
                freq_hz: HF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(hf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            sample_rate,
        );
        let lf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::LowShelf,
                freq_hz: LF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(lf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            sample_rate,
        );
        self.hf_damp.set_coeffs(hf_coeffs);
        self.lf_damp.set_coeffs(lf_coeffs);
    }

    /// Reads this round trip's output; must be followed by [`Self::feed`].
    fn read(&mut self, size: f32, mod_rate_hz: f32, mod_depth: f32, sample_rate: f32) -> f32 {
        let mod_samples = self.lfo.tick(mod_rate_hz * self.mod_rate_mult, sample_rate)
            * mod_depth.clamp(0.0, 1.0)
            * MAX_MOD_DEPTH_MS
            * 0.001
            * sample_rate;
        let delay_samples = (self.base_delay_samples * size + mod_samples).max(1.0);
        self.delay.read(delay_samples)
    }

    /// Writes the mixed feedback plus fresh input back in, damped first:
    /// damping lives on the write side, once per round trip.
    fn feed(&mut self, mixed_input: f32, per_line_gain: f32) {
        let damped = self
            .lf_damp
            .process(self.hf_damp.process(mixed_input * per_line_gain));
        self.delay.write(damped);
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.hf_damp.reset();
        self.lf_damp.reset();
    }
}

/// The largest value the Size param can scale delay-line lengths by —
/// used to size each [`TankLine`]'s own buffer capacity up front.
pub const MAX_SIZE: f32 = 3.0;
pub const MIN_SIZE: f32 = 0.3;

/// One round trip's retained energy for a line of `delay_seconds`, so
/// the whole tank reaches -60dB at `rt60_seconds`: `g = 10^(-3*T/RT60)`.
/// Per-line gains keep the combined decay one smooth exponential.
fn per_line_gain(delay_seconds: f32, rt60_seconds: f32) -> f32 {
    if rt60_seconds <= 0.0 {
        return 0.0;
    }
    10f32.powf(-3.0 * delay_seconds / rt60_seconds)
}

/// The 8-channel feedback delay network.
pub struct Tank {
    lines: [TankLine; NUM_CHANNELS],
    sample_rate: f32,
}

impl Tank {
    pub fn new(sample_rate: f32) -> Self {
        let lines = std::array::from_fn(|i| {
            TankLine::new(
                sample_rate,
                BASE_DELAY_MS[i],
                i as f32 * std::f32::consts::TAU / NUM_CHANNELS as f32,
                MOD_RATE_MULT[i],
            )
        });
        Self { lines, sample_rate }
    }

    pub fn set_damping(&mut self, hf_damping: f32, lf_damping: f32) {
        for line in &mut self.lines {
            line.set_damping(hf_damping, lf_damping, self.sample_rate);
        }
    }

    pub fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
    }

    /// One sample tick: inject the inputs (alternating channel and sign),
    /// read every line, Householder-mix, apply each line's RT60 gain,
    /// write back damped, and return the 8 raw line outputs for the
    /// caller's Width blend.
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &mut self,
        input_l: f32,
        input_r: f32,
        size: f32,
        rt60_seconds: f32,
        mod_rate_hz: f32,
        mod_depth: f32,
    ) -> [f32; NUM_CHANNELS] {
        let mut outputs = [0.0f32; NUM_CHANNELS];
        for (i, line) in self.lines.iter_mut().enumerate() {
            outputs[i] = line.read(size, mod_rate_hz, mod_depth, self.sample_rate);
        }

        // Householder reflection: mixed[i] = raw[i] - (2/N) * sum(raw), an
        // energy-preserving O(N) mix.
        let sum: f32 = outputs.iter().sum();
        let mut mixed = outputs;
        for m in &mut mixed {
            *m -= (2.0 / NUM_CHANNELS as f32) * sum;
        }

        // Alternating L/R and sign, so the injection isn't a correlated
        // copy across every line.
        for (i, line) in self.lines.iter_mut().enumerate() {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let injected = if i % 2 == 0 { input_l } else { input_r } * sign;
            let delay_seconds = line.base_delay_samples * size / self.sample_rate;
            line.feed(
                mixed[i] + injected,
                per_line_gain(delay_seconds, rt60_seconds),
            );
        }

        outputs
    }
}

/// A small fixed early-reflection tap cluster; `Distance` scales its
/// level and `size` stretches its spacing.
const EARLY_TAP_MS: [f32; 6] = [7.0, 13.0, 21.0, 29.0, 41.0, 57.0];
const EARLY_TAP_GAIN: [f32; 6] = [1.0, 0.82, 0.67, 0.55, 0.40, 0.28];

pub struct EarlyReflections {
    line: DelayLine,
    sample_rate: f32,
}

impl EarlyReflections {
    pub fn new(sample_rate: f32) -> Self {
        let capacity = ((EARLY_TAP_MS[5] * MAX_SIZE * 0.001 * sample_rate) as usize) + 8;
        Self {
            line: DelayLine::new(capacity),
            sample_rate,
        }
    }

    pub fn process(&mut self, input: f32, size: f32) -> f32 {
        self.line.write(input);
        EARLY_TAP_MS
            .iter()
            .zip(EARLY_TAP_GAIN)
            .map(|(ms, gain)| self.line.read(ms * size * 0.001 * self.sample_rate) * gain)
            .sum()
    }

    pub fn reset(&mut self) {
        self.line.reset();
    }
}

/// The fixed shimmer pitch ratio, one octave up (the Eno/Lanois
/// interval); not user-adjustable in v1.
const SHIMMER_PITCH_RATIO: f32 = 2.0;

/// Each grain's length in ms: short enough to react promptly, long enough
/// to avoid a granular texture.
const SHIMMER_WINDOW_MS: f32 = 45.0;

/// A real-time-safe delay-line pitch shifter: two overlapping grains
/// (dual read heads ramping their delay down linearly, crossfaded by a
/// `sin^2`/`cos^2` pair), not a phase vocoder. Reading a delay line at a
/// changing delay `d(n)` advances the read position at `1 - d'(n)`, so
/// an octave up shrinks the delay by one sample per sample and wraps
/// every `W` samples; the two grains, half a period apart, sum to a
/// constant `1.0` and each envelope is `0` when its grain wraps, which
/// hides the click.
pub struct PitchShifterUp {
    line: DelayLine,
    window_samples: f32,
    period_samples: f32,
    phase: f32,
}

impl PitchShifterUp {
    pub fn new(sample_rate: f32) -> Self {
        let window_samples = SHIMMER_WINDOW_MS * 0.001 * sample_rate;
        let step = SHIMMER_PITCH_RATIO - 1.0;
        let period_samples = window_samples / step;
        Self {
            line: DelayLine::new(window_samples as usize + 8),
            window_samples,
            period_samples,
            phase: 0.0,
        }
    }

    pub fn process(&mut self, input: f32) -> f32 {
        self.line.write(input);
        let step = SHIMMER_PITCH_RATIO - 1.0;
        let phase_a = self.phase;
        let phase_b = (self.phase + self.period_samples * 0.5) % self.period_samples;
        let delay_a = (self.window_samples - phase_a * step).max(0.0);
        let delay_b = (self.window_samples - phase_b * step).max(0.0);
        let angle_a = std::f32::consts::PI * phase_a / self.period_samples;
        // `env_b` is `cos^2`, spelled that way so the constant-sum property
        // is visible in the code.
        let env_a = angle_a.sin().powi(2);
        let env_b = angle_a.cos().powi(2);
        let out = self.line.read(delay_a) * env_a + self.line.read(delay_b) * env_b;
        self.phase = (self.phase + 1.0) % self.period_samples;
        out
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.phase = 0.0;
    }
}

/// The effective decay time (seconds to -60dB) at `freq_hz` given the
/// base `rt60_seconds` and the damping amounts; pure and analytical from
/// `BiquadCoeffs::magnitude_response_db`. The base tank loses
/// `60 / rt60` dB per second; each round trip (about `avg_delay_ms`)
/// additionally loses the shelf cut at `freq_hz`; adding the rates and
/// solving gives the frequency-dependent RT60. `ui/reverb_ui.rs` keeps a
/// verbatim copy (a cdylib can't be imported); change both together.
#[allow(dead_code)] // only this module's own tests call it directly; the real "second consumer" is ui/reverb_ui.rs's own mirrored copy, which can't literally import a cdylib
pub fn decay_time_at_freq(
    freq_hz: f32,
    rt60_seconds: f32,
    hf_damping: f32,
    lf_damping: f32,
    sample_rate: f32,
) -> f32 {
    let avg_delay_seconds = BASE_DELAY_MS.iter().sum::<f32>() / NUM_CHANNELS as f32 / 1000.0;
    let hf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::HighShelf,
            freq_hz: HF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(hf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let lf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::LowShelf,
            freq_hz: LF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(lf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let shelf_db = hf_coeffs.magnitude_response_db(freq_hz, sample_rate)
        + lf_coeffs.magnitude_response_db(freq_hz, sample_rate);
    let base_db_per_sec = 60.0 / rt60_seconds.max(0.01);
    let extra_db_per_sec = (-shelf_db).max(0.0) / avg_delay_seconds;
    60.0 / (base_db_per_sec + extra_db_per_sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_line_gain_reaches_minus_60db_after_rt60() {
        let t_seconds = 0.03;
        let rt60 = 2.0;
        let g = per_line_gain(t_seconds, rt60);
        let round_trips = rt60 / t_seconds;
        let total_db = 20.0 * g.log10() * round_trips;
        assert!(
            (total_db - (-60.0)).abs() < 0.5,
            "expected -60dB after RT60, got {total_db}dB"
        );
    }

    #[test]
    fn tank_settles_to_silence_from_an_impulse_and_never_blows_up() {
        let mut tank = Tank::new(48_000.0);
        tank.set_damping(0.3, 0.1);
        let mut peak = 0.0f32;
        for i in 0..96_000 {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(input, input, 1.0, 1.5, 0.3, 0.4);
            for o in outputs {
                assert!(o.is_finite(), "tank output went non-finite at sample {i}");
                peak = peak.max(o.abs());
            }
        }
        assert!(peak < 4.0, "tank should stay bounded, peak was {peak}");
        // After many RT60s the tail should have died down close to
        // silence, not be sustaining forever.
        let mut tail_peak = 0.0f32;
        for _ in 0..4800 {
            for o in tank.process(0.0, 0.0, 1.0, 1.5, 0.3, 0.4) {
                tail_peak = tail_peak.max(o.abs());
            }
        }
        assert!(
            tail_peak < 0.01,
            "tank tail should have decayed well below audibility after ~10 RT60s, got {tail_peak}"
        );
    }

    #[test]
    fn tank_builds_dense_echoes_quickly_from_a_single_impulse() {
        // The point of an 8-line Householder tank: within one round trip of
        // the longest line an impulse is spread across every line. Nothing
        // can show before the shortest delay (~23ms); 200ms is past several
        // round trips of the longest (53ms).
        let mut tank = Tank::new(48_000.0);
        tank.set_damping(0.0, 0.0);
        let mut touched = [false; NUM_CHANNELS];
        for i in 0..9_600 {
            // 200ms @ 48kHz
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(input, input, 1.0, 3.0, 0.0, 0.0);
            for (t, o) in touched.iter_mut().zip(outputs) {
                if o.abs() > 1e-6 {
                    *t = true;
                }
            }
        }
        assert!(touched.iter().all(|&t| t), "all 8 tank lines should have produced output within 200ms of a single impulse, got {touched:?}");
    }

    #[test]
    fn hf_damping_makes_high_frequencies_decay_faster_than_low() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(200.0, rt60, 0.8, 0.0, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.8, 0.0, 48_000.0);
        assert!(high < low, "with HF damping applied, 8kHz should decay faster (shorter RT60) than 200Hz: high={high} low={low}");
    }

    #[test]
    fn lf_damping_makes_low_frequencies_decay_faster_than_high() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(80.0, rt60, 0.0, 0.8, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.0, 0.8, 48_000.0);
        assert!(low < high, "with LF damping applied, 80Hz should decay faster (shorter RT60) than 8kHz: low={low} high={high}");
    }

    #[test]
    fn zero_damping_matches_the_base_rt60_everywhere() {
        let rt60 = 3.3;
        for freq in [60.0, 500.0, 2_000.0, 10_000.0] {
            let d = decay_time_at_freq(freq, rt60, 0.0, 0.0, 48_000.0);
            assert!((d - rt60).abs() < 0.05, "with no damping, decay time at {freq}Hz should equal the base RT60 ({rt60}s), got {d}s");
        }
    }

    #[test]
    fn pitch_shifter_produces_roughly_double_the_zero_crossing_rate() {
        // A black-box check: an octave up roughly doubles the zero-crossing
        // count of a steady tone over a long window.
        let sample_rate = 48_000.0;
        let freq = 220.0;
        let mut shifter = PitchShifterUp::new(sample_rate);
        let n = 48_000usize; // 1 second
        let mut input = vec![0.0f32; n];
        for (i, s) in input.iter_mut().enumerate() {
            *s = (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin();
        }
        let mut output = vec![0.0f32; n];
        for i in 0..n {
            output[i] = shifter.process(input[i]);
        }
        let count_crossings =
            |buf: &[f32]| buf.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        // Skip the first window's worth of samples so the pitch
        // shifter's own fill-up transient doesn't skew the count.
        let settle = (SHIMMER_WINDOW_MS * 0.001 * sample_rate) as usize * 2;
        let in_crossings = count_crossings(&input[settle..]);
        let out_crossings = count_crossings(&output[settle..]);
        let ratio = out_crossings as f32 / in_crossings as f32;
        assert!((ratio - 2.0).abs() < 0.15, "expected roughly double the zero-crossing rate for a +12 semitone shift, got ratio {ratio} ({in_crossings} in, {out_crossings} out)");
    }

    #[test]
    fn pitch_shifter_stays_bounded() {
        let mut shifter = PitchShifterUp::new(44_100.0);
        for i in 0..44_100 {
            let x = (i as f32 * 0.01).sin();
            let y = shifter.process(x);
            assert!(
                y.is_finite() && y.abs() <= 1.5,
                "pitch shifter output should stay bounded, got {y} at sample {i}"
            );
        }
    }

    #[test]
    fn input_diffuser_at_zero_amount_is_a_clean_passthrough() {
        let mut d = InputDiffuser::new(44_100.0, 71.0, 113.0);
        for i in 0..500 {
            let x = (i as f32 * 0.041).sin();
            assert!((d.process(x, 0.0) - x).abs() < 1e-5);
        }
    }

    #[test]
    fn early_reflections_stay_bounded_and_produce_output() {
        let mut er = EarlyReflections::new(48_000.0);
        let mut saw_output = false;
        for i in 0..4800 {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let out = er.process(input, 1.0);
            assert!(out.is_finite());
            if out.abs() > 1e-4 {
                saw_output = true;
            }
        }
        assert!(
            saw_output,
            "early reflections should produce audible taps from an impulse"
        );
    }
}
