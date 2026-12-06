use super::*;

fn control() -> EffectControl {
    EffectControl::new(
        "Gain".to_string(),
        Arc::new(AtomicF32::new(0.5)),
        0.0,
        1.0,
        0.5,
    )
}

#[test]
fn apply_user_edit_latches_writes_and_records_the_touch() {
    let control = control();
    let _ = crate::parameters::take_pending_touch();
    crate::parameters::apply_user_edit(&control, 0.8);
    assert_eq!(control.value.get(), 0.8);
    assert!(control.is_automation_overridden());
    assert!(crate::parameters::take_pending_touch().is_some());
}

#[test]
fn latched_for_keeps_the_latch_only_when_the_write_lands() {
    let control = control();
    assert_eq!(control.latched_for(|| None::<()>), None);
    assert!(
        !control.is_automation_overridden(),
        "a declined write takes the latch back"
    );
    assert_eq!(
        control.latched_for(|| {
            assert!(
                control.is_automation_overridden(),
                "latched before the write"
            );
            Some(1)
        }),
        Some(1)
    );
    assert!(control.is_automation_overridden());
}
