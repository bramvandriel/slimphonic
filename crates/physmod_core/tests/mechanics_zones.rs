//! The Mechanics layer's mic send has its own distance law: against the
//! string it is loud inside the case, quieter close, and a small airborne
//! source far away (plan 20261007.LuthierReview B2).

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;
/// Mic distance travels: inside, close, far (a third of the range each).
const ZONES: [(&str, f64); 3] = [("inside", 0.15), ("close", 0.45), ("far", 0.85)];

#[derive(Clone, Copy)]
enum Patch {
    Init(usize),
    Preset(&'static str),
}

fn instrument(patch: Patch, travel: f64, mechanics: f64) -> Instrument {
    let changes = [
        ("Mic 1 distance", travel),
        ("Mic 2 distance", travel),
        ("Mechanics", mechanics),
    ];
    match patch {
        Patch::Init(exciter) => {
            let mut inst = Instrument::new();
            inst.set_param_now(params::EXCITER, exciter as f64);
            for (name, v) in changes {
                inst.set_param_now(preset::param_id(name), v);
            }
            inst.activate(FS, 256);
            inst
        }
        Patch::Preset(name) => preset::preset_instrument(name, &changes, 256),
    }
}

fn render(patch: Patch, travel: f64, mechanics: f64, key: u8) -> Vec<f32> {
    let mut inst = instrument(patch, travel, mechanics);
    inst.note_on(key, V100, 0);
    let (mut l, mut r) = (vec![0.0f32; 19_200], vec![0.0f32; 19_200]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    preset::mono(&l, &r)
}

/// The layer (render with Mechanics minus render without) in its loudest
/// 100 ms, re the string's first 400 ms, in LU, at Mechanics 0.25.
fn layer_re_string(patch: Patch, travel: f64, key: u8) -> f64 {
    let dry = render(patch, travel, 0.0, key);
    let wet = render(patch, travel, 0.25, key);
    let layer: Vec<f32> = wet.iter().zip(&dry).map(|(a, b)| a - b).collect();
    let loudest = (0..=layer.len() - 4_800)
        .step_by(480)
        .map(|i| common::loudness(&layer[i..i + 4_800]))
        .fold(f64::MIN, f64::max);
    loudest - common::loudness(&dry)
}

/// `cargo test --release --test mechanics_zones -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_mechanics_zones() {
    let patches = [
        ("Init Pick", Patch::Init(0)),
        ("Init Finger", Patch::Init(1)),
        ("Init Hammer", Patch::Init(2)),
        ("Init Bow", Patch::Init(3)),
        ("Concert Grand", Patch::Preset("Concert Grand")),
    ];
    for (name, patch) in patches {
        for key in [45u8, 57, 69] {
            let v: Vec<String> = ZONES
                .iter()
                .map(|&(z, t)| format!("{z} {:+.1}", layer_re_string(patch, t, key)))
                .collect();
            println!("{name} key {key}: {} LU re the string", v.join(", "));
        }
    }
}

#[test]
fn mechanics_layer_falls_off_with_the_mic_distance() {
    for (name, patch) in [
        ("Init Pick", Patch::Init(0)),
        ("Init Hammer", Patch::Init(2)),
    ] {
        let [inside, close, far] = ZONES.map(|(_, t)| layer_re_string(patch, t, 57));
        println!("{name}: inside {inside:+.1}, close {close:+.1}, far {far:+.1} LU");
        assert!(
            inside > close + 3.0,
            "{name}: inside {inside:+.1} vs close {close:+.1}"
        );
        assert!(
            close > far + 6.0,
            "{name}: close {close:+.1} vs far {far:+.1}"
        );
    }
}
