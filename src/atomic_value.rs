use std::sync::atomic::{AtomicU32, Ordering};

/// Lock-free f32 storage for a parameter shared between the GUI thread and
/// the real-time audio callback thread: the GUI writes a new value with
/// `set`, the audio thread reads the latest one with `get`, and neither
/// side ever blocks the other.
pub struct AtomicF32(AtomicU32);

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl AtomicF32 {
    pub fn new(value: f32) -> Self {
        Self(AtomicU32::new(value.to_bits()))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, value: f32) {
        self.0.store(value.to_bits(), Ordering::Relaxed);
    }

    /// Replaces the value, returning the previous one.
    pub fn swap(&self, value: f32) -> f32 {
        f32::from_bits(self.0.swap(value.to_bits(), Ordering::Relaxed))
    }

    /// Stores `new` only if the value is still bit-for-bit `current`;
    /// `Err` holds what it was instead.
    pub fn compare_exchange(&self, current: f32, new: f32) -> Result<f32, f32> {
        self.0
            .compare_exchange(
                current.to_bits(),
                new.to_bits(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .map(f32::from_bits)
            .map_err(f32::from_bits)
    }

    /// Raises the stored value to `value` if that is larger, wait-free (one
    /// integer `fetch_max`). For non-negative values only: non-negative
    /// finite `f32`s order the same as their bit patterns, negatives and
    /// NaN don't, so `value` is clamped into `[+0, f32::MAX]` first (NaN
    /// and -0.0 become +0). The stored value must be non-negative too, which holds
    /// as long as it is only ever written by this and `swap(0.0)`/`new(0.0)`.
    pub fn fetch_max(&self, value: f32) {
        // One comparison covers NaN and every negative, -0.0 included
        // (its sign bit would otherwise outrank every positive float).
        let value = if value > 0.0 {
            value.min(f32::MAX)
        } else {
            0.0
        };
        self.0.fetch_max(value.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::AtomicF32;

    #[test]
    fn compare_exchange_stores_only_over_the_expected_value() {
        let atomic = AtomicF32::new(0.25);
        assert_eq!(atomic.compare_exchange(0.5, 1.0), Err(0.25));
        assert_eq!(atomic.get(), 0.25);
        assert_eq!(atomic.compare_exchange(0.25, 1.0), Ok(0.25));
        assert_eq!(atomic.get(), 1.0);
    }

    #[test]
    fn fetch_max_on_bits_is_the_float_maximum_for_non_negative_values() {
        // Deterministic pseudo-random values across [0, 1e6], plus edges.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut values = vec![0.0f32, 1e6, f32::MIN_POSITIVE, 1.0, 0.5, 100.0];
        for _ in 0..10_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            values.push((x >> 11) as f32 / (1u64 << 53) as f32 * 1e6);
        }
        let atomic = AtomicF32::new(0.0);
        let mut expected = 0.0f32;
        for v in values {
            atomic.fetch_max(v);
            expected = expected.max(v);
            assert_eq!(atomic.get(), expected, "after fetch_max({v})");
        }
    }

    #[test]
    fn fetch_max_clamps_what_would_break_the_bit_ordering() {
        let atomic = AtomicF32::new(0.0);
        atomic.fetch_max(-5.0);
        atomic.fetch_max(f32::NAN);
        atomic.fetch_max(-0.0);
        assert_eq!(atomic.get().to_bits(), 0.0f32.to_bits(), "must stay +0");
        atomic.fetch_max(0.5);
        assert_eq!(atomic.get(), 0.5, "a -0.0 must never outrank a real peak");
        atomic.fetch_max(f32::INFINITY);
        assert_eq!(atomic.get(), f32::MAX);
    }

    #[test]
    fn swap_returns_the_previous_value() {
        let atomic = AtomicF32::new(3.0);
        assert_eq!(atomic.swap(0.0), 3.0);
        assert_eq!(atomic.get(), 0.0);
    }
}
