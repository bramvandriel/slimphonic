//! The residual dense body FIR through the instrument (plan 19.17, test
//! 36's instrument half; phase 4 unit 4): it fills the body's top above
//! its explicit modes without moving the note's level, and the
//! direct-share measurements behind `mics::DIRECT_GAIN_DB`.

mod common;

use physmod_core::instrument::Instrument;
use physmod_core::params;
use physmod_core::residual::ResidualTable;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

/// `key` at v100 for `seconds` on `shape` / `tier` / `exciter`; with the
/// residual or a silent table in its place, the directs at `direct_db`
/// (None: the shipped value).
fn render(
    shape: f64,
    tier: f64,
    exciter: usize,
    key: u8,
    seconds: f64,
    residual: bool,
    direct_db: Option<f64>,
) -> Vec<f32> {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SHAPE, shape);
    inst.set_param_now(params::TIER, tier);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    if !residual {
        let key = physmod_core::instrument::residual_key_for(inst.params());
        drop(inst.install_residual(Box::new(ResidualTable::silent(key, FS))));
    }
    if let Some(db) = direct_db {
        inst.set_direct_gain_db(db);
    }
    inst.note_on(key, V100, 0);
    let n = (seconds * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

/// Power spectrum of `x[..n]` (n a power of two), Hann-windowed.
fn power(x: &[f32], n: usize) -> Vec<f64> {
    let mut re: Vec<f32> = x[..n]
        .iter()
        .enumerate()
        .map(|(i, v)| v * (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()))
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    (0..n / 2)
        .map(|k| (re[k] as f64).powi(2) + (im[k] as f64).powi(2))
        .collect()
}

/// Energy (dB, arbitrary reference) of `x`'s first 16384 samples between
/// `lo` and `hi` Hz.
fn band_db(x: &[f32], lo: f64, hi: f64) -> f64 {
    let n = 16_384;
    let p = power(x, n);
    let e: f64 = p
        .iter()
        .enumerate()
        .filter(|(k, _)| (lo..hi).contains(&(*k as f64 * FS / n as f64)))
        .map(|(_, v)| v)
        .sum();
    10.0 * e.max(1e-300).log10()
}

/// Spectral centroid (Hz, magnitude-weighted like `tests/exciter_
/// character.rs`) of the 170 ms after the onset's first 50 ms.
fn centroid(x: &[f32]) -> f64 {
    let start = x.iter().position(|v| v.abs() > 1e-9).unwrap_or(0) + 2_400;
    let n = 8_192;
    let p = power(&x[start..], n);
    let (mut num, mut den) = (0.0, 0.0);
    for (k, v) in p.iter().enumerate().skip(1) {
        let mag = v.sqrt();
        num += k as f64 * FS / n as f64 * mag;
        den += mag;
    }
    num / den
}

/// |DFT| at `f` Hz, rectangular window.
fn dft(x: &[f32], f: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / FS;
    let (mut re, mut im) = (0.0, 0.0);
    for (j, v) in x.iter().enumerate() {
        re += *v as f64 * (w * j as f64).cos();
        im += *v as f64 * (w * j as f64).sin();
    }
    re.hypot(im)
}

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
}

/// The residual adds the dense top above the explicit modes and nothing
/// under its corner: the body alone (directs off) on the Init A3 pick
/// (Eco) of every Shape gains energy above 4 kHz (by more than 1 dB where
/// the explicit set ends below it: Upright at 734 Hz, Rounded at 3.5 kHz;
/// the Violin's reaches 5 kHz), while 125-500 Hz stays within 0.1 dB and
/// the peak level within 0.5 dB. Measured: +3.9, +3.4, +0.2 dB.
#[test]
fn the_residual_fills_the_top_and_leaves_the_note() {
    for shape in 0..3 {
        let with = render(shape as f64, 0.0, 0, 57, 0.5, true, Some(-200.0));
        let without = render(shape as f64, 0.0, 0, 57, 0.5, false, Some(-200.0));
        let top = band_db(&with, 4_000.0, 16_000.0) - band_db(&without, 4_000.0, 16_000.0);
        let mid = band_db(&with, 1_000.0, 4_000.0) - band_db(&without, 1_000.0, 4_000.0);
        let low = band_db(&with, 125.0, 500.0) - band_db(&without, 125.0, 500.0);
        let peak = peak_db(&with) - peak_db(&without);
        println!(
            "{}: residual adds {top:+.1} dB above 4 kHz, {mid:+.1} dB at 1-4 kHz, \
             {low:+.2} dB at 125-500 Hz; peak {peak:+.2} dB",
            params::SHAPE_LABELS[shape]
        );
        assert!(top > if shape < 2 { 1.0 } else { 0.0 }, "{shape}: {top}");
        assert!(low.abs() < 0.1, "{shape}: {low}");
        assert!(peak.abs() < 0.5, "{shape}: {peak}");
    }
}

/// Unit 4's direct-share sweep (plan 27 #3 / brief unit 4): with and
/// without the residual, the directs from -10 dB (shipped) down toward
/// the plan's -18, per Shape: the Init A3 v100 (Eco pick) peak and
/// loudness, the A3 centroid of Pick / Finger / Hammer on Eco and High,
/// the worst "tok" (110/190 Hz re the fundamental, A3..A5, Eco pick) and
/// the band above 2 kHz re 125-500 Hz. `cargo test --release --test
/// residual diag_direct -- --ignored --nocapture`.
#[test]
#[ignore]
fn diag_direct_share() {
    for shape in 0..3 {
        for residual in [false, true] {
            for db in [-10.0, -12.0, -14.0, -16.0, -18.0] {
                let init = render(shape as f64, 0.0, 0, 57, 1.0, residual, Some(db));
                let mut line = format!(
                    "{:<7} res {} direct {db:>5.1}: Init {:+5.1} dBFS {:5.1} LUFS | air {:+5.1} dB |",
                    params::SHAPE_LABELS[shape],
                    u8::from(residual),
                    peak_db(&init),
                    common::loudness(&init[..19_200]),
                    band_db(&init, 2_000.0, 16_000.0) - band_db(&init, 125.0, 500.0),
                );
                for tier in [0.0, 1.0] {
                    let c: Vec<f64> = (0..3)
                        .map(|e| {
                            centroid(&render(shape as f64, tier, e, 57, 0.4, residual, Some(db)))
                        })
                        .collect();
                    line += &format!(
                        " {} P/F/H {:>4.0}/{:>4.0}/{:>4.0} Hz",
                        if tier == 0.0 { "Eco" } else { "High" },
                        c[0],
                        c[1],
                        c[2]
                    );
                }
                let tok = [57u8, 62, 69, 72, 76, 81]
                    .iter()
                    .map(|&k| {
                        let x = render(shape as f64, 0.0, 0, k, 0.15, residual, Some(db));
                        let f0 = 440.0 * 2f64.powf((k as f64 - 69.0) / 12.0);
                        20.0 * (dft(&x, 110.0).max(dft(&x, 190.0)) / dft(&x, f0)).log10()
                    })
                    .fold(f64::MIN, f64::max);
                line += &format!(" | tok {tok:+.1} dB");
                println!("{line}");
            }
        }
    }
}
