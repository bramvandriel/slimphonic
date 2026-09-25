//! xorshift64* — the deterministic per-voice RNG (plan section 3): no
//! `rand` dependency, bit-identical across runs on one build.

#[derive(Clone, Copy, Debug)]
pub(crate) struct XorShift64Star {
    state: u64,
}

impl XorShift64Star {
    /// A zero state would stay zero forever, so it is replaced by a fixed
    /// odd constant.
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[-1, 1)`, from the top 53 bits.
    #[inline]
    pub(crate) fn next_bipolar(&mut self) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        2.0 * unit - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence_and_values_in_range() {
        let mut a = XorShift64Star::new(42);
        let mut b = XorShift64Star::new(42);
        for _ in 0..1000 {
            let x = a.next_bipolar();
            assert_eq!(x.to_bits(), b.next_bipolar().to_bits());
            assert!((-1.0..1.0).contains(&x));
        }
    }
}
