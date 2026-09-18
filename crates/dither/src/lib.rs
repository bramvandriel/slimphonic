//! Triangular-PDF (TPDF) dither noise, added just before a float signal
//! leaves the digital domain; the Limiter's optional Dither toggle.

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

    /// One sample of TPDF noise scaled to a `bits`-deep signed PCM LSB;
    /// the sum of two uniforms is what makes it triangular.
    pub fn sample(&mut self, bits: u32) -> f32 {
        let lsb = 2f32.powi(-(bits as i32 - 1));
        (self.rng.next_uniform() + self.rng.next_uniform()) * lsb * 0.5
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
}
