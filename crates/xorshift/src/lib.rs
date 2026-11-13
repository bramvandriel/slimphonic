//! xorshift64* — a small deterministic RNG, so a caller can pin a seed in a
//! test and no `rand` dependency is needed.
//! It also holds the one seeded mix ([`mix`], [`seed`]) every seeded draw hashes through.

#[derive(Clone, Copy, Debug)]
pub struct XorShift64Star {
    state: u64,
}

impl XorShift64Star {
    /// A zero state would stay zero forever, so it is replaced by a fixed
    /// odd constant.
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n` by multiply-shift (bias under 2^-32, harmless for a
    /// step pattern); 0 when `n` is 0.
    #[inline]
    pub fn next_below(&mut self, n: u32) -> u32 {
        (((self.next_u64() >> 32) * n as u64) >> 32) as u32
    }

    /// Uniform in `[-1, 1)`, from the top 53 bits.
    #[inline]
    pub fn next_bipolar(&mut self) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        2.0 * unit - 1.0
    }

    /// Uniform in `[0, 1)`, from the top 24 bits (an `f32` mantissa), so 1.0
    /// can never come out.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u32 << 24) as f32)
    }
}

/// splitmix64's increment, 2^64 divided by the golden ratio.
pub const GOLDEN_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// splitmix64's finalizer: every input bit moves every output bit.
#[inline]
pub fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(GOLDEN_GAMMA);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One seed from a note's parts, in order (different orders differ).
pub fn seed(parts: &[u64]) -> u64 {
    parts
        .iter()
        .fold(0x5EED_A7A1_06C4_A8A5, |acc, &p| mix(acc ^ p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_gives_the_pinned_splitmix64_values() {
        assert_eq!(mix(0), 0xe220_a839_7b1d_cdaf);
        assert_eq!(mix(1), 0x910a_2dec_8902_5cc1);
        assert_eq!(mix(u64::MAX), 0xe4d9_7177_1b65_2c20);
    }

    #[test]
    fn seed_gives_the_pinned_values_and_order_matters() {
        assert_eq!(seed(&[]), 0x5eed_a7a1_06c4_a8a5);
        assert_eq!(seed(&[1, 2, 3]), 0x0fac_a0ad_3381_04f7);
        assert_eq!(seed(&[3, 2, 1]), 0x6535_461a_6c66_a098);
        assert_ne!(seed(&[1, 2, 3]), seed(&[3, 2, 1]));
    }

    #[test]
    fn same_seed_gives_the_same_sequence() {
        let mut a = XorShift64Star::new(42);
        let mut b = XorShift64Star::new(42);
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn different_seeds_diverge() {
        let mut a = XorShift64Star::new(1);
        let mut b = XorShift64Star::new(2);
        assert!((0..8).any(|_| a.next_u64() != b.next_u64()));
    }

    #[test]
    fn a_zero_seed_does_not_get_stuck() {
        let mut r = XorShift64Star::new(0);
        assert!((0..8).any(|_| r.next_u64() != 0));
    }

    #[test]
    fn next_below_stays_below_and_covers_the_range() {
        let mut r = XorShift64Star::new(9);
        let mut seen = [false; 7];
        for _ in 0..1000 {
            let x = r.next_below(7);
            assert!(x < 7);
            seen[x as usize] = true;
        }
        assert!(seen.iter().all(|&s| s));
        assert_eq!(r.next_below(0), 0);
        assert_eq!(r.next_below(1), 0);
    }

    #[test]
    fn next_bipolar_stays_in_minus_one_to_one() {
        let mut r = XorShift64Star::new(42);
        assert!((0..1000)
            .map(|_| r.next_bipolar())
            .all(|x| (-1.0..1.0).contains(&x)));
    }

    #[test]
    fn next_f32_stays_in_zero_to_one_and_is_roughly_uniform() {
        let mut r = XorShift64Star::new(7);
        let mut below_half = 0;
        for _ in 0..10_000 {
            let x = r.next_f32();
            assert!((0.0..1.0).contains(&x));
            if x < 0.5 {
                below_half += 1;
            }
        }
        assert!((4_800..5_200).contains(&below_half), "{below_half}");
    }
}
