//! Triangular-PDF (TPDF) dither noise, added just before a float signal
//! leaves the digital domain — standard practice right before a bit-
//! depth-reducing export, and (per the user's own "very subtle master
//! bus dithering" request) also applied, always-on and barely audible,
//! to the master bus's own final output, same reasoning any mastering
//! chain's own final dither stage has.
//!
//! Originally hand-rolled once, inline in `plugins/slimphony_limiter`
//! (its own optional Dither toggle); pulled out here once the master
//! bus needed the exact same math a second time — one implementation,
//! not two that could quietly drift, per this project's own established
//! "standalone crate, not a module" pattern (`crates/biquad`, `crates/
//! dynamics_core`, ...).

/// A tiny, dependency-free xorshift32 PRNG — good enough for dither
/// noise (no cryptographic or scientific-simulation quality requirement
/// here), and avoids pulling in a `rand` crate dependency for one small
/// feature, matching this project's own minimal-dependencies stance.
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

/// One channel's worth of TPDF dither state — per-instance PRNG state,
/// so a stereo signal needs two independent `TpdfDither`s (different
/// seeds) rather than one shared instance, the same way `plugins/
/// slimphony_limiter`'s own `dither_l`/`dither_r` fields already do.
pub struct TpdfDither {
    rng: Xorshift32,
}

impl TpdfDither {
    pub fn new(seed: u32) -> Self {
        Self {
            rng: Xorshift32::new(seed),
        }
    }

    /// One sample of TPDF dither noise, scaled to a `bits`-deep signed
    /// PCM target's own least-significant bit (the sum of two
    /// independent uniform values is what makes it triangular rather
    /// than rectangular — the standard construction, and the reason a
    /// single call to `Xorshift32::next_uniform` alone wouldn't be
    /// correct TPDF dither).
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
        // xorshift's own state must never be exactly 0 (it would stay
        // stuck at 0 forever) — `Xorshift32::new` coerces a `0` seed up
        // to `1` for exactly this reason; confirm a `0`-seeded instance
        // still produces real, varying noise rather than silence.
        let mut d = TpdfDither::new(0);
        let samples: Vec<f32> = (0..8).map(|_| d.sample(16)).collect();
        assert!(
            samples.iter().any(|&s| s != 0.0),
            "a zero-seeded TpdfDither should still produce real noise, not get stuck at zero"
        );
    }
}
