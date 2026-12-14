//! The Saturation plugin's waveshaping library: five named
//! nonlinearities (hard clip, soft clip, tanh, asymmetric tube, diode)
//! implementing [`Waveshaper`] (a curve plus its antiderivative) for
//! first-order Antiderivative Antialiasing ([`Adaa`], Parker et al.),
//! which approximates oversample/distort/filter/downsample cheaply.
//! [`Bitcrusher`] is a separate, deliberately non-antialiased path.
//! [`DcBlocker`] removes the DC the asymmetric curves add. No Drive is
//! baked into any curve; the caller applies pre-gain to `x`.

mod sparse_halfband;
pub use sparse_halfband::{HalfbandStage, SparseHalfband, STAGE_LATENCY_FRAMES};

// The Waveshaper trait + ADAA wrapper

/// One waveshaping curve: `eval` plus its antiderivative, needed by
/// [`Adaa::process`]. A GUI preview can call `eval` alone.
pub trait Waveshaper {
    /// f(x) — this curve's own value at `x`.
    fn eval(&self, x: f32) -> f32;
    /// F(x) — `eval`'s own antiderivative, in f64: two nearby values differ in their last
    /// digits only, and an f32 ulp of F (about 3e-8 near full scale) divided by the small gap
    /// between two samples is audible noise on a driven peak. F(0) must be 0 and F accurate
    /// relative to its own size near 0: an offset of 1e-16 there, divided by the gap of a
    /// decaying tail, is a burst of noise out of silence.
    fn antiderivative(&self, x: f32) -> f64;
}

/// Wraps any [`Waveshaper`] with first-order ADAA. One instance per
/// signal path: it carries a one-sample history.
#[derive(Clone, Copy, Debug)]
pub struct Adaa<W> {
    shaper: W,
    x_prev: f32,
    /// The first sample has no previous to difference against.
    primed: bool,
    /// F(`x_prev`) under the current shaper, kept from the last call; `None` once the shaper
    /// may have changed (`shaper_mut`) or the last quotient did not need it. The same shaper at
    /// the same point gives the same F, so using it is bit-identical to recomputing.
    anti_prev: Option<f64>,
}

impl<W: Waveshaper + Default> Default for Adaa<W> {
    fn default() -> Self {
        Self::new(W::default())
    }
}

impl<W: Waveshaper> Adaa<W> {
    pub fn new(shaper: W) -> Self {
        Self {
            shaper,
            x_prev: 0.0,
            primed: false,
            anti_prev: None,
        }
    }

    /// Processes one sample, returning the antialiased output.
    pub fn process(&mut self, x: f32) -> f32 {
        let y = if !self.primed {
            self.shaper.eval(x)
        } else {
            // Exact in f64 (two f32s), so only identical samples have no quotient. Every
            // antiderivative is zero at 0 and accurate relative to its own size there, so the
            // quotient needs no floor on the gap.
            let delta = f64::from(x) - f64::from(self.x_prev);
            if delta != 0.0 {
                let anti = self.shaper.antiderivative(x);
                let prev = self
                    .anti_prev
                    .unwrap_or_else(|| self.shaper.antiderivative(self.x_prev));
                self.anti_prev = Some(anti);
                ((anti - prev) / delta) as f32
            } else {
                self.anti_prev = None;
                self.shaper.eval(x)
            }
        };
        self.x_prev = x;
        self.primed = true;
        y
    }

    /// Drops the carried-over sample; call on a known input discontinuity
    /// (note-off, bypass toggle) so the next call doesn't difference
    /// across it.
    pub fn reset(&mut self) {
        self.primed = false;
        self.anti_prev = None;
    }

    /// The wrapped curve's plain evaluation, for a GUI preview.
    pub fn eval_curve(&self, x: f32) -> f32 {
        self.shaper.eval(x)
    }

    /// Mutable access to the shaper, so a [`CustomCurveWaveshaper`] can
    /// be updated live without losing this `Adaa`'s history (a curve edit
    /// isn't a signal discontinuity).
    pub fn shaper_mut(&mut self) -> &mut W {
        self.anti_prev = None;
        &mut self.shaper
    }
}

// The five character-model curves

/// A sharp cutoff at `±1.0`: the harshest, and the one most in need of
/// ADAA.
#[derive(Clone, Copy, Debug, Default)]
pub struct HardClip;

impl Waveshaper for HardClip {
    fn eval(&self, x: f32) -> f32 {
        x.clamp(-1.0, 1.0)
    }
    // F is the running integral of clamp, continuous at ±1 with the x²/2
    // middle branch.
    fn antiderivative(&self, x: f32) -> f64 {
        let x = f64::from(x);
        if x.abs() > 1.0 {
            x.abs() - 0.5
        } else {
            x * x * 0.5
        }
    }
}

/// A smooth cubic approaching its `±2/3` ceiling (the standard cubic
/// soft-clipper's asymptote, left unscaled so the antiderivative stays
/// an exact polynomial).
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
    // Middle: x²/2 - x⁴/12; outer branches linear, continuous at ±1.
    fn antiderivative(&self, x: f32) -> f64 {
        const F_AT_ONE: f64 = 5.0 / 12.0;
        let x = f64::from(x);
        if x >= 1.0 {
            F_AT_ONE + (2.0 / 3.0) * (x - 1.0)
        } else if x <= -1.0 {
            F_AT_ONE - (2.0 / 3.0) * (x + 1.0)
        } else {
            x * x * 0.5 - x * x * x * x / 12.0
        }
    }
}

/// Terms of the power series [`tanh_series`] returns.
const SERIES_TERMS: usize = 24;

/// Below this magnitude the tanh-family antiderivatives are a power series, above it a form in
/// `exp` and `ln`. The series is what keeps F accurate relative to its own size (about x²)
/// near 0, where any formula that adds terms of order x and subtracts them again leaves a
/// rounding error of order x, which the quotient divides by a gap of order x and reads out as
/// a constant: noise out of a silent tail. It converges like (x / 1.57)^n (the nearest pole of
/// tanh), so 24 terms reach 1e-16 at 0.3, with no `sinh` call. The exp form loses about 1e-16
/// absolute to cancellation, against F(0.3) = 0.044 and a gap of at least an f32 ulp: under
/// 1e-8 of the output.
const SERIES_BELOW: f64 = 0.3;

/// The coefficients `d` of `F(x) = x² (d[0] + d[1] x + ...)`, the antiderivative from 0 of
/// `tanh(b + x) - t` with `t = tanh(b)`: tanh's Taylor coefficients `c` at `b` follow from
/// `tanh' = 1 - tanh²` (`(n+1) c[n+1] = -sum c[k] c[n-k]`), and `d[k] = c[k+1] / (k+2)`.
const fn tanh_series(t: f64) -> [f64; SERIES_TERMS] {
    let mut c = [0.0; SERIES_TERMS + 1];
    c[0] = t;
    c[1] = 1.0 - t * t;
    let mut n = 1;
    while n < SERIES_TERMS {
        let (mut sum, mut k) = (0.0, 0);
        while k <= n {
            sum += c[k] * c[n - k];
            k += 1;
        }
        c[n + 1] = -sum / (n + 1) as f64;
        n += 1;
    }
    let mut d = [0.0; SERIES_TERMS];
    let mut k = 0;
    while k < SERIES_TERMS {
        d[k] = c[k + 1] / (k + 2) as f64;
        k += 1;
    }
    d
}

fn series(d: &[f64; SERIES_TERMS], x: f64) -> f64 {
    d.iter().rev().fold(0.0, |acc, &dk| acc * x + dk) * x * x
}

/// `ln(cosh(x))`'s series: [`tanh_series`] at `b = 0`.
const LN_COSH_SERIES: [f64; SERIES_TERMS] = tanh_series(0.0);

/// `ln(cosh(x))`, finite for every x (`cosh` is inf past |x| of about 89, which ADAA would
/// turn into NaN).
fn ln_cosh(x: f64) -> f64 {
    let a = x.abs();
    if a < SERIES_BELOW {
        series(&LN_COSH_SERIES, a)
    } else {
        a + (-2.0 * a).exp().ln_1p() - std::f64::consts::LN_2
    }
}

/// `tanh(gain * x) / gain`: a tanh soft clip with its makeup gain (gain 1 is plain `tanh`,
/// [`TanhSaturate`]; the Delay's feedback clip moves it with Drive). [`Adaa`] differences both
/// samples with the current gain.
#[derive(Clone, Copy, Debug)]
pub struct DrivenTanh {
    gain: f32,
}

/// Plain `tanh(x)`, a neutral default. `crates/warmth` is a level-matched
/// biased-tanh stage of its own for the Drum Kit and future instruments.
pub type TanhSaturate = DrivenTanh;

impl Default for DrivenTanh {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl DrivenTanh {
    /// `gain` must be above 0.
    pub fn new(gain: f32) -> Self {
        debug_assert!(gain > 0.0, "gain {gain}");
        Self { gain }
    }

    pub fn set_gain(&mut self, gain: f32) {
        debug_assert!(gain > 0.0, "gain {gain}");
        self.gain = gain;
    }
}

impl Waveshaper for DrivenTanh {
    fn eval(&self, x: f32) -> f32 {
        (x * self.gain).tanh() / self.gain
    }
    // ∫tanh(g x)/g dx = ln(cosh(g x)) / g².
    fn antiderivative(&self, x: f32) -> f64 {
        let g = f64::from(self.gain);
        ln_cosh(g * f64::from(x)) / (g * g)
    }
}

/// A shifted tanh, `tanh(x + bias) - tanh(bias)`, so `f(0) == 0` while
/// the two halves see different slopes: the even harmonics tube/tape
/// emulations read as "warm". `BIAS` is fixed, not user-exposed. Not
/// odd-symmetric, so DC-block downstream.
#[derive(Clone, Copy, Debug)]
pub struct AsymmetricTube {
    bias: f32,
    /// [`tanh_series`] at `tanh(bias)`.
    series: [f64; SERIES_TERMS],
}

impl AsymmetricTube {
    /// A modest asymmetry, worth re-tuning by ear.
    const DEFAULT_BIAS: f32 = 0.3;
}

impl Default for AsymmetricTube {
    fn default() -> Self {
        Self {
            bias: Self::DEFAULT_BIAS,
            series: tanh_series(f64::from(Self::DEFAULT_BIAS).tanh()),
        }
    }
}

impl Waveshaper for AsymmetricTube {
    fn eval(&self, x: f32) -> f32 {
        (x + self.bias).tanh() - self.bias.tanh()
    }
    // F(x) = ∫₀ˣ [tanh(u+b) - tanh b] du = ln(cosh(x+b)/cosh b) - tanh(b) x, with F(0) = 0.
    // With cosh(x+b) = cosh b (cosh x + tanh b sinh x) the logarithm is
    // `|x| - ln 2 + ln(1 + s + e^(-2|x|)(1 - s))`, s = tanh(b) signed like x: finite for any x.
    fn antiderivative(&self, x: f32) -> f64 {
        let x = f64::from(x);
        if x.abs() < SERIES_BELOW {
            return series(&self.series, x);
        }
        let tb = f64::from(self.bias).tanh();
        let sb = tb.copysign(x);
        let ln = x.abs() - std::f64::consts::LN_2
            + (1.0 + sb + (-2.0 * x.abs()).exp() * (1.0 - sb)).ln();
        ln - tb * x
    }
}

/// A hard clip with independent positive/negative thresholds, modelling
/// diode clipping's sharper, lopsided onset. Not odd-symmetric; DC-block
/// downstream.
#[derive(Clone, Copy, Debug)]
pub struct DiodeClip {
    positive_threshold: f32,
    negative_threshold: f32,
}

impl DiodeClip {
    /// Diodes clip earlier in one direction; a plausible starting point,
    /// not a measured circuit.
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
    // `HardClip::antiderivative` generalized to two thresholds: x²/2 in
    // the middle, t*x - t²/2 beyond threshold t.
    fn antiderivative(&self, x: f32) -> f64 {
        let beyond = |t: f32| {
            let t = f64::from(t);
            t * f64::from(x) - t * t * 0.5
        };
        if x > self.positive_threshold {
            beyond(self.positive_threshold)
        } else if x < self.negative_threshold {
            beyond(self.negative_threshold)
        } else {
            f64::from(x) * f64::from(x) * 0.5
        }
    }
}

// Bitcrusher: a separate, deliberately non-antialiased path

/// Bit-depth quantization plus optional sample-and-hold downsampling; the
/// aliasing is the point, so this never goes through [`Adaa`] (a
/// staircase has no useful antiderivative).
pub struct Bitcrusher {
    /// `1.0..=16.0` in practice; fractional values quantize to a
    /// non-power-of-two step count, harmlessly.
    bit_depth: f32,
    /// `1` = no downsampling; `N` holds each captured sample for `N`
    /// calls.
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

    /// Updates the params in place without resetting the hold state, so a
    /// live Drive knob doesn't click at block boundaries.
    pub fn set_params(&mut self, bit_depth: f32, downsample_factor: u32) {
        self.bit_depth = bit_depth.max(1.0);
        self.downsample_factor = downsample_factor.max(1);
        self.hold_countdown = self.hold_countdown.min(self.downsample_factor);
    }
}

// DC blocking

/// The DC-block high-pass cutoff: low enough to leave bass alone, high
/// enough to remove an offset within tens of milliseconds.
const DC_BLOCK_HZ: f32 = 10.0;

/// A maximally flat high-pass at [`DC_BLOCK_HZ`], wrapping
/// `crates/biquad` rather than a second hand-rolled blocker.
pub struct DcBlocker {
    filter: biquad::Biquad,
}

impl DcBlocker {
    pub fn new(sample_rate: f32) -> Self {
        let params = biquad::FilterParams {
            kind: biquad::FilterKind::HighPass,
            freq_hz: DC_BLOCK_HZ,
            gain_db: 0.0,
            q: biquad::BUTTERWORTH_Q,
        };
        Self {
            filter: biquad::Biquad::new(biquad::BiquadCoeffs::from_params(&params, sample_rate)),
        }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.filter.process(x)
    }
}

// Custom curve mode: a Waveshaper built from crates/curve points

/// Table resolution for [`CustomCurveWaveshaper`]: the curve is sampled
/// once into tables on rebuild (a freehand curve has no analytic
/// antiderivative to hand ADAA). 2⁹ + 1 is dense enough for linear
/// interpolation except at a near-vertical corner.
const CUSTOM_CURVE_TABLE_LEN: usize = 513;
/// The table's centre node, input 0.
const CENTRE: usize = CUSTOM_CURVE_TABLE_LEN / 2;
/// One table cell's width in input units.
const CELL_WIDTH: f64 = 1.0 / CENTRE as f64;

/// A [`Waveshaper`] from a `crates/curve` point list over the bipolar
/// `-1.0..=1.0` domain and range (`time` = input, `value` = output).
/// Samples `evaluate_curve` into `eval_table`, integrates it by the
/// trapezoidal rule into `antideriv_table`, and interpolates the curve linearly and F
/// quadratically between nodes (exactly the integral of that interpolation). The
/// tables are sized once and reused on every [`Self::rebuild`], since
/// this is rebuilt on the audio thread when the user edits the curve.
pub struct CustomCurveWaveshaper {
    eval_table: Vec<f32>,
    /// f64 like the antiderivative itself: a table rounded to f32 would step the quotient
    /// by its own rounding noise.
    antideriv_table: Vec<f64>,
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

    /// Re-samples `points` (sorted by `time`) into the tables; an empty
    /// list is a flat `0.0` curve rather than a panic on the audio thread.
    pub fn rebuild(&mut self, points: &[curve::CurvePoint]) {
        self.eval_table.clear();
        for i in 0..CUSTOM_CURVE_TABLE_LEN {
            let x = -1.0 + 2.0 * i as f32 / (CUSTOM_CURVE_TABLE_LEN - 1) as f32;
            let y = curve::evaluate_curve(points, x)
                .unwrap_or(0.0)
                .clamp(-1.0, 1.0);
            self.eval_table.push(y);
        }
        // Integrated outward from the centre node, so F(0) = 0 exactly and the values beside it
        // are accurate relative to their own size.
        let trapezoid = |t: &Self, i: usize| {
            0.5 * (f64::from(t.eval_table[i]) + f64::from(t.eval_table[i + 1])) * CELL_WIDTH
        };
        self.antideriv_table.clear();
        self.antideriv_table.resize(CUSTOM_CURVE_TABLE_LEN, 0.0);
        for i in CENTRE..CUSTOM_CURVE_TABLE_LEN - 1 {
            self.antideriv_table[i + 1] = self.antideriv_table[i] + trapezoid(self, i);
        }
        for i in (0..CENTRE).rev() {
            self.antideriv_table[i] = self.antideriv_table[i + 1] - trapezoid(self, i);
        }
    }

    /// The cell holding `x` (clamped to the table's range): its lower node, the distance from
    /// that node and the distance to the upper one, both in cells. Both are exact, so a point
    /// a hair from a node keeps its distance instead of rounding to the node.
    fn cell(x: f32) -> (usize, f64, f64) {
        let pos = f64::from(x.clamp(-1.0, 1.0)) * CENTRE as f64;
        let i0 = ((pos.floor() as i64 + CENTRE as i64).clamp(0, CUSTOM_CURVE_TABLE_LEN as i64 - 2))
            as usize;
        let lower = i0 as f64 - CENTRE as f64;
        (i0, pos - lower, lower + 1.0 - pos)
    }
}

/// Most points a custom curve holds.
pub const CUSTOM_CURVE_MAX_POINTS: usize = 16;
/// Fewest points a custom curve holds: its two pinned ends.
pub const CUSTOM_CURVE_MIN_POINTS: usize = 2;

/// A fresh custom curve as `(input, output, tension)` points: a gentle
/// odd-symmetric soft clip (about 2x gain around zero, flattening into
/// ±1), so switching to Custom already saturates and shows off bent
/// segments.
pub const DEFAULT_CUSTOM_CURVE: &[(f32, f32, f32)] =
    &[(-1.0, -1.0, 0.35), (0.0, 0.0, -0.35), (1.0, 1.0, 0.0)];

/// Point slot `slot`'s default `(input, output, tension)`:
/// `DEFAULT_CUSTOM_CURVE`, then the top-right corner for the slots it
/// doesn't fill.
pub fn default_custom_curve_slot(slot: usize) -> (f32, f32, f32) {
    DEFAULT_CUSTOM_CURVE
        .get(slot)
        .copied()
        .unwrap_or((1.0, 1.0, 0.0))
}

/// Writes `raw` `(input, output, tension)` points into `out` as a valid
/// custom curve and returns how many it holds. Never allocates: the
/// plugin runs it on the audio thread. The count is clamped to
/// `CUSTOM_CURVE_MIN_POINTS..=CUSTOM_CURVE_MAX_POINTS` (a missing point
/// pads as the top-right corner); the first point's input is pinned to
/// `-1`, the last's to `1`, every other input is kept between the
/// previous one and `1`; outputs are clamped to `-1..=1` and tensions to
/// `-1..=1`. A non-finite input reads as the previous one, output as
/// `-1`, tension as straight. The UI reads the params through this too,
/// so it edits exactly what plays.
pub fn sanitize_custom_curve(
    raw: &[(f32, f32, f32)],
    out: &mut [curve::CurvePoint; CUSTOM_CURVE_MAX_POINTS],
) -> usize {
    let count = raw
        .len()
        .clamp(CUSTOM_CURVE_MIN_POINTS, CUSTOM_CURVE_MAX_POINTS);
    let finite_or = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let mut previous_input = -1.0;
    for (i, point) in out.iter_mut().enumerate().take(count) {
        let (input, output, tension) = raw.get(i).copied().unwrap_or((1.0, 1.0, 0.0));
        let input = if i == 0 {
            -1.0
        } else if i == count - 1 {
            1.0
        } else {
            finite_or(input, previous_input).clamp(previous_input, 1.0)
        };
        previous_input = input;
        *point = curve::CurvePoint {
            id: i as u64,
            time: input,
            value: finite_or(output, -1.0).clamp(-1.0, 1.0),
            tension: finite_or(tension, 0.0).clamp(-1.0, 1.0),
            kind: curve::PointKind::Smooth,
        };
    }
    count
}

impl Default for CustomCurveWaveshaper {
    fn default() -> Self {
        Self::new()
    }
}

impl Waveshaper for CustomCurveWaveshaper {
    fn eval(&self, x: f32) -> f32 {
        let (i0, t, _) = Self::cell(x);
        let (a, b) = (
            f64::from(self.eval_table[i0]),
            f64::from(self.eval_table[i0 + 1]),
        );
        (a + (b - a) * t) as f32
    }
    /// Past `±1` the curve holds its end value, so the antiderivative
    /// keeps rising linearly there; clamping it too would make ADAA's
    /// difference quotient read silence for any driven signal that stays
    /// beyond the range for two samples.
    fn antiderivative(&self, x: f32) -> f64 {
        let last = CUSTOM_CURVE_TABLE_LEN - 1;
        if x > 1.0 {
            self.antideriv_table[last] + f64::from(self.eval_table[last]) * (f64::from(x) - 1.0)
        } else if x < -1.0 {
            self.antideriv_table[0] + f64::from(self.eval_table[0]) * (f64::from(x) + 1.0)
        } else {
            // The curve is linear in a cell, so F is quadratic there, measured from the nearer
            // node (a near-zero distance keeps its own digits there; the far end of a cell
            // beside the centre node would cancel two equal numbers).
            let (i0, t, u) = Self::cell(x);
            let (a, b) = (
                f64::from(self.eval_table[i0]),
                f64::from(self.eval_table[i0 + 1]),
            );
            if t <= 0.5 {
                self.antideriv_table[i0] + CELL_WIDTH * (a * t + (b - a) * t * t * 0.5)
            } else {
                self.antideriv_table[i0 + 1] - CELL_WIDTH * (b * u + (a - b) * u * u * 0.5)
            }
        }
    }
}

// Light oversampling: generic halfband-FIR 2x/4x for the aliasing margin
// ADAA alone doesn't close.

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

/// Odd tap count for the halfband design, the same 15-tap
/// Blackman-windowed shape `src/oversampling.rs` uses.
const HALFBAND_TAPS: usize = 15;
/// The sharper design offline renders use: -6 dB at a quarter of the
/// operating rate as ever, but a transition about 4x narrower, so the first
/// images above Nyquist are really attenuated.
const OFFLINE_HALFBAND_TAPS: usize = 63;
/// The downsampling halfbands of the ADAA-aligned oversamplers: one tap
/// shorter (even length, group delay k + 0.5 oversampled samples), so the
/// half oversampled sample first-order ADAA adds is cancelled and up + ADAA +
/// down is a whole number of base samples: (15 - 1) / 2 + 0.5 + (14 - 1) / 2
/// = 14 oversampled = 7 base, today's latency.
const ADAA_HALFBAND_TAPS: usize = 14;
const OFFLINE_ADAA_HALFBAND_TAPS: usize = 62;

fn hamming_window(k: usize, n: usize) -> f32 {
    let x = k as f32 / (n - 1) as f32;
    0.54 - 0.46 * (2.0 * std::f32::consts::PI * x).cos()
}

/// Modified Bessel function of the first kind, order 0 (power series).
fn bessel_i0(x: f32) -> f32 {
    let q = x * x / 4.0;
    let (mut term, mut sum) = (1.0f32, 1.0f32);
    for i in 1..30 {
        term *= q / (i * i) as f32;
        sum += term;
    }
    sum
}

fn kaiser_window(k: usize, n: usize, beta: f32) -> f32 {
    let r = 2.0 * k as f32 / (n - 1) as f32 - 1.0;
    bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(beta)
}

/// The window of a halfband design. The odd designs are Blackman. The even
/// (ADAA-aligned) ones lose a tap, so they take the window that keeps the
/// passband as flat and the images as low as the odd one: Hamming at 14 taps
/// (Blackman would droop 0.17 dB more at 15 kHz), Kaiser 6 at 62 (Blackman's
/// first-image rejection falls 1 dB short, enough to fail the Drum Kit's
/// alias test by a hair).
fn halfband_window(k: usize, taps: usize) -> f32 {
    if !taps.is_multiple_of(2) {
        blackman_window(k, taps)
    } else if taps < 32 {
        hamming_window(k, taps)
    } else {
        kaiser_window(k, taps, 6.0)
    }
}

/// A windowed-sinc halfband lowpass (cutoff at a quarter of the
/// operating rate), normalized to exactly unity DC gain.
fn design_halfband<const TAPS: usize>() -> [f32; TAPS] {
    let m = (TAPS - 1) as f32 / 2.0;
    let mut raw = [0.0f32; TAPS];
    for (k, slot) in raw.iter_mut().enumerate() {
        let n = k as f32 - m;
        *slot = 0.5 * sinc(0.5 * n) * halfband_window(k, TAPS);
    }
    let sum: f32 = raw.iter().sum();
    for c in raw.iter_mut() {
        *c /= sum;
    }
    raw
}

/// One running halfband FIR section, a plain circular convolution (cheap
/// next to the waveshaping). Unity gain for a downsample stage; an
/// upsample stage multiplies by 2 to restore the level zero-stuffing
/// halves.
#[derive(Clone, Debug)]
struct HalfbandFilter<const TAPS: usize> {
    coeffs: [f32; TAPS],
    delay: [f32; TAPS],
    pos: usize,
}

impl<const TAPS: usize> HalfbandFilter<TAPS> {
    fn new() -> Self {
        Self {
            coeffs: design_halfband(),
            delay: [0.0; TAPS],
            pos: 0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let n = TAPS;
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
        self.delay = [0.0; TAPS];
        self.pos = 0;
    }
}

/// 2x oversampling around a per-sample nonlinearity: zero-stuff and
/// lowpass, apply `f` to both samples at the higher rate, lowpass and
/// decimate. `DOWN_TAPS` is the decimating filter's length: the same as `TAPS`
/// unless the nonlinearity is first-order ADAA, which delays by half an
/// oversampled sample; an even `DOWN_TAPS` (exactly linear phase, delay k + 0.5)
/// then lands the whole chain on a whole base sample.
#[derive(Clone, Debug)]
pub struct Oversampler<const TAPS: usize, const ON_GRID: bool, const DOWN_TAPS: usize = TAPS> {
    up: HalfbandFilter<TAPS>,
    down: HalfbandFilter<DOWN_TAPS>,
}

/// The playback oversampler: 15-tap halfbands, cheap, exactly 7 samples of
/// latency (the output sample kept is the one on the input's own grid; the
/// other one, half a sample later, made it 6.5 against the 7 reported).
pub type Oversampler2x = Oversampler<HALFBAND_TAPS, true>;

/// The offline-render oversampler: 63-tap halfbands, exactly 31 samples.
pub type OfflineOversampler2x = Oversampler<OFFLINE_HALFBAND_TAPS, true>;

/// [`Oversampler2x`] for a first-order ADAA `f`: 14-tap decimator, the ADAA's
/// half sample included, exactly 7 samples of latency.
pub type AdaaOversampler2x = Oversampler<HALFBAND_TAPS, true, ADAA_HALFBAND_TAPS>;

/// [`OfflineOversampler2x`] for a first-order ADAA `f`: 62-tap decimator,
/// exactly 31 samples.
pub type OfflineAdaaOversampler2x =
    Oversampler<OFFLINE_HALFBAND_TAPS, true, OFFLINE_ADAA_HALFBAND_TAPS>;

impl<const TAPS: usize, const ON_GRID: bool, const DOWN_TAPS: usize>
    Oversampler<TAPS, ON_GRID, DOWN_TAPS>
{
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
        // Filter both (a decimating filter must see every sample), keep
        // one of each pair.
        let y0 = self.down.process(w0);
        let y1 = self.down.process(w1);
        if ON_GRID {
            y0
        } else {
            y1
        }
    }

    pub fn reset(&mut self) {
        self.up.reset();
        self.down.reset();
    }

    /// This stage's latency in original-rate samples: the two halfband
    /// filters' group delays sum to `(TAPS - 1) / 2` oversampled samples when
    /// both are odd; with an even decimator the ADAA's half sample is part of
    /// the sum ((TAPS - 1) / 2 + (DOWN_TAPS - 1) / 2 + 0.5, then halved).
    pub const fn latency_samples() -> u32 {
        let oversampled = (TAPS as u32 - 1) + (DOWN_TAPS as u32 - 1) + (DOWN_TAPS as u32 + 1) % 2;
        oversampled / 4
    }
}

const OFFLINE_LATENCY: usize = OfflineOversampler2x::latency_samples() as usize;

/// A fixed delay of [`OfflineOversampler2x::latency_samples`] samples, to line
/// a signal that skips the oversampler up with one that goes through it.
#[derive(Clone, Copy, Debug)]
pub struct LatencyDelay {
    buf: [f32; OFFLINE_LATENCY],
    pos: usize,
}

impl Default for LatencyDelay {
    fn default() -> Self {
        Self {
            buf: [0.0; OFFLINE_LATENCY],
            pos: 0,
        }
    }
}

impl LatencyDelay {
    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        let y = self.buf[self.pos];
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % OFFLINE_LATENCY;
        y
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

impl<const TAPS: usize, const ON_GRID: bool, const DOWN_TAPS: usize> Default
    for Oversampler<TAPS, ON_GRID, DOWN_TAPS>
{
    fn default() -> Self {
        Self::new()
    }
}

/// 4x oversampling for a first-order ADAA `f`: an [`Oversampler2x`] outer
/// stage and an [`AdaaOversampler2x`] inner one (the stage that runs `f`, at
/// 4x), with one sample of delay at the 2x rate between them so the whole
/// delay is a whole number of original-rate samples.
pub struct Oversampler4x {
    outer: Oversampler2x,
    inner: AdaaOversampler2x,
    /// The one-sample delay at the 2x rate.
    held: f32,
}

impl Oversampler4x {
    pub fn new() -> Self {
        Self {
            outer: Oversampler2x::new(),
            inner: AdaaOversampler2x::new(),
            held: 0.0,
        }
    }

    pub fn process(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        let (inner, held) = (&mut self.inner, &mut self.held);
        self.outer.process(x, |s| {
            let delayed = std::mem::replace(held, s);
            inner.process(delayed, &mut f)
        })
    }

    pub fn reset(&mut self) {
        self.outer.reset();
        self.inner.reset();
        self.held = 0.0;
    }

    /// The outer stage's delay is in original-rate samples; the inner
    /// stage plus the one-sample hold run at 2x, so they count half.
    pub const fn latency_samples() -> u32 {
        Oversampler2x::latency_samples() + AdaaOversampler2x::latency_samples().div_ceil(2)
    }
}

impl Default for Oversampler4x {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod adaa_precision_tests;

#[cfg(test)]
mod waveshaper_tests {
    use super::*;

    /// Checks the antiderivative's finite-difference derivative against
    /// `eval`: the property ADAA's correctness depends on.
    fn assert_antiderivative_matches_eval(shaper: &impl Waveshaper, xs: &[f32]) {
        const H: f32 = 1e-3;
        for &x in xs {
            let numeric_derivative =
                (shaper.antiderivative(x + H) - shaper.antiderivative(x - H)) / f64::from(2.0 * H);
            let direct = shaper.eval(x);
            assert!(
                (numeric_derivative - f64::from(direct)).abs() < 1e-2,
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
        assert_antiderivative_matches_eval(&TanhSaturate::default(), &TEST_XS);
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
    fn stable_antiderivative_matches_ln_cosh_where_both_are_finite() {
        for i in -400..=400 {
            let x = i as f32 * 0.05;
            let naive = (x as f64).cosh().ln();
            assert!(
                (ln_cosh(x as f64) - naive).abs() < 1e-12 * (1.0 + naive),
                "x={x}"
            );
        }
    }

    #[test]
    fn tanh_and_tube_antiderivatives_stay_finite_for_any_input() {
        for x in [100.0f32, -100.0, 1e4, -1e4, 1e30, -1e30] {
            assert!(
                TanhSaturate::default().antiderivative(x).is_finite(),
                "tanh x={x}"
            );
            assert!(
                AsymmetricTube::default().antiderivative(x).is_finite(),
                "tube x={x}"
            );
        }
    }

    #[test]
    fn tanh_saturate_is_odd_symmetric() {
        for x in [0.1, 0.5, 1.0, 2.0] {
            assert!(
                (TanhSaturate::default().eval(-x) + TanhSaturate::default().eval(x)).abs() < 1e-6
            );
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
        let mut adaa = Adaa::new(TanhSaturate::default());
        assert_eq!(adaa.process(0.3), TanhSaturate::default().eval(0.3));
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
                    let mut a = Adaa::new(TanhSaturate::default());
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
        // 10Hz is far below any audible tone; a 440Hz sine survives intact.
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

/// Sine-sweep aliasing comparison: a waveshaper driven directly vs
/// through [`Adaa`], checking ADAA reduces energy at a specific aliased
/// product. A 9kHz tone at 48kHz puts the 3rd harmonic at 27kHz, folding
/// to 21kHz; at `FFT_LEN` 8192 the fundamental, 2nd harmonic and folded
/// 3rd all land on exact integer bins, so the product is read at one bin
/// without leakage.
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
        // If these go fractional the harness reads leakage; pin them.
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
        // The amplitude must exceed HardClip's ±1.0 for any clipping to
        // happen; 0.8 measured pure noise floor.
        let mut adaa = Adaa::new(HardClip);
        let (direct_db, adaa_db) =
            aliased_product_db(|x| HardClip.eval(x), |x| adaa.process(x), 1.8);
        println!("HardClip @ 21kHz alias product: direct={direct_db:.1}dB, ADAA={adaa_db:.1}dB, reduction={:.1}dB", direct_db - adaa_db);
        assert!(adaa_db < direct_db - 3.0, "expected ADAA to reduce the aliased product by >3dB, got direct={direct_db}dB adaa={adaa_db}dB");
    }

    #[test]
    fn adaa_reduces_the_aliased_distortion_product_for_tanh_saturate() {
        // Driven above 1.0: undriven tanh(sin) is nearly linear.
        let mut adaa = Adaa::new(TanhSaturate::default());
        let (direct_db, adaa_db) = aliased_product_db(
            |x| TanhSaturate::default().eval(x),
            |x| adaa.process(x),
            4.0,
        );
        println!("TanhSaturate @ 21kHz alias product: direct={direct_db:.1}dB, ADAA={adaa_db:.1}dB, reduction={:.1}dB", direct_db - adaa_db);
        assert!(adaa_db < direct_db - 3.0, "expected ADAA to reduce the aliased product by >3dB, got direct={direct_db}dB adaa={adaa_db}dB");
    }

    /// 2x oversampling must further reduce the same product on top of
    /// ADAA alone.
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
        // A modest margin: ADAA has done most of the work on this product,
        // and a 15-tap halfband's rejection is limited. A few dB measured;
        // 1.5dB still fails if oversampling does nothing.
        assert!(os_db < adaa_db - 1.5, "expected 2x oversampling to further reduce the aliased product beyond ADAA alone, got adaa={adaa_db}dB os={os_db}dB");
    }
}

#[cfg(test)]
mod oversampling_tests {
    use super::*;

    #[test]
    fn oversampler_2x_with_an_identity_function_reproduces_a_low_frequency_tone() {
        // A low sine through an identity shaper must survive 2x
        // oversampling intact apart from group delay and a little ripple.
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

    fn impulse_peak<const TAPS: usize, const G: bool, const D: usize>(
        os: &mut Oversampler<TAPS, G, D>,
    ) -> usize {
        let out: Vec<f32> = (0..200)
            .map(|n| os.process(if n == 20 { 1.0 } else { 0.0 }, |s| s))
            .collect();
        (0..out.len())
            .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
            .unwrap()
            - 20
    }

    #[test]
    fn the_offline_oversampler_s_impulse_comes_out_at_its_reported_latency() {
        assert_eq!(
            impulse_peak(&mut Oversampler2x::new()),
            Oversampler2x::latency_samples() as usize
        );
        assert_eq!(
            impulse_peak(&mut OfflineOversampler2x::new()),
            OfflineOversampler2x::latency_samples() as usize
        );
    }

    #[test]
    fn the_offline_oversampler_passes_12_khz_where_the_playback_one_droops() {
        let gain = |os: &mut dyn FnMut(f32) -> f32| {
            let mut energy = 0.0f32;
            for n in 0..2000 {
                let x = (std::f32::consts::TAU * 12_000.0 * n as f32 / 48_000.0 + 0.5).sin();
                let y = os(x);
                if n > 500 {
                    energy += y * y;
                }
            }
            (2.0 * energy / 1500.0).sqrt()
        };
        let mut offline = OfflineOversampler2x::new();
        let mut playback = Oversampler2x::new();
        let (g_offline, g_playback) = (
            gain(&mut |x| offline.process(x, |s| s)),
            gain(&mut |x| playback.process(x, |s| s)),
        );
        assert!(g_offline > 0.99 && g_offline < 1.01, "{g_offline}");
        assert!(g_playback < g_offline, "{g_playback}");
    }

    #[test]
    fn a_latency_delay_delays_by_the_offline_latency() {
        let mut delay = LatencyDelay::default();
        let out: Vec<f32> = (0..100)
            .map(|n| delay.push(if n == 5 { 1.0 } else { 0.0 }))
            .collect();
        assert_eq!(
            out.iter().position(|&v| v == 1.0),
            Some(5 + OfflineOversampler2x::latency_samples() as usize)
        );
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

    /// Each oversampler's impulse lands exactly on its reported latency,
    /// a whole sample: a half-sample error would misalign delay
    /// compensation by half a sample.
    #[test]
    fn the_playback_oversamplers_impulses_land_on_their_reported_latency() {
        let peak = |process: &mut dyn FnMut(f32) -> f32| {
            let out: Vec<f32> = (0..200)
                .map(|n| process(if n == 20 { 1.0 } else { 0.0 }))
                .collect();
            let i = (0..out.len())
                .max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()))
                .unwrap();
            // A delay on the grid puts the peak alone; half a sample off
            // splits it over two equal neighbours.
            (i - 20, (out[i - 1] - out[i + 1]).abs())
        };
        let mut os2 = Oversampler2x::new();
        let (at, _) = peak(&mut |x| os2.process(x, |s| s));
        assert_eq!(at, 7);
        assert_eq!(Oversampler2x::latency_samples(), 7);
        // The 4x stage is built for first-order ADAA: f(x) = x through it is
        // the mean of two neighbours.
        let mut os4 = Oversampler4x::new();
        let mut prev = 0.0f32;
        let (at, skew) = peak(&mut |x| {
            os4.process(x, |s| {
                let y = 0.5 * (s + prev);
                prev = s;
                y
            })
        });
        assert_eq!(at, Oversampler4x::latency_samples() as usize);
        assert_eq!(Oversampler4x::latency_samples(), 11);
        assert!(
            skew < 0.05,
            "symmetric around its peak, not half a sample off: {skew}"
        );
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
        // A sharp peak at x=0: both segments touching the Corner point are
        // straight, so values just either side stay near the peak.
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
                (shaper.antiderivative(x + H) - shaper.antiderivative(x - H)) / f64::from(2.0 * H);
            let direct = shaper.eval(x);
            assert!(
                (numeric_derivative - f64::from(direct)).abs() < 0.05,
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

    fn sanitized(raw: &[(f32, f32, f32)]) -> Vec<curve::CurvePoint> {
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; CUSTOM_CURVE_MAX_POINTS];
        let n = sanitize_custom_curve(raw, &mut out);
        out[..n].to_vec()
    }

    #[test]
    fn a_segments_tension_bends_the_shaped_output() {
        // Same points, only the first segment's tension differs: positive
        // holds low then rises late, so the midpoint sits below the line.
        let straight = sanitized(&[(-1.0, -1.0, 0.0), (1.0, 1.0, 0.0)]);
        let bent = sanitized(&[(-1.0, -1.0, 0.8), (1.0, 1.0, 0.0)]);
        let mut a = CustomCurveWaveshaper::new();
        let mut b = CustomCurveWaveshaper::new();
        a.rebuild(&straight);
        b.rebuild(&bent);
        assert!((a.eval(0.0) - 0.0).abs() < 0.01);
        let expected = -1.0 + 2.0 * 0.5f32.powf(2f32.powf(0.8 * 3.0));
        assert!(
            (b.eval(0.0) - expected).abs() < 0.01,
            "bent midpoint {} vs the eased formula's {expected}",
            b.eval(0.0)
        );
        assert!(b.eval(0.0) < a.eval(0.0) - 0.5);
        // Through ADAA too: a slow ramp's output follows the bent curve.
        let mut adaa = Adaa::new(b);
        let mut y = 0.0;
        for i in 0..=1000 {
            y = adaa.process(-1.0 + i as f32 * 0.001);
        }
        assert!((y - expected).abs() < 0.01, "ADAA at 0: {y}");
    }

    #[test]
    fn the_default_curve_is_an_odd_symmetric_soft_clip() {
        let mut shaper = CustomCurveWaveshaper::new();
        shaper.rebuild(&sanitized(DEFAULT_CUSTOM_CURVE));
        for x in [0.1f32, 0.3, 0.6, 0.9] {
            let (pos, neg) = (shaper.eval(x), shaper.eval(-x));
            assert!((pos + neg).abs() < 1e-3, "odd at {x}: {pos} / {neg}");
            assert!(pos > x, "saturates (above the identity) at {x}: {pos}");
        }
        assert!((shaper.eval(1.0) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn adaa_holds_the_end_value_for_input_beyond_the_range() {
        // Driven input far past ±1 must read as the curve's end value, not
        // collapse to silence through a clamped antiderivative.
        let mut shaper = CustomCurveWaveshaper::new();
        shaper.rebuild(&sanitized(&[(-1.0, -0.5, 0.0), (1.0, 0.8, 0.0)]));
        let mut adaa = Adaa::new(shaper);
        for x in [1.5f32, 2.0, 3.0, 2.5] {
            let y = adaa.process(x);
            assert!((y - 0.8).abs() < 1e-3, "x={x}: {y}");
        }
        for x in [-1.5f32, -2.0, -3.0] {
            let y = adaa.process(x);
            assert!(y.is_finite());
        }
        let y = adaa.process(-2.5);
        assert!((y + 0.5).abs() < 1e-3, "{y}");
    }

    #[test]
    fn sanitize_pins_the_ends_and_keeps_inputs_in_order() {
        let points = sanitized(&[
            (0.3, 2.0, 5.0),
            (0.5, 0.2, -0.4),
            (0.1, 0.4, 0.0),
            (f32::NAN, f32::NAN, f32::NAN),
            (-0.7, -0.9, 0.2),
        ]);
        let times: Vec<f32> = points.iter().map(|p| p.time).collect();
        assert_eq!(times, [-1.0, 0.5, 0.5, 0.5, 1.0]);
        assert_eq!(points[0].value, 1.0);
        assert_eq!(points[0].tension, 1.0);
        assert_eq!(points[3].value, -1.0);
        assert_eq!(points[3].tension, 0.0);
        assert_eq!(points.len(), 5);
        // Too few pads to the two ends; too many keeps the first sixteen.
        assert_eq!(sanitized(&[]).len(), CUSTOM_CURVE_MIN_POINTS);
        let many = vec![(0.0, 0.0, 0.0); 40];
        let points = sanitized(&many);
        assert_eq!(points.len(), CUSTOM_CURVE_MAX_POINTS);
        assert_eq!(points.last().unwrap().time, 1.0);
    }

    #[test]
    fn empty_points_produce_silence_rather_than_panicking() {
        let mut shaper = CustomCurveWaveshaper::new();
        shaper.rebuild(&[]);
        assert_eq!(shaper.eval(0.5), 0.0);
    }

    /// Frequencies below are whole cycles in the 4000-sample window, or the
    /// phase estimate leaks. Phase (rad, wrapped) and gain of a sine through `run`, which maps one
    /// sample to one, against the input delayed by `latency` whole samples.
    fn phase_and_gain(freq: f32, latency: usize, run: &mut dyn FnMut(f32) -> f32) -> (f32, f32) {
        let w = std::f32::consts::TAU * freq / 48_000.0;
        let (mut re, mut im, mut ref_energy, mut out_energy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for n in 0..6000usize {
            let y = run((w * n as f32).sin());
            if n >= 2000 {
                let r = (w * (n - latency) as f32).sin() as f64;
                let c = (w * (n - latency) as f32).cos() as f64;
                re += y as f64 * r;
                im += y as f64 * c;
                ref_energy += r * r;
                out_energy += (y as f64) * (y as f64);
            }
        }
        // y = g * sin(wt - d + phi): the cosine part is the phase.
        (
            (im / re).atan() as f32,
            (out_energy / ref_energy).sqrt() as f32,
        )
    }

    fn adaa_identity_phase_error_to_15_khz<const T: usize, const D: usize>(
        os: &mut Oversampler<T, true, D>,
    ) -> (f32, f32) {
        let latency = Oversampler::<T, true, D>::latency_samples() as usize;
        let mut worst = (0.0f32, 0.0f32);
        for freq in [96.0, 1008.0, 5004.0, 10_008.0, 15_000.0] {
            os.reset();
            let mut prev = 0.0f32;
            let (phase, gain) = phase_and_gain(freq, latency, &mut |x| {
                // First-order ADAA of f(x) = x: the mean of two neighbours.
                os.process(x, |s| {
                    let y = 0.5 * (s + prev);
                    prev = s;
                    y
                })
            });
            println!("{freq} Hz: phase {phase}, gain {gain}");
            worst.0 = worst.0.max(phase.abs());
            worst.1 = worst.1.max((gain - 1.0).abs());
        }
        worst
    }

    #[test]
    fn a_linear_function_through_adaa_and_the_aligned_oversampler_is_a_whole_sample_delay() {
        let (phase, gain) = adaa_identity_phase_error_to_15_khz(&mut AdaaOversampler2x::new());
        println!("live: worst phase {phase} rad, worst gain error {gain}");
        assert!(phase < 0.005, "{phase}");
        let (phase, gain) =
            adaa_identity_phase_error_to_15_khz(&mut OfflineAdaaOversampler2x::new());
        println!("offline: worst phase {phase} rad, worst gain error {gain}");
        assert!(phase < 0.005, "{phase}");
    }

    #[test]
    fn the_aligned_oversamplers_report_the_latency_the_unaligned_ones_do() {
        assert_eq!(AdaaOversampler2x::latency_samples(), 7);
        assert_eq!(OfflineAdaaOversampler2x::latency_samples(), 31);
        assert_eq!(Oversampler4x::latency_samples(), 11);
    }

    #[test]
    fn the_aligned_decimator_passband_is_as_flat_as_the_odd_one() {
        let gain_at = |freq: f32, run: &mut dyn FnMut(f32) -> f32| phase_and_gain(freq, 0, run).1;
        for freq in [1008.0, 5004.0, 10_008.0, 15_000.0] {
            let mut odd = Oversampler2x::new();
            let mut aligned = AdaaOversampler2x::new();
            let g_odd = gain_at(freq, &mut |x| odd.process(x, |s| s));
            let g_aligned = gain_at(freq, &mut |x| aligned.process(x, |s| s));
            println!("{freq} Hz: odd {g_odd}, aligned {g_aligned}");
            assert!(
                (g_aligned - 1.0).abs() <= (g_odd - 1.0).abs() + 0.005,
                "{freq}: {g_aligned} vs {g_odd}"
            );
        }
    }
}
