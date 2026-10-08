//! The fingertip's upper partials (review C3): its bridge force at A3, the
//! Harp's C5 brightness and the finger's level.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::{dtft_magnitude, peak_frequency};
use physmod_core::engine::Engine;
use physmod_core::instrument::Instrument;
use physmod_core::params;
use preset::Ev;

const FS: f64 = 48_000.0;

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

fn init_finger(tier: f64, brightness: f64) -> Instrument {
    let mut inst = Instrument::new();
    inst.set_param_now(params::EXCITER, 1.0);
    inst.set_param_now(params::QUALITY, tier);
    inst.set_param_now(params::BRIGHTNESS, brightness);
    inst.set_param_now(params::MECHANICS, 0.0);
    inst.activate(FS, 256);
    inst
}

/// Bridge-force partial `p` re partial 1 (dB) of the Init finger at `key`
/// (v100), in the 0.1 s from 0.1 s.
pub fn force_partial(p: usize, key: u8, tier: f64, brightness: f64) -> f64 {
    let inst = init_finger(tier, brightness);
    let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
    let f0 = spec.string.f0;
    let mut engine = Engine::new(Instrument::engine_config(FS));
    engine.note_on(&spec).unwrap();
    let force: Vec<f32> = (0..(0.3 * FS) as usize)
        .map(|_| engine.step().force as f32)
        .collect();
    let seg = &force[(0.1 * FS) as usize..(0.2 * FS) as usize];
    let level = |q: usize| {
        let f = peak_frequency(seg, FS, f0 * q as f64, 0.015);
        db(dtft_magnitude(seg, f, FS))
    };
    level(p) - level(1)
}

/// Loudness (LUFS) of the Init finger at A3, v100, first 400 ms.
pub fn finger_loudness(tier: f64) -> f64 {
    let mut inst = init_finger(tier, 0.6);
    let (l, _) = preset::render_events(&mut inst, &[(0.0, Ev::On(57, 100))], 0.6, 256);
    common::loudness(&l[..19_200])
}

fn centroid(x: &[f32], t: f64) -> f64 {
    let start = (t * FS) as usize;
    let mut re = x[start..start + 4096].to_vec();
    let mut im = vec![0.0f32; 4096];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0, 0.0);
    for k in 1..2048 {
        let p = f64::from(re[k]).powi(2) + f64::from(im[k]).powi(2);
        num += k as f64 * FS / 4096.0 * p;
        den += p;
    }
    num / den
}

/// The Concert Harp's C5 centroid at 0.1 s.
pub fn harp_c5(tier: f64) -> f64 {
    let mut inst = preset::preset_instrument("Concert Harp", &[("Quality", tier)], 256);
    inst.set_budget_ns_at_48k(1e9);
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(72, 100))], 0.6, 256);
    centroid(&preset::mono(&l, &r), 0.1)
}

/// `cargo test --release --test finger_tip diag_finger_tip -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_finger_tip() {
    for tier in [0.0, 1.0] {
        for brightness in [0.6, 1.0] {
            println!(
                "Init finger A3 tier {tier} Brightness {brightness}: bridge force p2 {:+.1} p4 {:+.1} p8 {:+.1} dB re p1",
                force_partial(2, 57, tier, brightness),
                force_partial(4, 57, tier, brightness),
                force_partial(8, 57, tier, brightness)
            );
        }
        println!(
            "tier {tier}: Init finger A3 v100 {:.2} LUFS; Harp C5 centroid {:.0} Hz",
            finger_loudness(tier),
            harp_c5(tier)
        );
    }
}

/// A 1 mm fingertip lets go sooner than the 2 mm pad did: on the High
/// tier the Init finger's bridge force at A3 keeps its partial 4 within
/// 14 dB of the fundamental (-23 dB before), at the level it had.
#[test]
fn the_finger_keeps_its_fourth_partial() {
    let p4 = force_partial(4, 57, 1.0, 0.6);
    println!("Init finger A3 High: partial 4 {p4:+.1} dB");
    assert!(p4 > -14.0, "{p4:.1} dB");
    for tier in [0.0, 1.0] {
        let lufs = finger_loudness(tier);
        assert!((lufs + 36.15).abs() <= 0.5, "tier {tier}: {lufs:.2} LUFS");
    }
    assert!(harp_c5(1.0) >= 1000.0);
}
