//! B2 "Sample rate": a note read at a ratio above 1 through the cubic interpolator. The top
//! root a semitone up on a 44.1 kHz host from a 48 kHz file is the worst case the grand has.

use crate::manifest::LoopPoints;
use crate::test_support::{render, write_set, SampleSpec};
use crate::{Caps, Engine, SoundSet};

const FILE_RATE: u32 = 48_000;
const HOST_RATE: u32 = 44_100;
/// Where the recorded note's own content stops.
const BAND_EDGE_HZ: f64 = 16_000.0;
const FFT_SIZE: usize = 1 << 15;
/// A top-register note: every 4.2 kHz up to the band edge, falling as 1/n. Whole cycles in
/// the loop, so the seam is silent.
const NOTE: [(f64, f64); 4] = [
    (4_200.0, 1.0),
    (8_400.0, 0.5),
    (12_600.0, 0.25),
    (16_800.0, 0.125),
];

/// The left channel of the top root's note, a semitone up on the 44.1 kHz host.
fn render_top_root(partials: &[(f64, f64)]) -> Vec<f32> {
    let frames = FILE_RATE as usize;
    let audio: Vec<f32> = (0..frames)
        .map(|i| {
            let t = i as f64 / f64::from(FILE_RATE);
            partials
                .iter()
                .map(|&(hz, a)| 0.1 * a * (std::f64::consts::TAU * hz * t).sin())
                .sum::<f64>() as f32
        })
        .collect();
    let dir = test_tmp::TestDir::new("piano-alias");
    let loop_points = Some(LoopPoints {
        start: 4_800,
        end: frames as u64,
        seam_mismatch: 0.0,
    });
    write_set(
        dir.path(),
        FILE_RATE,
        1,
        vec![vec![SampleSpec {
            file: "top.wav",
            audio,
            loop_points,
        }]],
    );
    let set = std::sync::Arc::new(SoundSet::load(dir.path()).expect("loads"));
    let mut engine = Engine::new(set, Caps::default(), f64::from(HOST_RATE));
    engine.note_on(41, 127.0, 0);
    render(&mut engine, 2_000);
    render(&mut engine, FFT_SIZE).0
}

/// Hann-windowed power per bin of `x`, up to Nyquist.
fn power_spectrum(x: &[f32]) -> Vec<f64> {
    let n = x.len();
    let (mut re, mut im): (Vec<f32>, Vec<f32>) = x
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
            (s * w, 0.0)
        })
        .unzip();
    fft::fft_in_place(&mut re, &mut im);
    (0..n / 2)
        .map(|k| f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2))
        .collect()
}

const BIN_HZ: f64 = HOST_RATE as f64 / FFT_SIZE as f64;

/// Power below the band edge, minus the bins within 6 of a line of `partials` (each one
/// semitone up: a note's frequencies scale by its pitch ratio alone, the rates only change
/// how it is read), in dB re `note_power`.
fn below_the_band_edge_db(power: &[f64], partials: &[(f64, f64)], note_power: f64) -> f64 {
    let pitch = 2f64.powf(1.0 / 12.0);
    let near_a_line = |k: usize| {
        partials
            .iter()
            .any(|&(hz, _)| (k as f64 * BIN_HZ - hz * pitch).abs() < 6.0 * BIN_HZ)
    };
    let sum: f64 = (0..power.len())
        .filter(|&k| k as f64 * BIN_HZ < BAND_EDGE_HZ && !near_a_line(k))
        .map(|k| power[k])
        .sum();
    10.0 * (sum / note_power).log10()
}

#[test]
fn content_past_the_hosts_nyquist_folds_less_than_minus_60_db_below_the_band_edge() {
    let note_power: f64 = power_spectrum(&render_top_root(&NOTE)).iter().sum();
    // A faint partial (-34 dB re the fundamental) above 22.05 kHz: it folds to 19.2 kHz, and
    // what of it lands inside the band must be -60 dB re the note.
    let air = [(23_000.0, 0.02)];
    let folded = below_the_band_edge_db(&power_spectrum(&render_top_root(&air)), &[], note_power);
    assert!(folded <= -60.0, "{folded:.1} dB re the note");
}

#[test]
fn the_cubic_images_of_a_bright_top_root_stay_below_minus_25_db() {
    // The plan wanted -60 dB for all of this; a cubic read of content at a third of the
    // file's rate does not reach it (E2a decisions): this pins what it does reach.
    let power = power_spectrum(&render_top_root(&NOTE));
    let note_power: f64 = power.iter().sum();
    let images = below_the_band_edge_db(&power, &NOTE, note_power);
    assert!(images <= -25.0, "{images:.1} dB re the note");
}
