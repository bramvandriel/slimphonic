//! What the knobs do to the level: the makeup keeps a reference-level
//! signal put, the
//! sidechain ducks, Knee shapes the curve, Bass Freq the detector's
//! high-pass.

use super::test_util::*;
use super::*;

/// The settled K-weighted level change (dB) of `x` through the plugin at
/// `params`: the last four seconds of output against the same input.
fn settled_level_change(x: &[f32], params: &[(u32, f64)]) -> f32 {
    let p = plugin(params);
    let out = render(&p, x);
    let lat = latency(&p);
    let tail = x.len() - 4 * SR..x.len() - lat;
    let delayed = tail.start + lat..tail.end + lat;
    k_weighted_db(&out, delayed) - k_weighted_db(x, tail)
}

/// A sine at the makeup's reference level keeps its loudness whatever
/// Amount and Threshold are (`makeup_tests` checks it per setting; this
/// sweeps the knobs), within 0.5 dB where the makeup is not capped.
#[test]
fn a_sine_at_the_reference_level_stays_put_across_amount_and_threshold() {
    let amp = 10f32.powf(MAKEUP_REFERENCE_DB / 20.0) * std::f32::consts::SQRT_2;
    let x = sine(amp, 1000.0, 6.0);
    for threshold in [-40.0, -25.0, -10.0] {
        for amount in [0.0, 25.0, 50.0, 75.0, 100.0] {
            // Where the makeup follows the loud parts instead (or is capped), a
            // steady reference-level sine comes out louder (or quieter) on purpose.
            let curve = transfer_curve(threshold as f32, amount as f32, 12.0);
            let at_reference = -curve.gain_db(MAKEUP_REFERENCE_DB);
            if makeup_db(threshold as f32, amount as f32, 12.0) != at_reference.max(0.0) {
                continue;
            }
            let change =
                settled_level_change(&x, &[(PARAM_THRESHOLD, threshold), (PARAM_AMOUNT, amount)]);
            assert!(
                change.abs() <= 0.5,
                "at {threshold} dB, {amount} %: {change:+.2} dB"
            );
        }
    }
}

/// With the external sidechain the makeup is exactly 0 dB and the
/// sidechain's level ducks the main signal.
#[test]
fn with_the_sidechain_the_makeup_is_0_and_ducking_lowers_the_level() {
    let main = sine(0.1, 440.0, 2.0);
    let key = sine(0.9, 60.0, 2.0);
    let (shared, mut state) = direct(&[(PARAM_SIDECHAIN, 1.0), (PARAM_AMOUNT, 100.0)]);
    let (out, makeup) = run_direct(&shared, &mut state, &main, Some(&key));
    assert!(makeup.iter().all(|&m| m == 0.0));
    let ducked = rms_db(&out[SR..]) - rms_db(&main[SR - 480..main.len() - 480]);
    assert!(ducked < -10.0, "{ducked}");
}

/// The same, through the plugin: Sidechain on with no sidechain port
/// connected falls back to the main input, still with no makeup, so it
/// gets quieter by the curve's reduction where the makeup would have lifted
/// it. The signal sits at the reference level.
#[test]
fn sidechain_on_never_adds_makeup() {
    let amp = 10f32.powf(MAKEUP_REFERENCE_DB / 20.0) * std::f32::consts::SQRT_2;
    let x = sine(amp, 440.0, 4.0);
    let on = settled_level_change(&x, &[(PARAM_SIDECHAIN, 1.0)]);
    let off = settled_level_change(&x, &[]);
    let reduction = transfer_curve(-20.0, 50.0, 12.0).gain_db(MAKEUP_REFERENCE_DB);
    let makeup = makeup_db(-20.0, 50.0, 12.0);
    assert!((on - reduction).abs() < 0.5, "{on} vs {reduction}");
    assert!((off - (reduction + makeup)).abs() < 0.5, "{off}");
}

/// Knee sets the curve's knee width, and the channels are always fully
/// linked: a loud left channel pulls the quiet right one down all the way.
#[test]
fn knee_sets_the_curves_knee_and_the_channels_stay_linked() {
    for knee in [0.0, 6.0, 24.0] {
        let (_, state) = direct(&[(PARAM_KNEE, knee)]);
        assert_eq!(state.processor.computer.knee_db, knee as f32);
        assert_eq!(state.processor.stereo_link, 1.0);
    }
    let left = sine(0.9, 1000.0, 0.5);
    let right = sine(0.01, 1000.0, 0.5);
    let (_, mut state) = direct(&[]);
    let mut last = (0.0, 0.0);
    for (&l, &r) in left.iter().zip(&right) {
        let (gl, gr, _) = state.detect(l, r);
        last = (gl.gain_db, gr.gain_db);
    }
    assert_eq!(last.0, last.1);
    assert!(last.0 < -1.0, "{last:?}");
}

/// At Knee 0 the curve is a hard corner at the threshold: exactly 1:1 up
/// to it, the full Amount slope right after it.
#[test]
fn at_knee_0_the_curve_is_a_hard_corner_at_the_threshold() {
    let c = transfer_curve(-20.0, 50.0, 0.0);
    let out = |x: f32| x + c.gain_db(x);
    assert_eq!(c.gain_db(-20.0), 0.0);
    assert_eq!(c.gain_db(-20.001), 0.0);
    let slope = 1.0 / amount_to_ratio(0.5);
    for d in [0.01, 1.0, 10.0] {
        assert!(
            ((out(-20.0 + d) - -20.0) / d - slope).abs() < 1e-3,
            "{d} dB above"
        );
    }
}

/// At the default Knee 12 the curve, its knee centred on the threshold
/// (-26..-14 dB at Threshold -20), matches this table to a hundredth of
/// a dB.
#[test]
fn at_knee_12_the_curve_matches_the_table() {
    assert_eq!(PARAM_SPECS[PARAM_KNEE as usize].default, 12.0);
    let inputs = [-30.0, -26.0, -23.0, -20.0, -17.0, -14.0, -8.0, -4.0, 0.0];
    let table: [(f32, [f32; 9]); 4] = [
        (
            25.0,
            [
                -30.0, -26.0, -23.09, -20.36, -17.80, -15.43, -10.85, -7.80, -4.75,
            ],
        ),
        (
            50.0,
            [
                -30.0, -26.0, -23.18, -20.71, -18.60, -16.85, -13.70, -11.60, -9.50,
            ],
        ),
        (
            75.0,
            [
                -30.0, -26.0, -23.27, -21.07, -19.40, -18.27, -16.55, -15.40, -14.25,
            ],
        ),
        (
            100.0,
            [
                -30.0, -26.0, -23.36, -21.43, -20.21, -19.70, -19.40, -19.20, -19.00,
            ],
        ),
    ];
    for (amount, outputs) in table {
        let c = transfer_curve(-20.0, amount, 12.0);
        for (x, want) in inputs.iter().zip(outputs) {
            let got = x + c.gain_db(*x);
            assert!((got - want).abs() <= 0.0051, "{amount} at {x}: {got}");
        }
    }
}

/// Knee changes only the curvature: past the knee's top, and at
/// 0 dB in, the output is the same bit for bit for Knee 0, 6, 12 and 24.
#[test]
fn the_output_past_the_knee_is_the_same_for_every_knee() {
    for (threshold, amount) in [(-40.0, 25.0), (-20.0, 50.0), (-30.0, 100.0), (-14.0, 75.0)] {
        let hard = transfer_curve(threshold, amount, 0.0);
        for knee in [6.0, 12.0, 24.0] {
            let c = transfer_curve(threshold, amount, knee);
            assert_eq!(
                c.gain_db(0.0),
                hard.gain_db(0.0),
                "{threshold} {amount} {knee}"
            );
            for step in 1..=200 {
                let x = threshold + knee / 2.0 + step as f32 * 0.1;
                if x > 0.0 {
                    break;
                }
                assert_eq!(
                    c.gain_db(x),
                    hard.gain_db(x),
                    "{threshold} {amount} {knee} {x}"
                );
            }
        }
    }
}

/// Below the knee (Threshold minus half the Knee) nothing is reduced.
#[test]
fn below_the_knee_the_curve_is_exactly_1_to_1() {
    for knee in [0.0, 6.0, 12.0, 24.0] {
        for amount in [1.0, 50.0, 100.0] {
            let c = transfer_curve(-20.0, amount, knee);
            for x in [-120.0, -60.0, -20.0 - knee / 2.0 - 0.01, -20.0 - knee / 2.0] {
                assert_eq!(c.gain_db(x), 0.0, "{knee} {amount} {x}");
            }
        }
    }
}

/// Across the Knee range the slope is 1 at the knee's foot and the
/// Amount's at its top, from both sides.
#[test]
fn the_slope_is_continuous_at_both_knee_edges_across_the_range() {
    let h = 1e-2;
    for knee in [1.0, 6.0, 12.0, 24.0] {
        for amount in [50.0, 100.0] {
            let c = transfer_curve(-30.0, amount, knee);
            let out = |x: f32| x + c.gain_db(x);
            let slope = |a: f32, b: f32| (out(b) - out(a)) / (b - a);
            let s = 1.0 / amount_to_ratio(amount / 100.0);
            for (edge, want) in [(-30.0 - knee / 2.0, 1.0), (-30.0 + knee / 2.0, s)] {
                for got in [slope(edge - h, edge), slope(edge, edge + h)] {
                    assert!(
                        (got - want).abs() < 0.05,
                        "{knee} {amount} at {edge}: {got}"
                    );
                }
            }
        }
    }
}

#[test]
fn ignore_bass_keeps_a_low_note_from_driving_the_reduction() {
    let x = sine(0.9, 40.0, 1.0);
    let reduction = |ignore: f64| {
        let (shared, mut state) = direct(&[(PARAM_IGNORE_BASS, ignore)]);
        let (out, _) = run_direct(&shared, &mut state, &x, None);
        drop(out);
        state.processor.slow_envelope_db().unwrap()
    };
    assert!(reduction(1.0) > reduction(0.0) + 3.0);
}

/// Bass Freq moves the detector's high-pass: a 60 Hz tone drives less
/// reduction with it at 120 Hz than at 40 Hz, and with Ignore Bass off it
/// does nothing.
#[test]
fn bass_freq_moves_the_detectors_high_pass() {
    let x = sine(0.9, 60.0, 1.0);
    let reduction = |ignore: f64, hz: f64| {
        let (shared, mut state) = direct(&[(PARAM_IGNORE_BASS, ignore), (PARAM_BASS_FREQ, hz)]);
        run_direct(&shared, &mut state, &x, None);
        state.processor.slow_envelope_db().unwrap()
    };
    assert!(reduction(1.0, 120.0) > reduction(1.0, 40.0) + 3.0);
    assert_eq!(reduction(0.0, 120.0), reduction(0.0, 40.0));
}

/// The Sidechain switch is the host's, set from its sidechain-source
/// choice: hidden, stepped and not automatable.
#[test]
fn the_sidechain_param_is_hidden_and_not_automatable() {
    let spec = &PARAM_SPECS[PARAM_SIDECHAIN as usize];
    assert_eq!(spec.name, "Sidechain");
    assert_ne!(spec.flags & CLAP_PARAM_IS_HIDDEN, 0);
    assert_ne!(spec.flags & CLAP_PARAM_IS_STEPPED, 0);
    assert_eq!(spec.flags & CLAP_PARAM_IS_AUTOMATABLE, 0);
    for (id, spec) in PARAM_SPECS.iter().enumerate() {
        if id as u32 != PARAM_SIDECHAIN {
            assert_eq!(spec.flags & CLAP_PARAM_IS_HIDDEN, 0, "{}", spec.name);
            assert_ne!(spec.flags & CLAP_PARAM_IS_AUTOMATABLE, 0, "{}", spec.name);
        }
    }
}

#[test]
fn the_param_texts_read_as_the_panel_shows_them() {
    let text = |id, v| Shared::value_to_text(id, v).unwrap();
    assert_eq!(text(PARAM_AMOUNT, 50.0), "50 % ~1.9:1");
    assert_eq!(text(PARAM_AMOUNT, 100.0), "100 % ~20.0:1");
    assert_eq!(text(PARAM_KNEE, 12.0), "12.0 dB");
    assert_eq!(text(PARAM_BASS_FREQ, 120.0), "120 Hz");
    assert_eq!(PARAM_SPECS[PARAM_IGNORE_BASS as usize].name, "Ignore Bass");
    assert_eq!(PARAM_SPECS[PARAM_BASS_FREQ as usize].name, "Bass Freq");
}

/// A steady level the compressor turns down: with Mix 0 it passes untouched, with
/// Mix 100 % it sits lower, so the steps between are the Mix trajectory.
#[test]
fn a_mix_step_moves_the_output_by_no_more_than_a_small_amount_per_sample() {
    let p = plugin(&[
        (PARAM_THRESHOLD, -40.0),
        (PARAM_AMOUNT, 100.0),
        (PARAM_MIX, 0.0),
    ]);
    let (settle, after) = (3 * SR, SR);
    let x = vec![0.5f32; settle + after];
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for (n, chunk) in x.chunks(BLOCK).enumerate() {
        let (l, r) = (&mut l[..chunk.len()], &mut r[..chunk.len()]);
        let step = [clap_test_host::param_event(0, PARAM_MIX, 100.0)];
        let events: &[_] = if n == settle / BLOCK { &step } else { &[] };
        p.process_params(Some((chunk, chunk)), l, r, events);
        out.extend_from_slice(l);
    }
    let from = settle / BLOCK * BLOCK;
    let jump = (out[from - 1] - out[out.len() - 1]).abs();
    let largest_step = out[from..]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(jump > 0.05, "Mix 100 % must change the level, by {jump}");
    // One-pole at 10 ms: the first step is 1/480 of the jump.
    assert!(
        largest_step < 0.01 * jump,
        "largest step {largest_step} of a {jump} jump"
    );
}
