//! ITU-R BS.1770's K-weighting, the weighting behind LUFS: what Noise's
//! slope is levelled by, so white, pink and brown sound equally loud
//! (`basic::NoiseSlope`).
//!
//! Why K and not A or ITU-R 468: A-weighting is the 40-phon contour, made
//! for quiet sounds; at a playing level it discounts the bass far more
//! than the ear does (−30 dB at 50 Hz), and would push brown noise, all
//! bass, much louder than white. ITU-R 468 is made for rating hiss (its
//! +12 dB peak at 6.3 kHz), not for how loud broadband sound is. K is a
//! gentle high-pass (−3 dB near 40 Hz, second order) and a +4 dB shelf
//! above about 2 kHz, the loudness model BS.1770 validated on broadband
//! programme at listening levels, and what loudness meters (and this
//! app's LUFS meter) use.
//!
//! The two stages are the standard's biquads, designed for any rate from
//! the analog prototypes as libebur128 and pyloudnorm do; at 48 kHz they
//! are the standard's published coefficients (`tests`).

use std::f64::consts::PI;

/// One biquad, a0 = 1: y = b0·x + b1·x₋₁ + b2·x₋₂ − a1·y₋₁ − a2·y₋₂.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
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

/// The K-weighting filter at one sample rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KWeighting {
    fs: f64,
    shelf: Biquad,
    high_pass: Biquad,
}

impl KWeighting {
    pub fn new(fs: f64) -> Self {
        // Stage 1, the head's acoustic effect: a high shelf.
        let (f0, gain_db, q) = (
            1_681.974_450_955_533,
            3.999_843_853_973_347,
            0.707_175_236_955_419_6,
        );
        let k = (PI * f0 / fs).tan();
        let vh = decibel::db_to_gain_f64(gain_db);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        let shelf = Biquad {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        };
        // Stage 2, RLB: a second-order high-pass.
        let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
        let k = (PI * f0 / fs).tan();
        let a0 = 1.0 + k / q + k * k;
        let high_pass = Biquad {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        };
        Self {
            fs,
            shelf,
            high_pass,
        }
    }

    /// |K|² at `hz`.
    pub fn power_at(&self, hz: f64) -> f64 {
        let c = (2.0 * PI * hz / self.fs).cos();
        self.shelf.power_at(c) * self.high_pass.power_at(c)
    }

    /// `x` K-weighted, from rest: for measuring.
    pub fn filter(&self, x: &[f32]) -> Vec<f64> {
        let mut out: Vec<f64> = x.iter().map(|&v| v as f64).collect();
        for stage in [self.shelf, self.high_pass] {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
            for v in out.iter_mut() {
                let x0 = *v;
                let y0 = stage.b[0] * x0 + stage.b[1] * x1 + stage.b[2] * x2
                    - stage.a[0] * y1
                    - stage.a[1] * y2;
                (x2, x1, y2, y1) = (x1, x0, y1, y0);
                *v = y0;
            }
        }
        out
    }

    /// `x`'s K-weighted level in dB (its mean square, 10·log10; the LUFS
    /// formula without its −0.691 offset or gating).
    pub fn level_db(&self, x: &[f32]) -> f64 {
        let y = self.filter(x);
        10.0 * (y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64).log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At 48 kHz the design gives BS.1770-4's published coefficients.
    #[test]
    fn at_48_khz_it_is_the_standard_s_filter() {
        let k = KWeighting::new(48_000.0);
        let close = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
        assert!(close(
            &k.shelf.b,
            &[
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85
            ]
        ));
        assert!(close(
            &k.shelf.a,
            &[-1.690_659_293_182_41, 0.732_480_774_215_85]
        ));
        assert!(close(
            &k.high_pass.a,
            &[-1.990_047_454_833_98, 0.990_072_250_366_21]
        ));
        // About +4 dB in the treble, 0 dB around 500 Hz, falling below 40.
        let db = |hz: f64| 10.0 * k.power_at(hz).log10();
        assert!((db(10_000.0) - 4.0).abs() < 0.3, "{}", db(10_000.0));
        assert!(db(500.0).abs() < 0.3, "{}", db(500.0));
        assert!(db(20.0) < -6.0, "{}", db(20.0));
    }
}
