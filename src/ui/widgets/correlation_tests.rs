use super::*;

const SR: u32 = 48_000;

fn wave() -> Vec<f32> {
    (0..9_600).map(|i| 0.5 * (i as f32 * 0.05).sin()).collect()
}

#[test]
fn identical_channels_give_correlation_plus_one_and_antiphase_minus_one() {
    let wave = wave();
    let inverted: Vec<f32> = wave.iter().map(|v| -v).collect();
    let mut same = Correlation::default();
    same.push(&wave, &wave, 9_600, SR);
    assert!((same.value - 1.0).abs() < 1e-4, "{}", same.value);
    let mut opposite = Correlation::default();
    opposite.push(&wave, &inverted, 9_600, SR);
    assert!((opposite.value + 1.0).abs() < 1e-4, "{}", opposite.value);
}

#[test]
fn silence_leaves_the_correlation_inactive_and_finite() {
    let mut c = Correlation::default();
    c.push(&[0.0; 4_800], &[0.0; 4_800], 4_800, SR);
    assert!(!c.active);
    assert!(c.value.is_finite());
}
