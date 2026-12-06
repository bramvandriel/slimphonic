use super::*;

fn control(id: Option<u32>) -> EffectControl {
    EffectControl::new(
        "P".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    )
    .with_stable_id(id)
}

#[test]
fn a_stable_id_finds_its_control_and_an_unknown_one_finds_none() {
    let controls = [control(Some(40)), control(None), control(Some(7))];
    assert_eq!(index_of_stable_id(&controls, 7), Some(2));
    assert_eq!(stable_id_at(&controls, 0), Some(40));
    assert_eq!(stable_id_at(&controls, 1), None);
    assert_eq!(stable_id_at(&controls, 9), None);
    assert_eq!(index_of_stable_id(&controls, 8), None);
}

#[test]
fn two_controls_with_one_id_resolve_to_the_first() {
    let controls = [control(Some(5)), control(Some(5))];
    assert_eq!(index_of_stable_id(&controls, 5), Some(0));
}
