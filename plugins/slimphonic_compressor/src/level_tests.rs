//! What the knobs do to the level: the makeup keeps it put, the
//! sidechain ducks, Character sets the knee, link and detector.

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

/// Sweeping Amount and Threshold, the settled loudness stays where the
/// input's is: within 0.5 dB on noise and a sine, 1 dB on drums. Levels
/// keep the reduction under the makeup's 18 dB cap: pink noise and the
/// sine at about -20 dBFS RMS, the drums 12 dB down.
#[test]
fn the_level_stays_put_across_amount_and_threshold() {
    for (name, x, tolerance) in &level_signals() {
        for threshold in [-40.0, -25.0, -10.0] {
            for amount in [0.0, 25.0, 50.0, 75.0, 100.0] {
                let change = settled_level_change(
                    x,
                    &[(PARAM_THRESHOLD, threshold), (PARAM_AMOUNT, amount)],
                );
                assert!(
                    change.abs() <= *tolerance,
                    "{name} at {threshold} dB, {amount} %: {change:+.2} dB"
                );
            }
        }
    }
}

/// [`the_level_stays_put_across_amount_and_threshold`]'s signals and
/// tolerances.
fn level_signals() -> [(&'static str, Vec<f32>, f32); 3] {
    let secs = 8.0;
    let drums: Vec<f32> = drum_loop(4).iter().map(|s| 0.25 * s).collect();
    [
        ("pink", pink_noise(0.1, secs), 0.5),
        ("sine", sine(0.14, 1000.0, secs), 0.5),
        ("drums", drums, 1.0),
    ]
}

/// Prints the settled level change per signal, Threshold and Amount:
/// `cargo test --release level_numbers -- --ignored --nocapture`.
#[test]
#[ignore]
fn level_numbers() {
    for (name, x, _) in &level_signals() {
        for threshold in [-40.0, -25.0, -10.0] {
            let changes: Vec<f32> = [0.0, 25.0, 50.0, 75.0, 100.0]
                .map(|amount| {
                    settled_level_change(x, &[(PARAM_THRESHOLD, threshold), (PARAM_AMOUNT, amount)])
                })
                .to_vec();
            println!(
                "[level] {name} at {threshold} dB, Amount 0/25/50/75/100 %: {changes:+.2?} dB"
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
/// gets quieter where the makeup would have matched it.
#[test]
fn sidechain_on_never_adds_makeup() {
    let x = sine(0.5, 440.0, 4.0);
    let on = settled_level_change(&x, &[(PARAM_SIDECHAIN, 1.0)]);
    let off = settled_level_change(&x, &[]);
    assert!(on < -2.0, "{on}");
    assert!(off.abs() < 0.5, "{off}");
}

#[test]
fn character_sets_the_knee_link_and_detector_window() {
    for (character, knee, link) in [(0.0, 12.0, 1.0), (1.0, 3.0, 0.5)] {
        let (_, state) = direct(&[(PARAM_CHARACTER, character)]);
        assert_eq!(state.processor.computer.knee_db, knee);
        assert_eq!(state.processor.computer.knee, dynamics_core::Knee::Upper);
        assert_eq!(state.processor.stereo_link, link);
    }
    // The 1 ms window reads a step up sooner than the 5 ms one: 2 ms
    // after a quiet tone jumps by 20 dB reaches the detector (9 ms behind
    // the input once started), Punchy reduces further.
    let mut x = sine(0.05, 1000.0, 0.5);
    x.extend(sine(0.5, 1000.0, 0.011));
    let reduction = |character: f64| {
        let (shared, mut state) = direct(&[(PARAM_CHARACTER, character), (PARAM_ATTACK, 0.1)]);
        let mix = shared.params[PARAM_MIX as usize].get() / 100.0;
        x.iter()
            .map(|&s| state.frame((s, s), (s, s), mix, false).gain_reduction_db)
            .last()
            .unwrap()
    };
    assert!(reduction(1.0) < reduction(0.0) - 1.0);
}

/// Smooth links the channels fully, Punchy halfway: a loud left channel
/// pulls the quiet right one down all the way, or part of it.
#[test]
fn character_links_the_channels_fully_or_halfway() {
    let left = sine(0.9, 1000.0, 0.5);
    let right = sine(0.01, 1000.0, 0.5);
    let gains = |character: f64| {
        let (_, mut state) = direct(&[(PARAM_CHARACTER, character)]);
        let mut last = (0.0, 0.0);
        for (&l, &r) in left.iter().zip(&right) {
            let (gl, gr) = state.detect(l, r);
            last = (gl.gain_db, gr.gain_db);
        }
        last
    };
    let (l, r) = gains(0.0);
    assert_eq!(l, r);
    let (l, r) = gains(1.0);
    assert!(l < r - 1.0 && r < -1.0, "{l} {r}");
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

#[test]
fn the_param_texts_read_as_the_panel_shows_them() {
    let text = |id, v| Shared::value_to_text(id, v).unwrap();
    assert_eq!(text(PARAM_AMOUNT, 50.0), "50 % ~1.9:1");
    assert_eq!(text(PARAM_AMOUNT, 100.0), "100 % ~20.0:1");
    assert_eq!(text(PARAM_CHARACTER, 0.0), "Smooth");
    assert_eq!(text(PARAM_CHARACTER, 1.0), "Punchy");
    assert_eq!(PARAM_SPECS[PARAM_SIDECHAIN as usize].name, "Sidechain");
    assert_eq!(PARAM_SPECS[PARAM_IGNORE_BASS as usize].name, "Ignore Bass");
}
