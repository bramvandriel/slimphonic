use crate::equal_power::correlated_gains;

#[test]
fn unrelated_signals_get_the_plain_equal_power_weights_bit_for_bit() {
    for k in 0..=64 {
        let t = k as f32 / 64.0;
        // The shape `sample_asset::equal_power_crossfade_gains` has.
        let angle = t * std::f32::consts::FRAC_PI_2;
        assert_eq!(correlated_gains(angle, 0.0), (angle.cos(), angle.sin()));
    }
}

#[test]
fn identical_signals_keep_the_amplitude_sum_at_one() {
    for k in 0..=64 {
        let angle = k as f32 / 64.0 * std::f32::consts::FRAC_PI_2;
        let (out, inn) = correlated_gains(angle, 1.0);
        assert!((out + inn - 1.0).abs() < 1e-6, "angle {angle}");
    }
}
