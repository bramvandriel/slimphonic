//! ITU-R BS.1770 K-weighting, the weighting behind LUFS: a high shelf
//! (the head's acoustic effect) then a high-pass (RLB).
//!
//! BS.1770 publishes only 48 kHz coefficients; [`k_weighting_coeffs`]
//! gives the analog-derived designs behind them (the parameters libebur128
//! and pyloudnorm use), bilinear-transformed with pre-warping, which
//! reproduce the published 48 kHz values at any rate. The app's LUFS
//! meter, the Compressor's makeup and the Triadic Synth's loudness balance
//! all run [`KWeighting`], built from it.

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

/// One stage as a Direct Form II Transposed section, `a0 == 1`, f64 state:
/// the high-pass sits near z = 1, where f32 state loses its bass.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stage {
    b: [f64; 3],
    a: [f64; 2],
    s: [f64; 2],
}

impl Stage {
    fn new((b, a): ([f64; 3], [f64; 3])) -> Self {
        Self {
            b,
            a: [a[1], a[2]],
            s: [0.0; 2],
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.s[0];
        self.s[0] = self.b[1] * x - self.a[0] * y + self.s[1];
        self.s[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// |H|² at the frequency whose cos(ω) is `c`.
    fn power_at(&self, c: f64) -> f64 {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        let c2 = 2.0 * c * c - 1.0;
        let num = b0 * b0 + b1 * b1 + b2 * b2 + 2.0 * (b0 * b1 + b1 * b2) * c + 2.0 * b0 * b2 * c2;
        let den = 1.0 + a1 * a1 + a2 * a2 + 2.0 * (a1 + a1 * a2) * c + 2.0 * a2 * c2;
        num / den
    }
}

/// A running K-weighting filter for one channel at any sample rate: two
/// fixed-size f64 sections, no allocation, cheap enough to run per sample
/// on the audio thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KWeighting {
    sample_rate: f64,
    shelf: Stage,
    high_pass: Stage,
}

impl KWeighting {
    pub fn new(sample_rate: f64) -> Self {
        let [shelf, high_pass] = k_weighting_coeffs(sample_rate).map(Stage::new);
        Self {
            sample_rate,
            shelf,
            high_pass,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.process_f64(x as f64) as f32
    }

    #[inline]
    pub fn process_f64(&mut self, x: f64) -> f64 {
        self.high_pass.process(self.shelf.process(x))
    }

    pub fn reset(&mut self) {
        self.shelf.s = [0.0; 2];
        self.high_pass.s = [0.0; 2];
    }

    /// |K|² at `hz`, the analytic power response.
    pub fn power_at(&self, hz: f64) -> f64 {
        let c = (2.0 * std::f64::consts::PI * hz / self.sample_rate).cos();
        self.shelf.power_at(c) * self.high_pass.power_at(c)
    }

    /// `x` K-weighted from rest; allocates, for offline measuring.
    pub fn filter(&self, x: &[f32]) -> Vec<f64> {
        let mut k = *self;
        k.reset();
        x.iter().map(|&v| k.process_f64(v as f64)).collect()
    }

    /// `x`'s K-weighted level in dB (its mean square, 10·log10; the LUFS
    /// formula without its -0.691 offset or gating); allocates.
    pub fn level_db(&self, x: &[f32]) -> f64 {
        let y = self.filter(x);
        10.0 * (y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64).log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The power gain (dB) of a steady sine at `hz` through the filter.
    fn gain_db(hz: f64) -> f64 {
        let sr = 48_000.0;
        let mut k = KWeighting::new(sr);
        let n = 48_000;
        let (mut p_in, mut p_out) = (0.0f64, 0.0f64);
        for i in 0..n {
            let x = (std::f64::consts::TAU * hz * i as f64 / sr).sin();
            let y = k.process_f64(x);
            if i >= n / 2 {
                p_in += x * x;
                p_out += y * y;
            }
        }
        10.0 * (p_out / p_in).log10()
    }

    #[test]
    fn the_filter_follows_the_k_curve() {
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
    fn the_analytic_response_matches_the_running_filter() {
        let k = KWeighting::new(48_000.0);
        for hz in [30.0, 100.0, 1_000.0, 10_000.0] {
            let analytic = 10.0 * k.power_at(hz).log10();
            assert!((analytic - gain_db(hz)).abs() < 0.01, "{hz} Hz");
        }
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
