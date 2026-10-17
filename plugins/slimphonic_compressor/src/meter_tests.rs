//! The `com.slimphonic.dynamics.meter` reading the panel draws from, and
//! the param texts read back.

use super::test_util::*;
use super::*;

fn meter(p: &clap_test_host::TestPlugin) -> ClapDynamicsMeter {
    let ext = unsafe { p.extension::<ClapPluginDynamicsMeter>(CLAP_EXT_DYNAMICS_METER) }
        .expect("dynamics meter");
    let mut reading = ClapDynamicsMeter::default();
    assert!(unsafe { (ext.get)(p.ptr(), &mut reading) });
    reading
}

#[test]
fn the_meter_reports_a_steady_sines_level_and_the_makeup_it_applies() {
    let x = sine(0.5, 1000.0, 2.0);
    let params = [(PARAM_THRESHOLD, -30.0), (PARAM_AMOUNT, 75.0)];
    let p = plugin(&params);
    render(&p, &x);
    let reading = meter(&p);
    let (shared, mut state) = direct(&params);
    let (_, makeup_db) = run_direct(&shared, &mut state, &x, None);
    let expected_level = rms_db(&x);
    assert!(
        (reading.input_level_db - expected_level).abs() < 0.5,
        "level {} vs {expected_level}",
        reading.input_level_db
    );
    let expected_makeup = *makeup_db.last().unwrap();
    assert!(expected_makeup > 1.0, "{expected_makeup}");
    assert!(
        (reading.makeup_db - expected_makeup).abs() < 0.1,
        "makeup {} vs {expected_makeup}",
        reading.makeup_db
    );
    assert!(reading.gain_reduction_db < -1.0);
}

#[test]
fn with_the_sidechain_on_the_meter_reports_exactly_no_makeup() {
    let p = plugin(&[(PARAM_SIDECHAIN, 1.0), (PARAM_THRESHOLD, -30.0)]);
    render(&p, &sine(0.5, 1000.0, 1.0));
    let reading = meter(&p);
    assert_eq!(reading.makeup_db, 0.0);
    assert!(reading.input_level_db > -20.0);
}

#[test]
fn before_any_audio_the_meter_reports_no_level() {
    let p = plugin(&[]);
    assert_eq!(meter(&p).input_level_db, f32::NEG_INFINITY);
}

#[test]
fn the_switches_read_their_names_back_in_any_case() {
    let parse = |id, text: &str| Shared::text_to_value(id, text);
    assert_eq!(parse(PARAM_CHARACTER, "smooth"), Some(0.0));
    assert_eq!(parse(PARAM_CHARACTER, "PUNCHY"), Some(1.0));
    for id in [PARAM_SIDECHAIN, PARAM_IGNORE_BASS] {
        assert_eq!(parse(id, " on "), Some(1.0));
        assert_eq!(parse(id, "Off"), Some(0.0));
        assert_eq!(parse(id, "1"), Some(1.0));
    }
    for id in 0..PARAM_COUNT {
        let spec = &PARAM_SPECS[id as usize];
        for v in [spec.min, spec.default, spec.max] {
            let text = Shared::value_to_text(id, v).unwrap();
            let back = parse(id, &text).unwrap();
            assert!((back - v).abs() < 0.05, "{} {text:?} -> {back}", spec.name);
        }
    }
}
