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
        Self {
            shaper,
            x_prev: 0.0,
            primed: false,
        }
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

    /// Mutable access to the wrapped shaper — for a stateful
    /// [`Waveshaper`] like [`CustomCurveWaveshaper`] whose own curve
    /// needs live updates (the user editing it) without losing this
    /// `Adaa`'s own carried-over sample history the way replacing the
    /// whole `Adaa` (`*self = Adaa::new(new_shaper)`) would. A curve
    /// edit isn't the kind of discontinuity [`Self::reset`] exists
    /// for — the underlying audio signal itself hasn't jumped, only
    /// the shape mapping it goes through.
    pub fn shaper_mut(&mut self) -> &mut W {
        &mut self.shaper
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
        Self {
            bias: Self::DEFAULT_BIAS,
        }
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
        Self {
            positive_threshold: Self::DEFAULT_POSITIVE_THRESHOLD,
            negative_threshold: Self::DEFAULT_NEGATIVE_THRESHOLD,
        }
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
        Self {
            bit_depth: bit_depth.max(1.0),
            downsample_factor: downsample_factor.max(1),
            hold_countdown: 0,
            held_value: 0.0,
        }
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

    /// Updates `bit_depth`/`downsample_factor` in place, without
    /// resetting `held_value`/`hold_countdown` the way constructing a
    /// fresh `Bitcrusher` would — for a caller (e.g. a live Drive knob
    /// driving how aggressive a "Crush" character model is) that wants
    /// to change these every block without introducing an audible
    /// click at each block boundary. `hold_countdown` is clamped down
    /// to the new `downsample_factor` if it would otherwise be left
    /// holding longer than the new factor calls for.
    pub fn set_params(&mut self, bit_depth: f32, downsample_factor: u32) {
        self.bit_depth = bit_depth.max(1.0);
        self.downsample_factor = downsample_factor.max(1);
        self.hold_countdown = self.hold_countdown.min(self.downsample_factor);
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
        let params = biquad::FilterParams {
            kind: biquad::FilterKind::HighPass,
            freq_hz: DC_BLOCK_HZ,
            gain_db: 0.0,
            q: biquad::MAX_LOWPASS_HIGHPASS_Q,
        };
        Self {
            filter: biquad::Biquad::new(biquad::BiquadCoeffs::from_params(&params, sample_rate)),
        }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.filter.process(x)
    }
}

// ============================================================
// Custom curve mode — a Waveshaper built from crates/curve points
// ============================================================

/// How finely [`CustomCurveWaveshaper`] samples the user's own curve
/// into its lookup tables. `curve::evaluate_curve` itself is cheap (a
/// handful of points, linear scan), but re-evaluating it per audio
/// sample would still be wasteful and — worse — has no antiderivative
/// of its own to hand ADAA; sampling it once into a table on rebuild
/// and interpolating that table both per-sample gives ADAA a real
/// (numerically integrated) antiderivative to work with. 513 = 2⁹ + 1,
/// dense enough that linear interpolation between adjacent samples
/// introduces negligible error for anything but a near-vertical
/// corner segment.
const CUSTOM_CURVE_TABLE_LEN: usize = 513;

/// Turns a `crates/curve` point list into a [`Waveshaper`] — the
/// bridge `plans/R.Saturation.md`'s custom curve mode needs to feed
/// the same ADAA pipeline the built-in character models use. Domain
/// and range are both the fixed `-1.0..=1.0` bipolar audio range
/// (`CurvePoint::time` = input sample value, `CurvePoint::value` =
/// output sample value) — the caller is responsible for supplying
/// points that span that domain.
///
/// Works by sampling `curve::evaluate_curve` once into
/// [`CUSTOM_CURVE_TABLE_LEN`] evenly-spaced points across `-1.0..=1.0`
/// (`eval_table`), then numerically integrating that table via the
/// trapezoidal rule into a second table (`antideriv_table`) — a
/// discretized antiderivative in place of an analytic one, since an
/// arbitrary freehand curve has no closed form to differentiate. Both
/// [`Waveshaper::eval`]/[`Waveshaper::antiderivative`] then just
/// linearly interpolate into their own table. Both `Vec`s are sized
/// once and reused in place on every [`Self::rebuild`] call (no
/// reallocation after the first `rebuild`/`from_points`) — this type
/// is meant to be rebuilt on the audio thread whenever the user's
/// curve changes, and repeated heap allocation there would work
/// against this project's own real-time-safety conventions even
/// though nothing here technically blocks.
pub struct CustomCurveWaveshaper {
    eval_table: Vec<f32>,
    antideriv_table: Vec<f32>,
}

impl CustomCurveWaveshaper {
    /// A flat identity-ish curve (silent/pass-through) — a safe
    /// starting point before the caller's first real `rebuild`.
    pub fn new() -> Self {
        let mut this = Self {
            eval_table: Vec::with_capacity(CUSTOM_CURVE_TABLE_LEN),
            antideriv_table: Vec::with_capacity(CUSTOM_CURVE_TABLE_LEN),
        };
        let identity = [
            curve::CurvePoint {
                id: 0,
                time: -1.0,
                value: -1.0,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            },
            curve::CurvePoint {
                id: 1,
                time: 1.0,
                value: 1.0,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            },
        ];
        this.rebuild(&identity);
        this
    }

    /// Re-samples `points` (must be sorted by `time`, per
    /// `crates/curve`'s own contract) into this waveshaper's tables.
    /// `points` empty is treated as silence (constant `0.0`) rather
    /// than panicking — `curve::evaluate_curve` itself already returns
    /// `None` for that case, propagated here as a flat curve so a
    /// caller mid-way through constructing a fresh point set never
    /// hits a panic on the audio thread.
    pub fn rebuild(&mut self, points: &[curve::CurvePoint]) {
        self.eval_table.clear();
        for i in 0..CUSTOM_CURVE_TABLE_LEN {
            let x = -1.0 + 2.0 * i as f32 / (CUSTOM_CURVE_TABLE_LEN - 1) as f32;
            let y = curve::evaluate_curve(points, x)
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            self.eval_table.push(y);
        }
        let dx = 2.0 / (CUSTOM_CURVE_TABLE_LEN - 1) as f32;
        self.antideriv_table.clear();
        self.antideriv_table.push(0.0);
        let mut acc = 0.0;
        for i in 1..CUSTOM_CURVE_TABLE_LEN {
            acc += 0.5 * (self.eval_table[i - 1] + self.eval_table[i]) * dx;
            self.antideriv_table.push(acc);
        }
    }

    fn lookup(table: &[f32], x: f32) -> f32 {
        let x = x.clamp(-1.0, 1.0);
        let pos = (x + 1.0) * 0.5 * (CUSTOM_CURVE_TABLE_LEN - 1) as f32;
        let i0 = (pos.floor() as usize).min(CUSTOM_CURVE_TABLE_LEN - 2);
        let frac = pos - i0 as f32;
        table[i0] + (table[i0 + 1] - table[i0]) * frac
    }
}

impl Default for CustomCurveWaveshaper {
    fn default() -> Self {
        Self::new()
    }
}

impl Waveshaper for CustomCurveWaveshaper {
    fn eval(&self, x: f32) -> f32 {
        Self::lookup(&self.eval_table, x)
    }
    fn antiderivative(&self, x: f32) -> f32 {
        Self::lookup(&self.antideriv_table, x)
    }
}

// ============================================================
// Light oversampling — generic halfband-FIR-based 2x/4x, for the
// remaining aliasing margin ADAA alone doesn't close (plans/
// R.Saturation.md's own "ADAA doing the heavy lifting, a modest
// oversampling factor on top for the remaining margin" design).
// ============================================================

fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-8 {
        1.0
    } else {
        (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x)
    }
}

fn blackman_window(k: usize, n: usize) -> f32 {
    use std::f32::consts::PI;
    let x = k as f32 / (n - 1) as f32;
    0.42 - 0.5 * (2.0 * PI * x).cos() + 0.08 * (4.0 * PI * x).cos()
}

/// Odd tap count for the halfband design below — same "15-tap
/// Blackman-windowed halfband" shape `src/oversampling.rs`'s own
/// master-bus oversampler already uses (that file's own design is not
/// reusable here across the crate boundary — see this crate's own
/// history — but the design itself is proven in this codebase, worth
/// repeating rather than inventing a different filter shape).
const HALFBAND_TAPS: usize = 15;

/// A windowed-sinc halfband lowpass (cutoff at exactly a quarter of
/// the *operating* sample rate — the Nyquist of whatever original rate
/// this operating rate is 2x of), normalized to exactly unity DC gain
/// (dividing the raw windowed-sinc coefficients by their own sum, so
/// truncating to [`HALFBAND_TAPS`] taps doesn't leave a slight gain
/// error the way an un-normalized ideal-response truncation would).
fn design_halfband() -> [f32; HALFBAND_TAPS] {
    let m = (HALFBAND_TAPS - 1) as f32 / 2.0;
    let mut raw = [0.0f32; HALFBAND_TAPS];
    for (k, slot) in raw.iter_mut().enumerate() {
        let n = k as f32 - m;
        *slot = 0.5 * sinc(0.5 * n) * blackman_window(k, HALFBAND_TAPS);
    }
    let sum: f32 = raw.iter().sum();
    for c in raw.iter_mut() {
        *c /= sum;
    }
    raw
}

/// One running halfband FIR section — a plain circular-buffer
/// convolution (not the "skip the structurally-zero even taps"
/// optimization `src/oversampling.rs`'s own `HalfbandFilter` uses;
/// correctness over that specific micro-optimization here, since a
/// 15-tap convolution per sample is already cheap relative to the
/// waveshaping itself). Used at unity gain for a downsample stage
/// (filter-then-decimate keeps the passband amplitude unchanged); an
/// upsample stage additionally multiplies its own output by 2 (see
/// [`Oversampler2x::process`]) to restore the amplitude zero-stuffing
/// halves.
struct HalfbandFilter {
    coeffs: [f32; HALFBAND_TAPS],
    delay: [f32; HALFBAND_TAPS],
    pos: usize,
}

impl HalfbandFilter {
    fn new() -> Self {
        Self {
            coeffs: design_halfband(),
            delay: [0.0; HALFBAND_TAPS],
            pos: 0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let n = HALFBAND_TAPS;
        self.delay[self.pos] = x;
        let mut acc = 0.0;
        for (k, &c) in self.coeffs.iter().enumerate() {
            let idx = (self.pos + n - k) % n;
            acc += c * self.delay[idx];
        }
        self.pos = (self.pos + 1) % n;
        acc
    }

    fn reset(&mut self) {
        self.delay = [0.0; HALFBAND_TAPS];
        self.pos = 0;
    }
}

/// 2x oversampling around an arbitrary per-sample nonlinearity: for
/// each input sample, upsamples to two samples at 2x the rate
/// (zero-stuff + halfband lowpass, gain-compensated back to unity),
/// applies `f` to each of those two (this is where the actual
/// waveshaping happens — at the higher rate, so its own harmonics that
/// would exceed the *original* Nyquist still have headroom before they
/// exceed the *oversampled* Nyquist), then downsamples back to one
/// output sample (halfband lowpass + decimate, discarding every other
/// filtered sample).
pub struct Oversampler2x {
    up: HalfbandFilter,
    down: HalfbandFilter,
}

impl Oversampler2x {
    pub fn new() -> Self {
        Self {
            up: HalfbandFilter::new(),
            down: HalfbandFilter::new(),
        }
    }

    /// Processes one input sample through `f` at 2x the caller's own
    /// sample rate, returning one output sample.
    pub fn process(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let s0 = self.up.process(x) * 2.0;
        let s1 = self.up.process(0.0) * 2.0;
        let w0 = f(s0);
        let w1 = f(s1);
        // Decimate: filter both (a decimating filter must see every
        // sample to reject images correctly), keep only the second of
        // each pair — an arbitrary but fixed decimation phase, kept
        // consistent call to call.
        let _ = self.down.process(w0);
        self.down.process(w1)
    }

    pub fn reset(&mut self) {
        self.up.reset();
        self.down.reset();
    }

    /// This stage's own added latency, in *original-rate* samples: the
    /// up- and down-stage halfband filters each contribute
    /// `(HALFBAND_TAPS - 1) / 2` samples of group delay at the 2x
    /// operating rate, i.e. half that many at the original rate;
    /// summed, the two stages' original-rate delays add back up to
    /// exactly `(HALFBAND_TAPS - 1) / 2` again.
    pub fn latency_samples() -> u32 {
        (HALFBAND_TAPS as u32 - 1) / 2
    }
}

impl Default for Oversampler2x {
    fn default() -> Self {
        Self::new()
    }
}

/// 4x oversampling — two [`Oversampler2x`] stages nested (the inner
/// stage's own `f` runs at 4x the caller's original rate), rather than
/// a separately-designed 4-times filter. `plans/R.Saturation.md`'s own
/// "Off/Light/Heavy" oversampling amount — this is `Heavy`.
pub struct Oversampler4x {
    outer: Oversampler2x,
    inner: Oversampler2x,
}

impl Oversampler4x {
    pub fn new() -> Self {
        Self {
            outer: Oversampler2x::new(),
            inner: Oversampler2x::new(),
        }
    }

    pub fn process(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let inner = &mut self.inner;
        self.outer.process(x, |s| inner.process(s, &mut f))
    }

    pub fn reset(&mut self) {
        self.outer.reset();
        self.inner.reset();
    }

    /// The outer stage's own delay is in original-rate samples
    /// already; the inner stage runs at 2x (post-outer-upsampling)
    /// rate, so its own delay contributes half as many original-rate
    /// samples.
    pub fn latency_samples() -> u32 {
        (Oversampler2x::latency_samples() as f32 + Oversampler2x::latency_samples() as f32 / 2.0)
            .round() as u32
    }
}

impl Default for Oversampler4x {
    fn default() -> Self {
        Self::new()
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
            let numeric_derivative =
                (shaper.antiderivative(x + H) - shaper.antiderivative(x - H)) / (2.0 * H);
            let direct = shaper.eval(x);
            assert!(
                (numeric_derivative - direct).abs() < 1e-2,
                "x={x}: F'(x)={numeric_derivative} vs f(x)={direct}"
            );
        }
    }

    const TEST_XS: [f32; 13] = [
        -3.0, -2.0, -1.5, -1.1, -1.0, -0.5, -0.001, 0.0, 0.001, 0.5, 1.0, 1.1, 2.0,
    ];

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
        assert!(
            asymmetry > 0.01,
            "asymmetry was only {asymmetry}, expected a real difference"
        );
    }

    #[test]
    fn diode_clip_thresholds_are_asymmetric_by_default() {
        let shaper = DiodeClip::default();
        assert_eq!(shaper.eval(10.0), DiodeClip::DEFAULT_POSITIVE_THRESHOLD);
        assert_eq!(shaper.eval(-10.0), DiodeClip::DEFAULT_NEGATIVE_THRESHOLD);
        assert_ne!(
            DiodeClip::DEFAULT_POSITIVE_THRESHOLD,
            -DiodeClip::DEFAULT_NEGATIVE_THRESHOLD
        );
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
                    assert!(
                        y.is_finite(),
                        "{shaper_name} produced non-finite output at x={x}: {y}"
                    );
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
            assert_eq!(
                bc.process(0.1),
                first,
                "should still be holding the first call's own value"
            );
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
        assert!(
            last.abs() < 0.01,
            "steady 0.5 DC input should have settled near 0, got {last}"
        );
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
        assert!(
            peak > 0.95,
            "440Hz peak should survive close to unity, got {peak}"
        );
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
    fn aliased_product_db(
        mut direct: impl FnMut(f32) -> f32,
        mut adaa: impl FnMut(f32) -> f32,
        amplitude: f32,
    ) -> (f32, f32) {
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
        let (direct_db, adaa_db) =
            aliased_product_db(|x| HardClip.eval(x), |x| adaa.process(x), 1.8);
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
        let (direct_db, adaa_db) =
            aliased_product_db(|x| TanhSaturate.eval(x), |x| adaa.process(x), 4.0);
        println!("TanhSaturate @ 21kHz alias product: direct={direct_db:.1}dB, ADAA={adaa_db:.1}dB, reduction={:.1}dB", direct_db - adaa_db);
        assert!(adaa_db < direct_db - 3.0, "expected ADAA to reduce the aliased product by >3dB, got direct={direct_db}dB adaa={adaa_db}dB");
    }

    /// Phase 2: confirms 2x oversampling further reduces the same
    /// aliased product *on top of* ADAA alone — `plans/R.Saturation.md`'s
    /// own "light oversampling combined with ADAA beats either alone"
    /// design, not just "oversampling alone helps."
    #[test]
    fn oversampling_2x_further_reduces_the_aliased_product_beyond_adaa_alone_for_hard_clip() {
        let mut adaa_only = Adaa::new(HardClip);
        let mut adaa_samples = Vec::with_capacity(FFT_LEN);
        let mut oversampled = Oversampler2x::new();
        let mut adaa_for_os = Adaa::new(HardClip);
        let mut oversampled_samples = Vec::with_capacity(FFT_LEN);
        for n in 0..FFT_LEN {
            let x = 1.8 * (TAU * F0_HZ * n as f32 / SAMPLE_RATE_HZ).sin();
            adaa_samples.push(adaa_only.process(x));
            oversampled_samples.push(oversampled.process(x, |s| adaa_for_os.process(s)));
        }
        let window = fft::hann_window(FFT_LEN);
        let adaa_spectrum = fft::magnitude_spectrum_db(&adaa_samples, &window);
        let oversampled_spectrum = fft::magnitude_spectrum_db(&oversampled_samples, &window);
        let bin = bin_for_hz(ALIASED_PRODUCT_HZ);
        let (adaa_db, os_db) = (adaa_spectrum[bin], oversampled_spectrum[bin]);
        println!("HardClip @ 21kHz alias product: ADAA alone={adaa_db:.1}dB, ADAA+2x oversampling={os_db:.1}dB, further reduction={:.1}dB", adaa_db - os_db);
        // A modest margin (not the >3dB ADAA-alone tests use above):
        // ADAA has already done most of the work on this specific
        // 21kHz product by the time oversampling gets a turn, and a
        // 15-tap halfband filter's own stopband rejection is nowhere
        // near a "mastering-grade" 64+-tap design's — leaving real but
        // limited extra headroom here. The measured improvement is
        // consistently a few dB; 1.5dB is a robust floor that still
        // fails if oversampling stops doing anything at all.
        assert!(os_db < adaa_db - 1.5, "expected 2x oversampling to further reduce the aliased product beyond ADAA alone, got adaa={adaa_db}dB os={os_db}dB");
    }
}

#[cfg(test)]
mod oversampling_tests {
    use super::*;

    #[test]
    fn oversampler_2x_with_an_identity_function_reproduces_a_low_frequency_tone() {
        // A low-frequency (well below Nyquist) sine through an identity
        // waveshaper should survive 2x oversampling essentially intact
        // (aside from the fixed group delay and a little filter
        // ripple) — a sanity check that the up/downsample round trip
        // itself is correct, independent of any waveshaping.
        let mut os = Oversampler2x::new();
        let sample_rate = 48_000.0f32;
        let freq = 440.0f32;
        let n_samples = 4000;
        let latency = Oversampler2x::latency_samples() as usize;
        let mut max_error = 0.0f32;
        for n in 0..n_samples {
            let x = (std::f32::consts::TAU * freq * n as f32 / sample_rate).sin();
            let y = os.process(x, |s| s);
            if n >= latency + 200 {
                let expected =
                    (std::f32::consts::TAU * freq * (n - latency) as f32 / sample_rate).sin();
                max_error = max_error.max((y - expected).abs());
            }
        }
        assert!(max_error < 0.05, "identity round-trip through Oversampler2x drifted too far from the delayed input, max_error={max_error}");
    }

    #[test]
    fn oversampler_2x_output_never_produces_nan_or_infinity() {
        let mut os = Oversampler2x::new();
        let mut x = -3.0f32;
        while x <= 3.0 {
            let y = os.process(x, |s| HardClip.eval(s));
            assert!(y.is_finite(), "non-finite output at x={x}: {y}");
            x += 0.01;
        }
    }

    #[test]
    fn oversampler_4x_output_never_produces_nan_or_infinity() {
        let mut os = Oversampler4x::new();
        let mut x = -3.0f32;
        while x <= 3.0 {
            let y = os.process(x, |s| HardClip.eval(s));
            assert!(y.is_finite(), "non-finite output at x={x}: {y}");
            x += 0.01;
        }
    }

    #[test]
    fn oversampler_4x_calls_its_closure_four_times_per_input_sample() {
        let mut os = Oversampler4x::new();
        let mut calls = 0u32;
        os.process(0.5, |s| {
            calls += 1;
            s
        });
        assert_eq!(
            calls, 4,
            "4x oversampling should invoke the nonlinearity 4 times per input sample"
        );
    }

    #[test]
    fn oversampler_2x_calls_its_closure_two_times_per_input_sample() {
        let mut os = Oversampler2x::new();
        let mut calls = 0u32;
        os.process(0.5, |s| {
            calls += 1;
            s
        });
        assert_eq!(calls, 2);
    }

    #[test]
    fn latency_figures_are_small_and_4x_is_larger_than_2x() {
        let l2 = Oversampler2x::latency_samples();
        let l4 = Oversampler4x::latency_samples();
        assert!(l2 > 0 && l2 < 50, "unexpected 2x latency: {l2}");
        assert!(
            l4 > l2,
            "4x oversampling should add more latency than 2x, got l2={l2} l4={l4}"
        );
    }
}

#[cfg(test)]
mod custom_curve_tests {
    use super::*;

    #[test]
    fn default_identity_curve_is_close_to_a_straight_line() {
        let shaper = CustomCurveWaveshaper::new();
        for x in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let y = shaper.eval(x);
            assert!(
                (y - x).abs() < 0.01,
                "expected identity curve eval({x}) ≈ {x}, got {y}"
            );
        }
    }

    #[test]
    fn rebuilding_with_a_corner_point_produces_a_visible_kink() {
        let mut shaper = CustomCurveWaveshaper::new();
        let points = [
            curve::CurvePoint {
                id: 0,
                time: -1.0,
                value: -1.0,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            },
            curve::CurvePoint {
                id: 1,
                time: 0.0,
                value: 1.0,
                tension: 0.0,
                kind: curve::PointKind::Corner,
            },
            curve::CurvePoint {
                id: 2,
                time: 1.0,
                value: -1.0,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            },
        ];
        shaper.rebuild(&points);
        // A sharp peak at x=0 — values just below and just above 0
        // should both be close to the peak (1.0), not smoothly bowed
        // toward it, since both segments touching the Corner point are
        // forced straight.
        assert!(shaper.eval(-0.02) > 0.9);
        assert!(shaper.eval(0.02) > 0.9);
        assert!((shaper.eval(0.0) - 1.0).abs() < 0.01);
    }

    #[test]
    fn antiderivative_matches_eval_via_finite_difference() {
        let mut shaper = CustomCurveWaveshaper::new();
        let points = [
            curve::CurvePoint {
                id: 0,
                time: -1.0,
                value: -0.6,
                tension: 0.4,
                kind: curve::PointKind::Smooth,
            },
            curve::CurvePoint {
                id: 1,
                time: 0.3,
                value: 0.2,
                tension: -0.3,
                kind: curve::PointKind::Smooth,
            },
            curve::CurvePoint {
                id: 2,
                time: 1.0,
                value: 0.9,
                tension: 0.0,
                kind: curve::PointKind::Smooth,
            },
        ];
        shaper.rebuild(&points);
        const H: f32 = 1e-3;
        for x in [-0.9, -0.4, 0.0, 0.3, 0.6, 0.9] {
            let numeric_derivative =
                (shaper.antiderivative(x + H) - shaper.antiderivative(x - H)) / (2.0 * H);
            let direct = shaper.eval(x);
            assert!(
                (numeric_derivative - direct).abs() < 0.05,
                "x={x}: F'(x)={numeric_derivative} vs f(x)={direct}"
            );
        }
    }

    #[test]
    fn adaa_wraps_a_custom_curve_without_producing_non_finite_output() {
        let mut shaper = CustomCurveWaveshaper::new();
        shaper.rebuild(&[
            curve::CurvePoint {
                id: 0,
                time: -1.0,
                value: -1.0,
                tension: 0.0,
                kind: curve::PointKind::Corner,
            },
            curve::CurvePoint {
                id: 1,
                time: 1.0,
                value: 1.0,
                tension: 0.0,
                kind: curve::PointKind::Corner,
            },
        ]);
        let mut adaa = Adaa::new(shaper);
        let mut x = -2.0f32;
        while x <= 2.0 {
            let y = adaa.process(x);
            assert!(y.is_finite(), "non-finite ADAA output at x={x}: {y}");
            x += 0.001;
        }
    }

    #[test]
    fn empty_points_produce_silence_rather_than_panicking() {
        let mut shaper = CustomCurveWaveshaper::new();
        shaper.rebuild(&[]);
        assert_eq!(shaper.eval(0.5), 0.0);
    }
}
