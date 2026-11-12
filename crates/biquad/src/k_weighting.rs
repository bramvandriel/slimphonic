//! ITU-R BS.1770 K-weighting, the weighting behind LUFS: a high shelf
//! (the head's acoustic effect) then a high-pass (RLB).
//!
//! BS.1770 publishes only 48 kHz coefficients; [`k_weighting_coeffs`]
//! gives the analog-derived designs behind them (the parameters libebur128
//! and pyloudnorm use), bilinear-transformed with pre-warping, which
//! reproduce the published 48 kHz values at any rate. The app's LUFS
//! meter (`src/metering.rs`, f64 state) and [`KWeighting`] (f32 state, for
//! a plugin's per-sample loudness estimate) are both built from it.

use super::{Biquad, BiquadCoeffs};

/// The two stages' `(b, a)` coefficients at `sample_rate`, normalised so
/// `a[0] == 1`: the shelf first, then the high-pass.
pub fn k_weighting_coeffs(sample_rate: f64) -> [([f64; 3], [f64; 3]); 2] {
    use std::f64::consts::PI;
    let fs = sample_rate;

    const SHELF_HZ: f64 = 1681.974450955533;
    const SHELF_GAIN_DB: f64 = 3.999843853973347;
    const SHELF_Q: f64 = 0.7071752369554196;
    let k = (PI * SHELF_HZ / fs).tan();
    let vh = decibel::db_to_gain_f64(SHELF_GAIN_DB);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / SHELF_Q + k * k;
    let shelf = (
        [
            (vh + vb * k / SHELF_Q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / SHELF_Q + k * k) / a0,
        ],
        [
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / SHELF_Q + k * k) / a0,
        ],
    );

    const HIGH_PASS_HZ: f64 = 38.13547087602444;
    const HIGH_PASS_Q: f64 = 0.5003270373238773;
    let k = (PI * HIGH_PASS_HZ / fs).tan();
    let a0 = 1.0 + k / HIGH_PASS_Q + k * k;
    let high_pass = (
        [1.0, -2.0, 1.0],
        [
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / HIGH_PASS_Q + k * k) / a0,
        ],
    );
    [shelf, high_pass]
}

/// A running K-weighting filter for one channel, f32 state: cheap enough
/// to run per sample on the audio thread.
#[derive(Clone, Copy, Default)]
pub struct KWeighting {
    shelf: Biquad,
    high_pass: Biquad,
}

impl KWeighting {
    pub fn new(sample_rate: f32) -> Self {
        let [shelf, high_pass] = k_weighting_coeffs(sample_rate as f64).map(|(b, a)| {
            Biquad::new(BiquadCoeffs {
                b0: b[0] as f32,
                b1: b[1] as f32,
                b2: b[2] as f32,
                a1: a[1] as f32,
                a2: a[2] as f32,
            })
        });
        Self { shelf, high_pass }
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.high_pass.process(self.shelf.process(x))
    }

    pub fn reset(&mut self) {
        self.shelf.reset();
        self.high_pass.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The power gain (dB) of a steady sine at `hz` through the filter.
    fn gain_db(hz: f32) -> f32 {
        let sr = 48_000.0;
        let mut k = KWeighting::new(sr);
        let n = 48_000;
        let (mut p_in, mut p_out) = (0.0f64, 0.0f64);
        for i in 0..n {
            let x = (std::f32::consts::TAU * hz * i as f32 / sr).sin();
            let y = k.process(x);
            if i >= n / 2 {
                p_in += (x as f64).powi(2);
                p_out += (y as f64).powi(2);
            }
        }
        (10.0 * (p_out / p_in).log10()) as f32
    }

    #[test]
    fn the_f32_filter_follows_the_k_curve() {
        // 1 kHz near 0 dB, the shelf's +4 dB at the top, the high-pass's
        // fall below 40 Hz.
        assert!(gain_db(1000.0).abs() < 0.8, "{}", gain_db(1000.0));
        assert!(
            (gain_db(10_000.0) - 4.0).abs() < 0.3,
            "{}",
            gain_db(10_000.0)
        );
        assert!(gain_db(20.0) < -8.0, "{}", gain_db(20.0));
    }

    #[test]
    fn at_48k_the_design_is_the_published_coefficients() {
        let [(b1, a1), (b2, a2)] = k_weighting_coeffs(48_000.0);
        let want = [
            1.53512485958697,
            -2.69169618940638,
            1.19839281085285,
            -1.69065929318241,
            0.73248077421585,
            -1.99004745483398,
            0.99007225036621,
        ];
        let got = [b1[0], b1[1], b1[2], a1[1], a1[2], a2[1], a2[2]];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-9, "{g} vs {w}");
        }
        assert_eq!(b2, [1.0, -2.0, 1.0]);
    }
}
