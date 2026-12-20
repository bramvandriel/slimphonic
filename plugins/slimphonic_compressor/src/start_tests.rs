//! The first moments out of silence and the lookahead, through the real
//! C ABI: how far the output's peaks stand above the same moment of a
//! settled run.

use super::test_util::*;
use super::*;

/// The Attack knob settings the start is checked across (ms).
const ATTACKS_MS: [f64; 4] = [1.0, 10.0, 30.0, 100.0];

/// Amount 50 % (the default) and 100 %.
const AMOUNTS: [f64; 2] = [50.0, 100.0];

#[test]
fn a_sine_out_of_silence_is_never_more_than_1_db_over_steady_at_any_attack() {
    for amount in AMOUNTS {
        for attack in ATTACKS_MS {
            let p = plugin(&[(PARAM_ATTACK, attack), (PARAM_AMOUNT, amount)]);
            let out = render(&p, &sine(1.0, 1000.0, 2.0));
            let excess = excess_over_steady(&out, latency(&p), SR, 50);
            assert!(
                excess.iter().all(|&e| e <= 1.0),
                "{amount} %, {attack} ms: {excess:?}"
            );
        }
    }
}

/// Drums are never louder at the start than settled. The first hit can
/// be softer: the fast start attacks it as if it were held, where a
/// settled run meets each hit with the normal attack.
#[test]
fn drums_out_of_silence_are_never_more_than_1_db_over_steady_at_any_attack() {
    for (amount, attack) in AMOUNTS.into_iter().flat_map(|a| ATTACKS_MS.map(|t| (a, t))) {
        for x in [drum_loop(2), drums_and_bass(2)] {
            let p = plugin(&[(PARAM_ATTACK, attack), (PARAM_AMOUNT, amount)]);
            let out = render(&p, &x);
            let excess = excess_over_steady(&out, latency(&p), 2 * SR, 50);
            assert!(
                excess.iter().all(|&e| e <= 1.0),
                "{amount} %, {attack} ms: {excess:?}"
            );
            let excess = rms_excess(&out, latency(&p), 2 * SR, 50);
            assert!(
                excess.iter().all(|&e| e <= 1.0),
                "{amount} %, {attack} ms RMS: {excess:?}"
            );
        }
    }
}

#[test]
fn a_reset_sounds_like_a_fresh_activate() {
    let x = drums_and_bass(1);
    let fresh = render(&plugin(&[]), &x);
    let used = plugin(&[]);
    render(&used, &sine(0.9, 220.0, 0.5));
    used.reset();
    assert!(render(&used, &x) == fresh);
}

/// A second of silence restarts the gain path: a run that played something else, then
/// paused, then `x`, plays `x` bit for bit like a reset run.
#[test]
fn after_a_second_of_silence_a_run_matches_a_reset_one_bit_for_bit() {
    let x = drums_and_bass(3);
    let (shared, mut continuous) = direct(&[]);
    let mut lead_in = sine(0.9, 220.0, 0.5);
    lead_in.extend(std::iter::repeat_n(0.0, SR));
    run_direct(&shared, &mut continuous, &lead_in, None);
    let (b, _) = run_direct(&shared, &mut continuous, &x, None);

    let (shared, mut reset_run) = direct(&[]);
    run_direct(&shared, &mut reset_run, &sine(0.5, 110.0, 0.5), None);
    reset_run.reset();
    let (a, _) = run_direct(&shared, &mut reset_run, &x, None);
    let bad = a.iter().zip(&b).position(|(p, q)| p != q);
    assert!(bad.is_none(), "first difference at {bad:?}");
}

#[test]
fn the_latency_is_a_constant_10_ms_and_at_mix_0_the_output_is_the_input_delayed() {
    let p = plugin(&[
        (PARAM_THRESHOLD, -40.0),
        (PARAM_AMOUNT, 100.0),
        (PARAM_MIX, 0.0),
    ]);
    let x = drums_and_bass(1);
    let out = render(&p, &x);
    assert_eq!(latency(&p), 480);
    assert!(out[..480].iter().all(|&s| s == 0.0));
    assert!(out[480..] == x[..x.len() - 480]);
    for (id, v) in [
        (PARAM_ATTACK, 0.1),
        (PARAM_KNEE, 0.0),
        (PARAM_SIDECHAIN, 1.0),
    ] {
        p.flush_values(&[(id, v)]);
        render(&p, &x[..4800]);
        assert_eq!((latency(&p), p.restart_requests()), (480, 0));
    }
}

#[test]
fn amount_0_passes_the_input_delayed_bit_for_bit_at_any_knee() {
    for knee in [0.0, 12.0, 24.0] {
        let p = plugin(&[(PARAM_AMOUNT, 0.0), (PARAM_KNEE, knee)]);
        let x = drums_and_bass(1);
        let out = render(&p, &x);
        let bad = out[480..].iter().zip(&x).position(|(a, b)| a != b);
        assert!(bad.is_none(), "{knee}: {bad:?}");
    }
}

/// The settled peaks (dB) of each 10 ms window over bars 2 and 3 of
/// [`drum_loop`] at `attack_ms`, with the detector settling `lookahead`
/// samples ahead of the audio.
fn settled_drum_peaks(attack_ms: f64, lookahead: u32) -> Vec<f32> {
    let (shared, mut state) = direct(&[(PARAM_ATTACK, attack_ms)]);
    state.settled_detector_delay = 480 - lookahead;
    let (out, _) = run_direct(&shared, &mut state, &drum_loop(4), None);
    window_peaks(&out, 2 * SR + 480, 400)
}

/// The detector reads only 1 ms ahead once started, so a slow attack
/// lets a transient through as if there were no lookahead.
#[test]
fn at_a_30_ms_attack_the_settled_drum_peaks_are_within_1_db_of_no_lookahead() {
    let ours = settled_drum_peaks(30.0, 48);
    let none = settled_drum_peaks(30.0, 0);
    let worst = ours
        .iter()
        .zip(&none)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(worst <= 1.0, "{worst}");
}

/// The peak (dB) of each of three 100 ms 1 kHz bursts, `gap_ms` of digital silence between
/// them, through the plugin at `attack_ms`; the host sleeps it for `slept` frames before the
/// third.
fn burst_peaks(attack_ms: f64, gap_ms: usize, slept: i64) -> Vec<f32> {
    let p = plugin(&[
        (PARAM_ATTACK, attack_ms),
        (PARAM_THRESHOLD, -30.0),
        (PARAM_AMOUNT, 100.0),
    ]);
    let period = (100 + gap_ms) * MS;
    let mut x = Vec::new();
    for _ in 0..3 {
        let mut burst = sine(0.9, 1000.0, 0.1);
        burst.resize(period, 0.0);
        x.extend(burst);
    }
    p.set_steady_time(0);
    let mut out = render(&p, &x[..2 * period]);
    p.set_steady_time(slept);
    out.extend(render(&p, &x[2 * period..]));
    (0..3)
        .map(|k| peak_db(&out[latency(&p) + k * period..][..100 * MS]))
        .collect()
}

/// The fast start runs after a reset or a second of silence (a host sleep counts), not between
/// hits closer than that: there the set Attack lets more of the hit through.
#[test]
fn the_fast_start_runs_only_after_a_reset_or_a_second_of_silence() {
    // (gap between hits in ms, frames the host slept before the third hit, fast start runs)
    for (gap_ms, slept, runs) in [(200, 0, false), (1200, 0, true), (200, SR as i64, true)] {
        let [short, long] = [3.0, 100.0].map(|attack| burst_peaks(attack, gap_ms, slept));
        let note = format!("{gap_ms} ms, slept {slept}: {short:?} {long:?}");
        // The first hit after Play is attacked fast whatever the knob says.
        assert!((long[0] - short[0]).abs() < 0.5, "{note}");
        let third = long[2] - short[2];
        assert_eq!(third.abs() < 0.5, runs, "{note}");
        assert!(runs || third > 6.0, "{note}");
    }
}

/// A pause of dither, under the host's own quiet line, counts as the silence it is: a held
/// tone after it starts no louder than settled.
#[test]
fn a_pause_of_dither_arms_the_fast_start_too() {
    // A first tone, so the start from Play is over before the pause.
    let mut x = sine(0.9, 220.0, 0.5);
    x.extend(pink_noise(1e-7, 1.5));
    x.extend(sine(0.9, 220.0, 1.0));
    let p = plugin(&[(PARAM_THRESHOLD, -30.0), (PARAM_AMOUNT, 100.0)]);
    let out = render(&p, &x);
    let onset = latency(&p) + 2 * SR;
    let (first, settled) = (
        window_peaks(&out, onset, 1)[0],
        window_peaks(&out, onset + SR / 2, 1)[0],
    );
    assert!(first - settled <= 1.5, "{first} against {settled}");
}

/// A key that stays silent for a second re-arms the fast start but leaves the gain the
/// playing main signal has built where it is: no step in the reduction.
#[test]
fn a_silent_sidechain_key_leaves_the_reduction_where_it_is() {
    let (_, mut state) = direct(&[
        (PARAM_SIDECHAIN, 1.0),
        (PARAM_THRESHOLD, -30.0),
        (PARAM_AMOUNT, 100.0),
    ]);
    let main = sine(0.9, 220.0, 3.0);
    let mut key = sine(0.9, 220.0, 0.5);
    key.resize(main.len(), 0.0);
    let reduction: Vec<f32> = main
        .iter()
        .zip(&key)
        .map(|(&m, &k)| state.frame((m, m), (k, k)).gain_reduction_db)
        .collect();
    // The key went silent at 0.5 s; a second later the fast start is armed again.
    let around = &reduction[SR * 3 / 2 - 10 * MS..][..60 * MS];
    let step = around
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(step < 0.01, "{step}");
}
