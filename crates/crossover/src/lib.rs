//! A Linkwitz-Riley 4th-order (LR4) crossover: the input is split into a
//! low and a high band at one frequency, each band a pair of identical
//! Butterworth 2-pole sections in series (-6 dB at the split, 24 dB/oct).
//! The two bands are exactly in phase at every frequency, so adding them
//! back gives the input at unity gain (the pair together is an all-pass),
//! which is what lets a plugin process the bands separately and sum them
//! without a hole or a bump at the split.

use biquad::{Biquad, BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};

/// Lowest split frequency.
pub const MIN_FREQ_HZ: f32 = 10.0;

fn clamp_freq(hz: f32, sample_rate: f32) -> f32 {
    hz.clamp(MIN_FREQ_HZ, 0.45 * sample_rate)
}

fn band_coeffs(kind: FilterKind, freq_hz: f32, sample_rate: f32) -> BiquadCoeffs {
    let freq_hz = clamp_freq(freq_hz, sample_rate);
    BiquadCoeffs::from_params(
        &FilterParams {
            kind,
            freq_hz,
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        },
        sample_rate,
    )
}

/// Both bands' coefficients at one (already clamped) frequency, computed once so a stereo
/// pair does not repeat the trigonometry per channel.
#[derive(Clone, Copy)]
struct Tuning {
    hz: f32,
    lp: BiquadCoeffs,
    hp: BiquadCoeffs,
}

impl Tuning {
    fn for_freq(hz: f32, sample_rate: f32) -> Self {
        Self {
            hz,
            lp: band_coeffs(FilterKind::LowPass, hz, sample_rate),
            hp: band_coeffs(FilterKind::HighPass, hz, sample_rate),
        }
    }
}

/// One channel's LR4 split.
#[derive(Clone, Copy)]
pub struct Lr4Crossover {
    lp: BiquadCascade,
    hp: BiquadCascade,
    sample_rate: f32,
    freq_hz: f32,
}

impl Lr4Crossover {
    /// `freq_hz` is clamped to `10 Hz..0.45 * sample_rate`.
    pub fn new(freq_hz: f32, sample_rate: f32) -> Self {
        let freq_hz = clamp_freq(freq_hz, sample_rate);
        Self {
            lp: BiquadCascade::new(band_coeffs(FilterKind::LowPass, freq_hz, sample_rate), 2),
            hp: BiquadCascade::new(band_coeffs(FilterKind::HighPass, freq_hz, sample_rate), 2),
            sample_rate,
            freq_hz,
        }
    }

    /// Retunes both bands and keeps their state, so it is safe mid-stream.
    pub fn set_frequency(&mut self, hz: f32) {
        let hz = clamp_freq(hz, self.sample_rate);
        if hz == self.freq_hz {
            return;
        }
        let tuning = Tuning::for_freq(hz, self.sample_rate);
        self.apply(tuning);
    }

    fn apply(&mut self, t: Tuning) {
        self.freq_hz = t.hz;
        self.lp.set_coeffs(t.lp);
        self.hp.set_coeffs(t.hp);
    }

    pub fn frequency(&self) -> f32 {
        self.freq_hz
    }

    /// Clears the filter memory, so silence in gives exact silence out.
    pub fn reset(&mut self) {
        self.lp.reset();
        self.hp.reset();
    }

    /// Returns `(low, high)`.
    #[inline]
    pub fn split(&mut self, x: f32) -> (f32, f32) {
        (self.lp.process(x), self.hp.process(x))
    }

    /// Sets the state a constant `x` settles to, so engaging on a held level has no step
    /// (the bands then sum to `x` from the first sample).
    pub fn prime(&mut self, x: f32) {
        self.lp.prime(x);
        self.hp.prime(x);
    }
}

/// The all-pass an LR4's low + high band sum equals,
/// `(s^2 - sqrt2 s + 1) / (s^2 + sqrt2 s + 1)`: one biquad. A band that skips the split
/// runs through this to stay in phase with the bands that were split.
#[derive(Clone, Copy)]
pub struct Lr4Allpass {
    section: Biquad,
    sample_rate: f32,
    freq_hz: f32,
}

impl Lr4Allpass {
    /// `freq_hz` is clamped to `10 Hz..0.45 * sample_rate`.
    pub fn new(freq_hz: f32, sample_rate: f32) -> Self {
        let freq_hz = clamp_freq(freq_hz, sample_rate);
        Self {
            section: Biquad::new(allpass_coeffs(freq_hz, sample_rate)),
            sample_rate,
            freq_hz,
        }
    }

    /// Retunes and keeps the state, so it is safe mid-stream.
    pub fn set_frequency(&mut self, hz: f32) {
        let hz = clamp_freq(hz, self.sample_rate);
        if hz != self.freq_hz {
            self.freq_hz = hz;
            self.section
                .set_coeffs(allpass_coeffs(hz, self.sample_rate));
        }
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.section.process(x)
    }

    pub fn reset(&mut self) {
        self.section.reset();
    }

    /// Sets the state a constant `x` settles to (the output is `x` from the first sample).
    pub fn prime(&mut self, x: f32) {
        self.section.prime_f64(f64::from(x));
    }
}

fn allpass_coeffs(freq_hz: f32, sample_rate: f32) -> BiquadCoeffs {
    let w0 = std::f64::consts::TAU * f64::from(freq_hz) / f64::from(sample_rate);
    let (sin_w0, cos_w0) = w0.sin_cos();
    let alpha = sin_w0 / (2.0 * f64::from(BUTTERWORTH_Q));
    let a0 = 1.0 + alpha;
    BiquadCoeffs {
        b0: (1.0 - alpha) / a0,
        b1: -2.0 * cos_w0 / a0,
        b2: 1.0,
        a1: -2.0 * cos_w0 / a0,
        a2: (1.0 - alpha) / a0,
    }
}

/// A three-band LR4 split: the input is split at `f1` into low and rest, the rest at `f2`
/// into mid and high, and the low band runs through the `f2` all-pass. Low + mid + high is
/// then the input through the all-pass at `f1` and the one at `f2`: flat in level.
#[derive(Clone, Copy)]
pub struct Lr4Split3 {
    first: Lr4Crossover,
    second: Lr4Crossover,
    low_phase: Lr4Allpass,
}

impl Lr4Split3 {
    /// `f1` should lie below `f2`.
    pub fn new(f1: f32, f2: f32, sample_rate: f32) -> Self {
        debug_assert!(f1 < f2, "Lr4Split3 needs f1 < f2");
        Self {
            first: Lr4Crossover::new(f1, sample_rate),
            second: Lr4Crossover::new(f2, sample_rate),
            low_phase: Lr4Allpass::new(f2, sample_rate),
        }
    }

    /// Retunes both splits and keeps the state.
    pub fn set_frequencies(&mut self, f1: f32, f2: f32) {
        debug_assert!(f1 < f2, "Lr4Split3 needs f1 < f2");
        self.first.set_frequency(f1);
        self.second.set_frequency(f2);
        self.low_phase.set_frequency(f2);
    }

    pub fn reset(&mut self) {
        self.first.reset();
        self.second.reset();
        self.low_phase.reset();
    }

    /// Sets the state a constant `x` settles to (the three bands sum to `x`).
    pub fn prime(&mut self, x: f32) {
        // A constant sits wholly in the first split's low band; its rest is silent.
        self.first.prime(x);
        self.second.reset();
        self.low_phase.prime(x);
    }

    /// Returns `(low, mid, high)`.
    #[inline]
    pub fn split(&mut self, x: f32) -> (f32, f32, f32) {
        let (low, rest) = self.first.split(x);
        let (mid, high) = self.second.split(rest);
        (self.low_phase.tick(low), mid, high)
    }
}

/// Two independent [`Lr4Crossover`]s sharing one split frequency.
#[derive(Clone, Copy)]
pub struct StereoLr4 {
    pub l: Lr4Crossover,
    pub r: Lr4Crossover,
}

impl StereoLr4 {
    pub fn new(freq_hz: f32, sample_rate: f32) -> Self {
        let c = Lr4Crossover::new(freq_hz, sample_rate);
        Self { l: c, r: c }
    }

    pub fn set_frequency(&mut self, hz: f32) {
        let hz = clamp_freq(hz, self.l.sample_rate);
        if hz == self.l.freq_hz {
            return;
        }
        let tuning = Tuning::for_freq(hz, self.l.sample_rate);
        self.l.apply(tuning);
        self.r.apply(tuning);
    }

    pub fn reset(&mut self) {
        self.l.reset();
        self.r.reset();
    }

    /// Splits a block; every slice should have the input's length (the
    /// shortest per channel decides, as with `zip`).
    pub fn split_block(
        &mut self,
        in_l: &[f32],
        in_r: &[f32],
        low_l: &mut [f32],
        low_r: &mut [f32],
        high_l: &mut [f32],
        high_r: &mut [f32],
    ) {
        for ((x, lo), hi) in in_l.iter().zip(low_l).zip(high_l) {
            (*lo, *hi) = self.l.split(*x);
        }
        for ((x, lo), hi) in in_r.iter().zip(low_r).zip(high_r) {
            (*lo, *hi) = self.r.split(*x);
        }
    }
}

#[cfg(test)]
mod tests;
