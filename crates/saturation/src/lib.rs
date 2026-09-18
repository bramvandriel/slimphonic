//! A small tape-style "warmth" waveshaper: symmetric `tanh` soft
//! clipping with pre-gain into the curve and a compensating post-gain,
//! so the knob changes character rather than doubling as a volume knob.
//! The Drum Kit's "Warmth", applied before its "glue" compressor.

/// The pre-gain range as `amount` goes `0.0..=1.0`; modest so full
/// amount reads as hot but musical. Worth re-tuning by ear.
const MAX_DRIVE_BOOST: f32 = 5.0;

/// Applies the warmth curve to one sample; `amount` `0.0` is an exact
/// bypass, `1.0` maximum drive. Full-scale input always maps to
/// full-scale output, which is why the knob doesn't change peak
/// loudness; this does not hold for input already beyond `±1.0` (not a
/// limiter).
pub fn warm(input: f32, amount: f32) -> f32 {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 {
        return input;
    }
    let drive = 1.0 + amount * MAX_DRIVE_BOOST;
    (drive * input).tanh() / drive.tanh()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_zero_is_an_exact_identity() {
        for input in [-1.0, -0.5, -0.001, 0.0, 0.001, 0.5, 0.9999, 1.0] {
            assert_eq!(warm(input, 0.0), input);
        }
    }

    #[test]
    fn stays_within_unit_range_for_normal_audio_range_input() {
        for amount in [0.0, 0.1, 0.25, 0.5, 0.75, 1.0] {
            let mut x = -1.0;
            while x <= 1.0 {
                let y = warm(x, amount);
                assert!(
                    (-1.0..=1.0).contains(&y),
                    "warm({x}, {amount}) = {y}, out of [-1, 1]"
                );
                x += 0.01;
            }
        }
    }

    #[test]
    fn full_scale_input_always_maps_to_full_scale_output() {
        // The whole point of the compensating post-gain: peak loudness
        // doesn't change as the knob turns, only the shape below it.
        for amount in [0.1, 0.25, 0.5, 0.75, 1.0] {
            assert!((warm(1.0, amount) - 1.0).abs() < 1e-5, "amount={amount}");
            assert!((warm(-1.0, amount) - -1.0).abs() < 1e-5, "amount={amount}");
        }
    }

    #[test]
    fn odd_symmetry() {
        for amount in [0.0, 0.3, 0.7, 1.0] {
            for input in [0.1, 0.37, 0.6, 0.9] {
                let pos = warm(input, amount);
                let neg = warm(-input, amount);
                assert!((pos + neg).abs() < 1e-6, "warm({input}, {amount}) + warm(-{input}, {amount}) should be ~0, got {pos} and {neg}");
            }
        }
    }

    #[test]
    fn monotonic_in_input_for_a_fixed_amount() {
        for amount in [0.0, 0.3, 0.7, 1.0] {
            let mut last = warm(-1.0, amount);
            let mut x = -0.99;
            while x <= 1.0 {
                let y = warm(x, amount);
                assert!(y >= last, "warm should be non-decreasing in input: warm({}, {amount})={} < warm(prev, {amount})={}", x, y, last);
                last = y;
                x += 0.01;
            }
        }
    }

    #[test]
    fn higher_amount_pulls_a_quiet_signal_up_more() {
        // A signal well below full scale sits closer to the ceiling as
        // drive increases.
        let quiet = 0.3;
        let low = warm(quiet, 0.1);
        let high = warm(quiet, 1.0);
        assert!(
            high > low,
            "higher amount should push a quiet signal further up the curve: {low} vs {high}"
        );
    }
}
