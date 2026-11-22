use crate::loops::*;
use crate::measure::{decay_level, fit_decay};
use piano_core::manifest::LoopPoints;
use std::f32::consts::TAU;

const RATE: u32 = 16_000;
const PRE: usize = 32;

fn secs(n: f32) -> usize {
    (n * RATE as f32) as usize
}

/// Three partials of a 220.5 Hz note (a period that is not a whole number of samples).
fn periodic(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let ph = TAU * 220.5 * i as f32 / RATE as f32;
            0.3 * ph.sin() + 0.2 * (2.0 * ph + 0.4).sin() + 0.1 * (3.0 * ph + 1.1).sin()
        })
        .collect()
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn a_periodic_tail_gives_a_loop_whose_seam_jump_is_no_more_than_the_signals_largest_step() {
    let x = periodic(secs(4.0));
    let lp = find_loop(&x, RATE, PRE, 57).unwrap();
    let (s, e) = (lp.start as usize, lp.end as usize);
    assert!(e <= x.len() && s >= PRE);
    let jump = (x[s] - x[e - 1]).abs();
    assert!(jump <= largest_step(&x), "jump {jump}");
    let len = (e - s) as f32 / RATE as f32;
    assert!((0.5..=2.0).contains(&len), "loop of {len} s");
}

#[test]
fn a_two_partial_tone_beating_at_one_hertz_gets_a_loop_of_at_least_one_second() {
    let x: Vec<f32> = (0..secs(5.0))
        .map(|i| {
            let t = i as f32 / RATE as f32;
            0.25 * (TAU * 220.0 * t).sin() + 0.25 * (TAU * 221.0 * t).sin()
        })
        .collect();
    let lp = find_loop(&x, RATE, PRE, 57).unwrap();
    let len = (lp.end - lp.start) as f32 / RATE as f32;
    assert!(len >= 0.99, "loop of {len} s");
}

#[test]
fn a_note_too_short_for_a_loop_is_reported_as_short() {
    let err = find_loop(&periodic(secs(0.2)), RATE, PRE, 57).unwrap_err();
    assert!(err.contains("short"), "{err}");
}

#[test]
fn a_noisy_note_is_reported_as_noisy_instead_of_given_a_bad_loop() {
    let mut s = 99u32;
    let noise: Vec<f32> = (0..secs(4.0))
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 - 0.5
        })
        .collect();
    let err = find_loop(&noise, RATE, PRE, 57).unwrap_err();
    assert!(err.contains("noisy"), "{err}");
}

fn rms_db(x: &[f32]) -> f32 {
    let mean = x.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / x.len() as f64;
    (10.0 * mean.log10()) as f32
}

#[test]
fn a_tone_decaying_six_db_a_second_looped_for_ten_seconds_has_no_ripple_once_the_decay_is_divided_out(
) {
    let decaying = |frames: usize| -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i.saturating_sub(PRE) as f32 / RATE as f32;
                let env = if i < PRE {
                    0.0
                } else {
                    10f32.powf(-6.0 * t / 20.0)
                };
                0.5 * env * (TAU * 440.0 * t).sin()
            })
            .collect()
    };
    let full = decaying(secs(14.0));
    let decay = fit_decay(&full[PRE..], RATE, 0).unwrap();
    let mut kept = decaying(secs(4.0));
    let lp = find_loop(&kept, RATE, PRE, 69).unwrap();
    flatten(&mut kept, 1, RATE, PRE, lp, &decay);
    // Play 10 s: the file up to the loop's end, then the loop over and over.
    let (s, e) = (lp.start as usize, lp.end as usize);
    let mut played = Vec::new();
    while played.len() < secs(10.0) {
        let n = played.len();
        played.push(if n < e {
            kept[n]
        } else {
            kept[s + (n - s) % (e - s)]
        });
    }
    let t_start = (s - PRE) as f32 / RATE as f32;
    let divided: Vec<f32> = played
        .iter()
        .enumerate()
        .skip(s)
        .map(|(n, v)| {
            let t = (n - PRE) as f32 / RATE as f32;
            // What the engine plays is the span times the ratio; divided out, the span is left.
            let ratio = decay_level(&decay, t) / decay_level(&decay, t_start);
            v * ratio / ratio
        })
        .collect();
    let window = secs(0.05);
    let levels: Vec<f32> = divided.chunks_exact(window).map(rms_db).collect();
    let (lo, hi) = levels
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    assert!(hi - lo <= 0.5, "ripple {} dB", hi - lo);
}

#[test]
fn flattening_leaves_the_audio_before_the_loop_untouched() {
    let mut x = periodic(secs(3.0));
    let before = x.clone();
    let lp = LoopPoints {
        start: secs(1.0) as u64,
        end: secs(2.0) as u64,
        seam_mismatch: 0.0,
    };
    let decay = piano_core::manifest::Decay {
        a: 0.5,
        tau1_secs: 0.5,
        tau2_secs: 3.0,
        from_strike: false,
    };
    flatten(&mut x, 1, RATE, PRE, lp, &decay);
    assert_eq!(x[..secs(1.0)], before[..secs(1.0)]);
    assert_ne!(x[secs(1.5)], before[secs(1.5)]);
}

#[test]
fn a_clean_periodic_tail_stores_a_seam_mismatch_near_zero() {
    let lp = find_loop(&periodic(secs(4.0)), RATE, PRE, 57).unwrap();
    assert!(lp.seam_mismatch < 0.1, "{}", lp.seam_mismatch);
}

#[test]
fn a_tone_whose_best_seam_fails_the_zero_crossing_snap_still_gets_its_unsnapped_loop_and_its_mismatch(
) {
    // A 3.5 kHz tone under so much noise that the best lag passes (1.10 or less) but every
    // snapped seam of it fails; the seed is fixed, so the case is.
    let mut s = 5u32;
    let x: Vec<f32> = (0..secs(3.0))
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let ph = TAU * 3500.0 * i as f32 / RATE as f32;
            0.3 * ph.sin() + 3.22 * 0.3 * (s as f32 / u32::MAX as f32 - 0.5)
        })
        .collect();
    let lp = find_loop(&x, RATE, PRE, 105).unwrap();
    assert_eq!(lp.end as usize, x.len(), "the unsnapped seam ends the file");
    assert!(
        (0.9..=1.1).contains(&lp.seam_mismatch),
        "{}",
        lp.seam_mismatch
    );
}
