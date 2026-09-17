//! A small tape-style "warmth" waveshaper — the subtle-saturation
//! technique real mixing guidance converges on for exactly this kind of
//! use (a gentle drive stage on a drum bus, not a distortion effect):
//! symmetric `tanh` soft-clipping, pre-gain into the curve then a
//! compensating post-gain so the knob changes *character* (how
//! aggressively quieter content gets pulled toward the same ceiling
//! peaks already sit at) rather than doubling as a second volume knob —
//! a real, named complaint about saturation plugins that don't do this.
//!
//! `plugins/slimphony_drumkit`'s own "Warmth" knob is the one caller
//! today, applied to the summed drum bus before `compressor`'s own
//! "glue" stage (saturate first, then glue-compress the now-textured
//! signal — the order real drum-bus mixing guidance uses).

/// How much `warm`'s own internal pre-gain ranges over as `amount` goes
/// `0.0..=1.0` — `drive` itself ranges `1.0..=1.0+MAX_DRIVE_BOOST`.
/// Deliberately modest (not the harsh end of what `tanh` can do): tuned
/// so `amount = 1.0` still reads as "hot but musical" warmth, not
/// distortion — a judgment call, not derived from anything, worth
/// re-tuning by ear if it turns out too much or too little in practice.
const MAX_DRIVE_BOOST: f32 = 5.0;

/// Applies the warmth curve to one sample. `amount` is `0.0..=1.0`
/// (clamped) — `0.0` is an exact bypass (identity, not just "very
/// subtle"), `1.0` is this stage's own maximum drive.
///
/// For an `input` already within the normal `-1.0..=1.0` audio range,
/// output stays in that same range too — full-scale input (`|input| ==
/// 1.0`) always maps to exactly full-scale output regardless of
/// `amount`, which is *why* the knob doesn't change perceived peak
/// loudness, only how quieter content curves up toward that same
/// ceiling. This does **not** hold for an `input` already beyond
/// `±1.0` (already clipping/over) — this is a warmth stage, not a
/// limiter, and doesn't try to pull an already-hot signal back down;
/// callers with hotter-than-unity signals should gain-stage or limit
/// separately.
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
        // The actual "warmth"/character effect: a signal well below
        // full scale should sit closer to the ceiling as drive
        // increases (more of the curve's own bend applied to it).
        let quiet = 0.3;
        let low = warm(quiet, 0.1);
        let high = warm(quiet, 1.0);
        assert!(
            high > low,
            "higher amount should push a quiet signal further up the curve: {low} vs {high}"
        );
    }
}
