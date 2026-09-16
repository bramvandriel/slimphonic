//! Waveshaping function library for `plugins/slimphony_saturation`
//! (`plans/R.Saturation.md`) — phase 1: the DSP core, standalone from
//! CLAP plumbing and the GUI.
//!
//! Five distinct, named nonlinearities (hard clip, soft clip, tanh,
//! asymmetric tube, diode), each implementing [`Waveshaper`] — a direct
//! evaluation plus its own analytically-derived antiderivative — for
//! first-order Antiderivative Antialiasing ([`Adaa`]), the technique
//! `plans/R.Saturation.md` specifies (Parker et al.'s antiderivative
//! antialiasing, established/peer-reviewed, not novel here). ADAA
//! approximates "oversample → distort → filter → downsample" far more
//! cheaply, by evaluating a nonlinearity's own antiderivative and
//! taking a finite difference between consecutive samples instead of
//! evaluating the nonlinearity directly per sample.
//!
//! [`Bitcrusher`] is deliberately a separate, non-antialiased path —
//! its own "aliasing" *is* the desired lo-fi character, so it never
//! goes through [`Adaa`] at all.
//!
//! [`DcBlocker`] wraps `crates/biquad`'s existing `HighPass` — needed
//! because [`AsymmetricTube`]/[`DiodeClip`] shift the signal's DC
//! component (their own curves aren't odd-symmetric), and an
//! unblocked DC offset propagates into whatever's next in the chain.
//!
//! Deliberately no `Drive`/gain baked into any of these curves — per
//! `plans/R.Saturation.md`'s own control layout, Drive is a *separate*
//! pre-gain the caller applies to `x` before handing it to
//! [`Waveshaper::eval`]/[`Adaa::process`], keeping each curve's own
//! shape (and its antiderivative) independent of how hard it's being
//! driven.

// ============================================================
// The Waveshaper trait + ADAA wrapper
// ============================================================

/// One waveshaping curve: a direct evaluation (`eval`) plus its own
/// antiderivative (`antiderivative`) — `∫eval(x)dx`, needed by
/// [`Adaa::process`]'s finite-difference approximation. A caller that
/// only wants the plain, un-antialiased curve (a GUI preview, say) can
/// call `eval` directly and ignore `antiderivative` entirely.
pub trait Waveshaper {
    /// f(x) — this curve's own value at `x`.
    fn eval(&self, x: f32) -> f32;
    /// F(x) — `eval`'s own antiderivative.
    fn antiderivative(&self, x: f32) -> f32;
}

/// Below this, `x` and the previous sample are close enough that the
/// ADAA finite difference `(F(x) - F(x_prev)) / (x - x_prev)` would
/// divide by a near-zero denominator — numerically unstable, not just
/// imprecise (it can produce a spurious spike far larger than either
/// operand). Standard ADAA practice (see Parker et al., and every
/// real-world ADAA implementation surveyed for this plan) falls back
/// to direct evaluation at the midpoint between the two samples
/// instead, which stays continuous with the finite-difference branch
/// as the gap shrinks toward (but never quite reaches) zero.
const ADAA_MIN_DELTA: f32 = 1e-5;

/// Wraps any [`Waveshaper`] with first-order Antiderivative
/// Antialiasing. One `Adaa` instance per independent signal path (one
/// per channel, typically) — it carries its own one-sample history, so
/// sharing a single instance across unrelated signals would smear one
/// into the other's own antialiasing.
pub struct Adaa<W> {
    shaper: W,
    x_prev: f32,
    /// The very first sample processed has no real "previous" to
    /// difference against — `eval`'d directly instead, same as the
    /// near-zero-delta fallback below effectively would anyway (a
    /// `0`-gap read as "not enough new information yet").
    primed: bool,
}

impl<W: Waveshaper> Adaa<W> {
    pub fn new(shaper: W) -> Self {
        Self { shaper, x_prev: 0.0, primed: false }
    }

    /// Processes one sample, returning the antialiased output.
    pub fn process(&mut self, x: f32) -> f32 {
        let y = if !self.primed {
            self.shaper.eval(x)
        } else {
            let delta = x - self.x_prev;
            if delta.abs() > ADAA_MIN_DELTA {
                (self.shaper.antiderivative(x) - self.shaper.antiderivative(self.x_prev)) / delta
            } else {
                self.shaper.eval((x + self.x_prev) * 0.5)
            }
        };
        self.x_prev = x;
        self.primed = true;
        y
    }

    /// Drops the carried-over previous sample — call this on a hard
    /// discontinuity in the *input* the caller already knows about
    /// (e.g. a note-off silencing the signal, a bypass toggle), so the
    /// next `process` call doesn't finite-difference across a jump
    /// that was never part of the actual audio.
    pub fn reset(&mut self) {
        self.primed = false;
    }

    /// The wrapped curve's own plain evaluation, bypassing ADAA
    /// entirely — for a GUI preview of the character model's shape,
    /// which wants the curve itself, not a per-sample antialiased
    /// reading of it.
    pub fn eval_curve(&self, x: f32) -> f32 {
        self.shaper.eval(x)
    }
}

// ============================================================
// The five character-model curves
// ============================================================

/// Sharp threshold cutoff at `±1.0` — brightest, harshest, most
/// digital-sounding of the five; also the one most in need of ADAA,
/// since a hard corner generates the most high-order harmonic content.
#[derive(Clone, Copy, Debug, Default)]
pub struct HardClip;

impl Waveshaper for HardClip {
    fn eval(&self, x: f32) -> f32 {
        x.clamp(-1.0, 1.0)
    }
    // f(x) = clamp(x, -1, 1); F is the running integral of that
    // piecewise-constant-then-linear shape, continuous at ±1 with the
    // x²/2 middle branch (F(1) = F(-1) = 0.5).
    fn antiderivative(&self, x: f32) -> f32 {
        if x > 1.0 {
            x - 0.5
        } else if x < -1.0 {
            -x - 0.5
        } else {
            x * x * 0.5
        }
    }
}

/// A smooth cubic curve approaching its own `±2/3` ceiling gradually
/// rather than a sharp corner — gentler harmonic content than
/// [`HardClip`]. The `2/3` (not `1.0`) ceiling is the standard cubic
/// soft-clipper's own natural asymptote (`x - x³/3` evaluated at
/// `x = 1`); left as-is rather than rescaled to hit exactly `±1.0`, so
/// this curve's own antiderivative below stays a plain, exact
/// polynomial rather than absorbing an extra scale factor throughout.
#[derive(Clone, Copy, Debug, Default)]
pub struct SoftClipCubic;

impl Waveshaper for SoftClipCubic {
    fn eval(&self, x: f32) -> f32 {
        if x <= -1.0 {
            -2.0 / 3.0
        } else if x >= 1.0 {
            2.0 / 3.0
        } else {
            x - x * x * x / 3.0
        }
    }
    // Middle branch: ∫(x - x³/3)dx = x²/2 - x⁴/12. Outer branches:
    // constant f, so F is linear, continuous at ±1 with the middle
    // branch (F(1) = F(-1) = 1/2 - 1/12 = 5/12).
    fn antiderivative(&self, x: f32) -> f32 {
        const F_AT_ONE: f32 = 5.0 / 12.0;
        if x >= 1.0 {
            F_AT_ONE + (2.0 / 3.0) * (x - 1.0)
        } else if x <= -1.0 {
            F_AT_ONE - (2.0 / 3.0) * (x + 1.0)
        } else {
            x * x * 0.5 - x * x * x * x / 12.0
        }
    }
}

/// Smooth, symmetric, classic "analog-style" saturation — a natural
/// default/neutral character. `crates/saturation::warm` is a related,
/// deliberately much narrower tanh-based curve (tuned specifically for
/// the Drum Kit's own subtle Warmth knob, pre-gain/post-gain baked in)
/// — this is the plain, undriven `tanh(x)` a Drive knob scales into,
/// not a fork of that one.
#[derive(Clone, Copy, Debug, Default)]
pub struct TanhSaturate;

impl Waveshaper for TanhSaturate {
    fn eval(&self, x: f32) -> f32 {
        x.tanh()
    }
    // ∫tanh(x)dx = ln(cosh(x)). `cosh` grows quickly enough that this
    // is evaluated via `ln_1p`-style care isn't needed at any x this
    // plugin's own Drive range would ever reach (a few tens at most).
    fn antiderivative(&self, x: f32) -> f32 {
        x.cosh().ln()
    }
}

/// A shifted-tanh curve: `tanh(x + bias) - tanh(bias)`, so `f(0) == 0`
/// (no DC offset baked into the curve's own zero-crossing) while the
/// positive and negative halves still see genuinely different local
/// slopes — the source of the even-order harmonics real tube/tape
/// emulations are described as "warm" for. `BIAS` is a fixed, tuned
/// constant, not user-exposed (the front panel's own "Tube" character
/// model *is* this fixed shape — versatility comes from Drive/Tone/Mix
/// around it, not from exposing the bias itself, per this plan's own
/// "simple front panel" philosophy). DC-block downstream: unlike the
/// three curves above, this one is not odd-symmetric, so its own
/// average output over real (AC, not just a single sample) program
/// material is not exactly zero.
#[derive(Clone, Copy, Debug)]
pub struct AsymmetricTube {
    bias: f32,
}

impl AsymmetricTube {
    /// A gentle, deliberately modest asymmetry — enough to read as
    /// "tube warmth" rather than an obviously lopsided waveform. A
    /// judgment call, worth re-tuning by ear once this is actually
    /// audible through the plugin's own GUI (phase 5), the same
    /// "not derived from anything, worth re-tuning by ear" caveat
    /// `crates/saturation::warm`'s own `MAX_DRIVE_BOOST` already
    /// carries for its comparable constant.
    const DEFAULT_BIAS: f32 = 0.3;
}

impl Default for AsymmetricTube {
    fn default() -> Self {
        Self { bias: Self::DEFAULT_BIAS }
    }
}

impl Waveshaper for AsymmetricTube {
    fn eval(&self, x: f32) -> f32 {
        (x + self.bias).tanh() - self.bias.tanh()
    }
    // ∫[tanh(x+bias) - tanh(bias)]dx = ln(cosh(x+bias)) - tanh(bias)*x.
    fn antiderivative(&self, x: f32) -> f32 {
        (x + self.bias).cosh().ln() - self.bias.tanh() * x
    }
}

/// A hard clip with independently-set positive/negative thresholds —
/// models diode clipping's own sharper, more lopsided onset (as used
/// in overdrive-pedal-style circuits), distinct in character from
/// [`AsymmetricTube`]'s smooth shifted-tanh: this one has the same
/// sharp corners [`HardClip`] does, just at asymmetric thresholds
/// instead of a symmetric one. Also not odd-symmetric — DC-block
/// downstream, same as [`AsymmetricTube`].
#[derive(Clone, Copy, Debug)]
pub struct DiodeClip {
    positive_threshold: f32,
    negative_threshold: f32,
}

impl DiodeClip {
    /// Diodes conventionally clip earlier in one direction than the
    /// other (a real forward-vs-reverse-bias asymmetry) — these two
    /// defaults are a plausible, documented starting point rather than
    /// a measured circuit model; re-tune by ear alongside
    /// [`AsymmetricTube::DEFAULT_BIAS`] once both are actually audible.
    const DEFAULT_POSITIVE_THRESHOLD: f32 = 0.7;
    const DEFAULT_NEGATIVE_THRESHOLD: f32 = -1.0;
}

impl Default for DiodeClip {
    fn default() -> Self {
        Self { positive_threshold: Self::DEFAULT_POSITIVE_THRESHOLD, negative_threshold: Self::DEFAULT_NEGATIVE_THRESHOLD }
    }
}

impl Waveshaper for DiodeClip {
    fn eval(&self, x: f32) -> f32 {
        x.clamp(self.negative_threshold, self.positive_threshold)
    }
    // Same shape as `HardClip::antiderivative`, generalized to two
    // independent thresholds: F(x) = x²/2 in the linear middle region,
    // and F(x) = t*x - t²/2 beyond whichever threshold `t` was crossed
    // (continuous with the middle branch at x = t, since (t²/2) is
    // exactly what the middle branch gives there too).
    fn antiderivative(&self, x: f32) -> f32 {
        if x > self.positive_threshold {
            let t = self.positive_threshold;
            t * x - t * t * 0.5
        } else if x < self.negative_threshold {
            let t = self.negative_threshold;
            t * x - t * t * 0.5
        } else {
            x * x * 0.5
        }
    }
}

// ============================================================
// Bitcrusher — separate, deliberately non-antialiased path
// ============================================================

/// Bit-depth quantization plus optional sample-and-hold downsampling —
/// a lo-fi digital character where the "aliasing" that quantization/
/// downsampling produces *is* the point, so this never goes through
/// [`Adaa`] (there is no meaningful antiderivative of a staircase
/// function to begin with — [`Waveshaper`] is deliberately not
/// implemented for this type).
pub struct Bitcrusher {
    /// `1.0..=16.0` in practice (a real plugin param would clamp this
    /// range) — fractional values are allowed and just quantize to a
    /// non-power-of-two step count, which is harmless, not meaningless.
    bit_depth: f32,
    /// `1` = no downsampling (every input sample passes through as its
    /// own quantized value). `N > 1` holds each captured sample for
    /// `N` calls to `process` before capturing a new one — a literal
    /// sample-and-hold, the same mechanism a lower effective sample
    /// rate produces.
    downsample_factor: u32,
    hold_countdown: u32,
    held_value: f32,
}

impl Bitcrusher {
    pub fn new(bit_depth: f32, downsample_factor: u32) -> Self {
        Self { bit_depth: bit_depth.max(1.0), downsample_factor: downsample_factor.max(1), hold_countdown: 0, held_value: 0.0 }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        if self.hold_countdown == 0 {
            self.held_value = x;
            self.hold_countdown = self.downsample_factor;
        }
        self.hold_countdown -= 1;
        let levels = 2f32.powf(self.bit_depth);
        (self.held_value * levels).round() / levels
    }
}

// ============================================================
// DC blocking
// ============================================================

/// The DC-block high-pass's own cutoff — low enough to leave audible
/// bass content untouched, high enough to actually remove a real DC
/// offset within a few dozen milliseconds rather than letting it decay
/// away over seconds. `plans/R.Saturation.md`'s own "5-20Hz" range,
/// picked near its middle.
const DC_BLOCK_HZ: f32 = 10.0;

/// A single-pole-equivalent (2-pole, maximally flat — see
/// `biquad::MAX_LOWPASS_HIGHPASS_Q`) high-pass at [`DC_BLOCK_HZ`],
/// wrapping `crates/biquad` rather than a second, hand-rolled DC
/// blocker — this project already has one well-tested RBJ-cookbook
/// filter implementation, per `plans/O.Dynamics.md`'s own "ensure
/// future improvements to the Parametric EQ (and other plugins with
/// shared components) also improve [everything depending on it]"
/// reasoning.
pub struct DcBlocker {
    filter: biquad::Biquad,
}

impl DcBlocker {
    pub fn new(sample_rate: f32) -> Self {
        let params = biquad::FilterParams { kind: biquad::FilterKind::HighPass, freq_hz: DC_BLOCK_HZ, gain_db: 0.0, q: biquad::MAX_LOWPASS_HIGHPASS_Q };
        Self { filter: biquad::Biquad::new(biquad::BiquadCoeffs::from_params(&params, sample_rate)) }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.filter.process(x)
    }
}

#[cfg(test)]
mod waveshaper_tests {
    use super::*;

    /// Checks `shaper.antiderivative`'s own derivative (via a central
    /// finite difference, fine-grained enough to be a tight check)
    /// against `shaper.eval` at a spread of `x` values — the actual
    /// property ADAA's own correctness depends on: get this wrong for
    /// any curve and `Adaa::process` silently produces a musically
    /// wrong (not just "still aliased") result instead of an
    /// antialiased one.
    fn assert_antiderivative_matches_eval(shaper: &impl Waveshaper, xs: &[f32]) {
        const H: f32 = 1e-3;
        for &x in xs {
            let numeric_derivative = (shaper.antiderivative(x + H) - shaper.antiderivative(x - H)) / (2.0 * H);
            let direct = shaper.eval(x);
            assert!((numeric_derivative - direct).abs() < 1e-2, "x={x}: F'(x)={numeric_derivative} vs f(x)={direct}");
        }
    }

    const TEST_XS: [f32; 13] = [-3.0, -2.0, -1.5, -1.1, -1.0, -0.5, -0.001, 0.0, 0.001, 0.5, 1.0, 1.1, 2.0];

    #[test]
    fn hard_clip_antiderivative_matches_its_own_eval() {
        assert_antiderivative_matches_eval(&HardClip, &TEST_XS);
    }
    #[test]
    fn soft_clip_cubic_antiderivative_matches_its_own_eval() {
        assert_antiderivative_matches_eval(&SoftClipCubic, &TEST_XS);
    }
    #[test]
    fn tanh_saturate_antiderivative_matches_its_own_eval() {
        assert_antiderivative_matches_eval(&TanhSaturate, &TEST_XS);
    }
    #[test]
    fn asymmetric_tube_antiderivative_matches_its_own_eval() {
        assert_antiderivative_matches_eval(&AsymmetricTube::default(), &TEST_XS);
    }
    #[test]
    fn diode_clip_antiderivative_matches_its_own_eval() {
        assert_antiderivative_matches_eval(&DiodeClip::default(), &TEST_XS);
    }

    #[test]
    fn hard_clip_is_a_plain_clamp() {
        assert_eq!(HardClip.eval(-2.0), -1.0);
        assert_eq!(HardClip.eval(0.5), 0.5);
        assert_eq!(HardClip.eval(2.0), 1.0);
    }

    #[test]
    fn tanh_saturate_is_odd_symmetric() {
        for x in [0.1, 0.5, 1.0, 2.0] {
            assert!((TanhSaturate.eval(-x) + TanhSaturate.eval(x)).abs() < 1e-6);
        }
    }

    #[test]
    fn asymmetric_tube_passes_through_zero_at_zero() {
        assert!(AsymmetricTube::default().eval(0.0).abs() < 1e-6);
    }

    #[test]
    fn asymmetric_tube_is_not_odd_symmetric() {
        // The whole point of this curve: positive and negative halves
        // genuinely differ, unlike tanh_saturate above.
        let shaper = AsymmetricTube::default();
        let asymmetry = (shaper.eval(0.5) + shaper.eval(-0.5)).abs();
        assert!(asymmetry > 0.01, "asymmetry was only {asymmetry}, expected a real difference");
    }

    #[test]
    fn diode_clip_thresholds_are_asymmetric_by_default() {
        let shaper = DiodeClip::default();
        assert_eq!(shaper.eval(10.0), DiodeClip::DEFAULT_POSITIVE_THRESHOLD);
        assert_eq!(shaper.eval(-10.0), DiodeClip::DEFAULT_NEGATIVE_THRESHOLD);
        assert_ne!(DiodeClip::DEFAULT_POSITIVE_THRESHOLD, -DiodeClip::DEFAULT_NEGATIVE_THRESHOLD);
    }
}

#[cfg(test)]
mod adaa_tests {
    use super::*;

    #[test]
    fn a_constant_input_falls_back_to_direct_evaluation_without_dividing_by_zero() {
        let mut adaa = Adaa::new(HardClip);
        for _ in 0..8 {
            let y = adaa.process(0.5);
            assert!(y.is_finite());
            assert!((y - 0.5).abs() < 1e-4);
        }
    }

    #[test]
    fn the_first_sample_matches_plain_eval() {
        let mut adaa = Adaa::new(TanhSaturate);
        assert_eq!(adaa.process(0.3), TanhSaturate.eval(0.3));
    }

    #[test]
    fn reset_forgets_the_previous_sample() {
        let mut adaa = Adaa::new(HardClip);
        let _ = adaa.process(1.0);
        adaa.reset();
        // Right after reset, the next call is treated as a fresh first
        // sample again — same value plain `eval` would give.
        assert_eq!(adaa.process(-1.0), HardClip.eval(-1.0));
    }

    #[test]
    fn adaa_output_never_produces_nan_or_infinity_across_a_full_sweep() {
        for shaper_name in ["hard_clip", "soft_clip", "tanh", "tube", "diode"] {
            let check = |mut process: Box<dyn FnMut(f32) -> f32>| {
                let mut x = -3.0f32;
                while x <= 3.0 {
                    let y = process(x);
                    assert!(y.is_finite(), "{shaper_name} produced non-finite output at x={x}: {y}");
                    x += 0.001;
                }
            };
            match shaper_name {
                "hard_clip" => {
                    let mut a = Adaa::new(HardClip);
                    check(Box::new(move |x| a.process(x)));
                }
                "soft_clip" => {
                    let mut a = Adaa::new(SoftClipCubic);
                    check(Box::new(move |x| a.process(x)));
                }
                "tanh" => {
                    let mut a = Adaa::new(TanhSaturate);
                    check(Box::new(move |x| a.process(x)));
                }
                "tube" => {
                    let mut a = Adaa::new(AsymmetricTube::default());
                    check(Box::new(move |x| a.process(x)));
                }
                "diode" => {
                    let mut a = Adaa::new(DiodeClip::default());
                    check(Box::new(move |x| a.process(x)));
                }
                _ => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
mod bitcrusher_tests {
    use super::*;

    #[test]
    fn downsample_factor_one_passes_every_sample_through() {
        let mut bc = Bitcrusher::new(16.0, 1);
        // At 16 bits the quantization step is tiny — this is really
        // checking "no hold" more than "no quantization."
        assert!((bc.process(0.5) - 0.5).abs() < 0.001);
        assert!((bc.process(-0.25) - -0.25).abs() < 0.001);
    }

    #[test]
    fn a_downsample_factor_holds_the_same_value_for_that_many_calls() {
        let mut bc = Bitcrusher::new(16.0, 4);
        let first = bc.process(0.7);
        for _ in 0..3 {
            assert_eq!(bc.process(0.1), first, "should still be holding the first call's own value");
        }
        // The 5th call captures a new value.
        assert_ne!(bc.process(0.1), first);
    }

    #[test]
    fn low_bit_depth_produces_visibly_coarse_steps() {
        let mut bc = Bitcrusher::new(2.0, 1);
        // 2 bits -> 4 levels -> step size 0.25; two inputs close
        // together should often quantize to the exact same output.
        let a = bc.process(0.10);
        let b = bc.process(0.12);
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod dc_blocker_tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn removes_a_steady_dc_offset() {
        let mut blocker = DcBlocker::new(48_000.0);
        let mut last = 0.0;
        // A DC-blocking high-pass needs real settling time — run it
        // for a couple of seconds of constant input.
        for _ in 0..(48_000 * 2) {
            last = blocker.process(0.5);
        }
        assert!(last.abs() < 0.01, "steady 0.5 DC input should have settled near 0, got {last}");
    }

    #[test]
    fn passes_a_mid_frequency_tone_through_close_to_unchanged() {
        // 10Hz cutoff is far below any audible tone this plugin would
        // actually see — a 440Hz sine's own peak should survive
        // essentially untouched.
        let mut blocker = DcBlocker::new(48_000.0);
        let freq = 440.0;
        let mut peak = 0.0f32;
        for n in 0..48_000 {
            let x = (2.0 * PI * freq * n as f32 / 48_000.0).sin();
            let y = blocker.process(x);
            // Skip the initial settling transient.
            if n > 4_800 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak > 0.95, "440Hz peak should survive close to unity, got {peak}");
    }
}

/// Sine-sweep aliasing comparison: drives a waveshaper directly
/// (aliased, no antialiasing at all — the honest baseline ADAA is
/// meant to improve on, not oversampling, which phase 1 deliberately
/// excludes) vs. through [`Adaa`], and checks that ADAA measurably
/// reduces energy at a specific, predictable *aliased* distortion
/// product — not just "the spectra differ somehow."
///
/// Choice of test tone (`F0_HZ` = 9kHz at `SAMPLE_RATE_HZ` = 48kHz):
/// a hard/soft clipper's odd-harmonic series puts the 3rd harmonic at
/// 27kHz, above the 24kHz Nyquist limit — it folds back
/// (`48kHz - 27kHz`) to 21kHz. At `FFT_LEN` = 8192, `9000`, `18000`
/// (2nd harmonic, unaliased) and `21000` (the folded 3rd harmonic) Hz
/// all land on exact, distinct integer FFT bins (1536 / 3072 / 3584 —
/// see the `bin_for_hz` values asserted in
/// `test_tone_lands_on_exact_bins` below), so the aliased product can
/// be read at a single bin with no spectral leakage from the
/// fundamental or its legitimate lower harmonics muddying the
/// comparison.
#[cfg(test)]
mod aliasing_tests {
    use super::*;
    use std::f32::consts::TAU;

    const SAMPLE_RATE_HZ: f32 = 48_000.0;
    const FFT_LEN: usize = 8192;
    const F0_HZ: f32 = 9_000.0;
    /// `48kHz - 3*9kHz = 21kHz` — where the clipper's own 3rd harmonic
    /// folds back to once it exceeds Nyquist.
    const ALIASED_PRODUCT_HZ: f32 = 21_000.0;

    fn bin_for_hz(hz: f32) -> usize {
        (hz * FFT_LEN as f32 / SAMPLE_RATE_HZ).round() as usize
    }

    #[test]
    fn test_tone_lands_on_exact_bins() {
        // If these ever go fractional (e.g. from changing SAMPLE_RATE_HZ/
        // F0_HZ/FFT_LEN without checking), the whole harness starts
        // reading spectral leakage instead of a clean bin — so pin the
        // exact values down explicitly.
        assert_eq!(bin_for_hz(F0_HZ), 1536);
        assert_eq!(bin_for_hz(2.0 * F0_HZ), 3072);
        assert_eq!(bin_for_hz(ALIASED_PRODUCT_HZ), 3584);
    }

    /// Runs `amplitude * sin(2*pi*F0_HZ*n/SAMPLE_RATE_HZ)` through
    /// `direct` (no antialiasing) and through `adaa`, and returns the
    /// magnitude in dB, at `ALIASED_PRODUCT_HZ`, of each.
    fn aliased_product_db(mut direct: impl FnMut(f32) -> f32, mut adaa: impl FnMut(f32) -> f32, amplitude: f32) -> (f32, f32) {
        let mut direct_samples = Vec::with_capacity(FFT_LEN);
        let mut adaa_samples = Vec::with_capacity(FFT_LEN);
        for n in 0..FFT_LEN {
            let x = amplitude * (TAU * F0_HZ * n as f32 / SAMPLE_RATE_HZ).sin();
            direct_samples.push(direct(x));
            adaa_samples.push(adaa(x));
        }
        let window = fft::hann_window(FFT_LEN);
        let direct_spectrum = fft::magnitude_spectrum_db(&direct_samples, &window);
        let adaa_spectrum = fft::magnitude_spectrum_db(&adaa_samples, &window);
        let bin = bin_for_hz(ALIASED_PRODUCT_HZ);
        (direct_spectrum[bin], adaa_spectrum[bin])
    }

    #[test]
    fn adaa_reduces_the_aliased_distortion_product_for_hard_clip() {
        // Amplitude must exceed HardClip's own ±1.0 threshold for any
        // clipping (and therefore any harmonic content to alias) to
        // happen at all — 0.8 was tried first and silently measured
        // pure FFT noise floor instead of a real distortion product,
        // since eval(x) == x for every sample at that amplitude.
        let mut adaa = Adaa::new(HardClip);
        let (direct_db, adaa_db) = aliased_product_db(|x| HardClip.eval(x), |x| adaa.process(x), 1.8);
        println!("HardClip @ 21kHz alias product: direct={direct_db:.1}dB, ADAA={adaa_db:.1}dB, reduction={:.1}dB", direct_db - adaa_db);
        assert!(adaa_db < direct_db - 3.0, "expected ADAA to reduce the aliased product by >3dB, got direct={direct_db}dB adaa={adaa_db}dB");
    }

    #[test]
    fn adaa_reduces_the_aliased_distortion_product_for_tanh_saturate() {
        // A driven amplitude (>1.0) — undriven tanh(sin(x)) at
        // amplitude 1.0 is close enough to linear that it doesn't
        // generate much harmonic content to alias in the first place;
        // this is the "how hard the Drive knob is pushing" phase 1
        // deliberately leaves to the caller, per this module's own
        // top-of-file doc comment.
        let mut adaa = Adaa::new(TanhSaturate);
        let (direct_db, adaa_db) = aliased_product_db(|x| TanhSaturate.eval(x), |x| adaa.process(x), 4.0);
        println!("TanhSaturate @ 21kHz alias product: direct={direct_db:.1}dB, ADAA={adaa_db:.1}dB, reduction={:.1}dB", direct_db - adaa_db);
        assert!(adaa_db < direct_db - 3.0, "expected ADAA to reduce the aliased product by >3dB, got direct={direct_db}dB adaa={adaa_db}dB");
    }
}
