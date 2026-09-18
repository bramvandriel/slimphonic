//! Biquad filter DSP core (RBJ Audio EQ Cookbook), with no CLAP or GUI
//! dependency. Layered bottom-up: [`BiquadCoeffs`] (five normalized
//! coefficients from [`FilterParams`]), [`Biquad`] (one running Direct
//! Form II Transposed section), [`BiquadCascade`] (1–4 sections for
//! slope), [`OnePoleSmoother`] (parameter glide against zipper noise),
//! and [`EqBand`] + [`process_block`] (one band driven by
//! sample-accurate [`ParamEvent`]s).

use std::f32::consts::PI;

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
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

/// The highest Q a Low/High Pass is ever built with: the Butterworth
/// value, maximally flat with no resonant peak. Above it a 2-pole
/// low/high-pass peaks at its cutoff, which is a different tool
/// (`Peaking`/`BandPass`, free to use the full range) from shaping the
/// roll-off.
pub const MAX_LOWPASS_HIGHPASS_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl BiquadCoeffs {
    /// Coefficients from `params` via the cookbook's closed-form
    /// formulas, one per filter type as the cookbook specifies.
    /// `sample_rate` must be positive.
    pub fn from_params(params: &FilterParams, sample_rate: f32) -> Self {
        let w0 = 2.0 * PI * params.freq_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        // A Q of 0 would divide by zero; clamped, not asserted. Low/High
        // Pass never exceed `MAX_LOWPASS_HIGHPASS_Q`. Every caller (audio,
        // Linear Phase design, the GUI curve) funnels through here.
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

    /// The magnitude response at `freq_hz` in dB, evaluated analytically
    /// on the unit circle with plain real/imaginary arithmetic; used by
    /// the tests and by the EQ's graph.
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
        // Guards only a literal divide by zero. `f32::EPSILON` used to sit
        // here, but that's a relative precision bound: `den_mag_sq`
        // legitimately runs far below it for a cutoff well below Nyquist
        // (a 60Hz low-pass at 10Hz is around 4e-9), and the clamp
        // corrupted the gain to ~-15dB below ~100Hz.
        let den_mag_sq = (den_re * den_re + den_im * den_im).max(1e-24);
        10.0 * (num_mag_sq / den_mag_sq).log10()
    }
}

/// The cookbook's shelving/peaking gain term `A = 10^(dBgain/40)`: a
/// quarter divisor because `A` enters the formulas squared.
fn db_to_cookbook_a(gain_db: f32) -> f32 {
    10f32.powf(gain_db / 40.0)
}

/// Below this magnitude, filter state is flushed to exact `0.0` (see
/// [`Biquad::process`]). `pub`, with [`flush_denormal`], so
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

/// One running section: coefficients plus the two Direct Form II
/// Transposed state samples (better numerics than Direct Form I).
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

    /// One sample of the standard DF2T recursion. State is flushed to
    /// exact `0.0` below [`DENORMAL_FLOOR`]: a filter fed silence decays
    /// through the denormal range, which is catastrophically slow and a
    /// classic cause of dropouts after minutes of quiet. Portable and
    /// inaudible, unlike CPU flush-to-zero flags.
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

/// A one-pole smoother gliding a parameter toward a target, so a fast
/// knob or automation move doesn't zipper.
#[derive(Clone, Copy)]
pub struct OnePoleSmoother {
    current: f32,
    target: f32,
    /// Per-sample decay coefficient derived from the time constant —
    /// see [`OnePoleSmoother::new`].
    coeff: f32,
}

impl OnePoleSmoother {
    /// `time_constant_ms` is the 63% time constant; 5–20ms kills zipper
    /// noise without sluggishness.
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

/// One EQ band: a type, smoothed frequency/gain/Q, and a
/// [`BiquadCascade`].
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

    /// Takes effect at the next recompute; not smoothed (there's no glide
    /// between shapes).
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

/// Processes `block` through `band`, applying each of `events` (sorted
/// by `sample_offset`) at its exact sample: ticks per sample and forces
/// a recompute on an event's sample, so the smoother's target changes
/// right there.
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
    /// Butterworth Q: maximally flat, and the cookbook's reference for a
    /// -3dB cutoff; the same value as `MAX_LOWPASS_HIGHPASS_Q`.
    const BUTTERWORTH_Q: f32 = MAX_LOWPASS_HIGHPASS_Q;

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

    /// A Low/High Pass built past `MAX_LOWPASS_HIGHPASS_Q` must equal one
    /// built at the ceiling.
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
            // Nothing above 0dB anywhere: a resonant peak by definition.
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

    /// A "cranked all the way" value; the plugin's `Q_MAX` is 18.0.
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
