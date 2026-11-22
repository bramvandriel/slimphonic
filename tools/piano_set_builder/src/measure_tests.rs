use crate::measure::*;
use piano_core::manifest::Decay;
use std::f32::consts::TAU;

const RATE: u32 = 16_000;

/// A 300 Hz tone whose amplitude follows `a*exp(-t/tau1) + (1-a)*exp(-t/tau2)`.
fn two_stage_tone(d: &Decay, secs: f32) -> Vec<f32> {
    (0..(secs * RATE as f32) as usize)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let env = d.a * (-t / d.tau1_secs).exp() + (1.0 - d.a) * (-t / d.tau2_secs).exp();
            0.5 * env * (TAU * 300.0 * t).sin()
        })
        .collect()
}

#[test]
fn a_two_stage_decay_with_known_taus_is_fitted_within_five_percent() {
    let known = Decay {
        a: 0.6,
        tau1_secs: 0.5,
        tau2_secs: 4.0,
    };
    let got = fit_decay(&two_stage_tone(&known, 14.0), RATE, 0).unwrap();
    assert!(
        (got.tau1_secs / known.tau1_secs - 1.0).abs() < 0.05,
        "tau1 {got:?}"
    );
    assert!(
        (got.tau2_secs / known.tau2_secs - 1.0).abs() < 0.05,
        "tau2 {got:?}"
    );
    assert!((got.a - known.a).abs() < 0.05, "a {got:?}");
}

#[test]
fn a_silent_note_has_no_decay_to_fit() {
    let err = fit_decay(&vec![0.0; RATE as usize], RATE, 0).unwrap_err();
    assert!(err.contains("silent"), "{err}");
}

#[test]
fn the_decay_level_is_one_at_the_strike_and_falls() {
    let d = Decay {
        a: 0.5,
        tau1_secs: 0.2,
        tau2_secs: 2.0,
    };
    assert!((decay_level(&d, 0.0) - 1.0).abs() < 1e-6);
    assert!(decay_level(&d, 1.0) < decay_level(&d, 0.5));
}

#[test]
fn peak_normalisation_lands_at_minus_one_dbfs_and_the_gain_restores_the_level() {
    let original: Vec<f32> = (0..4_000)
        .map(|i| 0.031 * (TAU * 440.0 * i as f32 / RATE as f32).sin())
        .collect();
    let mut audio = original.clone();
    let gain = normalise_peak(&mut audio).unwrap();
    let peak = audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        (decibel::gain_to_db(peak) + 1.0).abs() < 0.05,
        "peak {peak}"
    );
    let restored = audio.iter().fold(0.0f32, |m, s| m.max((s * gain).abs()));
    let before = original.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!((decibel::gain_to_db(restored / before)).abs() < 0.05);
}

#[test]
fn a_silent_file_cannot_be_normalised() {
    assert!(normalise_peak(&mut [0.0; 64]).is_err());
}

fn tone(midi: u8, cents: f32, secs: f32) -> Vec<f32> {
    let hz = 440.0 * 2f32.powf((midi as f32 - 69.0 + cents / 100.0) / 12.0);
    (0..(secs * RATE as f32) as usize)
        .map(|i| {
            let ph = TAU * hz * i as f32 / RATE as f32;
            0.4 * ph.sin() + 0.2 * (2.0 * ph).sin()
        })
        .collect()
}

#[test]
fn a_tone_detuned_by_seven_cents_reads_within_one_cent() {
    match root_cents(&tone(60, 7.0, 3.0), RATE, 60) {
        Cents::Measured(c) => assert!((c - 7.0).abs() < 1.0, "read {c}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn below_a2_the_tuning_is_not_stored_but_the_reading_is_kept_for_the_log() {
    match root_cents(&tone(40, 7.0, 3.0), RATE, 40) {
        Cents::Unmeasured(Some(c)) => assert!((c - 7.0).abs() < 1.0, "read {c}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn noise_has_no_tuning() {
    let mut x = 12_345u32;
    let noise: Vec<f32> = (0..RATE as usize * 3)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        })
        .collect();
    assert!(matches!(root_cents(&noise, RATE, 60), Cents::Unmeasured(_)));
}
