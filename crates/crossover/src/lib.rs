//! A Linkwitz-Riley 4th-order (LR4) crossover: the input is split into a
//! low and a high band at one frequency, each band a pair of identical
//! Butterworth 2-pole sections in series (-6 dB at the split, 24 dB/oct).
//! The two bands are exactly in phase at every frequency, so adding them
//! back gives the input at unity gain (the pair together is an all-pass),
//! which is what lets a plugin process the bands separately and sum them
//! without a hole or a bump at the split.

use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};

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
