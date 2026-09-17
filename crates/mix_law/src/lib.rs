//! A single, tiny dry/wet mixing law — pulled out into its own crate
//! (rather than living inside `plugins/slimphony_delay`) specifically
//! so the *next* effect plugin's own Mix knob reuses the exact same
//! curve instead of a second hand-rolled crossfade, per the user's own
//! "make it a standard [building block] for future filters and
//! effects" call. Same "small, focused, no-`std`-surprises DSP crate"
//! shape `crates/biquad` established, just for a much smaller job.
//!
//! # Why not a plain linear crossfade
//!
//! The obvious `(1.0 - mix, mix)` crossfade has a real, audible
//! downside for an effect like a delay or reverb, where the wet signal
//! is timbrally very different from the dry one (not just a phase-
//! shifted copy of it): at the 50% mark it's already dropped *both*
//! signals to half strength, so the effect reads as quieter right
//! through the middle of the knob's own range rather than smoothly
//! handing off from one to the other.
//!
//! # The law this crate implements instead
//!
//! A "spillover" blend, the shape several hardware-inspired delay/
//! reverb pedals use for exactly this reason — verified against the
//! user's own explicit spec: from `0%` to `50%`, the dry signal stays
//! at full gain while the wet signal ramps up from silent to full,
//! reaching `(dry=1.0, wet=1.0)` — both signals at full strength at
//! once — right at the center; from `50%` to `100%`, wet then stays at
//! full gain while dry ramps back down to silent. Neither signal is
//! ever attenuated until the knob has actually moved past the point
//! where that signal should start giving way, so there's no perceived
//! dip anywhere in the sweep — the tradeoff is a real, audible loudness
//! *peak* at the center (both signals summed at full scale, not half
//! scale), which is the deliberate, accepted cost of this law rather
//! than a bug.

/// Returns `(dry_gain, wet_gain)` for `mix` in `0.0..=1.0` (`0.0` =
/// fully dry, `1.0` = fully wet, `0.5` = the "even" center — both
/// signals at full gain at once) using the spillover law described in
/// this crate's own doc comment. `mix` is clamped to `0.0..=1.0` first,
/// so an out-of-range caller value can't produce a negative or
/// above-unity gain.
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
        // The two piecewise halves should meet exactly at 0.5 with no
        // jump — both formulas evaluate to (1.0, 1.0) there, but this
        // also checks values immediately on either side stay close,
        // catching an off-by-one-sided boundary condition.
        let just_below = dry_wet_gains(0.4999);
        let just_above = dry_wet_gains(0.5001);
        assert!((just_below.0 - just_above.0).abs() < 0.01);
        assert!((just_below.1 - just_above.1).abs() < 0.01);
    }
}
