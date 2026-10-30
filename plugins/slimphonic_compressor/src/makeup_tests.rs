//! The makeup comes from the Threshold, Amount and Knee alone, and the
//! Output knob trims the result.

use super::test_util::*;
use super::*;

/// The settings the makeup tests sweep: (Threshold, Amount, Knee).
const SETTINGS: [(f64, f64, f64); 6] = [
    (-20.0, 50.0, 12.0),
    (-40.0, 100.0, 12.0),
    (-30.0, 25.0, 0.0),
    (-10.0, 75.0, 24.0),
    (-45.0, 50.0, 6.0),
    (-60.0, 100.0, 0.0),
];

fn params((threshold, amount, knee): (f64, f64, f64)) -> Vec<(u32, f64)> {
    vec![
        (PARAM_THRESHOLD, threshold),
        (PARAM_AMOUNT, amount),
        (PARAM_KNEE, knee),
    ]
}

/// The makeup (dB) the last frame of a run of `x` applied.
fn settled_makeup_db(x: &[f32], params: &[(u32, f64)]) -> f32 {
    let (shared, mut state) = direct(params);
    let (_, makeup) = run_direct(&shared, &mut state, x, None);
    *makeup.last().unwrap()
}

/// Different material, loud or quiet, steady or sparse, gets the same
/// makeup at the same settings, and from the first frame.
#[test]
fn the_makeup_depends_only_on_the_parameters() {
    let signals = [
        pink_noise(0.05, 3.0),
        sine(0.9, 1000.0, 3.0),
        drum_loop(2).iter().map(|s| 0.1 * s).collect(),
        sparse_drums(3.0),
    ];
    for setting in SETTINGS {
        let want = makeup_db(setting.0 as f32, setting.1 as f32, setting.2 as f32);
        for (i, x) in signals.iter().enumerate() {
            let got = settled_makeup_db(x, &params(setting));
            assert!(
                (got - want).abs() < 1e-4,
                "{setting:?} signal {i}: {got} vs {want}"
            );
        }
    }
}

/// The makeup is the larger of the static curve's reduction at the
/// reference level and half its reduction at full scale (within its
/// range); where the first wins, a steady sine at the reference level
/// comes out as loud as it went in.
#[test]
fn the_makeup_matches_the_static_curve_at_the_reference_level() {
    let amp = 10f32.powf(MAKEUP_REFERENCE_DB / 20.0) * std::f32::consts::SQRT_2;
    let x = sine(amp, 1000.0, 4.0);
    for setting in SETTINGS {
        let curve = transfer_curve(setting.0 as f32, setting.1 as f32, setting.2 as f32);
        let want = -curve.gain_db(MAKEUP_REFERENCE_DB);
        let full_scale = -curve.gain_db(0.0) / 2.0;
        let got = makeup_db(setting.0 as f32, setting.1 as f32, setting.2 as f32);
        assert_eq!(
            got,
            want.max(full_scale).clamp(0.0, MAKEUP_MAX_DB),
            "{setting:?}"
        );
        if want > MAKEUP_MAX_DB || full_scale > want {
            continue;
        }
        let p = plugin(&params(setting));
        let out = render(&p, &x);
        let lat = latency(&p);
        let tail = x.len() - SR..x.len() - lat;
        let change = rms_db(&out[tail.start + lat..tail.end + lat]) - rms_db(&x[tail]);
        assert!(change.abs() < 0.3, "{setting:?}: {change:+.2} dB");
    }
}

#[test]
fn the_default_makeup_and_the_ends_of_its_range() {
    // Half the 9.5 dB the curve takes off at full scale.
    assert!((makeup_db(-20.0, 50.0, 12.0) - 4.75).abs() < 0.01);
    assert_eq!(makeup_db(-20.0, 0.0, 12.0), 0.0);
    assert_eq!(makeup_db(0.0, 100.0, 0.0), 0.0);
    assert_eq!(makeup_db(-60.0, 100.0, 0.0), MAKEUP_MAX_DB);
}

/// A higher Amount always lifts more, at any Threshold under full scale,
/// including one at or above the reference level, where the reference
/// alone gave nothing.
#[test]
fn a_higher_amount_always_lifts_more() {
    for threshold in [-40.0, -20.0, -12.0, -6.0, -3.0] {
        let mut last = 0.0;
        for amount in [25.0, 50.0, 75.0, 100.0] {
            let makeup = makeup_db(threshold, amount, 12.0);
            assert!(
                makeup > last || makeup == MAKEUP_MAX_DB,
                "{threshold} dB: {amount} % lifts {makeup}, not more than {last}"
            );
            last = makeup;
        }
    }
    // Threshold -6, Amount 100: the peaks lose 0.95 * 6 dB; half of it back.
    assert!((makeup_db(-6.0, 100.0, 0.0) - 2.85).abs() < 0.01);
}

/// A move of a reduction knob moves the makeup within 10 ms, never seconds, and in small steps: no zipper.
#[test]
fn a_parameter_change_moves_the_makeup_at_once_and_smoothly() {
    let x = pink_noise(0.05, 1.0);
    let (shared, mut state) = direct(&[]);
    let before = makeup_db(-20.0, 50.0, 12.0);
    let after = makeup_db(-40.0, 100.0, 12.0);
    let (_, first) = run_direct(&shared, &mut state, &x, None);
    assert!((first[first.len() - 1] - before).abs() < 1e-3);
    shared.set_value(PARAM_THRESHOLD, -40.0);
    shared.set_value(PARAM_AMOUNT, 100.0);
    state.apply_derived_state(&shared);
    let (_, moved) = run_direct(&shared, &mut state, &x, None);
    let at = |ms: usize| moved[ms * MS];
    assert!(at(1) > before + 0.1, "moves at once: {}", at(1));
    assert!((at(11) - after).abs() < 1e-4, "{} vs {after}", at(11));
    let biggest_step = moved
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(biggest_step < 0.1, "{biggest_step} dB in one sample");
}

/// The Output knob adds its dB to the whole output, wet and dry, after
/// Mix, and 0 dB is a bit-exact pass.
#[test]
fn the_output_knob_adds_its_db() {
    let x = drums_and_bass(1);
    for mix in [100.0, 40.0, 0.0] {
        let base = render(&plugin(&[(PARAM_MIX, mix)]), &x);
        for db in [-24.0, -6.0, 6.0, 24.0] {
            let out = render(&plugin(&[(PARAM_MIX, mix), (PARAM_OUTPUT, db)]), &x);
            let gain = 10f32.powf(db as f32 / 20.0);
            let worst = base
                .iter()
                .zip(&out)
                .map(|(b, o)| (o - b * gain).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-5 * gain.max(1.0), "mix {mix} {db} dB: {worst}");
        }
    }
    let flat = render(&plugin(&[(PARAM_OUTPUT, 0.0)]), &x);
    assert!(flat == render(&plugin(&[]), &x));
}

/// With the external sidechain the makeup is exactly 0 dB at any
/// settings; the Output knob still applies.
#[test]
fn the_sidechain_has_no_makeup() {
    let main = sine(0.1, 440.0, 1.0);
    let key = sine(0.9, 60.0, 1.0);
    for setting in SETTINGS {
        let mut p = params(setting);
        p.push((PARAM_SIDECHAIN, 1.0));
        let (shared, mut state) = direct(&p);
        let (_, makeup) = run_direct(&shared, &mut state, &main, Some(&key));
        assert!(makeup.iter().all(|&m| m == 0.0), "{setting:?}");
    }
}

/// A state written by an older version is refused (the host reports a
/// load failure), not half-read.
#[test]
fn an_old_state_is_refused_with_a_line() {
    let p = plugin(&[]);
    let mut blob = p.save().expect("state");
    assert!(p.load(&blob));
    blob[4..8].copy_from_slice(&(STATE_VERSION - 1).to_le_bytes());
    assert!(!p.load(&blob));
}

/// A reset puts the gains straight on their targets, so every Play
/// sounds the same.
#[test]
fn a_reset_still_sounds_like_a_fresh_run() {
    let x = sparse_drums(3.0);
    let (shared, mut fresh) = direct(&[(PARAM_OUTPUT, 6.0)]);
    let (want, _) = run_direct(&shared, &mut fresh, &x, None);
    let (shared, mut used) = direct(&[(PARAM_OUTPUT, 6.0)]);
    run_direct(&shared, &mut used, &x, None);
    shared.set_value(PARAM_OUTPUT, -12.0);
    used.apply_derived_state(&shared);
    run_direct(&shared, &mut used, &x[..1000], None);
    shared.set_value(PARAM_OUTPUT, 6.0);
    used.apply_derived_state(&shared);
    used.reset();
    let (got, _) = run_direct(&shared, &mut used, &x, None);
    assert!(got == want);
}
