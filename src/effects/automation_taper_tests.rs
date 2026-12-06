use super::*;

fn frequency_control() -> EffectControl {
    EffectControl::new(
        "Cutoff".to_string(),
        Arc::new(AtomicF32::new(20.0)),
        20.0,
        20_000.0,
        20.0,
    )
}

/// Automation's 50 % is the knob's middle: on a log frequency knob
/// that's the geometric mean of the range, as `ParamCell` (the
/// instrument path) writes it too.
#[test]
fn half_way_on_a_log_knob_is_the_geometric_mean() {
    let control = frequency_control();
    control.range.set_taper(Taper::Log);
    let geometric_mean = (20.0f32 * 20_000.0).sqrt();
    control.apply_automated_percent(50.0);
    assert!((control.value.get() - geometric_mean).abs() < 0.1);
    control.value.set(20.0);
    control.cell().apply_automated_percent(50.0);
    assert!((control.value.get() - geometric_mean).abs() < 0.1);
    // Each tenth of the travel is one octave, as the knob turns.
    control.apply_automated_percent(10.0);
    assert!((control.value.get() / 40.0 - 1.0).abs() < 0.025);
}

/// Undeclared or linear: 50 % is the midpoint, as before.
#[test]
fn a_linear_or_undeclared_control_scales_linearly() {
    let control = frequency_control();
    assert_eq!(control.range.declared_taper(), None);
    control.apply_automated_percent(50.0);
    assert_eq!(control.value.get(), 10_010.0);
    control.range.set_taper(Taper::Linear);
    control.apply_automated_percent(25.0);
    assert_eq!(control.value.get(), 20.0 + 0.25 * 19_980.0);
}

/// Every clone shares the declared taper, as it shares the range.
#[test]
fn a_clone_sees_the_declared_taper() {
    let control = frequency_control();
    let clone = control.clone();
    control.range.set_taper(Taper::AdsrTime);
    assert_eq!(clone.range.taper(), Taper::AdsrTime);
}
