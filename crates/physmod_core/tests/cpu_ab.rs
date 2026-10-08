//! CPU units (review phase D): a set of scenarios rendered to
//! `target/live/cpu_<tag>/`, compared between two builds (bit for bit, or
//! as a difference in dB re the render), and timed.
//!
//! ```text
//! SLIMPHONIC_CPU_TAG=before cargo test --release --test cpu_ab \
//!     diag_cpu_render -- --ignored --nocapture
//! (change something)
//! SLIMPHONIC_CPU_TAG=after cargo test --release --test cpu_ab \
//!     diag_cpu_render -- --ignored --nocapture
//! SLIMPHONIC_CPU_FROM=before SLIMPHONIC_CPU_TO=after cargo test --release \
//!     --test cpu_ab diag_cpu_compare -- --ignored --nocapture
//! cargo test --release --test cpu_ab diag_cpu_time -- --ignored --nocapture
//! ```

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::instrument::Instrument;
use physmod_core::params::{self, mic, mic_param};

const BLOCK: usize = 64;

struct Scenario {
    name: &'static str,
    preset: &'static str,
    seconds: f64,
    /// Notes (key, velocity) struck at the start and held.
    notes: &'static [(u8, u8)],
    /// Called before each block with the block index and the instrument.
    drive: fn(usize, &mut Instrument),
}

fn nothing(_: usize, _: &mut Instrument) {}

fn size_glide(b: usize, inst: &mut Instrument) {
    let t = (b as f64 * BLOCK as f64 / 48_000.0 / 1.0).min(1.0);
    inst.set_param_at(params::SIZE, 1.2 + 0.4 * t, 0);
    inst.set_param_at(params::THICKNESS, 6.0 + 2.0 * t, 0);
    inst.set_param_at(params::MATERIAL_X, t, 0);
    inst.set_param_at(params::MATERIAL_Y, 1.0 - t, 0);
    inst.set_param_at(params::AGE, 0.5 * t, 0);
}

fn mic_walk(b: usize, inst: &mut Instrument) {
    let t = (b as f64 * BLOCK as f64 / 48_000.0 / 2.0).min(1.0);
    inst.set_param_at(mic_param(0, mic::ANGLE), -90.0 + 180.0 * t, 0);
    inst.set_param_at(mic_param(1, mic::DISTANCE), 0.3 + 0.5 * t, 0);
    inst.set_param_at(mic_param(0, mic::AIM), 40.0 * t, 0);
}

fn pitch_play(b: usize, inst: &mut Instrument) {
    let t = b as f64 * BLOCK as f64 / 48_000.0;
    inst.pitch_bend((t * 3.0).sin() * 0.6, 0);
    inst.mod_wheel(0.5 + 0.5 * (t * 2.0).sin(), 0);
    if b == 200 {
        inst.set_param_at(params::STEP, 1.0, 0);
    }
    if b > 300 {
        inst.set_param_at(params::FINE, (b - 300) as f64 * 0.05, 0);
    }
}

fn background_walk(b: usize, inst: &mut Instrument) {
    if b == 100 {
        inst.set_param_at(params::ROOT, 52.0, 0);
    }
    if b == 400 {
        inst.set_param_at(params::BG_RANGE, 1.0, 0);
    }
    if b > 200 {
        inst.set_param_at(params::BG_DAMPING, 3.0 + 0.01 * (b - 200) as f64, 0);
    }
}

fn knobs(b: usize, inst: &mut Instrument) {
    let t = b as f64 * BLOCK as f64 / 48_000.0;
    inst.set_param_at(params::DAMPING, 6.0 + 3.0 * t.sin(), 0);
    inst.set_param_at(params::BRIGHTNESS, 0.5 + 0.3 * (t * 1.7).sin(), 0);
    inst.set_param_at(params::OUTPUT, -3.0 * (t * 0.9).sin(), 0);
    inst.set_param_at(params::BRIDGE_MOBILITY, 0.5 + 0.3 * (t * 0.5).sin(), 0);
    inst.set_param_at(params::SYMPATHETIC_COUNT, 2.0 + (t * 0.7).sin().round(), 0);
}

const CHORD10: &[(u8, u8)] = &[
    (36, 80),
    (43, 85),
    (48, 90),
    (52, 90),
    (55, 90),
    (60, 95),
    (64, 95),
    (67, 90),
    (72, 85),
    (76, 80),
];
const CHORD5: &[(u8, u8)] = &[(40, 90), (52, 90), (59, 90), (64, 90), (71, 90)];

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "chord",
        preset: "Concert Grand",
        seconds: 3.0,
        notes: CHORD10,
        drive: nothing,
    },
    Scenario {
        name: "size_glide",
        preset: "Old Upright",
        seconds: 3.0,
        notes: CHORD5,
        drive: size_glide,
    },
    Scenario {
        name: "mic_walk",
        preset: "Tango 12-string",
        seconds: 3.0,
        notes: CHORD5,
        drive: mic_walk,
    },
    Scenario {
        name: "bend_vibrato",
        preset: "Three-String Violin",
        seconds: 3.0,
        notes: &[(60, 90), (67, 90), (76, 90)],
        drive: pitch_play,
    },
    Scenario {
        name: "background",
        preset: "Concert Harp",
        seconds: 3.0,
        notes: CHORD5,
        drive: background_walk,
    },
    Scenario {
        name: "knobs",
        preset: "Resonant Cello",
        seconds: 3.0,
        notes: &[(36, 90), (48, 90), (55, 90)],
        drive: knobs,
    },
];

fn render(s: &Scenario) -> Vec<f32> {
    let mut inst = preset::preset_instrument(s.preset, &[], BLOCK);
    inst.set_budget_ns_at_48k(1e9);
    for &(k, v) in s.notes {
        inst.note_on(k, f64::from(v) / 127.0, 0);
    }
    let blocks = (s.seconds * 48_000.0) as usize / BLOCK;
    let mut out = Vec::with_capacity(blocks * BLOCK * 2);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for b in 0..blocks {
        (s.drive)(b, &mut inst);
        inst.process(&mut l, &mut r);
        for (a, c) in l.iter().zip(&r) {
            out.push(*a);
            out.push(*c);
        }
    }
    out
}

fn dir(tag: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "{}/target/live/cpu_{tag}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

#[test]
#[ignore]
fn diag_cpu_render() {
    let tag = std::env::var("SLIMPHONIC_CPU_TAG").expect("SLIMPHONIC_CPU_TAG");
    std::fs::create_dir_all(dir(&tag)).unwrap();
    for s in SCENARIOS {
        let x = render(s);
        let bytes: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(dir(&tag).join(format!("{}.f32", s.name)), bytes).unwrap();
        println!("{}: {} samples", s.name, x.len());
    }
}

#[test]
#[ignore]
fn diag_cpu_compare() {
    let read = |tag: &str, name: &str| -> Vec<f32> {
        std::fs::read(dir(tag).join(format!("{name}.f32")))
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    };
    let from = std::env::var("SLIMPHONIC_CPU_FROM").unwrap_or("before".into());
    let to = std::env::var("SLIMPHONIC_CPU_TO").unwrap_or("after".into());
    for s in SCENARIOS {
        let (a, b) = (read(&from, s.name), read(&to, s.name));
        assert_eq!(a.len(), b.len());
        let energy = |it: &mut dyn Iterator<Item = f64>| it.map(|v| v * v).sum::<f64>();
        let reference = energy(&mut a.iter().map(|v| *v as f64));
        let diff = energy(&mut a.iter().zip(&b).map(|(x, y)| f64::from(*x - *y)));
        let worst = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        let mono = |x: &[f32]| -> Vec<f32> { x.chunks(2).map(|c| 0.5 * (c[0] + c[1])).collect() };
        let (ma, mb) = (mono(&a), mono(&b));
        let lu = common::loudness(&mb) - common::loudness(&ma);
        let bands = |x: &[f32]| -> Vec<f64> {
            let n = 1 << 17;
            let mut re = x[..n].to_vec();
            let mut im = vec![0.0f32; n];
            fft::fft_in_place(&mut re, &mut im);
            let mut out = Vec::new();
            let mut lo = 62.5f64;
            while lo < 16_000.0 {
                let e: f64 = (0..n / 2)
                    .filter(|&k| (lo..2.0 * lo).contains(&(k as f64 * 48_000.0 / n as f64)))
                    .map(|k| f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2))
                    .sum();
                out.push(10.0 * e.max(1e-30).log10());
                lo *= 2.0;
            }
            out
        };
        let (ba, bb) = (bands(&ma), bands(&mb));
        let band_diff = ba
            .iter()
            .zip(&bb)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max);
        if std::env::var_os("SLIMPHONIC_CPU_BANDS").is_some() {
            println!(
                "   bands (dB): {:?} -> {:?}",
                ba.iter().map(|v| v.round()).collect::<Vec<_>>(),
                bb.iter().map(|v| v.round()).collect::<Vec<_>>()
            );
        }
        println!(
            "{:<13} loudness {lu:+.3} LU, worst octave band {band_diff:.2} dB",
            s.name
        );
        println!(
            "{:<13} {} (difference {:.1} dB re the render, worst sample {worst:.2e})",
            s.name,
            if a == b { "bit-identical" } else { "differs" },
            10.0 * (diff.max(1e-300) / reference.max(1e-300)).log10(),
        );
    }
}

/// ns per host sample of each scenario (min of five runs).
#[test]
#[ignore]
fn diag_cpu_time() {
    for s in SCENARIOS {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let x = render(s);
            let ns = start.elapsed().as_nanos() as f64 / (x.len() / 2) as f64;
            best = best.min(ns);
        }
        println!("{:<13} {best:.0} ns/sample", s.name);
    }
}
