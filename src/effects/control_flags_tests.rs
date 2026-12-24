use super::*;
use clap_abi::*;

#[test]
fn clap_flags_map_one_to_one() {
    let f =
        ControlFlags::from_clap(CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM);
    assert!(f.hidden() && f.stepped() && f.is_enum());
    assert!(!f.read_only() && !f.bypass() && !f.periodic() && !f.automatable());
    let f = ControlFlags::from_clap(
        CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_BYPASS | CLAP_PARAM_IS_PERIODIC,
    );
    assert!(f.read_only() && f.bypass() && f.periodic() && !f.hidden());
    assert!(ControlFlags::from_clap(CLAP_PARAM_IS_AUTOMATABLE).automatable());
    assert_eq!(ControlFlags::from_clap(0), ControlFlags(0));
}

#[test]
fn vst3_flags_map_what_exists_and_a_new_control_is_automatable() {
    let f = ControlFlags::from_vst3(1 | 2 | 16 | (1 << 16), 0);
    assert!(f.automatable() && f.read_only() && f.hidden() && f.bypass());
    assert!(!f.stepped());
    let toggle = ControlFlags::from_vst3(1, 1);
    assert!(toggle.stepped() && !toggle.is_enum());
    let list = ControlFlags::from_vst3(vst3_abi::PARAM_IS_LIST, 3);
    assert!(list.stepped() && list.is_enum());
    assert!(ControlFlags::from_vst3(vst3_abi::PARAM_IS_PROGRAM_CHANGE, 9).hidden());
    let control = EffectControl::new(
        "x".into(),
        Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    );
    assert!(control.flags().automatable());
}

/// Whatever a plugin declares, at load or in a rescan, a knob's `clamp` on it cannot panic.
#[test]
fn a_controls_bounds_are_finite_ordered_and_hold_the_default() {
    let nan = f32::NAN;
    // (min, max, default) as declared, then as kept.
    let cases = [
        ((2.0, -2.0, 1.0), (-2.0, 2.0, 1.0)),
        ((nan, f32::INFINITY, nan), (0.0, 1.0, 0.0)),
        ((nan, -3.0, -5.0), (-3.0, 0.0, -3.0)),
    ];
    let value = Arc::new(crate::atomic_value::AtomicF32::new(0.0));
    let kept = |c: &EffectControl| (c.range.min(), c.range.max(), c.range.default());
    for ((min, max, default), sound) in cases {
        let control = EffectControl::new("x".into(), value.clone(), min, max, default);
        assert_eq!(kept(&control), sound);
        control.set_info("x", ControlMeta::default(), min, max, default);
        assert_eq!(kept(&control), sound);
    }
}
