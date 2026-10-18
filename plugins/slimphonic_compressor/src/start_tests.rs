//! The first moments out of silence and the lookahead, through the real
//! C ABI: how far the output's peaks stand above the same moment of a
//! settled run.

use super::test_util::*;
use super::*;

/// The Attack knob settings the start is checked across (ms).
const ATTACKS_MS: [f64; 4] = [1.0, 10.0, 30.0, 100.0];

/// Prints the start table: `cargo test --release start_numbers --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn start_numbers() {
    for (amount, attack) in AMOUNTS.into_iter().flat_map(|a| ATTACKS_MS.map(|t| (a, t))) {
        let params = [(PARAM_ATTACK, attack), (PARAM_AMOUNT, amount)];
        let p = plugin(&params);
        let out = render(&p, &sine(1.0, 1000.0, 2.0));
        let ex = excess_over_steady(&out, latency(&p), SR, 50);
        println!("[start] {amount} % attack {attack} ms sine 0-50 ms over steady: {ex:+.2?} dB");
        for (name, x) in [("drums", drum_loop(3)), ("drums+bass", drums_and_bass(3))] {
            let p = plugin(&params);
            let out = render(&p, &x);
            let lat = latency(&p);
            let ex = excess_over_steady(&out, lat, 2 * SR, 50);
            println!(
                "[start] {amount} % attack {attack} ms {name} 0-50 ms over steady: {ex:+.2?} dB"
            );
            let ex = rms_excess(&out, lat, 2 * SR, 50);
            println!("[start] {amount} % attack {attack} ms {name} RMS 0-50 ms over steady: {ex:+.2?} dB");
        }
    }
}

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

/// The makeup starts on its reading: from 50 ms after a reset on, it is
/// within 1 dB of where it settles.
#[test]
fn the_makeup_is_within_1_db_of_settled_from_50_ms_on() {
    for (name, x) in [
        ("sine", sine(1.0, 1000.0, 6.0)),
        ("drums", drum_loop(3)),
        ("dense", drums_and_bass(3)),
    ] {
        let (shared, mut state) = direct(&[]);
        let (_, makeup) = run_direct(&shared, &mut state, &x, None);
        let settled = makeup[makeup.len() - 1];
        let worst = makeup[50 * MS..]
            .iter()
            .map(|m| (m - settled).abs())
            .fold(0.0f32, f32::max);
        assert!(worst <= 1.0, "{name}: settled {settled} dB, off by {worst}");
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

/// A silence restarts the gain path and carries the makeup: a run that
/// played something else, then paused, then `x`, plays `x` bit for bit
/// like a run reset into it and handed the first run's makeup as it stood
/// at the end of the pause.
#[test]
fn after_a_silence_a_run_matches_a_reset_one_bit_for_bit_but_for_the_carried_makeup() {
    let x = drums_and_bass(3);
    let (shared, mut continuous) = direct(&[]);
    let mut lead_in = sine(0.9, 220.0, 0.5);
    lead_in.extend(std::iter::repeat_n(0.0, SR / 2));
    run_direct(&shared, &mut continuous, &lead_in, None);
    let carried = continuous.makeup;
    assert!(carried.makeup_db() > 1.0, "{}", carried.makeup_db());
    let (b, _) = run_direct(&shared, &mut continuous, &x, None);

    let (shared, mut reset_run) = direct(&[]);
    run_direct(&shared, &mut reset_run, &sine(0.5, 110.0, 0.5), None);
    reset_run.reset();
    reset_run.makeup = carried;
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

/// Prints the punch numbers: the loudest settled drum peak with the
/// 1 ms lookahead, with none, and with the full 10 ms, per attack.
#[test]
#[ignore]
fn punch_numbers() {
    for attack in [10.0, 30.0] {
        let [ours, none, full] = [48, 0, 480].map(|l| max_of(&settled_drum_peaks(attack, l)));
        println!(
            "[punch] attack {attack} ms: settled drum peak {ours:+.2} dBFS (1 ms ahead), \
             {none:+.2} (no lookahead), {full:+.2} (10 ms ahead)"
        );
    }
}

/// How the fast start's attack and length trade a held sine's first
/// moments against a first drum hit's undershoot, per Attack, at the
/// defaults and at Amount 100 %: `cargo test --release fast_start_sweep
/// -- --ignored --nocapture`. The fast start attacks in at most `fast`
/// ms (never slower than the knob) for its first `length` ms. Marks the
/// gentlest pair (the slowest fast attack, then the shortest length)
/// that keeps the sine and the drums at most +1 dB over settled at both.
#[test]
#[ignore]
fn fast_start_sweep() {
    let sine_x = sine(1.0, 1000.0, 2.0);
    let (drums, dense) = (drum_loop(2), drums_and_bass(2));
    let configs: [&[(u32, f64)]; 2] = [&[], &[(PARAM_AMOUNT, 100.0)]];
    for attack in [0.1f32, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0] {
        let mut best: Option<(f32, f32)> = None;
        for fast in [10.0f32, 7.0, 5.0, 4.0, 3.0, 2.0, 1.5, 1.0, 0.5] {
            for length in [2.5f32, 5.0, 7.5, 10.0, 15.0, 20.0, 30.0] {
                let divisor = (attack / fast).max(1.0);
                FAST_START_OVERRIDE.with(|c| c.set(Some((length / 1000.0, divisor))));
                let mut passes = true;
                for (c, config) in configs.iter().enumerate() {
                    let run = |x: &[f32], period: usize| {
                        let mut params = config.to_vec();
                        params.push((PARAM_ATTACK, attack as f64));
                        let p = plugin(&params);
                        excess_over_steady(&render(&p, x), 480, period, 50)
                    };
                    let s = max_of(&run(&sine_x, SR));
                    let a = run(&drums, 2 * SR);
                    let b = run(&dense, 2 * SR);
                    println!(
                        "[sweep] config {c} attack {attack} ms fast {fast} ms for {length} ms: \
                         sine max {s:+.2}, drums min {:+.2} max {:+.2}, dense min {:+.2} max {:+.2}",
                        min_of(&a),
                        max_of(&a),
                        min_of(&b),
                        max_of(&b)
                    );
                    passes &= s <= 1.0 && max_of(&a) <= 1.0 && max_of(&b) <= 1.0;
                }
                if passes && best.is_none() {
                    best = Some((fast, length));
                }
            }
        }
        FAST_START_OVERRIDE.with(|c| c.set(None));
        println!("[sweep] attack {attack} ms gentlest passing (fast ms, length ms): {best:?}");
    }
}
