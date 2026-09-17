//! Biquad filter DSP core (RBJ Audio EQ Cookbook) — phase 1 of
//! `plans/F.ParametricEq.md`: the pure DSP building block the
//! parametric EQ's CLAP plugin (later phases) will host seven of, one
//! per band, each optionally cascading several sections for Low/High
//! Pass slope. Deliberately has no CLAP, GUI, or plugin-hosting
//! dependency at all — this module is verified standalone (its own
//! tests measure each filter type's actual output against its
//! analytical prediction) before any of that exists, per that plan's
//! own phasing.
//!
//! Layered bottom-up:
//! - [`BiquadCoeffs`] — the five numbers (`b0,b1,b2,a1,a2`) that define
//!   one second-order section, derived from musical parameters
//!   ([`FilterParams`]) via the RBJ cookbook's closed-form formulas.
//! - [`Biquad`] — one *running* section: coefficients plus the two
//!   state samples a Direct Form II Transposed filter carries between
//!   calls.
//! - [`BiquadCascade`] — 1–4 [`Biquad`]s in series, for Low/High Pass
//!   slope.
//! - [`OnePoleSmoother`] — glides a single parameter toward a target
//!   value, so a knob or automation move doesn't recompute coefficients
//!   from a raw stepped value (audible "zipper" artifacts).
//! - [`EqBand`] + [`process_block`] — ties the above together into one
//!   band that can be driven by a stream of sample-accurate
//!   [`ParamEvent`]s across a block, matching what a real CLAP
//!   `process()` call delivers (once phase 2 wires this up to a host).

use std::f32::consts::PI;

/// Which RBJ cookbook filter shape a [`Biquad`]'s coefficients
/// implement. `Off` ("bypass this band") is deliberately not a variant
/// here — that's a higher-level EQ-plugin concern (skip processing that
/// band entirely), not something this DSP core needs to represent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterKind {
    LowPass,
    HighPass,
    /// Constant 0dB-peak-gain band-pass — the musically useful variant
    /// for sweeping a resonant band across the spectrum. The cookbook's
    /// other band-pass variant (constant *skirt* gain) instead scales
    /// peak level with `Q`, which reads as a loudness change as much as
    /// a shape change when a user adjusts resonance.
    BandPass,
    Notch,
    LowShelf,
    HighShelf,
    Peaking,
}

/// The musical parameters a [`BiquadCoeffs`] is derived from — smoothed
/// via [`OnePoleSmoother`] before being turned into coefficients, never
/// smoothed as raw `b`/`a` coefficient values directly. Coefficients
/// don't interpolate in a way that stays numerically stable or sounds
/// musically linear; frequency/gain/Q do.
#[derive(Clone, Copy)]
pub struct FilterParams {
    pub kind: FilterKind,
    /// Center/corner frequency, in Hz. Should stay comfortably below
    /// Nyquist (`sample_rate / 2`) — this module doesn't clamp it, so a
    /// caller pushing it close to or above Nyquist gets numerically
    /// valid but musically meaningless coefficients, same as any other
    /// RBJ-cookbook-based EQ.
    pub freq_hz: f32,
    /// Gain, in dB. Only meaningful for `Peaking`/`LowShelf`/
    /// `HighShelf` — ignored (treated as 0dB) for every other kind.
    pub gain_db: f32,
    /// Resonance/bandwidth. Must stay above 0 — a `Q` of exactly 0
    /// would make `alpha` (and therefore every coefficient below)
    /// infinite; see [`BiquadCoeffs::from_params`].
    pub q: f32,
}

/// One second-order IIR section's coefficients, already normalized so
/// `a0 == 1` — callers never see `a0` at all, since dividing it out
/// once here (rather than on every processed sample) is both cheaper
/// and simpler.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

/// The highest Q a Low/High Pass filter is ever actually built with,
/// regardless of what its own `Q` parameter is set to — the Butterworth
/// value, i.e. exactly the maximally-flat response with no resonant
/// peak at all. Above this, a 2-pole resonant low/high-pass starts
/// showing a peak right at its own cutoff before rolling off (real,
/// correct RBJ-cookbook filter behavior, the same as any analog
/// resonant filter with its own resonance pushed up) — deliberately
/// designed out for these two types specifically, per the user's own
/// call: a "make this louder right at the cutoff" resonance is a
/// different, narrower tool (`Peaking`/`BandPass`, both still free to
/// use the full `Q_MAX` range) from "shape how steeply this rolls off,"
/// which is all Low/High Pass are for here.
pub const MAX_LOWPASS_HIGHPASS_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl BiquadCoeffs {
    /// Derives coefficients from `params` via the RBJ Audio EQ
    /// Cookbook's closed-form formulas — each filter type gets its own
    /// formula rather than one shape parameterized by `kind`, exactly
    /// as the cookbook itself specifies (unifying them would trade the
    /// cookbook's well-tested exact formulas for a homebrewed
    /// approximation, which is the opposite of the point of using it).
    /// `sample_rate` must be positive.
    pub fn from_params(params: &FilterParams, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * params.freq_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        // A Q of exactly 0 would divide-by-zero into an infinite alpha;
        // clamped instead of asserted, since a plugin parameter's own
        // range should be the thing preventing this in practice, not a
        // panic deep in the DSP core. Low/High Pass additionally never
        // exceed `MAX_LOWPASS_HIGHPASS_Q` — see that constant's own doc
        // comment. This is the one place every caller (this plugin's
        // own Standard-mode processing, its Linear Phase target design,
        // and the host UI's graph curve) funnels through, so clamping
        // here is what keeps the audio and the drawn curve honest with
        // each other regardless of which of those called it.
        let q = match params.kind {
            FilterKind::LowPass | FilterKind::HighPass => {
                params.q.clamp(f32::EPSILON, MAX_LOWPASS_HIGHPASS_Q)
            }
            _ => params.q.max(f32::EPSILON),
        };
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

    fn normalize(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// This filter's own magnitude response at `freq_hz`, in dB —
    /// `20*log10(|H(e^jw)|)`, evaluated analytically on the unit circle
    /// from the transfer function `H(z) = (b0 + b1*z^-1 + b2*z^-2) /
    /// (1 + a1*z^-1 + a2*z^-2)`. No external complex-number crate: two
    /// `f32`s (real, imaginary) and plain arithmetic are all evaluating
    /// one point on the unit circle needs. Used by this module's own
    /// tests (checking the *running* filter's actual measured output
    /// against this analytical prediction) and, later, by the EQ
    /// plugin's own graph — drawing the analytical curve directly from
    /// coefficients is how Parametric EQ 2 and similar plugins render
    /// their response line, rather than measuring it empirically.
    pub fn magnitude_response_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq_hz / sample_rate;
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
        // Guards only against a literal divide-by-zero (`den_re`/`den_im`
        // both exactly `0.0`, which shouldn't happen for any stable
        // filter but isn't worth a panic if it ever did) — NOT a
        // "treat anything this small as noise" floor. `f32::EPSILON`
        // (~1.19e-7) used to sit here, but that constant means "the gap
        // between 1.0 and the next representable f32" — a *relative*
        // precision bound with no connection to this magnitude-squared
        // quantity's own legitimate scale. It was silently clamping
        // `den_mag_sq` upward (suppressing the computed gain toward
        // -15dB) for perfectly ordinary Low/High Pass evaluations too:
        // `den_mag_sq` legitimately runs several orders of magnitude
        // below `f32::EPSILON` for any cutoff well below Nyquist (a
        // 60Hz Butterworth low-pass evaluated at 10Hz has a true
        // `den_mag_sq` around 4e-9 — comfortably real and computable
        // in f32, just smaller than `f32::EPSILON` itself), which is
        // exactly the "wrong below ~100Hz" symptom this was caught
        // from. `1e-24` is still many orders of magnitude below any
        // value that arises from a real, valid filter, so it only ever
        // fires for genuinely degenerate coefficients.
        let den_mag_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        10.0 * (num_mag_sq / den_mag_sq).log10()
    }
}

/// The cookbook's own shelving/peaking gain term, `A = 10^(dBgain/40)`
/// — a quarter, not a half, of the usual `dB = 20*log10(...)` divisor,
/// because `A` is folded into the formulas squared (it multiplies both
/// a numerator and, inverted, a denominator term), which is what makes
/// the net gain at the shelf/peak come out to the requested `dBgain`
/// rather than double it.
fn db_to_cookbook_a(gain_db: f32) -> f32 {
    10f32.powf(gain_db / 40.0)
}

/// Below this magnitude, IIR filter state is flushed to exact `0.0`
/// rather than left to decay through it — see [`Biquad::process`]'s own
/// doc comment for why. `pub`, along with [`flush_denormal`] itself, so
/// `dynamics_core` (which already depends on this crate, for its own
/// `SidechainFilter`) can reuse the exact same technique for its own
/// `LevelDetector`'s linear-domain RMS state rather than a third
/// hand-rolled copy — see that crate's own doc comment on
/// `LevelDetector::process`.
pub const DENORMAL_FLOOR: f32 = 1e-15;

#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        x
    }
}

/// One running biquad section: [`BiquadCoeffs`] plus the two state
/// samples a **Direct Form II Transposed** filter carries between
/// calls — chosen over Direct Form I for its better floating-point
/// numerical behavior, the standard choice for audio biquads.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    coeffs: BiquadCoeffs,
    z1: f32,
    z2: f32,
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

    /// Processes one sample: `y = b0*x + z1`, then rolls the state
    /// forward (`z1 = b1*x - a1*y + z2`, `z2 = b2*x - a2*y`) — the
    /// standard Direct Form II Transposed recursion.
    ///
    /// Denormal protection: a filter fed silence (or near-silence) can
    /// leave its state decaying through the denormal float range, which
    /// is catastrophically slow on most CPUs — a classic cause of audio
    /// dropouts that only shows up after minutes of quiet. Rather than
    /// touching CPU flush-to-zero control flags (`unsafe`,
    /// platform-specific, and affects every float operation on the
    /// thread, not just this filter), the state itself is flushed to
    /// exact `0.0` once it decays below [`DENORMAL_FLOOR`] — simpler,
    /// portable, and inaudible (that floor is over 250dB below full
    /// scale).
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.coeffs.b0 * x + self.z1;
        self.z1 = flush_denormal(self.coeffs.b1 * x - self.coeffs.a1 * y + self.z2);
        self.z2 = flush_denormal(self.coeffs.b2 * x - self.coeffs.a2 * y);
        y
    }

    /// Clears filter state (release tails, ringing) without touching
    /// its coefficients — the DSP-core equivalent of a transport Stop.
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// The number of cascaded stages a slope selector can choose —
/// 12/24/36/48 dB/oct, one [`Biquad`] per 12dB.
pub const MAX_CASCADE_STAGES: usize = 4;

/// 1–4 identical [`Biquad`] sections in series, each adding 12 dB/oct —
/// how Low/High Pass slope (12/24/36/48 dB/oct) is built, rather than
/// deriving higher-order filter coefficients directly. Simpler,
/// numerically stable, and what most EQ plugins actually do. Every
/// other filter kind just uses a single stage.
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

    pub fn set_stage_count(&mut self, stage_count: usize) {
        self.stage_count = stage_count.clamp(1, MAX_CASCADE_STAGES);
    }

    pub fn stage_count(&self) -> usize {
        self.stage_count
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let mut y = x;
        for stage in &mut self.stages[..self.stage_count] {
            y = stage.process(y);
        }
        y
    }

    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
    }
}

/// A one-pole ("exponential") smoother — the standard, cheap way to
/// glide a parameter toward a target instead of jumping straight to it,
/// avoiding the audible "zipper" step a raw coefficient recompute from
/// an unsmoothed value would produce on a fast knob/automation move.
#[derive(Clone, Copy)]
pub struct OnePoleSmoother {
    current: f32,
    target: f32,
    /// Per-sample decay coefficient derived from the time constant —
    /// see [`OnePoleSmoother::new`].
    coeff: f32,
}

impl OnePoleSmoother {
    /// `time_constant_ms` is the standard "63% of the way to the
    /// target after this long" time constant, not a hard settling
    /// time — 5–20ms is enough to kill zipper noise without feeling
    /// sluggish (see `plans/F.ParametricEq.md`'s own guidance).
    pub fn new(initial: f32, time_constant_ms: f32, sample_rate: f32) -> Self {
        let coeff = (-1.0 / (time_constant_ms * 0.001 * sample_rate)).exp();
        Self {
            current: initial,
            target: initial,
            coeff,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// Advances one sample toward `target` and returns the new value.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        self.current = self.target + (self.current - self.target) * self.coeff;
        self.current
    }

    /// Same as [`Self::tick`], but the per-sample step toward `target`
    /// is capped at `max_step`. Plain exponential smoothing's own
    /// per-sample step is *proportional to how far the target just
    /// jumped* — fine for a continuously-dragged knob (each frame's
    /// retarget is a small nudge), but a target that can jump a *long*
    /// distance in one go (a tempo-synced delay time snapping between
    /// musical divisions, say, rather than gliding through a
    /// continuous ms range) makes that same smoother take a huge
    /// step right after the jump — for something driving a delay-line
    /// read position, that step *is* the read position's own playback
    /// speed for that sample, so an uncapped jump audibly manifests as
    /// a sharp, broadband pitch-shift "zip" (reported directly as
    /// "ticks and high pitched harmonics" specifically while turning
    /// the Sync knob). Capping the step bounds that worst-case rate to
    /// a known, chosen maximum regardless of how big the jump was — a
    /// bigger jump then just takes proportionally longer to settle,
    /// rather than moving proportionally faster.
    #[inline]
    pub fn tick_rate_limited(&mut self, max_step: f32) -> f32 {
        let step = (self.target - self.current) * (1.0 - self.coeff);
        self.current += step.clamp(-max_step, max_step);
        self.current
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    /// Jumps straight to `value`, no glide — for initialization, or a
    /// transport-stop-style reset where smoothing across the
    /// discontinuity would itself be the audible artifact.
    pub fn snap(&mut self, value: f32) {
        self.current = value;
        self.target = value;
    }
}

/// Which of an [`EqBand`]'s parameters a [`ParamEvent`] changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamEventKind {
    Freq,
    Gain,
    Q,
}

/// A single timestamped parameter change within one processing block —
/// this module's own stand-in for what a real CLAP `process()` call
/// will hand it (a stream of `clap_event_param_value`s, each carrying a
/// sample offset within the block) once a later phase wires this up to
/// an actual host. Deliberately just three plain fields and no CLAP
/// types at all, so this module stays buildable and testable with zero
/// CLAP/host dependency, per this phase's own scope.
#[derive(Clone, Copy, Debug)]
pub struct ParamEvent {
    /// Offset, in samples, from the start of the block this change
    /// takes effect at. Must fall within `0..block.len()` of whichever
    /// call to [`process_block`] it's passed to.
    pub sample_offset: usize,
    pub kind: ParamEventKind,
    pub value: f32,
}

/// How often (in samples) [`process_block`] recomputes an
/// [`EqBand`]'s coefficients from its smoothers' current values while
/// no event is forcing an earlier recompute — recomputing every single
/// sample costs CPU for no audible benefit at typical block sizes (see
/// `plans/F.ParametricEq.md`'s own guidance); this uses a fixed cadence
/// instead, with events always forcing an immediate recompute at their
/// own exact sample offset regardless of where this cadence would
/// otherwise have landed (see `process_block`).
pub const RECOEFF_INTERVAL: usize = 32;

/// One EQ band: a filter type, its own smoothed frequency/gain/Q, and
/// the actual running filter — a [`BiquadCascade`] so Low/High Pass
/// bands can cascade for slope while every other kind just runs a
/// single stage.
pub struct EqBand {
    kind: FilterKind,
    freq: OnePoleSmoother,
    gain_db: OnePoleSmoother,
    q: OnePoleSmoother,
    filter: BiquadCascade,
    sample_rate: f32,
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
        let coeffs = BiquadCoeffs::from_params(
            &FilterParams {
                kind,
                freq_hz,
                gain_db,
                q,
            },
            sample_rate,
        );
        Self {
            kind,
            freq: OnePoleSmoother::new(freq_hz, smoothing_time_constant_ms, sample_rate),
            gain_db: OnePoleSmoother::new(gain_db, smoothing_time_constant_ms, sample_rate),
            q: OnePoleSmoother::new(q, smoothing_time_constant_ms, sample_rate),
            filter: BiquadCascade::new(coeffs, stage_count),
            sample_rate,
        }
    }

    pub fn set_stage_count(&mut self, stage_count: usize) {
        self.filter.set_stage_count(stage_count);
    }

    pub fn kind(&self) -> FilterKind {
        self.kind
    }

    /// Changing `kind` takes effect at the next coefficient recompute
    /// — same as a `Freq`/`Gain`/`Q` [`ParamEvent`], just not itself
    /// smoothed (there's no meaningful "glide" between filter shapes).
    pub fn set_kind(&mut self, kind: FilterKind) {
        self.kind = kind;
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
        self.filter
            .set_coeffs(BiquadCoeffs::from_params(&params, self.sample_rate));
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
    }
}

/// Processes `block` in place through `band`, applying every entry in
/// `events` at its own exact sample offset — the sample-accurate
/// automation handling `plans/F.ParametricEq.md` calls for for CLAP
/// parameter events. `events` must already be sorted by
/// `sample_offset` (ascending), same order a real host delivers them
/// in — this doesn't re-sort them.
///
/// Rather than literally slicing `block` into sub-ranges at each event
/// (the plan's own framing), this ticks sample-by-sample and simply
/// forces a coefficient recompute exactly on an event's own sample —
/// the smoother's *target* changes right there, so the very next
/// sample already reflects it (with however little smoothing has had
/// time to happen by then), which is the same audible result with a
/// much simpler control-flow shape.
pub fn process_block(band: &mut EqBand, block: &mut [f32], events: &[ParamEvent]) {
    let mut next_event = 0;
    let mut next_scheduled_recoeff = 0usize;
    for (i, sample) in block.iter_mut().enumerate() {
        let mut force_recoeff = i == next_scheduled_recoeff;
        while next_event < events.len() && events[next_event].sample_offset == i {
            band.apply_event(&events[next_event]);
            next_event += 1;
            force_recoeff = true;
        }
        if force_recoeff {
            band.recompute_coeffs();
            next_scheduled_recoeff = i + RECOEFF_INTERVAL;
        }
        *sample = band.process_sample(*sample);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;
    /// Butterworth Q — maximally flat passband, and the RBJ cookbook's
    /// own reference point for "cutoff is exactly -3dB" on a Low/High
    /// Pass, which several tests below check against directly. Same
    /// value as `MAX_LOWPASS_HIGHPASS_Q` (reused directly, not
    /// redefined) — it's simultaneously "the highest Q with no resonant
    /// peak" and "the standard reference Q," which is exactly why it
    /// was picked as that clamp's own ceiling.
    const BUTTERWORTH_Q: f32 = MAX_LOWPASS_HIGHPASS_Q;

    /// A `sin(2*pi*f*i/fs)` generator driven by complex rotation (each
    /// sample rotates a unit vector by one fixed step) instead of
    /// evaluating `sin` of `2*pi*f*t` directly for a large, ever-growing
    /// `t` — the latter loses real precision in `f32` well before
    /// 6000 samples (the sine's *argument* grows into the hundreds of
    /// radians, leaving only a handful of significant digits for the
    /// fractional part that actually determines the result), which
    /// silently caps how deep an attenuation this test harness can ever
    /// measure correctly regardless of how correct the filter itself
    /// is. Rotation instead only ever multiplies by the same
    /// fixed-magnitude step each sample, the same technique a real
    /// digital oscillator uses.
    struct SineGen {
        re: f32,
        im: f32,
        step_re: f32,
        step_im: f32,
        sample_count: u32,
    }

    impl SineGen {
        fn new(freq_hz: f32, sample_rate: f32) -> Self {
            let (step_im, step_re) = (2.0 * PI * freq_hz / sample_rate).sin_cos();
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
            // Repeated complex multiplication drifts the vector's own
            // magnitude away from exactly 1.0 over many samples —
            // renormalize periodically rather than letting it compound
            // for the whole run.
            self.sample_count += 1;
            if self.sample_count.is_multiple_of(256) {
                let mag = (self.re * self.re + self.im * self.im).sqrt();
                self.re /= mag;
                self.im /= mag;
            }
            im
        }
    }

    /// Runs `process` against a full-amplitude sine wave at
    /// `test_freq_hz` and returns the measured output amplitude in dB
    /// relative to the (unit-amplitude) input, once the transient
    /// response has had time to settle.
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

    /// [`measure_output_db`], specialized for a single [`Biquad`] built
    /// fresh from `coeffs` — this module's own empirical check that the
    /// actual per-sample [`Biquad::process`] recursion agrees with
    /// [`BiquadCoeffs::magnitude_response_db`]'s analytical prediction,
    /// not just that the two formulas are self-consistent on paper.
    fn measure_response_db(coeffs: BiquadCoeffs, test_freq_hz: f32, sample_rate: f32) -> f32 {
        let mut filter = Biquad::new(coeffs);
        measure_output_db(|x| filter.process(x), test_freq_hz, sample_rate)
    }

    fn assert_close_db(measured: f32, expected: f32, tolerance_db: f32, context: &str) {
        assert!((measured - expected).abs() <= tolerance_db, "{context}: measured {measured:.2}dB, expected {expected:.2}dB (tolerance {tolerance_db}dB)");
    }

    /// Every filter type's measured response (the real per-sample
    /// `Biquad`) must agree with its own analytical prediction — this
    /// is the one property that has to hold regardless of filter type,
    /// so it's checked generically across a spread of test frequencies
    /// rather than duplicated per filter-specific test below.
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
                let measured = measure_response_db(coeffs, test_freq, SR);
                let analytical = coeffs.magnitude_response_db(test_freq, SR);
                assert_close_db(
                    measured,
                    analytical,
                    0.5,
                    &format!("{:?} at {test_freq}Hz", params.kind),
                );
            }
        }
    }

    /// Regression test for a real bug: `magnitude_response_db`'s own
    /// `den_mag_sq` used to be floored at `f32::EPSILON` (~1.19e-7) to
    /// guard against a literal divide-by-zero — but that's a *relative*
    /// precision constant (the gap between 1.0 and the next
    /// representable f32), unrelated in scale to this magnitude-squared
    /// quantity's own legitimate range. For a low cutoff relative to the
    /// sample rate, `den_mag_sq` legitimately runs well below that floor
    /// even deep in the passband — a 60Hz Butterworth low-pass evaluated
    /// at 10Hz had a true `den_mag_sq` around 4e-9, which the old floor
    /// silently clamped up to 1.19e-7, corrupting the computed gain to a
    /// flat, wrong ~-15dB everywhere below roughly its own cutoff
    /// instead of the correct near-0dB passband — exactly the "the graph
    /// looks wrong below 100Hz" symptom this was caught from. Any band
    /// whose own frequency sits in the Sub/Bass zone (well under 100Hz)
    /// exercises this every time, which is why it wasn't caught by the
    /// other tests here (they all use cutoffs at 200Hz or above, where
    /// `den_mag_sq` never got small enough to hit the old bad floor).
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

    /// A Low/High Pass built with a Q well past `MAX_LOWPASS_HIGHPASS_Q`
    /// must come out identical to one built at exactly that ceiling —
    /// the whole point of clamping it is that a user can never actually
    /// reach a resonant peak on these two types, no matter what value
    /// their own `Q` parameter carries.
    #[test]
    fn low_and_high_pass_q_is_clamped_so_no_resonant_peak_is_reachable() {
        for kind in [FilterKind::LowPass, FilterKind::HighPass] {
            let at_ceiling = BiquadCoeffs::from_params(
                &FilterParams {
                    kind,
                    freq_hz: 1000.0,
                    gain_db: 0.0,
                    q: MAX_LOWPASS_HIGHPASS_Q,
                },
                SR,
            );
            for requested_q in [1.0, 5.0, Q_MAX_FOR_TEST] {
                let clamped = BiquadCoeffs::from_params(
                    &FilterParams {
                        kind,
                        freq_hz: 1000.0,
                        gain_db: 0.0,
                        q: requested_q,
                    },
                    SR,
                );
                assert_eq!(clamped, at_ceiling, "{kind:?} at requested Q {requested_q} must be clamped to the same coefficients as MAX_LOWPASS_HIGHPASS_Q");
            }
            // And directly: nothing above 0dB anywhere in the response
            // — a resonant peak is, by definition, a point where the
            // magnitude rises above the flat passband level.
            let requested_high_q = BiquadCoeffs::from_params(
                &FilterParams {
                    kind,
                    freq_hz: 1000.0,
                    gain_db: 0.0,
                    q: Q_MAX_FOR_TEST,
                },
                SR,
            );
            for test_freq in [200.0, 500.0, 900.0, 1000.0, 1100.0, 1500.0] {
                let db = requested_high_q.magnitude_response_db(test_freq, SR);
                assert!(db < 0.5, "{kind:?}: expected no resonant peak even at a requested Q of {Q_MAX_FOR_TEST}, got {db:.2}dB at {test_freq}Hz");
            }
        }
    }

    /// A representative "user cranked the knob all the way" value —
    /// this plugin's own real `Q_MAX` (`plugins/slimphony_parametric_eq/
    /// src/lib.rs`) is 18.0, but this crate doesn't depend on that
    /// constant, so the test above just picks something comfortably
    /// past `MAX_LOWPASS_HIGHPASS_Q` instead of importing it.
    const Q_MAX_FOR_TEST: f32 = 18.0;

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
        // In a clear stopband (well past cutoff, away from the
        // transition band's own nonlinearity), N cascaded identical
        // 12dB/oct stages should attenuate roughly N times as many dB
        // as a single stage — the whole point of cascading for slope.
        // 3kHz, 3x a 1kHz cutoff: a modest single-stage attenuation
        // (comfortably measurable, unlike a frequency deep enough that
        // 4 cascaded stages would predict attenuation beyond what an
        // f32 measurement can resolve at all).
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
            // Generous tolerance: the transition band isn't perfectly
            // linear in dB/stage, this is checking the right ballpark
            // (cascading N stages roughly N-multiplies the stopband
            // attenuation), not an exact analytical value.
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
        // 5000 samples at a 10ms time constant (480 samples) is ~10.4
        // time constants — exp(-10.4) is negligible, comfortably past
        // "essentially reached" without asserting a threshold an
        // exponential curve can never actually cross.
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
    fn rate_limited_tick_never_steps_more_than_max_step_per_sample() {
        // A huge, sudden jump (the exact scenario a tempo-synced
        // parameter snapping between musical divisions produces) —
        // plain `tick()` would take a step proportional to this whole
        // distance on the very first sample; `tick_rate_limited` must
        // never exceed `max_step`, no matter how big the jump was.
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
        // Once the natural exponential step already falls under
        // `max_step`, rate limiting should be a no-op — this only ever
        // kicks in right after a big jump, not for ordinary small
        // moves (a continuously-dragged Free-mode knob, say).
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
        // Checked directly against the smoother's own target (rather
        // than inferred from audio output) since a low-Q filter's step
        // response can overshoot/ring on its way to settling — that's
        // real, correct filter behavior, but it makes "should the
        // output be higher or lower right now" an unreliable proxy for
        // "has this specific event been applied yet". Inspecting the
        // target directly tests the actual property this is about:
        // sample-accurate event timing, not any particular resulting
        // waveform shape.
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
}
