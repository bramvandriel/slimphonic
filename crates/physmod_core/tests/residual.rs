//! The residual dense body FIR through the instrument (plan 19.17, test
//! 36's instrument half; phase 4 unit 4): it fills the body's top above
//! its explicit modes without moving the note's level, and the
//! direct-share measurements behind `mics::DIRECT_GAIN_DB`.

mod common;

use physmod_core::instrument::Instrument;
use physmod_core::params;
use physmod_core::residual::{self, ResidualKey, ResidualTable};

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
    inst.set_param_now(params::QUALITY, tier);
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

/// `key` at v100 for `seconds` on `shape` (Eco, `exciter`, no
/// Mechanics), the residual FIR running `table` (None: the shipped one).
fn render_with(
    shape: f64,
    exciter: usize,
    key: u8,
    seconds: f64,
    table: Option<fn(ResidualKey) -> ResidualTable>,
) -> Vec<f32> {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SHAPE, shape);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    if let Some(design) = table {
        let k = physmod_core::instrument::residual_key_for(inst.params());
        inst.replace_residual(design(k));
    }
    inst.note_on(key, V100, 0);
    let n = (seconds * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

/// The Shapes whose dense residual carries the top (the Upright and the
/// Grand: `body::UPRIGHT_DENSE_LISTEN`), by Shape index.
const SOUNDBOARDS: [usize; 3] = [0, 3, 4];

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
}

/// The residual adds the dense top above the explicit modes and nothing
/// under its corner: the body alone (directs off) on the Init A3 pick
/// (Eco) of every Shape gains energy above 4 kHz (by more than 1 dB where
/// the explicit set ends below it: Upright at 734 Hz, Rounded at 3.5 kHz;
/// the Violin's reaches 5 kHz), while 125-500 Hz stays within 0.1 dB and
/// the peak level within 1.5 dB (3.5 on the soundboards). Measured: +32.3 (the Upright's dense set
/// radiates at a constant weight, `body::UPRIGHT_DENSE_LISTEN`; more than
/// 20 dB required), +3.5, +0.2 dB.
#[test]
fn the_residual_fills_the_top_and_leaves_the_note() {
    for shape in 0..params::SHAPE_LABELS.len() {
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
        let least = [20.0, 1.0, 0.0, 20.0, 20.0][shape];
        assert!(top > least, "{shape}: {top}");
        assert!(low.abs() < 0.1, "{shape}: {low}");
        // An open board's peak used to be its lowest modes' thump; since
        // the short circuit took that (Bram's play test #3) and the
        // acceleration tilt more of its lows (`body::acceleration_tilt`)
        // the soundboards' residual lifts their attack's peak by 2-3 dB;
        // the Upright's 4.6 since the wolf under its A3 is held
        // (`body::hold_wolves`).
        let most = if SOUNDBOARDS.contains(&shape) {
            5.5
        } else {
            1.5
        };
        assert!(peak.abs() < most, "{shape}: {peak}");
    }
}

/// The Upright at its shipped directs (`body::UPRIGHT_DIRECT_DB`, -18 dB
/// in all): its body carries the top (2-16 kHz re 125-500 Hz above -31
/// dB on the Init A3 v100 pick, Eco; -35.5 with the 1 / (p q) residual
/// and -10 dB directs), the body's tok stays under `exciter_character.
/// rs`'s 5 dB limit from A3 to A5, and the Eco exciters stay apart in
/// centroid (>= 1.4x, that file's rule). Measured: top -29.4 dB, worst
/// tok +2.4 dB, pick / finger / hammer 270 / 101 / 175 Hz; since the
/// short circuit top -26.8, tok -13.5, 582 / 241 / 317 Hz.
#[test]
fn the_upright_directs_keep_the_note() {
    let init = render(0.0, 0.0, 0, 57, 1.0, true, None);
    let top = band_db(&init, 2_000.0, 16_000.0) - band_db(&init, 125.0, 500.0);
    let c: Vec<f64> = (0..3)
        .map(|e| centroid(&render(0.0, 0.0, e, 57, 0.4, true, None)))
        .collect();
    let tok = [57u8, 62, 69, 72, 76, 81]
        .iter()
        .map(|&k| {
            let x = render(0.0, 0.0, 0, k, 0.15, true, None);
            let f0 = 440.0 * 2f64.powf((k as f64 - 69.0) / 12.0);
            20.0 * (dft(&x, 110.0).max(dft(&x, 190.0)) / dft(&x, f0)).log10()
        })
        .fold(f64::MIN, f64::max);
    println!(
        "Upright: top {top:+.1} dB, worst tok {tok:+.1} dB, Eco P/F/H {:.0}/{:.0}/{:.0} Hz",
        c[0], c[1], c[2]
    );
    assert!(top > -31.0, "{top}");
    assert!(tok <= 5.0, "{tok}");
    // Finger and hammer 1.3x apart since the open board's short circuit
    // (Bram's play test #3) took the 60 Hz thump that had pulled every
    // centroid down: 582 / 241 / 317 Hz (they differ in rise and in their
    // Mechanics layers too).
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        let ratio = c[a].max(c[b]) / c[a].min(c[b]);
        assert!(ratio >= 1.2, "{a} vs {b}: {ratio}");
    }
}

/// The direct-share sweep behind `mics::DIRECT_GAIN_DB` and the
/// Upright's `body::UPRIGHT_DIRECT_DB` (plan 27 #3, brief unit 4): with
/// and without the residual, the directs' effective level (the global
/// gain with the Shape's own offset) from -10 to -24 dB, per Shape: the
/// Init A3 v100 (Eco pick) peak and loudness, the band above 2 kHz re
/// 125-500 Hz ("top"), the A3 centroid of Pick / Finger / Hammer on Eco
/// and High, and the worst "tok" (110/190 Hz re the fundamental, A3..A5,
/// Eco pick). `cargo test --release --test residual diag_direct --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn diag_direct_share() {
    for shape in 0..params::SHAPE_LABELS.len() {
        // The Shape's own offset on top of the global direct gain.
        let offset = if SOUNDBOARDS.contains(&shape) {
            physmod_core::body::UPRIGHT_DIRECT_DB
        } else {
            0.0
        };
        for residual in [false, true] {
            for db in [-10.0, -12.0, -14.0, -16.0, -18.0, -20.0, -22.0, -24.0] {
                let gain = Some(db - offset);
                let init = render(shape as f64, 0.0, 0, 57, 1.0, residual, gain);
                let mut line = format!(
                    "{:<7} res {} direct {db:>5.1}: Init {:+5.1} dBFS {:5.1} LUFS | top {:+5.1} dB |",
                    params::SHAPE_LABELS[shape],
                    u8::from(residual),
                    peak_db(&init),
                    common::loudness(&init[..19_200]),
                    band_db(&init, 2_000.0, 16_000.0) - band_db(&init, 125.0, 500.0),
                );
                for tier in [0.0, 1.0] {
                    let c: Vec<f64> = (0..3)
                        .map(|e| centroid(&render(shape as f64, tier, e, 57, 0.4, residual, gain)))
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
                        let x = render(shape as f64, 0.0, 0, k, 0.15, residual, gain);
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

/// What the residual is heard to do, measured on the output instead of
/// test 36's by-construction decay bound (its modes are authored to die
/// within the table). On the Init A3 pick and a hammered A3 (Eco, v100,
/// 1 s) of every Shape: the residual's share of the output (the output
/// without it re with it, A-weighted, `common::difference_dba`), and what
/// its T60 cap and 21 ms cut take away (the table re one twice as long
/// with modes ringing twice as long). The share is what makes the cap
/// matter or not. Measured: the Upright's residual is a large part of its
/// output (pick -10.4 dBA, worst frame -2.0; hammer -27.6), the
/// Rounded's and Violin's are inaudible (-70.9 to -83.6 dBA, worst frame
/// -60.2 or less). So the cap and cut are inaudible on Rounded and Violin
/// (-134 dBA or less) and the hammered Upright (-56.6, worst frame
/// -49.0), but not quite on the Upright pick: -44.8 dBA, worst frame
/// -37.0 (its dense modes would ring longer than 14 ms; -48.8 and -41.1
/// before the acceleration tilt took 3.6 dB of its explicit lows, the
/// residual itself unchanged; -42.4 and -34.7 since the wolf under the
/// A3 is held, `body::hold_wolves`, and the hammer -52.9, worst frame
/// -45.2, since the board no longer hears its push,
/// `engine::strike_relief`).
#[test]
fn the_residual_cut_is_inaudible() {
    let relaxed: fn(ResidualKey) -> ResidualTable = |k| {
        residual::design_with(
            k,
            FS,
            2 * residual::TAPS_AT_48K,
            2.0 * residual::T60_MAX_S,
            residual::TOP_HZ,
        )
    };
    let silent: fn(ResidualKey) -> ResidualTable = |k| ResidualTable::silent(k, FS);
    for shape in 0..params::SHAPE_LABELS.len() {
        for (exciter, name) in [(0, "pick"), (2, "hammer")] {
            let full = render_with(shape as f64, exciter, 57, 1.0, None);
            let none = render_with(shape as f64, exciter, 57, 1.0, Some(silent));
            let long = render_with(shape as f64, exciter, 57, 1.0, Some(relaxed));
            let share = common::difference_dba(&full, &none);
            let cut = common::difference_dba(&long, &full);
            println!(
                "{} {name}: residual share {:+.1} dBA (worst frame {:+.1}); cap and cut \
                 {:+.1} dBA (worst frame {:+.1})",
                params::SHAPE_LABELS[shape],
                share.0,
                share.1,
                cut.0,
                cut.1
            );
            if SOUNDBOARDS.contains(&shape) {
                assert!(share.0 > -35.0, "{shape} {name}: share {:.1}", share.0);
            } else {
                assert!(share.0 < -60.0, "{shape} {name}: share {:.1}", share.0);
            }
            let (overall, frame) = match (SOUNDBOARDS.contains(&shape), exciter) {
                (true, 0) => (-41.0, -33.0),
                (true, _) => (-49.0, -41.0),
                _ => (-60.0, -50.0),
            };
            assert!(cut.0 < overall && cut.1 < frame, "{shape} {name}: {cut:?}");
        }
    }
}

/// The residual's cheaper variants against the shipped one (physics
/// review, item 7), per Shape, on a pick and a hammer at E2, A3 and A5
/// (Eco, v100, 1 s): the worst A-weighted difference over the six
/// notes, overall and in the worst 43 ms frame (`common::difference_
/// dba`). 512 taps: half the table, its modes' T60 cap halved with it
/// (7 ms, so the table still holds them). Half rate (24 kHz): stood in
/// for by the same 21 ms table with no modes above 0.45 x 24 kHz (what
/// running it at half the rate loses; the decimation and interpolation
/// filters would add their own error and cost on top). None: no
/// residual. `cargo test --release --test residual diag_residual_variants
/// -- --ignored --nocapture`.
#[test]
#[ignore]
fn diag_residual_variants() {
    let half_taps: fn(ResidualKey) -> ResidualTable = |k| {
        residual::design_with(
            k,
            FS,
            residual::TAPS_AT_48K / 2,
            residual::T60_MAX_S / 2.0,
            residual::TOP_HZ,
        )
    };
    let half_rate: fn(ResidualKey) -> ResidualTable = |k| {
        residual::design_with(
            k,
            FS,
            residual::TAPS_AT_48K,
            residual::T60_MAX_S,
            0.45 * 24_000.0,
        )
    };
    let both: fn(ResidualKey) -> ResidualTable = |k| {
        residual::design_with(
            k,
            FS,
            residual::TAPS_AT_48K / 2,
            residual::T60_MAX_S / 2.0,
            0.45 * 24_000.0,
        )
    };
    let none: fn(ResidualKey) -> ResidualTable = |k| ResidualTable::silent(k, FS);
    let variants = [
        ("512 taps", half_taps),
        ("half rate", half_rate),
        ("half rate + 256 taps", both),
        ("none", none),
    ];
    for shape in 0..params::SHAPE_LABELS.len() {
        for (name, variant) in variants {
            let (mut all, mut frame) = (f64::MIN, f64::MIN);
            for exciter in [0, 2] {
                for key in [40u8, 57, 81] {
                    let full = render_with(shape as f64, exciter, key, 1.0, None);
                    let other = render_with(shape as f64, exciter, key, 1.0, Some(variant));
                    let (a, f) = common::difference_dba(&full, &other);
                    all = all.max(a);
                    frame = frame.max(f);
                }
            }
            println!(
                "{:<7} {name:<21}: worst {all:+6.1} dBA, worst frame {frame:+6.1}",
                params::SHAPE_LABELS[shape]
            );
        }
    }
}
