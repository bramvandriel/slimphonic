//! One shared dry/wet mixing law, so the effects whose wet signal differs in timbre
//! use the same Mix curve (the Compressor, Gate and Transient Shaper crossfade linearly on
//! purpose: their wet is the dry itself, gained, so it is coherent with it). A linear `(1 - mix, mix)`
//! crossfade drops both signals to half at 50%, so a timbrally different wet signal reads as quieter
//! through the middle. This "spillover" blend keeps dry at full gain
//! while wet ramps up over 0..50%, meets at `(1.0, 1.0)` at the center,
//! then ramps dry down over 50..100%. The loudness peak at the center is
//! the accepted cost.

/// `(dry_gain, wet_gain)` for `mix` in `0.0..=1.0` (clamped) under the
/// spillover law; `0.5` is the center with both at full gain.
pub fn dry_wet_gains(mix: f32) -> (f32, f32) {
    let mix = mix.clamp(0.0, 1.0);
    if mix <= 0.5 {
        (1.0, mix / 0.5)
    } else {
        (1.0 - (mix - 0.5) / 0.5, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_match_the_spec_exactly() {
        assert_eq!(dry_wet_gains(0.0), (1.0, 0.0), "0% should be (only dry)");
        assert_eq!(
            dry_wet_gains(0.5),
            (1.0, 1.0),
            "50% should be (dry and wet both at full gain)"
        );
        assert_eq!(dry_wet_gains(1.0), (0.0, 1.0), "100% should be (only wet)");
    }

    #[test]
    fn first_half_holds_dry_at_unity_while_wet_ramps_up() {
        for tenth in 0..=5 {
            let mix = tenth as f32 / 10.0;
            let (dry, wet) = dry_wet_gains(mix);
            assert_eq!(
                dry, 1.0,
                "dry should stay at full gain for the entire 0..=50% range, mix={mix}"
            );
            assert!(
                (0.0..=1.0).contains(&wet),
                "wet should stay within [0, 1], got {wet} at mix={mix}"
            );
        }
        // And it should actually be *rising*, not flat.
        assert!(dry_wet_gains(0.3).1 > dry_wet_gains(0.1).1);
    }

    #[test]
    fn second_half_holds_wet_at_unity_while_dry_ramps_down() {
        for tenth in 5..=10 {
            let mix = tenth as f32 / 10.0;
            let (dry, wet) = dry_wet_gains(mix);
            assert_eq!(
                wet, 1.0,
                "wet should stay at full gain for the entire 50..=100% range, mix={mix}"
            );
            assert!(
                (0.0..=1.0).contains(&dry),
                "dry should stay within [0, 1], got {dry} at mix={mix}"
            );
        }
        // And it should actually be *falling*, not flat.
        assert!(dry_wet_gains(0.7).0 > dry_wet_gains(0.9).0);
    }

    #[test]
    fn out_of_range_input_is_clamped_not_extrapolated() {
        assert_eq!(dry_wet_gains(-1.0), dry_wet_gains(0.0));
        assert_eq!(dry_wet_gains(2.0), dry_wet_gains(1.0));
    }

    #[test]
    fn is_continuous_across_the_center_seam() {
        // The two halves meet at 0.5 with no jump, and values just either
        // side stay close.
        let just_below = dry_wet_gains(0.4999);
        let just_above = dry_wet_gains(0.5001);
        assert!((just_below.0 - just_above.0).abs() < 0.01);
        assert!((just_below.1 - just_above.1).abs() < 0.01);
    }
}
