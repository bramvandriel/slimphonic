//! Biquad filter DSP core (RBJ Audio EQ Cookbook), with no CLAP or GUI
//! dependency. Layered bottom-up: [`BiquadCoeffs`] (five normalized
//! coefficients from [`FilterParams`]), [`Biquad`] (one running Direct
//! Form II Transposed section), [`BiquadCascade`] (1–4 sections for
//! slope), [`OnePoleSmoother`] (parameter glide against zipper noise),
//! and [`EqBand`] + [`process_block`] (one band driven by
//! sample-accurate [`ParamEvent`]s). [`KWeighting`] is BS.1770's
//! loudness weighting built from two sections.

use std::f64::consts::PI;

mod k_weighting;
pub use k_weighting::{k_weighting_coeffs, KWeighting};
#[cfg(test)]
mod k_weighting_tests;
#[cfg(test)]
mod noise_tests;

/// Which cookbook shape a [`Biquad`] implements. `Off` is an EQ-plugin
/// concern (skip the band), not a filter kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterKind {
    LowPass,
    HighPass,
    /// Constant 0dB-peak-gain band-pass; the constant-skirt variant
    /// scales peak level with `Q`, which reads as a loudness change.
    BandPass,
    Notch,
    LowShelf,
    HighShelf,
    Peaking,
}

/// The musical parameters coefficients derive from; smoothed via
/// [`OnePoleSmoother`] before conversion, never as raw coefficients
/// (which don't interpolate stably or musically).
#[derive(Clone, Copy)]
pub struct FilterParams {
    pub kind: FilterKind,
    /// Center/corner frequency in Hz; not clamped, so near or above
    /// Nyquist gives meaningless coefficients.
    pub freq_hz: f32,
    /// Gain, in dB. Only meaningful for `Peaking`/`LowShelf`/
    /// `HighShelf` — ignored (treated as 0dB) for every other kind.
    pub gain_db: f32,
    /// Resonance/bandwidth; must stay above 0 (see
    /// [`BiquadCoeffs::from_params`]).
    pub q: f32,
}

/// One second-order section's coefficients, normalized so `a0 == 1`.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// The Butterworth Q: a 2-pole low/high-pass at this Q is maximally
/// flat, -3 dB at its cutoff with no resonant peak. Above it the filter
/// peaks at the cutoff; below it the knee softens.
pub const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl BiquadCoeffs {
    /// Coefficients from `params` via the cookbook's closed-form
    /// formulas, one per filter type as the cookbook specifies.
    /// `sample_rate` must be positive.
    pub fn from_params(params: &FilterParams, sample_rate: f32) -> Self {
        // Everything in f64 from the first multiplication: a corner far
        // below the sample rate puts the poles at 1 - 1e-3 or closer, and
        // f32 coefficients cannot place them.
        let w0 = 2.0 * PI * f64::from(params.freq_hz) / f64::from(sample_rate);
        let (sin_w0, cos_w0) = w0.sin_cos();
        // A Q of 0 would divide by zero; clamped, not asserted. Any
        // musical range is the caller's (see `eq_q_range`).
        let q = f64::from(params.q.max(f32::EPSILON));
        let alpha = sin_w0 / (2.0 * q);

        match params.kind {
            FilterKind::LowPass => {
                let b0 = (1.0 - cos_w0) / 2.0;
                let b1 = 1.0 - cos_w0;
                let b2 = (1.0 - cos_w0) / 2.0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::HighPass => {
                let b0 = (1.0 + cos_w0) / 2.0;
                let b1 = -(1.0 + cos_w0);
                let b2 = (1.0 + cos_w0) / 2.0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::BandPass => {
                let b0 = alpha;
                let b1 = 0.0;
                let b2 = -alpha;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::Notch => {
                let b0 = 1.0;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0;
                let a0 = 1.0 + alpha;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::Peaking => {
                let a = db_to_cookbook_a(params.gain_db);
                let b0 = 1.0 + alpha * a;
                let b1 = -2.0 * cos_w0;
                let b2 = 1.0 - alpha * a;
                let a0 = 1.0 + alpha / a;
                let a1 = -2.0 * cos_w0;
                let a2 = 1.0 - alpha / a;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::LowShelf => {
                let a = db_to_cookbook_a(params.gain_db);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
                let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
                let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
            FilterKind::HighShelf => {
                let a = db_to_cookbook_a(params.gain_db);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
                let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
                let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
                let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
                let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
                let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
                Self::normalize(b0, b1, b2, a0, a1, a2)
            }
        }
    }

    /// A first-order (6 dB per octave) low- or high-pass at `freq_hz` as a
    /// section with `b2 = a2 = 0`, by the bilinear transform with the
    /// cutoff prewarped; `high` picks the high-pass. `sample_rate` must be
    /// positive.
    pub fn first_order(high: bool, freq_hz: f32, sample_rate: f32) -> Self {
        let k = (PI * f64::from(freq_hz) / f64::from(sample_rate)).tan();
        let a1 = (k - 1.0) / (k + 1.0);
        let (b0, b1) = if high {
            (1.0 / (1.0 + k), -1.0 / (1.0 + k))
        } else {
            (k / (1.0 + k), k / (1.0 + k))
        };
        Self {
            b0,
            b1,
            b2: 0.0,
            a1,
            a2: 0.0,
        }
    }

    fn normalize(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// The magnitude response at `freq_hz` in dB, evaluated analytically
    /// on the unit circle with plain real/imaginary arithmetic; used by
    /// the tests and by the EQ's graph.
    pub fn magnitude_response_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * f64::from(freq_hz) / f64::from(sample_rate);
        // z^-1 = e^{-jw} = cos(w) - j*sin(w)
        let (sin_w, cos_w) = w.sin_cos();
        let re_z1 = cos_w;
        let im_z1 = -sin_w;
        // z^-2 = (z^-1)^2
        let re_z2 = re_z1 * re_z1 - im_z1 * im_z1;
        let im_z2 = 2.0 * re_z1 * im_z1;

        let num_re = self.b0 + self.b1 * re_z1 + self.b2 * re_z2;
        let num_im = self.b1 * im_z1 + self.b2 * im_z2;
        let den_re = 1.0 + self.a1 * re_z1 + self.a2 * re_z2;
        let den_im = self.a1 * im_z1 + self.a2 * im_z2;

        let num_mag_sq = num_re * num_re + num_im * num_im;
        // Guards only a literal divide by zero, not `f32::EPSILON`: that's
        // a relative precision bound, and `den_mag_sq` legitimately runs
        // far below it for a cutoff well below Nyquist (a 60Hz low-pass at
        // 10Hz is around 4e-9); clamping there drops the gain ~15dB below
        // ~100Hz.
        let den_mag_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        (10.0 * (num_mag_sq / den_mag_sq).log10()) as f32
    }

    /// |H|² at the frequency whose cos(ω) is `c`.
    pub fn power_at_cos(&self, c: f64) -> f64 {
        let (b0, b1, b2) = (self.b0, self.b1, self.b2);
        let (a1, a2) = (self.a1, self.a2);
        let c2 = 2.0 * c * c - 1.0;
        let num = b0 * b0 + b1 * b1 + b2 * b2 + 2.0 * (b0 * b1 + b1 * b2) * c + 2.0 * b0 * b2 * c2;
        let den = 1.0 + a1 * a1 + a2 * a2 + 2.0 * (a1 + a1 * a2) * c + 2.0 * a2 * c2;
        num / den
    }
}

/// The cookbook's shelving/peaking gain term `A = 10^(dBgain/40)`: a
/// quarter divisor because `A` enters the formulas squared.
fn db_to_cookbook_a(gain_db: f32) -> f64 {
    decibel::db_to_gain_f64(f64::from(gain_db) * 0.5)
}

/// Below this magnitude, f32 filter state is flushed to exact `0.0` (see
/// [`Biquad::process_f64`] for the f64 state's own floor). `pub`, with [`flush_denormal`], so
/// `dynamics_core` reuses the same technique.
pub const DENORMAL_FLOOR: f32 = 1e-15;

#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        x
    }
}

/// The f64 state's floor: far above f64's denormals (2e-308), far below f32's (1e-45).
/// A section fed silence rings down to it and is then set to exact zero. Flushing ONE state
/// alone would leave the other as the whole filter state, and near the floor that is a limit
/// cycle (with silence in, `z2 = -a2 * y` and `z1` taken from it grow `y` by about 2 each
/// step instead of decaying), so the pair is flushed together, only once both are below.
pub const DENORMAL_FLOOR_F64: f64 = 1e-60;

/// `y` as the f32 a caller receives: a magnitude below f32's smallest normal is exactly 0.0,
/// so a host without flush-to-zero never hands an f32 subnormal downstream (one is a slow
/// operand for every multiply after it).
#[inline]
pub fn narrow_without_subnormals(y: f64) -> f32 {
    if y.abs() < f64::from(f32::MIN_POSITIVE) {
        0.0
    } else {
        y as f32
    }
}

/// One running section: coefficients plus the two Direct Form II
/// Transposed state samples (better numerics than Direct Form I), both in
/// f64: with f32 state a corner near 20 Hz adds rounding noise at -50 to
/// -75 dB re the input, nearly all of it below 40 Hz. Audio in and out
/// stays f32.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Biquad {
    coeffs: BiquadCoeffs,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn set_coeffs(&mut self, coeffs: BiquadCoeffs) {
        self.coeffs = coeffs;
    }

    pub fn coeffs(&self) -> BiquadCoeffs {
        self.coeffs
    }

    /// One f32 sample through [`Biquad::process_f64`]: the one widening and
    /// the one narrowing of the section.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        narrow_without_subnormals(self.process_f64(f64::from(x)))
    }

    /// One sample of the standard DF2T recursion. The state is set to exact `0.0` once both
    /// halves are below [`DENORMAL_FLOOR_F64`]: a filter fed silence would otherwise decay
    /// through f64's denormal range, which is slow and a classic cause of dropouts after
    /// minutes of quiet. Inaudible, and it does not depend on a CPU flush-to-zero flag.
    #[inline]
    pub fn process_f64(&mut self, x: f64) -> f64 {
        let y = self.coeffs.b0 * x + self.z1;
        let z1 = self.coeffs.b1 * x - self.coeffs.a1 * y + self.z2;
        let z2 = self.coeffs.b2 * x - self.coeffs.a2 * y;
        let quiet = z1.abs() < DENORMAL_FLOOR_F64 && z2.abs() < DENORMAL_FLOOR_F64;
        (self.z1, self.z2) = if quiet { (0.0, 0.0) } else { (z1, z2) };
        y
    }

    /// Clears filter state (release tails, ringing) without touching
    /// its coefficients — the DSP-core equivalent of a transport Stop.
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// Sets the state a constant input `x` settles to and returns the output it settles to
    /// (`x` times the DC gain), so a filter engaged on a held level starts without a step.
    pub fn prime_f64(&mut self, x: f64) -> f64 {
        let c = self.coeffs;
        let den = 1.0 + c.a1 + c.a2;
        if den.abs() < 1e-30 {
            self.reset();
            return 0.0;
        }
        let y = x * (c.b0 + c.b1 + c.b2) / den;
        self.z1 = y - c.b0 * x;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// The number of cascaded stages a slope selector can choose —
/// 12/24/36/48 dB/oct, one [`Biquad`] per 12dB.
pub const MAX_CASCADE_STAGES: usize = 4;

/// 1–4 identical sections in series, 12 dB/oct each, for Low/High Pass
/// slope; simpler and more stable than higher-order coefficients.
#[derive(Clone, Copy)]
pub struct BiquadCascade {
    stages: [Biquad; MAX_CASCADE_STAGES],
    stage_count: usize,
}

impl BiquadCascade {
    /// `stage_count` is clamped to `1..=MAX_CASCADE_STAGES`.
    pub fn new(coeffs: BiquadCoeffs, stage_count: usize) -> Self {
        Self {
            stages: [Biquad::new(coeffs); MAX_CASCADE_STAGES],
            stage_count: stage_count.clamp(1, MAX_CASCADE_STAGES),
        }
    }

    /// Applies the same coefficients to every currently-active stage —
    /// a cascade of identical sections, not a chain of different ones.
    pub fn set_coeffs(&mut self, coeffs: BiquadCoeffs) {
        for stage in &mut self.stages[..self.stage_count] {
            stage.set_coeffs(coeffs);
        }
    }

    /// Gives stage `i` `coeffs[i]`, for a cascade of different sections
    /// (see [`eq_stage_coeffs`]).
    pub fn set_stage_coeffs(&mut self, coeffs: &[BiquadCoeffs; MAX_CASCADE_STAGES]) {
        for (stage, &c) in self.stages.iter_mut().zip(coeffs) {
            stage.set_coeffs(c);
        }
    }

    pub fn set_stage_count(&mut self, stage_count: usize) {
        self.stage_count = stage_count.clamp(1, MAX_CASCADE_STAGES);
    }

    pub fn stage_count(&self) -> usize {
        self.stage_count
    }

    /// The stages hand each other f64, so only the cascade's ends round.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let mut y = f64::from(x);
        for stage in &mut self.stages[..self.stage_count] {
            y = stage.process_f64(y);
        }
        narrow_without_subnormals(y)
    }

    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
    }

    /// Primes every active stage for a constant input `x` (each stage's steady output feeds
    /// the next) and returns the cascade's steady output.
    pub fn prime(&mut self, x: f32) -> f32 {
        let mut y = f64::from(x);
        for stage in &mut self.stages[..self.stage_count] {
            y = stage.prime_f64(y);
        }
        narrow_without_subnormals(y)
    }
}

/// A one-pole smoother gliding a parameter toward a target, so a fast
/// knob or automation move doesn't zipper.
#[derive(Clone, Copy)]
pub struct OnePoleSmoother {
    current: f32,
    target: f32,
    /// Set by [`Self::rearm`]: the next [`Self::follow`] jumps instead of gliding.
    rearmed: bool,
    /// Per-sample decay coefficient derived from the time constant —
    /// see [`OnePoleSmoother::new`].
    coeff: f32,
}

/// How close, relative to the target (at least 1, so a target of 0 arrives too), a
/// smoother counts as having reached it ([`OnePoleSmoother::tick_arriving`]).
pub const ARRIVED: f32 = 1e-4;

impl OnePoleSmoother {
    /// `time_constant_ms` is the 63% time constant; 5–20ms kills zipper
    /// noise without sluggishness.
    pub fn new(initial: f32, time_constant_ms: f32, sample_rate: f32) -> Self {
        let coeff = (-1.0 / (time_constant_ms * 0.001 * sample_rate)).exp();
        Self {
            current: initial,
            target: initial,
            rearmed: false,
            coeff,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// For activate and reset: the next [`Self::follow`] takes its target at once.
    pub fn rearm(&mut self) {
        self.rearmed = true;
    }

    /// [`Self::set_target`], except the first call after [`Self::rearm`] jumps, so a
    /// state loaded into a fresh instance starts at its value instead of gliding
    /// from the default.
    pub fn follow(&mut self, target: f32) {
        if self.rearmed {
            self.snap(target);
        } else {
            self.set_target(target);
        }
    }

    /// Jumps to a target of 0 once within `epsilon` of it, so a fade-out ends
    /// exactly there instead of chasing the exponential's tail.
    pub fn cut_below(&mut self, epsilon: f32) {
        if self.target == 0.0 && self.current < epsilon {
            self.snap(0.0);
        }
    }

    /// Advances one sample toward `target` and returns the new value.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.current = self.target + (self.current - self.target) * self.coeff;
        self.current
    }

    /// [`Self::tick`], except within [`ARRIVED`] of the target it snaps there and returns
    /// it: the exponential stalls some hundred ulps short of its target, so a stage that
    /// skips its work at rest (a gain of exactly 1) would never see it arrive.
    #[inline]
    pub fn tick_arriving(&mut self) -> f32 {
        let value = self.tick();
        if (value - self.target).abs() <= ARRIVED * self.target.abs().max(1.0) {
            self.snap(self.target);
            return self.target;
        }
        value
    }

    /// [`Self::tick`] with the per-sample step capped at `max_step`.
    /// Exponential smoothing's step is proportional to the jump, so a
    /// target that jumps far (a tempo-synced delay snapping between
    /// divisions) moves a delay-line read position fast enough to
    /// pitch-shift audibly ("ticks and high pitched harmonics" while
    /// turning Sync). A bigger jump now just takes longer to settle.
    #[inline]
    pub fn tick_rate_limited(&mut self, max_step: f32) -> f32 {
        let step = (self.target - self.current) * (1.0 - self.coeff);
        self.current += step.clamp(-max_step, max_step);
        self.current
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    /// Jumps straight to `value`, for initialization or a reset.
    pub fn snap(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.rearmed = false;
    }
}

/// Which of an [`EqBand`]'s parameters a [`ParamEvent`] changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamEventKind {
    Freq,
    Gain,
    Q,
}

/// A timestamped parameter change within one block, a plain stand-in
/// for a CLAP param event so this crate stays CLAP-free.
#[derive(Clone, Copy, Debug)]
pub struct ParamEvent {
    /// Sample offset within the block, in `0..block.len()`.
    pub sample_offset: usize,
    pub kind: ParamEventKind,
    pub value: f32,
}

/// How often (in samples) [`process_block`] recomputes coefficients from
/// the smoothers when no event forces an earlier recompute; every
/// sample would cost CPU for no audible benefit.
pub const RECOEFF_INTERVAL: usize = 32;

/// Every EQ band's Q parameter spans this; [`eq_q_range`] narrows it per
/// type.
pub const EQ_Q_MIN: f32 = 0.1;
pub const EQ_Q_MAX: f32 = 18.0;

/// The Q an EQ band of `kind` is built with is clamped to this, and the
/// band's Q knob spans exactly it (log taper), so the whole travel
/// reshapes the curve and none of it is dead:
/// - Low/High Pass: Q is resonance. 0.5 is the softest knee whose bend
///   still sits at the cutoff (-6 dB there, two coincident poles; lower
///   Q splits the poles and the -3 dB point runs off by octaves),
///   [`BUTTERWORTH_Q`] is flat, 6 peaks about +15.6 dB, the graph's own
///   headroom.
/// - Shelves: the cookbook shelf Q. 0.4 spreads the transition over ~4
///   octaves (0.1 took ~8, reading as a tilt, not a shelf),
///   [`BUTTERWORTH_Q`] is the steepest without overshoot, 2 adds the
///   classic resonant dip/bump of about a third of the gain.
/// - Peaking/Band Pass/Notch: Q is bandwidth, centred on the frequency
///   at any Q, so the usual full 0.1 (~10 octaves) to 18 (~1/12 octave)
///   range of a pro EQ stays useful.
pub fn eq_q_range(kind: FilterKind) -> (f32, f32) {
    match kind {
        FilterKind::LowPass | FilterKind::HighPass => (0.5, 6.0),
        FilterKind::LowShelf | FilterKind::HighShelf => (0.4, 2.0),
        FilterKind::Peaking | FilterKind::BandPass | FilterKind::Notch => (EQ_Q_MIN, EQ_Q_MAX),
    }
}

/// A fresh band's Q for `kind`: flat for the filters where Q shapes a
/// corner, one octave-ish bandwidth for the rest.
pub fn eq_default_q(kind: FilterKind) -> f32 {
    match kind {
        FilterKind::LowPass
        | FilterKind::HighPass
        | FilterKind::LowShelf
        | FilterKind::HighShelf => BUTTERWORTH_Q,
        FilterKind::Peaking | FilterKind::BandPass | FilterKind::Notch => 1.0,
    }
}

/// How many cascaded stages an EQ band of `kind` runs: the slope setting
/// for Low/High Pass, always one for every other type (the slope param
/// only means something for those two).
pub fn eq_stage_count(kind: FilterKind, slope_stages: usize) -> usize {
    match kind {
        FilterKind::LowPass | FilterKind::HighPass => slope_stages.clamp(1, MAX_CASCADE_STAGES),
        _ => 1,
    }
}

/// One EQ band's sections, `eq_stage_count` of them used: the one place
/// the audio path and the drawn curve get their coefficients from.
/// Q is clamped to [`eq_q_range`]. A Low/High Pass of N stages is a real
/// 2N-order Butterworth (each stage its own pole-pair Q), so every slope
/// is -3 dB at the cutoff; `q` scales the highest-Q stage relative to
/// Butterworth, so it sets the resonance the same way at every slope.
/// (N identical Butterworth stages would sit N x -3 dB down at the
/// cutoff, the bend drifting away from the handle as the slope steepens.)
pub fn eq_stage_coeffs(
    params: &FilterParams,
    slope_stages: usize,
    sample_rate: f32,
) -> [BiquadCoeffs; MAX_CASCADE_STAGES] {
    let (q_min, q_max) = eq_q_range(params.kind);
    let q = params.q.clamp(q_min, q_max);
    let stages = eq_stage_count(params.kind, slope_stages);
    let mut out = [BiquadCoeffs::default(); MAX_CASCADE_STAGES];
    for (k, c) in out.iter_mut().enumerate().take(stages) {
        let stage_q = match params.kind {
            FilterKind::LowPass | FilterKind::HighPass => {
                let n = stages as f32;
                let butterworth =
                    1.0 / (2.0 * ((2 * k + 1) as f32 * std::f32::consts::PI / (4.0 * n)).sin());
                if k == 0 {
                    butterworth * q / BUTTERWORTH_Q
                } else {
                    butterworth
                }
            }
            _ => q,
        };
        *c = BiquadCoeffs::from_params(
            &FilterParams {
                q: stage_q,
                ..*params
            },
            sample_rate,
        );
    }
    out
}

/// An EQ band's magnitude response at `freq_hz` in dB, from exactly the
/// sections [`eq_stage_coeffs`] gives the audio path.
pub fn eq_band_response_db(
    params: &FilterParams,
    slope_stages: usize,
    sample_rate: f32,
    freq_hz: f32,
) -> f32 {
    let stages = eq_stage_count(params.kind, slope_stages);
    eq_stage_coeffs(params, slope_stages, sample_rate)[..stages]
        .iter()
        .map(|c| c.magnitude_response_db(freq_hz, sample_rate))
        .sum()
}

/// One active band of an EQ curve for [`eq_curve_db`]: its filter and
/// its slope setting (see [`eq_stage_count`]).
#[derive(Clone, Copy)]
pub struct EqCurveBand {
    pub params: FilterParams,
    pub slope_stages: usize,
}

/// The summed response of `bands` in series (their dB add) at each of
/// `freqs_hz`, written to `out_db` (as many as the shorter of the two):
/// the curve an EQ panel draws and the Parametric EQ's mini curve renders.
/// Each band's sections come from [`eq_stage_coeffs`] once, not once per
/// frequency; the result equals summing [`eq_band_response_db`] over the
/// bands at every point, bit for bit. Allocates nothing.
pub fn eq_curve_db(bands: &[EqCurveBand], sample_rate: f32, freqs_hz: &[f32], out_db: &mut [f32]) {
    let n = freqs_hz.len().min(out_db.len());
    out_db[..n].fill(0.0);
    for band in bands {
        let stages = eq_stage_count(band.params.kind, band.slope_stages);
        let coeffs = eq_stage_coeffs(&band.params, band.slope_stages, sample_rate);
        for (out, &freq) in out_db[..n].iter_mut().zip(freqs_hz) {
            // The band's own sum first, as `eq_band_response_db` adds it.
            let band_db: f32 = coeffs[..stages]
                .iter()
                .map(|c| c.magnitude_response_db(freq, sample_rate))
                .sum();
            *out += band_db;
        }
    }
}

/// One EQ band: a type, smoothed frequency/gain/Q, and a
/// [`BiquadCascade`] built by [`eq_stage_coeffs`].
pub struct EqBand {
    kind: FilterKind,
    /// The slope setting; only Low/High Pass use it ([`eq_stage_count`]).
    slope_stages: usize,
    freq: OnePoleSmoother,
    gain_db: OnePoleSmoother,
    q: OnePoleSmoother,
    filter: BiquadCascade,
    sample_rate: f32,
    /// Samples until the next scheduled coefficient recompute (0: the next
    /// sample's), kept here so where a caller cuts its blocks never moves it.
    recoeff_countdown: usize,
}

impl EqBand {
    pub fn new(
        kind: FilterKind,
        freq_hz: f32,
        gain_db: f32,
        q: f32,
        stage_count: usize,
        sample_rate: f32,
        smoothing_time_constant_ms: f32,
    ) -> Self {
        let mut band = Self {
            kind,
            slope_stages: stage_count,
            freq: OnePoleSmoother::new(freq_hz, smoothing_time_constant_ms, sample_rate),
            gain_db: OnePoleSmoother::new(gain_db, smoothing_time_constant_ms, sample_rate),
            q: OnePoleSmoother::new(q, smoothing_time_constant_ms, sample_rate),
            filter: BiquadCascade::new(BiquadCoeffs::default(), 1),
            sample_rate,
            recoeff_countdown: 0,
        };
        band.recompute_coeffs();
        band
    }

    /// Takes effect at the next recompute, like [`EqBand::set_kind`].
    pub fn set_stage_count(&mut self, stage_count: usize) {
        self.slope_stages = stage_count;
        self.recoeff_countdown = 0;
    }

    pub fn kind(&self) -> FilterKind {
        self.kind
    }

    /// Takes effect at the next recompute; not smoothed (there's no glide
    /// between shapes).
    pub fn set_kind(&mut self, kind: FilterKind) {
        self.kind = kind;
        self.recoeff_countdown = 0;
    }

    fn apply_event(&mut self, event: &ParamEvent) {
        match event.kind {
            ParamEventKind::Freq => self.freq.set_target(event.value),
            ParamEventKind::Gain => self.gain_db.set_target(event.value),
            ParamEventKind::Q => self.q.set_target(event.value),
        }
    }

    fn recompute_coeffs(&mut self) {
        let params = FilterParams {
            kind: self.kind,
            freq_hz: self.freq.value(),
            gain_db: self.gain_db.value(),
            q: self.q.value(),
        };
        self.filter.set_stage_coeffs(&eq_stage_coeffs(
            &params,
            self.slope_stages,
            self.sample_rate,
        ));
        self.filter
            .set_stage_count(eq_stage_count(self.kind, self.slope_stages));
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        self.freq.tick();
        self.gain_db.tick();
        self.q.tick();
        self.filter.process(x)
    }

    pub fn reset(&mut self) {
        self.filter.reset();
        self.recoeff_countdown = 0;
    }
}

/// Processes `block` through `band`, applying each of `events` (sorted
/// by `sample_offset`) at its exact sample: ticks per sample and forces
/// a recompute on an event's sample, so the smoother's target changes
/// right there.
pub fn process_block(band: &mut EqBand, block: &mut [f32], events: &[ParamEvent]) {
    process_block_events(band, block, events.iter().copied());
}

/// [`process_block`] over events produced on the fly (a caller filtering a
/// shared list builds no per-band copy); `events` must be sorted by offset.
pub fn process_block_events(
    band: &mut EqBand,
    block: &mut [f32],
    events: impl Iterator<Item = ParamEvent>,
) {
    let mut events = events.peekable();
    for (i, sample) in block.iter_mut().enumerate() {
        let mut force_recoeff = band.recoeff_countdown == 0;
        while let Some(event) = events.next_if(|e| e.sample_offset == i) {
            band.apply_event(&event);
            force_recoeff = true;
        }
        if force_recoeff {
            band.recompute_coeffs();
            band.recoeff_countdown = RECOEFF_INTERVAL;
        }
        band.recoeff_countdown -= 1;
        *sample = band.process_sample(*sample);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;
    /// A sine generator by complex rotation: `sin(2*pi*f*t)` at large `t`
    /// loses precision in `f32` well before 6000 samples, capping how deep
    /// an attenuation the harness can measure.
    struct SineGen {
        re: f32,
        im: f32,
        step_re: f32,
        step_im: f32,
        sample_count: u32,
    }

    impl SineGen {
        fn new(freq_hz: f32, sample_rate: f32) -> Self {
            let (step_im, step_re) = (2.0 * std::f32::consts::PI * freq_hz / sample_rate).sin_cos();
            Self {
                re: 1.0,
                im: 0.0,
                step_re,
                step_im,
                sample_count: 0,
            }
        }

        #[inline]
        fn next(&mut self) -> f32 {
            let (re, im) = (self.re, self.im);
            self.re = re * self.step_re - im * self.step_im;
            self.im = re * self.step_im + im * self.step_re;
            // Renormalize periodically so the magnitude doesn't drift.
            self.sample_count += 1;
            if self.sample_count.is_multiple_of(256) {
                let mag = (self.re * self.re + self.im * self.im).sqrt();
                self.re /= mag;
                self.im /= mag;
            }
            im
        }
    }

    /// The measured output amplitude in dB for a full-scale sine at
    /// `test_freq_hz`, once the transient has settled.
    fn measure_output_db(
        mut process: impl FnMut(f32) -> f32,
        test_freq_hz: f32,
        sample_rate: f32,
    ) -> f32 {
        let mut osc = SineGen::new(test_freq_hz, sample_rate);
        const SAMPLES: usize = 6000;
        const SETTLE: usize = 2000;
        let mut peak = 0.0f32;
        for i in 0..SAMPLES {
            let y = process(osc.next());
            if i >= SETTLE {
                peak = peak.max(y.abs());
            }
        }
        20.0 * peak.max(1e-9).log10()
    }

    /// [`measure_output_db`] for one [`Biquad`] built from `coeffs`: the
    /// real recursion against the analytical prediction.
    fn measure_response_db(coeffs: BiquadCoeffs, test_freq_hz: f32, sample_rate: f32) -> f32 {
        let mut filter = Biquad::new(coeffs);
        measure_output_db(|x| filter.process(x), test_freq_hz, sample_rate)
    }

    fn assert_close_db(measured: f32, expected: f32, tolerance_db: f32, context: &str) {
        assert!((measured - expected).abs() <= tolerance_db, "{context}: measured {measured:.2}dB, expected {expected:.2}dB (tolerance {tolerance_db}dB)");
    }

    /// Every filter type's measured response must agree with its
    /// analytical prediction.
    #[test]
    fn measured_response_matches_analytical_response_for_every_filter_kind() {
        let cases = [
            FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            FilterParams {
                kind: FilterKind::BandPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 2.0,
            },
            FilterParams {
                kind: FilterKind::Notch,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 2.0,
            },
            FilterParams {
                kind: FilterKind::Peaking,
                freq_hz: 1000.0,
                gain_db: 9.0,
                q: 1.0,
            },
            FilterParams {
                kind: FilterKind::Peaking,
                freq_hz: 1000.0,
                gain_db: -9.0,
                q: 1.0,
            },
            FilterParams {
                kind: FilterKind::LowShelf,
                freq_hz: 200.0,
                gain_db: 6.0,
                q: 0.7,
            },
            FilterParams {
                kind: FilterKind::HighShelf,
                freq_hz: 5000.0,
                gain_db: 6.0,
                q: 0.7,
            },
        ];
        for params in cases {
            let coeffs = BiquadCoeffs::from_params(&params, SR);
            for test_freq in [50.0, 200.0, 1000.0, 3000.0, 10_000.0] {
                // The f32 sine source and the f32 output cannot show a null
                // deeper than this (an exact notch is -280 dB).
                const FLOOR_DB: f32 = -100.0;
                let measured = measure_response_db(coeffs, test_freq, SR).max(FLOOR_DB);
                let analytical = coeffs.magnitude_response_db(test_freq, SR).max(FLOOR_DB);
                assert_close_db(
                    measured,
                    analytical,
                    0.5,
                    &format!("{:?} at {test_freq}Hz", params.kind),
                );
            }
        }
    }

    /// `magnitude_response_db` used to floor `den_mag_sq` at `f32::EPSILON`,
    /// a relative precision constant unrelated to this quantity's scale;
    /// a 60Hz low-pass at 10Hz (true value ~4e-9) read a flat wrong
    /// ~-15dB below its cutoff. The other tests use cutoffs at 200Hz+,
    /// where it never triggered.
    #[test]
    fn a_low_cutoff_reads_near_unity_gain_well_within_its_own_passband() {
        for freq_hz in [30.0, 60.0, 80.0] {
            let coeffs = BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::LowPass,
                    freq_hz,
                    gain_db: 0.0,
                    q: BUTTERWORTH_Q,
                },
                SR,
            );
            for test_freq in [10.0, 15.0, 20.0] {
                let db = coeffs.magnitude_response_db(test_freq, SR);
                assert!(
                    db > -1.0,
                    "a {freq_hz}Hz low-pass evaluated at {test_freq}Hz (well inside its own passband) should read near 0dB, got {db:.2}dB — looks like the den_mag_sq epsilon-floor bug is back"
                );
            }
        }
    }

    fn eq_params(kind: FilterKind, q: f32, gain_db: f32) -> FilterParams {
        FilterParams {
            kind,
            freq_hz: 1000.0,
            gain_db,
            q,
        }
    }

    /// Above Butterworth a plain Low/High Pass resonates: at Q 2 its
    /// cutoff reads 20*log10(2) = +6 dB.
    #[test]
    fn low_and_high_pass_resonate_above_butterworth_q() {
        for kind in [FilterKind::LowPass, FilterKind::HighPass] {
            let c = BiquadCoeffs::from_params(&eq_params(kind, 2.0, 0.0), SR);
            assert_close_db(
                c.magnitude_response_db(1000.0, SR),
                6.02,
                0.05,
                &format!("{kind:?}"),
            );
        }
    }

    /// f64 coefficients place a very low corner exactly; with f32 ones the
    /// poles' rounding moved it by tenths of a dB.
    #[test]
    fn a_20_hz_high_pass_at_192_khz_has_its_corner_where_asked() {
        let params = FilterParams {
            freq_hz: 20.0,
            ..eq_params(FilterKind::HighPass, BUTTERWORTH_Q, 0.0)
        };
        let c = BiquadCoeffs::from_params(&params, 192_000.0);
        assert_close_db(
            c.magnitude_response_db(20.0, 192_000.0),
            -3.01,
            0.1,
            "20 Hz corner",
        );
    }

    /// Every slope is a real Butterworth at the Butterworth Q: -3 dB at
    /// the cutoff (where the band's handle is), however many stages.
    #[test]
    fn every_eq_slope_is_minus_3_db_at_the_cutoff() {
        for kind in [FilterKind::LowPass, FilterKind::HighPass] {
            for stages in 1..=MAX_CASCADE_STAGES {
                let p = eq_params(kind, BUTTERWORTH_Q, 0.0);
                let db = eq_band_response_db(&p, stages, SR, 1000.0);
                assert_close_db(db, -3.01, 0.05, &format!("{kind:?} x{stages}"));
                // And maximally flat: no bump anywhere in the passband.
                for f in [100.0, 300.0, 700.0, 900.0, 1100.0, 1500.0, 3000.0, 10_000.0] {
                    let db = eq_band_response_db(&p, stages, SR, f);
                    assert!(db < 0.01, "{kind:?} x{stages} at {f} Hz: {db:.3} dB");
                }
            }
        }
    }

    /// Resonance reads about the same at every slope: Q scales only the
    /// highest-Q stage, so a steeper slope doesn't multiply the peak.
    #[test]
    fn eq_resonance_peak_is_similar_at_every_slope() {
        let (_, q_max) = eq_q_range(FilterKind::HighPass);
        for stages in 1..=MAX_CASCADE_STAGES {
            let p = eq_params(FilterKind::HighPass, q_max, 0.0);
            let peak = (0..400)
                .map(|i| 500.0 * 4f32.powf(i as f32 / 400.0))
                .map(|f| eq_band_response_db(&p, stages, SR, f))
                .fold(f32::MIN, f32::max);
            assert!(
                (13.0..=18.0).contains(&peak),
                "x{stages}: peak {peak:.2} dB"
            );
        }
    }

    /// Q outside a type's range builds the same band as its nearest end.
    #[test]
    fn eq_q_is_clamped_to_its_type_range() {
        for kind in [
            FilterKind::LowPass,
            FilterKind::HighPass,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
        ] {
            let (lo, hi) = eq_q_range(kind);
            let at = |q| eq_stage_coeffs(&eq_params(kind, q, 9.0), 2, SR);
            assert_eq!(at(EQ_Q_MIN), at(lo), "{kind:?} below");
            assert_eq!(at(EQ_Q_MAX), at(hi), "{kind:?} above");
        }
    }

    /// The reported bug: a knob whose top half did nothing. Walking each
    /// type's Q range in 24 equal log steps (the knob's taper), every step
    /// visibly reshapes the curve somewhere in the audio band.
    #[test]
    fn every_step_of_each_types_q_range_changes_the_curve() {
        let freqs: Vec<f32> = (0..200)
            .map(|i| 20.0 * 1000f32.powf(i as f32 / 199.0))
            .collect();
        for kind in [
            FilterKind::LowPass,
            FilterKind::HighPass,
            FilterKind::BandPass,
            FilterKind::Notch,
            FilterKind::Peaking,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
        ] {
            let (lo, hi) = eq_q_range(kind);
            let curve = |q: f32| -> Vec<f32> {
                let p = eq_params(kind, q, 12.0);
                freqs
                    .iter()
                    .map(|&f| eq_band_response_db(&p, 1, SR, f).max(-60.0))
                    .collect()
            };
            const STEPS: usize = 24;
            let mut previous = curve(lo);
            for step in 1..=STEPS {
                let q = lo * (hi / lo).powf(step as f32 / STEPS as f32);
                let now = curve(q);
                let largest = previous
                    .iter()
                    .zip(&now)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(
                    largest > 0.25,
                    "{kind:?}: Q {q:.2} changed the curve by {largest:.3} dB"
                );
                previous = now;
            }
        }
    }

    /// A shelf's frequency is its midpoint: half the gain, in dB, there.
    #[test]
    fn a_shelf_reads_half_its_gain_at_its_frequency() {
        for kind in [FilterKind::LowShelf, FilterKind::HighShelf] {
            let (lo, hi) = eq_q_range(kind);
            for q in [lo, BUTTERWORTH_Q, hi] {
                let db = eq_band_response_db(&eq_params(kind, q, 12.0), 1, SR, 1000.0);
                assert_close_db(db, 6.0, 0.05, &format!("{kind:?} at Q {q}"));
            }
        }
    }

    /// The slope setting cascades Low/High Pass only; any other type
    /// stays one section whatever it holds.
    #[test]
    fn the_slope_setting_only_cascades_low_and_high_pass() {
        let p = eq_params(FilterKind::Peaking, 2.0, 9.0);
        for f in [300.0, 1000.0, 3000.0] {
            assert_eq!(
                eq_band_response_db(&p, 4, SR, f),
                eq_band_response_db(&p, 1, SR, f)
            );
        }
        let hp = eq_params(FilterKind::HighPass, BUTTERWORTH_Q, 0.0);
        let one = eq_band_response_db(&hp, 1, SR, 250.0);
        let four = eq_band_response_db(&hp, 4, SR, 250.0);
        assert!(
            four < one - 30.0,
            "x1 {one:.1} dB, x4 {four:.1} dB two octaves down"
        );
    }

    /// What `EqBand` actually does to a sine matches the curve the GUI
    /// draws from `eq_band_response_db`, resonant 48 dB/oct included.
    #[test]
    fn an_eq_bands_output_matches_its_drawn_response() {
        for (kind, q, stages) in [
            (FilterKind::HighPass, 4.0, 4),
            (FilterKind::LowPass, 0.5, 3),
            (FilterKind::LowShelf, 1.8, 1),
            (FilterKind::Peaking, 6.0, 1),
        ] {
            let p = eq_params(kind, q, 9.0);
            for f in [300.0, 800.0, 1000.0, 1300.0, 4000.0] {
                let mut band = EqBand::new(kind, 1000.0, 9.0, q, stages, SR, 10.0);
                let measured = measure_output_db(
                    |x| {
                        let mut s = [x];
                        process_block(&mut band, &mut s, &[]);
                        s[0]
                    },
                    f,
                    SR,
                );
                let drawn = eq_band_response_db(&p, stages, SR, f);
                if drawn > -40.0 {
                    assert_close_db(
                        measured,
                        drawn,
                        0.3,
                        &format!("{kind:?} Q {q} x{stages} at {f} Hz"),
                    );
                }
            }
        }
    }

    #[test]
    fn low_pass_passes_below_cutoff_and_attenuates_above_it() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            SR,
        );
        let low = coeffs.magnitude_response_db(100.0, SR);
        assert!(
            low > -1.0,
            "expected near-unity gain well below cutoff, got {low:.2}dB"
        );
        // Butterworth Q's defining property: exactly -3dB at cutoff.
        let at_cutoff = coeffs.magnitude_response_db(1000.0, SR);
        assert_close_db(
            at_cutoff,
            -3.0,
            0.2,
            "Butterworth-Q low-pass at its own cutoff",
        );
        let high = coeffs.magnitude_response_db(8000.0, SR);
        assert!(
            high < -20.0,
            "expected strong attenuation well above cutoff, got {high:.2}dB"
        );
    }

    #[test]
    fn high_pass_attenuates_below_cutoff_and_passes_above_it() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            SR,
        );
        let low = coeffs.magnitude_response_db(80.0, SR);
        assert!(
            low < -20.0,
            "expected strong attenuation well below cutoff, got {low:.2}dB"
        );
        let at_cutoff = coeffs.magnitude_response_db(1000.0, SR);
        assert_close_db(
            at_cutoff,
            -3.0,
            0.2,
            "Butterworth-Q high-pass at its own cutoff",
        );
        let high = coeffs.magnitude_response_db(10_000.0, SR);
        assert!(
            high > -1.0,
            "expected near-unity gain well above cutoff, got {high:.2}dB"
        );
    }

    #[test]
    fn band_pass_peaks_at_center_and_rolls_off_either_side() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::BandPass,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 4.0,
            },
            SR,
        );
        let center = coeffs.magnitude_response_db(1000.0, SR);
        assert_close_db(center, 0.0, 0.2, "band-pass at its own center frequency");
        let below = coeffs.magnitude_response_db(200.0, SR);
        let above = coeffs.magnitude_response_db(5000.0, SR);
        assert!(
            below < -15.0,
            "expected strong rolloff well below center, got {below:.2}dB"
        );
        assert!(
            above < -15.0,
            "expected strong rolloff well above center, got {above:.2}dB"
        );
    }

    #[test]
    fn notch_removes_its_own_center_frequency_and_passes_elsewhere() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::Notch,
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: 4.0,
            },
            SR,
        );
        let center = coeffs.magnitude_response_db(1000.0, SR);
        assert!(
            center < -30.0,
            "expected the notch to deeply attenuate its own center, got {center:.2}dB"
        );
        let away = coeffs.magnitude_response_db(100.0, SR);
        assert_close_db(away, 0.0, 0.5, "notch far from its own center frequency");
    }

    #[test]
    fn peaking_boosts_or_cuts_by_exactly_its_own_gain_at_center() {
        for gain_db in [9.0, -9.0] {
            let coeffs = BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::Peaking,
                    freq_hz: 1000.0,
                    gain_db,
                    q: 1.0,
                },
                SR,
            );
            let at_center = coeffs.magnitude_response_db(1000.0, SR);
            assert_close_db(
                at_center,
                gain_db,
                0.2,
                &format!("peaking band ({gain_db}dB) at its own center frequency"),
            );
            let far = coeffs.magnitude_response_db(50.0, SR);
            assert_close_db(
                far,
                0.0,
                0.5,
                "peaking band far from its own center frequency",
            );
        }
    }

    #[test]
    fn low_shelf_applies_its_own_gain_below_corner_and_nothing_above() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::LowShelf,
                freq_hz: 200.0,
                gain_db: 6.0,
                q: 0.7,
            },
            SR,
        );
        let low = coeffs.magnitude_response_db(30.0, SR);
        assert_close_db(
            low,
            6.0,
            0.5,
            "low-shelf well below its own corner frequency",
        );
        let high = coeffs.magnitude_response_db(15_000.0, SR);
        assert_close_db(
            high,
            0.0,
            0.5,
            "low-shelf well above its own corner frequency",
        );
    }

    #[test]
    fn high_shelf_applies_its_own_gain_above_corner_and_nothing_below() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighShelf,
                freq_hz: 5000.0,
                gain_db: 6.0,
                q: 0.7,
            },
            SR,
        );
        let low = coeffs.magnitude_response_db(80.0, SR);
        assert_close_db(
            low,
            0.0,
            0.5,
            "high-shelf well below its own corner frequency",
        );
        let high = coeffs.magnitude_response_db(18_000.0, SR);
        assert_close_db(
            high,
            6.0,
            0.5,
            "high-shelf well above its own corner frequency",
        );
    }

    #[test]
    fn cascaded_stages_multiply_attenuation_in_the_stopband() {
        // In a clear stopband, N cascaded stages attenuate roughly N times
        // as many dB. 3kHz at a 1kHz cutoff is measurable for all four.
        const TEST_FREQ: f32 = 3000.0;
        let params = FilterParams {
            kind: FilterKind::LowPass,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        };
        let coeffs = BiquadCoeffs::from_params(&params, SR);
        let single_stage_db = coeffs.magnitude_response_db(TEST_FREQ, SR);
        for stages in 2..=MAX_CASCADE_STAGES {
            let mut cascade = BiquadCascade::new(coeffs, stages);
            let measured = measure_output_db(|x| cascade.process(x), TEST_FREQ, SR);
            let expected = single_stage_db * stages as f32;
            // Generous: the transition band isn't perfectly linear per stage.
            assert!(
                measured < single_stage_db,
                "expected {stages} cascaded stages to attenuate more than a single stage ({single_stage_db:.1}dB), got {measured:.1}dB"
            );
            assert_close_db(
                measured,
                expected,
                6.0,
                &format!(
                    "{stages}-stage cascade vs. {stages}x a single stage's stopband attenuation"
                ),
            );
        }
    }

    #[test]
    fn one_pole_smoother_moves_toward_target_without_overshoot() {
        let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
        smoother.set_target(1.0);
        let mut prev = smoother.value();
        // ~10.4 time constants: exp(-10.4) is negligible.
        for _ in 0..5000 {
            let v = smoother.tick();
            assert!(v >= prev, "a one-pole smoother moving toward a higher target must never step backward, went from {prev} to {v}");
            assert!(v <= 1.0 + 1e-6, "a one-pole smoother must never overshoot its own target, got {v} for a target of 1.0");
            prev = v;
        }
        assert!(prev > 0.999, "expected the smoother to have essentially reached its target after 5000 samples, got {prev}");
    }

    #[test]
    fn one_pole_smoother_snap_has_no_glide() {
        let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
        smoother.snap(5.0);
        assert_eq!(smoother.value(), 5.0);
        assert_eq!(
            smoother.tick(),
            5.0,
            "a snapped smoother must not glide away from the value it was just snapped to"
        );
    }

    #[test]
    fn tick_arriving_reaches_a_target_that_is_not_zero_and_stays_exactly_on_it() {
        let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
        smoother.set_target(4.0);
        let mut last = 0.0;
        for _ in 0..20_000 {
            last = smoother.tick_arriving();
        }
        assert_eq!(last, 4.0);
        assert_eq!(smoother.tick_arriving(), 4.0);
    }

    #[test]
    fn tick_arriving_reaches_a_target_of_zero_and_stays_exactly_on_it() {
        let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
        smoother.set_target(0.0);
        let mut last = 1.0;
        for _ in 0..20_000 {
            last = smoother.tick_arriving();
        }
        assert_eq!(last, 0.0);
        assert_eq!(smoother.tick_arriving(), 0.0);
    }

    #[test]
    fn the_first_value_after_rearm_is_taken_at_once_and_later_ones_glide() {
        let mut smoother = OnePoleSmoother::new(1.0, 10.0, SR);
        smoother.follow(0.5);
        assert!(smoother.tick() > 0.99, "without a rearm it glides");
        smoother.rearm();
        smoother.follow(0.25);
        assert_eq!(smoother.tick(), 0.25);
        smoother.follow(1.0);
        let next = smoother.tick();
        assert!(next > 0.25 && next < 0.26, "later ones glide: {next}");
        smoother.snap(1e-5);
        smoother.follow(0.0);
        smoother.cut_below(1e-4);
        assert_eq!(smoother.value(), 0.0);
    }

    #[test]
    fn rate_limited_tick_never_steps_more_than_max_step_per_sample() {
        // A huge jump: `tick_rate_limited` must never exceed `max_step`.
        let mut smoother = OnePoleSmoother::new(0.0, 10.0, SR);
        smoother.set_target(10_000.0);
        let max_step = 2.0_f32;
        let mut prev = smoother.value();
        for _ in 0..20_000 {
            let v = smoother.tick_rate_limited(max_step);
            let step = (v - prev).abs();
            assert!(
                step <= max_step + 1e-4,
                "step {step} exceeded max_step {max_step}"
            );
            prev = v;
        }
        assert!((prev - 10_000.0).abs() < 1.0, "expected the rate-limited smoother to still reach essentially its target eventually, got {prev}");
    }

    #[test]
    fn rate_limited_tick_matches_plain_tick_for_small_steps() {
        // Once the natural step is under `max_step`, rate limiting is a
        // no-op.
        let mut a = OnePoleSmoother::new(0.0, 10.0, SR);
        let mut b = OnePoleSmoother::new(0.0, 10.0, SR);
        a.set_target(0.01);
        b.set_target(0.01);
        for _ in 0..100 {
            let va = a.tick();
            let vb = b.tick_rate_limited(1000.0); // a cap far above any step this tiny target could ever produce
            assert!((va - vb).abs() < 1e-6, "expected rate limiting to be a no-op for a step already under max_step, got {va} vs {vb}");
        }
    }

    #[test]
    fn param_event_takes_effect_at_its_own_sample_offset_not_earlier() {
        // Checked against the smoother's target, since a low-Q step
        // response can ring; this tests event timing, not waveform shape.
        let event = ParamEvent {
            sample_offset: 100,
            kind: ParamEventKind::Freq,
            value: 10_000.0,
        };

        let mut before = EqBand::new(FilterKind::LowPass, 500.0, 0.0, BUTTERWORTH_Q, 1, SR, 10.0);
        let mut block_before_event = vec![0.0f32; 100]; // up to, but not including, the event's own sample
        process_block(
            &mut before,
            &mut block_before_event,
            std::slice::from_ref(&event),
        );
        assert_eq!(before.freq.target(), 500.0, "the block hasn't reached the event's own sample yet, so its target must not have changed");

        let mut at = EqBand::new(FilterKind::LowPass, 500.0, 0.0, BUTTERWORTH_Q, 1, SR, 10.0);
        let mut block_including_event = vec![0.0f32; 101]; // includes the event's own sample
        process_block(
            &mut at,
            &mut block_including_event,
            std::slice::from_ref(&event),
        );
        assert_eq!(
            at.freq.target(),
            10_000.0,
            "by the event's own sample, its target must already have taken effect"
        );
    }

    #[test]
    fn a_gliding_band_renders_the_same_bits_whatever_the_cuts() {
        let input: Vec<f32> = (0..4_096u32)
            .map(|i| ((i * 7919) % 211) as f32 / 211.0 - 0.5)
            .collect();
        let events = [
            ParamEvent {
                sample_offset: 0,
                kind: ParamEventKind::Freq,
                value: 3_000.0,
            },
            ParamEvent {
                sample_offset: 0,
                kind: ParamEventKind::Gain,
                value: 9.0,
            },
        ];
        let render = |cut: usize| {
            let mut band = EqBand::new(FilterKind::Peaking, 500.0, 0.0, 1.0, 1, SR, 10.0);
            let mut out = input.clone();
            for (n, piece) in out.chunks_mut(cut).enumerate() {
                let now: &[ParamEvent] = if n == 0 { &events } else { &[] };
                process_block(&mut band, piece, now);
            }
            out
        };
        let whole = render(input.len());
        for cut in [1, 53, 700] {
            assert!(render(cut) == whole, "cut every {cut} frames differs");
        }
    }

    #[test]
    fn denormal_filter_state_settles_to_exact_zero_on_silence() {
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::Peaking,
                freq_hz: 1000.0,
                gain_db: 6.0,
                q: 1.0,
            },
            SR,
        );
        let mut filter = Biquad::new(coeffs);
        // A single impulse, then silence — the filter's state decays
        // toward (but mathematically never exactly reaches) zero.
        filter.process(1.0);
        for _ in 0..5000 {
            filter.process(0.0);
        }
        assert_eq!(filter.z1, 0.0, "filter state should have been flushed to exact zero once it decayed below the denormal floor, not left as a denormal");
        assert_eq!(filter.z2, 0.0);
    }

    /// Seven bands of every kind and slope, as an EQ's curve takes them.
    fn seven_bands() -> Vec<EqCurveBand> {
        let band = |kind, freq_hz, gain_db, q, slope_stages| EqCurveBand {
            params: FilterParams {
                kind,
                freq_hz,
                gain_db,
                q,
            },
            slope_stages,
        };
        vec![
            band(FilterKind::HighPass, 40.0, 0.0, 0.9, 4),
            band(FilterKind::LowShelf, 120.0, 4.0, 0.7, 1),
            band(FilterKind::Peaking, 400.0, -6.0, 2.0, 1),
            band(FilterKind::Notch, 1_000.0, 0.0, 8.0, 1),
            band(FilterKind::Peaking, 3_000.0, 5.0, 0.5, 1),
            band(FilterKind::HighShelf, 8_000.0, -3.0, 0.7, 1),
            band(FilterKind::LowPass, 16_000.0, 0.0, 0.7, 2),
        ]
    }

    /// `n` frequencies, log-spaced from 20 Hz to 20 kHz.
    fn log_freqs(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| 20.0 * 1000f32.powf(i as f32 / (n - 1) as f32))
            .collect()
    }

    /// The summed curve is, bit for bit, every band's own response added
    /// up, at every point; an empty band list is flat, and a shorter
    /// output only gets its own length.
    #[test]
    fn eq_curve_db_sums_the_band_responses() {
        let bands = seven_bands();
        let freqs = log_freqs(200);
        let mut out = vec![f32::NAN; 200];
        eq_curve_db(&bands, SR, &freqs, &mut out);
        for (&f, &db) in freqs.iter().zip(&out) {
            let expected: f32 = bands
                .iter()
                .map(|b| eq_band_response_db(&b.params, b.slope_stages, SR, f))
                .sum();
            assert_eq!(db.to_bits(), expected.to_bits(), "{f} Hz");
        }
        eq_curve_db(&[], SR, &freqs, &mut out);
        assert!(out.iter().all(|&db| db == 0.0));
        let mut short = [f32::NAN; 3];
        eq_curve_db(&bands, SR, &freqs, &mut short);
        assert_eq!(short[2], {
            let mut full = vec![0.0; 200];
            eq_curve_db(&bands, SR, &freqs, &mut full);
            full[2]
        });
    }

    /// The curve a 200-pixel strip needs from seven bands, computed per
    /// point as the panel used to (`eq_band_response_db` rebuilding its
    /// coefficients every time) and with the coefficients once per band:
    /// `cargo test --release bench_eq_curve -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run by hand in release"]
    fn bench_eq_curve() {
        let bands = seven_bands();
        let freqs = log_freqs(200);
        let mut out = vec![0.0f32; 200];
        let runs = 2_000;
        let time = |f: &mut dyn FnMut()| {
            let mut best = f64::INFINITY;
            for _ in 0..5 {
                let start = std::time::Instant::now();
                for _ in 0..runs {
                    f();
                }
                best = best.min(start.elapsed().as_secs_f64() / runs as f64);
            }
            best * 1e6
        };
        let per_point = time(&mut || {
            for (o, &f) in out.iter_mut().zip(&freqs) {
                *o = bands
                    .iter()
                    .map(|b| eq_band_response_db(&b.params, b.slope_stages, SR, f))
                    .sum();
            }
            std::hint::black_box(&out);
        });
        let once_per_band = time(&mut || {
            eq_curve_db(&bands, SR, &freqs, &mut out);
            std::hint::black_box(&out);
        });
        println!(
            "[bench] 7-band EQ curve over 200 points: {per_point:.1} µs per point-wise, \
             {once_per_band:.1} µs with eq_curve_db ({:.2}x)",
            per_point / once_per_band
        );
    }

    #[test]
    fn first_order_sections_are_3_db_down_at_their_cutoff() {
        for high in [false, true] {
            let c = BiquadCoeffs::first_order(high, 1_000.0, 48_000.0);
            assert!((c.magnitude_response_db(1_000.0, 48_000.0) + 3.01).abs() < 0.05);
            let (pass, stop) = if high {
                (20_000.0, 50.0)
            } else {
                (50.0, 20_000.0)
            };
            assert!(c.magnitude_response_db(pass, 48_000.0).abs() < 0.1);
            assert!(c.magnitude_response_db(stop, 48_000.0) < -20.0);
        }
    }
}
