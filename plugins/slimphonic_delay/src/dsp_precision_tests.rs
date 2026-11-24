//! How far the feedback clip's ADAA output sits from the exact divided difference of
//! `ln(cosh(g x)) / g²`, computed in f64: the rounding noise its quotient adds to a repeat.

use super::dsp::{soft_clip, FeedbackClip};
use std::f64::consts::{LN_2, TAU};

fn ln_cosh_exact(v: f64) -> f64 {
    let a = v.abs();
    if a < 4.0 {
        let s = (0.5 * a).sinh();
        (2.0 * s * s).ln_1p()
    } else {
        a + (-2.0 * a).exp().ln_1p() - LN_2
    }
}

/// The pre-gain the clip uses at `drive`: 1 at 0, 3 at 1.
fn gain(drive: f32) -> f64 {
    f64::from(1.0 + drive * 2.0)
}

fn exact_quotient(x: f64, p: f64, g: f64) -> f64 {
    if x == p {
        (g * x).tanh() / g
    } else {
        (ln_cosh_exact(g * x) - ln_cosh_exact(g * p)) / (g * g * (x - p))
    }
}

struct Stats {
    rms_db: f64,
    max_db: f64,
    /// Share of samples inside the old fallback gap (`g * delta` at or under 1e-4).
    near_equal_share: f64,
}

fn measure(drive: f32, signal: &[f32]) -> Stats {
    let g = gain(drive);
    let mut clip = FeedbackClip::default();
    let peak = signal
        .iter()
        .fold(0.0f64, |m, &x| m.max(f64::from(x).abs()));
    let (mut sum_sq, mut max, mut near, mut p) = (0.0f64, 0.0f64, 0usize, None);
    for &x in signal {
        let y = f64::from(clip.process(x, drive));
        let want = match p {
            Some(p) => exact_quotient(f64::from(x), p, g),
            None => (g * f64::from(x)).tanh() / g,
        };
        if p.is_some_and(|p| g * (f64::from(x) - p).abs() <= 1e-4) {
            near += 1;
        }
        let e = (y - want).abs();
        sum_sq += e * e;
        max = max.max(e);
        p = Some(f64::from(x));
    }
    let db = |e: f64| 20.0 * (e.max(1e-30) / peak).log10();
    Stats {
        rms_db: db((sum_sq / signal.len() as f64).sqrt()),
        max_db: db(max),
        near_equal_share: near as f64 / signal.len() as f64,
    }
}

fn sine(hz: f64, rate: f64, amplitude: f64) -> Vec<f32> {
    (0..rate as usize)
        .map(|n| (amplitude * (TAU * hz * n as f64 / rate).sin()) as f32)
        .collect()
}

fn noise(dbfs: f64, len: usize) -> Vec<f32> {
    let amplitude = 10f64.powf(dbfs / 20.0) * 3f64.sqrt();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) as f32 * amplitude as f32
        })
        .collect()
}

/// Loud cases at or below -110 dB re the signal's peak, the quiet repeat at or below -100 dB.
#[test]
fn the_feedback_clip_matches_the_exact_quotient_at_every_drive_and_level() {
    let cases: [(&str, Vec<f32>, bool); 6] = [
        ("sine 50 Hz full scale, 48 kHz", sine(50.0, 48e3, 1.0), true),
        (
            "sine 50 Hz full scale, 192 kHz",
            sine(50.0, 192e3, 1.0),
            true,
        ),
        ("noise -12 dBFS", noise(-12.0, 96_000), true),
        ("sine 1 kHz at -40 dBFS", sine(1000.0, 48e3, 0.01), false),
        ("sine 1 kHz at -60 dBFS", sine(1000.0, 48e3, 0.001), false),
        (
            "sine 1 kHz at -40 dBFS, 192 kHz",
            sine(1000.0, 192e3, 0.01),
            false,
        ),
    ];
    let mut misses = Vec::new();
    for drive in [0.25f32, 0.5, 1.0] {
        for (case, signal, loud) in &cases {
            let s = measure(drive, signal);
            println!(
                "drive {drive:4} {case:34} rms {:7.1} dB  max {:7.1} dB  near-equal {:5.2}%",
                s.rms_db,
                s.max_db,
                s.near_equal_share * 100.0
            );
            let bound = if *loud { -110.0 } else { -100.0 };
            if s.max_db > bound {
                misses.push(format!("drive {drive}, {case}: {} dB", s.max_db));
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}

/// A moving Drive differences both samples with the current curve, so the output stays between
/// the two curves' values over the segment: a stale antiderivative would spike by about
/// 0.05 / (gap of 3e-3).
#[test]
fn a_drive_change_between_two_samples_makes_no_spike() {
    let signal = sine(50.0, 48e3, 0.9);
    let mut clip = FeedbackClip::default();
    for (n, &x) in signal.iter().enumerate().take(2400) {
        let drive = if n < 1200 { 0.2 } else { 1.0 };
        let y = clip.process(x, drive);
        if n >= 1200 {
            let p = signal[n - 1];
            let values = (0..=16).flat_map(|k| {
                let t = p + (x - p) * k as f32 / 16.0;
                [soft_clip(t, 0.2), soft_clip(t, 1.0)]
            });
            let lo = values.clone().fold(f32::MAX, f32::min);
            let hi = values.fold(f32::MIN, f32::max);
            assert!(
                y >= lo - 1e-4 && y <= hi + 1e-4,
                "sample {n}: {y} outside {lo}..{hi}"
            );
        }
    }
}
