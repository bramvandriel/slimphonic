//! How fast the level-matched makeup follows a knob move, and that it
//! holds still on steady material.

use super::test_util::*;
use super::*;

/// Where each step starts and ends: (Threshold, Amount, Knee).
type Settings = (f64, f64, f64);

/// The knob moves the makeup must follow, each raising the reduction:
/// Threshold and Amount together, then each of Threshold, Amount and
/// Knee alone.
const STEPS: [(Settings, Settings); 4] = [
    ((-10.0, 50.0, 12.0), (-40.0, 100.0, 12.0)),
    ((-20.0, 50.0, 12.0), (-40.0, 50.0, 12.0)),
    ((-30.0, 25.0, 12.0), (-30.0, 100.0, 12.0)),
    ((-30.0, 75.0, 24.0), (-30.0, 75.0, 0.0)),
];

/// The first step backwards: the reduction itself then takes seconds to
/// release (program-dependent release), so the makeup can't be settled
/// within one; printed by [`makeup_step_numbers`], not asserted.
const BACK: (Settings, Settings) = ((-40.0, 100.0, 12.0), (-10.0, 50.0, 12.0));

/// How long a run settles before the step, and how long it runs after.
const BEFORE_SECS: f32 = 4.0;
const AFTER_SECS: f32 = 6.0;

fn set(shared: &Shared, state: &mut AudioState, (threshold, amount, knee): Settings) {
    shared.set_value(PARAM_THRESHOLD, threshold);
    shared.set_value(PARAM_AMOUNT, amount);
    shared.set_value(PARAM_KNEE, knee);
    state.apply_derived_state(shared);
}

/// A run of `x` at `from` that steps to `to` at `BEFORE_SECS`: its
/// output and makeup (dB) per sample.
fn step_run(x: &[f32], from: Settings, to: Settings) -> (Vec<f32>, Vec<f32>) {
    let step_at = (BEFORE_SECS * SR as f32) as usize;
    let (shared, mut state) = direct(&[]);
    set(&shared, &mut state, from);
    let (mut out, mut makeup) = run_direct(&shared, &mut state, &x[..step_at], None);
    set(&shared, &mut state, to);
    let (o, m) = run_direct(&shared, &mut state, &x[step_at..], None);
    out.extend(o);
    makeup.extend(m);
    (out, makeup)
}

/// The makeup (dB) after a step from `from` to `to` at `BEFORE_SECS`,
/// minus the makeup of a run at `to` all along at the same sample: per
/// sample from the step on (positive: short of settled).
fn shortfall_after_step(x: &[f32], from: Settings, to: Settings) -> Vec<f32> {
    let step_at = (BEFORE_SECS * SR as f32) as usize;
    let (_, stepped) = step_run(x, from, to);
    let (shared, mut state) = direct(&[]);
    set(&shared, &mut state, to);
    let (_, settled) = run_direct(&shared, &mut state, x, None);
    settled[step_at..]
        .iter()
        .zip(&stepped[step_at..])
        .map(|(s, m)| s - m)
        .collect()
}

/// The step-response signals: pink noise at -20 dBFS RMS and drums with
/// digital silence between the hits.
fn step_signals() -> [(&'static str, Vec<f32>); 2] {
    let secs = BEFORE_SECS + AFTER_SECS;
    [
        ("pink", pink_noise(0.1, secs)),
        ("sparse drums", sparse_drums(secs)),
    ]
}

/// Prints the shortfall after each step at 0.25/0.5/1/2/4 s:
/// `cargo test --release makeup_step_numbers -- --ignored --nocapture`.
#[test]
#[ignore]
fn makeup_step_numbers() {
    for (name, x) in &step_signals() {
        for (from, to) in STEPS.into_iter().chain([BACK]) {
            let short = shortfall_after_step(x, from, to);
            let at: Vec<f32> = [0.25, 0.5, 1.0, 2.0, 4.0]
                .map(|s| short[(s * SR as f32) as usize])
                .to_vec();
            let worst_after_1s = short[SR..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            println!(
                "[makeup] {name} {from:?} -> {to:?}: short {at:+.2?} dB, worst after 1 s {worst_after_1s:.2}"
            );
            let (out, _) = step_run(x, from, to);
            let step_at = (BEFORE_SECS * SR as f32) as usize + 480;
            let level: Vec<f32> = [0.0, 0.25, 0.5, 1.0, 2.0, 4.0]
                .map(|s| {
                    let a = step_at + (s * SR as f32) as usize;
                    let r = a..a + SR / 4;
                    k_weighted_db(&out, r.clone()) - k_weighted_db(x, r.start - 480..r.end - 480)
                })
                .to_vec();
            println!(
                "[makeup]   output minus input, 250 ms from 0/0.25/0.5/1/2/4 s: {level:+.2?} dB"
            );
        }
    }
    for (name, x, params) in pumping_cases() {
        let (shared, mut state) = direct(&params);
        let (_, makeup) = run_direct(&shared, &mut state, &x, None);
        let tail = &makeup[makeup.len() - 4 * SR..];
        println!(
            "[makeup] {name}: settled {:.2}..{:.2} dB",
            min_of(tail),
            max_of(tail)
        );
    }
}

/// Within a second of a knob move that raises the reduction the makeup
/// is within 1 dB of where a run at the new settings has it on noise. On
/// drums with silence between the hits it stays within 3.5 dB: the fast
/// forgetting after a move (0.2 s, for 3 s of measured signal, which the
/// silences stretch to about 7 s) follows each hit's own reduction, so a
/// kick and a snare get makeups apart where the settled run has one.
#[test]
fn the_makeup_arrives_within_1_db_a_second_after_a_knob_move() {
    for ((name, x), tolerance) in step_signals().iter().zip([1.0, 3.5]) {
        for (from, to) in STEPS {
            let short = shortfall_after_step(x, from, to);
            let worst = short[SR..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(
                worst <= tolerance,
                "{name} {from:?} -> {to:?}: off by {worst}"
            );
        }
    }
}

/// On a steady drum loop the settled makeup moves less than 1 dB over
/// four seconds, at the default settings and at Threshold -40, Amount
/// 100 % (the loop 18 dB down there, so the makeup stays under its cap).
#[test]
fn a_steady_drum_loop_moves_the_makeup_less_than_1_db() {
    for (name, x, params) in pumping_cases().into_iter().take(2) {
        let swing = makeup_swing(&x, &params);
        assert!(swing < 1.0, "{name}: {swing} dB");
    }
}

/// Param ids and values, as [`direct`] takes them.
type Params = Vec<(u32, f64)>;

/// The settled makeup's peak-to-peak (dB) over the last four seconds.
fn makeup_swing(x: &[f32], params: &[(u32, f64)]) -> f32 {
    let (shared, mut state) = direct(params);
    let (_, makeup) = run_direct(&shared, &mut state, x, None);
    let tail = &makeup[makeup.len() - 4 * SR..];
    max_of(tail) - min_of(tail)
}

/// The steady drum loop at the default settings and, 18 dB down, at
/// Threshold -40, Amount 100 %; then, printed only, the loop at full
/// level there (the makeup pinned at its cap) and the sparse drums at
/// full level ([`sparse_cases`] has them where they are asserted).
fn pumping_cases() -> Vec<(&'static str, Vec<f32>, Params)> {
    let heavy = vec![(PARAM_THRESHOLD, -40.0), (PARAM_AMOUNT, 100.0)];
    vec![
        ("drums default", drum_loop(5), vec![]),
        (
            "drums -18 dB at -40/100",
            drum_loop(5).iter().map(|s| 0.125 * s).collect(),
            heavy.clone(),
        ),
        ("drums at -40/100", drum_loop(5), heavy.clone()),
        ("sparse drums default", sparse_drums(10.0), vec![]),
        ("sparse drums -40/100", sparse_drums(10.0), heavy),
    ]
}

/// Sparse drums at the defaults and at Threshold -40, Amount 100 %
/// (there 12 dB down, so the makeup stays under its cap), each with how
/// far its settled level may stand from the input's (dB).
fn sparse_cases() -> [(&'static str, Vec<f32>, Params, f32); 2] {
    [
        ("sparse drums default", sparse_drums(10.0), vec![], 1.0),
        (
            "sparse drums -12 dB at -40/100",
            sparse_drums(10.0).iter().map(|s| 0.25 * s).collect(),
            vec![(PARAM_THRESHOLD, -40.0), (PARAM_AMOUNT, 100.0)],
            1.5,
        ),
    ]
}

/// The settled K-weighted level change (dB) of `x` through a direct run
/// at `params` over the last four seconds, and the makeup's peak-to-peak
/// (dB) there.
fn settled_change_and_swing(x: &[f32], params: &[(u32, f64)]) -> (f32, f32) {
    let (shared, mut state) = direct(params);
    let (out, makeup) = run_direct(&shared, &mut state, x, None);
    let lat = state.latency_samples() as usize;
    let tail = x.len() - 4 * SR..x.len() - lat;
    let change = k_weighted_db(&out, tail.start + lat..tail.end + lat) - k_weighted_db(x, tail);
    let held = &makeup[makeup.len() - 4 * SR..];
    (change, max_of(held) - min_of(held))
}

/// Prints the sparse drums' settled level change and makeup swing:
/// `cargo test --release sparse_drum_numbers -- --ignored --nocapture`.
#[test]
#[ignore]
fn sparse_drum_numbers() {
    for (name, x, params, _) in sparse_cases() {
        let (change, swing) = settled_change_and_swing(&x, &params);
        println!("[sparse] {name}: level {change:+.2} dB, makeup peak-to-peak {swing:.2} dB");
    }
}

/// The silences between the hits keep the makeup where it is, so drums
/// with digital silence between them settle near the input's loudness
/// and the makeup holds still across the hits. At -40/100 they settle
/// about 1.3 dB over: each hit's reduction falls 20 dB over its decay,
/// and a makeup that matches the power-weighted mean reduction in dB
/// leaves such a hit louder out than in (the law's, not the silences').
#[test]
fn sparse_drums_settle_near_the_input_with_a_steady_makeup() {
    for (name, x, params, tolerance) in sparse_cases() {
        let (change, swing) = settled_change_and_swing(&x, &params);
        assert!(change.abs() <= tolerance, "{name}: level {change:+.2} dB");
        assert!(swing < 1.0, "{name}: makeup peak-to-peak {swing} dB");
    }
}

/// A silence carries the makeup, a reset still restarts it: after a
/// reset the makeup is back at 0 dB and the next run sounds like a fresh
/// one, bit for bit.
#[test]
fn a_reset_still_restarts_the_makeup() {
    let x = sparse_drums(3.0);
    let (shared, mut fresh) = direct(&[]);
    let (want, _) = run_direct(&shared, &mut fresh, &x, None);
    let (shared, mut used) = direct(&[]);
    run_direct(&shared, &mut used, &x, None);
    assert!(used.makeup.makeup_db() > 1.0, "{}", used.makeup.makeup_db());
    used.reset();
    assert_eq!(used.makeup.makeup_db(), 0.0);
    let (got, _) = run_direct(&shared, &mut used, &x, None);
    assert!(got == want);
}
