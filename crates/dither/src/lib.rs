//! Triangular-PDF (TPDF) dither noise, added just before a float signal
//! leaves the digital domain: the Limiter's optional Dither toggle, and
//! [`NoiseShapedQuantiser`], the 16-bit export's noise-shaped variant.

/// A tiny xorshift32 PRNG, good enough for dither noise without a `rand`
/// dependency.
struct Xorshift32 {
    state: u32,
}

impl Xorshift32 {
    fn new(seed: u32) -> Self {
        Self { state: seed.max(1) }
    }

    /// Roughly uniform in `-0.5..=0.5`.
    fn next_uniform(&mut self) -> f32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        (self.state as f32 / u32::MAX as f32) - 0.5
    }
}

/// One channel's TPDF dither state; a stereo signal needs two with
/// different seeds.
pub struct TpdfDither {
    rng: Xorshift32,
}

impl TpdfDither {
    pub fn new(seed: u32) -> Self {
        Self {
            rng: Xorshift32::new(seed),
        }
    }

    /// One sample of TPDF noise for a `bits`-deep signed PCM signal: the sum
    /// of two uniforms, triangular over +-1 LSB, the width that makes the
    /// quantisation error independent of the signal.
    pub fn sample(&mut self, bits: u32) -> f32 {
        let lsb = 2f32.powi(-(bits as i32 - 1));
        (self.rng.next_uniform() + self.rng.next_uniform()) * lsb
    }
}

/// Wannamaker's 9-tap F-weighted noise-shaping filter (S. P. Lipshitz,
/// R. A. Wannamaker, J. Vanderkooy, "Minimally Audible Noise Shaping",
/// JAES 1991 / Wannamaker 1992): the noise transfer function `1 - sum
/// c[k] z^-(k+1)` dips about 25 dB around 3.5 kHz where the ear is most
/// sensitive and rises above 15 kHz. Designed for 44.1 kHz and fine at 48.
const F_WEIGHTED_9: [f64; 9] = [
    2.412, -3.370, 3.937, -4.174, 3.353, -2.205, 1.281, -0.569, 0.0847,
];

/// One channel's quantiser to signed PCM: TPDF dither and error feedback
/// through [`F_WEIGHTED_9`], for 16-bit exports. A stereo signal needs two
/// with different seeds, so the noise of the channels is uncorrelated.
pub struct NoiseShapedQuantiser {
    tpdf: TpdfDither,
    /// The last quantisation errors, newest first, in LSBs.
    errors: [f64; 9],
}

impl NoiseShapedQuantiser {
    pub fn new(seed: u32) -> Self {
        Self {
            tpdf: TpdfDither::new(seed),
            errors: [0.0; 9],
        }
    }

    /// `x` (full scale = +-1.0) as a signed `bits`-deep integer sample.
    pub fn quantise(&mut self, x: f32, bits: u32) -> i32 {
        let scale = 2f64.powi(bits as i32 - 1);
        let feedback: f64 = self
            .errors
            .iter()
            .zip(F_WEIGHTED_9)
            .map(|(e, c)| e * c)
            .sum();
        let wanted = x as f64 * scale - feedback;
        let dither = self.tpdf.sample(bits) as f64 * scale;
        let q = (wanted + dither).round().clamp(-scale, scale - 1.0);
        // Past full scale the error would grow without bound.
        let error = (q - wanted).clamp(-2.0, 2.0);
        self.errors.rotate_right(1);
        self.errors[0] = error;
        q as i32
    }
}

impl TpdfDither {
    /// `x` (full scale = +-1.0) as a signed `bits`-deep integer sample with
    /// plain TPDF dither, for depths where shaping isn't worth it.
    pub fn quantise(&mut self, x: f32, bits: u32) -> i32 {
        let scale = 2f64.powi(bits as i32 - 1);
        let dither = self.sample(bits) as f64 * scale;
        (x as f64 * scale + dither)
            .round()
            .clamp(-scale, scale - 1.0) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dither_noise_stays_within_one_lsb_at_16_bit() {
        let mut d = TpdfDither::new(1);
        let lsb = 2f32.powi(-(16 - 1));
        for _ in 0..10_000 {
            let s = d.sample(16);
            assert!(
                s.abs() <= lsb,
                "dither sample {s} exceeded one LSB ({lsb}) at 16-bit"
            );
        }
    }

    #[test]
    fn dither_noise_is_triangular_over_plus_minus_one_lsb() {
        let mut d = TpdfDither::new(3);
        let lsb = 2f32.powi(-(16 - 1));
        let n = 100_000;
        let samples: Vec<f32> = (0..n).map(|_| d.sample(16) / lsb).collect();
        let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt();
        // A triangle over +-1 LSB has an rms of 1/sqrt(6) LSB.
        assert!(
            peak > 0.9,
            "peak {peak} LSB: the noise must reach out to +-1 LSB"
        );
        assert!((rms - 1.0 / 6f32.sqrt()).abs() < 0.01, "rms {rms} LSB");
    }

    #[test]
    fn dither_noise_is_much_smaller_at_24_bit_than_16_bit() {
        let mut d16 = TpdfDither::new(2);
        let mut d24 = TpdfDither::new(2);
        let rms = |d: &mut TpdfDither, bits: u32, n: usize| -> f32 {
            let sum_sq: f32 = (0..n).map(|_| d.sample(bits).powi(2)).sum();
            (sum_sq / n as f32).sqrt()
        };
        let rms16 = rms(&mut d16, 16, 10_000);
        let rms24 = rms(&mut d24, 24, 10_000);
        assert!(rms24 < rms16 / 100.0, "expected 24-bit dither noise to be far quieter than 16-bit, got rms16={rms16} rms24={rms24}");
    }

    #[test]
    fn different_seeds_produce_different_noise() {
        let mut a = TpdfDither::new(1);
        let mut b = TpdfDither::new(2);
        let seq_a: Vec<f32> = (0..8).map(|_| a.sample(16)).collect();
        let seq_b: Vec<f32> = (0..8).map(|_| b.sample(16)).collect();
        assert_ne!(
            seq_a, seq_b,
            "two independently seeded TpdfDither instances should not produce identical sequences"
        );
    }

    #[test]
    fn zero_seed_is_coerced_to_a_nonzero_state() {
        // xorshift state must never be 0 (stuck forever); `new` coerces a 0
        // seed to 1.
        let mut d = TpdfDither::new(0);
        let samples: Vec<f32> = (0..8).map(|_| d.sample(16)).collect();
        assert!(
            samples.iter().any(|&s| s != 0.0),
            "a zero-seeded TpdfDither should still produce real noise, not get stuck at zero"
        );
    }

    fn power_spectrum(x: &[f32]) -> Vec<f64> {
        let n = x.len();
        let w = fft::hann_window(n);
        let mut re: Vec<f32> = x.iter().zip(&w).map(|(a, b)| a * b).collect();
        let mut im = vec![0.0f32; n];
        fft::fft_in_place(&mut re, &mut im);
        (0..n / 2)
            .map(|k| re[k] as f64 * re[k] as f64 + im[k] as f64 * im[k] as f64)
            .collect()
    }

    const N: usize = 1 << 16;
    const RATE: f64 = 44_100.0;

    fn tone(amp: f64, freq: f64) -> Vec<f32> {
        (0..N)
            .map(|n| (amp * (2.0 * std::f64::consts::PI * freq * n as f64 / RATE).sin()) as f32)
            .collect()
    }

    /// The quantisation error of `x` through `quantise`, in full-scale units.
    fn error_of(x: &[f32], bits: u32, mut quantise: impl FnMut(f32) -> i32) -> Vec<f32> {
        let scale = 2f64.powi(bits as i32 - 1);
        x.iter()
            .map(|&s| (quantise(s) as f64 / scale - s as f64) as f32)
            .collect()
    }

    fn band_db(spectrum: &[f64], from_hz: f64, to_hz: f64) -> f64 {
        let bin = |hz: f64| (hz / RATE * N as f64) as usize;
        10.0 * spectrum[bin(from_hz)..bin(to_hz)]
            .iter()
            .sum::<f64>()
            .log10()
    }

    #[test]
    fn shaped_noise_moves_above_15_khz() {
        let x = tone(0.3, 997.0);
        let mut plain = TpdfDither::new(1);
        let mut shaped = NoiseShapedQuantiser::new(1);
        let p = power_spectrum(&error_of(&x, 16, |s| plain.quantise(s, 16)));
        let s = power_spectrum(&error_of(&x, 16, |s| shaped.quantise(s, 16)));
        let low = band_db(&p, 20.0, 4000.0) - band_db(&s, 20.0, 4000.0);
        let high = band_db(&s, 15_000.0, 22_000.0) - band_db(&p, 15_000.0, 22_000.0);
        println!("below 4 kHz: {low:.1} dB under TPDF; above 15 kHz: {high:.1} dB over");
        assert!(low >= 10.0, "{low} dB");
        assert!(high > 10.0, "{high} dB");
    }

    #[test]
    fn a_quiet_sine_has_no_truncation_harmonics() {
        // -90 dBFS is about one 16-bit LSB.
        let x = tone(10f64.powf(-90.0 / 20.0), 1000.0);
        let floor_gap = |spectrum: &[f64]| {
            (2..=9)
                .map(|h| {
                    let c = (h as f64 * 1000.0 / RATE * N as f64).round() as usize;
                    let peak = spectrum[c - 2..=c + 2].iter().cloned().fold(0.0, f64::max);
                    let around: Vec<f64> = spectrum[c - 60..c + 60]
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| (*i as i64 - 60).abs() > 6)
                        .map(|(_, v)| *v)
                        .collect();
                    let mean = around.iter().sum::<f64>() / around.len() as f64;
                    10.0 * (peak / mean).log10()
                })
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let truncated = error_of(&x, 16, |s| (s as f64 * 32768.0).round() as i32);
        let truncated: Vec<f32> = truncated.iter().zip(&x).map(|(e, s)| e + s).collect();
        let mut shaped = NoiseShapedQuantiser::new(3);
        let out: Vec<f32> = x
            .iter()
            .map(|&s| shaped.quantise(s, 16) as f32 / 32768.0)
            .collect();
        let (bad, good) = (
            floor_gap(&power_spectrum(&truncated)),
            floor_gap(&power_spectrum(&out)),
        );
        println!("harmonic over floor: truncated {bad:.1} dB, shaped {good:.1} dB");
        assert!(
            bad > 15.0,
            "the test signal must show truncation harmonics: {bad} dB"
        );
        assert!(good < 10.0, "{good} dB");
    }

    #[test]
    fn the_channels_noise_is_uncorrelated() {
        let x = tone(0.3, 997.0);
        let mut left = NoiseShapedQuantiser::new(1);
        let mut right = NoiseShapedQuantiser::new(2);
        let l = error_of(&x, 16, |s| left.quantise(s, 16));
        let r = error_of(&x, 16, |s| right.quantise(s, 16));
        let dot: f64 = l.iter().zip(&r).map(|(a, b)| *a as f64 * *b as f64).sum();
        let norm = |v: &[f32]| v.iter().map(|a| (*a as f64).powi(2)).sum::<f64>().sqrt();
        let correlation = dot / (norm(&l) * norm(&r));
        println!("channel correlation {correlation:.4}");
        assert!(correlation.abs() < 0.02, "{correlation}");
    }

    #[test]
    fn quantised_samples_stay_within_the_pcm_range() {
        let mut q = NoiseShapedQuantiser::new(5);
        for n in 0..5000 {
            let x = if n % 2 == 0 { 1.5 } else { -1.5 };
            let v = q.quantise(x, 16);
            assert!((-32768..=32767).contains(&v), "{v}");
        }
        let mut t = TpdfDither::new(5);
        assert_eq!(t.quantise(2.0, 24), 8_388_607);
        assert_eq!(t.quantise(-2.0, 24), -8_388_608);
    }
}
