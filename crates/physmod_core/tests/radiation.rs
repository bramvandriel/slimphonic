//! The body + mic stage's transfer from the string's bridge force to the
//! output, per partial: the plan's "flat shelf above ~600 Hz" (review C1).

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::{dtft_magnitude, peak_frequency};
use physmod_core::engine::Engine;
use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

enum Patch {
    Init(f64),
    Preset(&'static str),
}

fn instrument(patch: &Patch) -> Instrument {
    let mut inst = bare_instrument(patch);
    // The transfer is the body's and the mics': the phantom partials
    // (`tests/phantom.rs`) fill weak partials of the output the string's
    // own force doesn't have.
    inst.set_phantom_gain(0.0);
    // Nor does the string's own force carry the tension glide.
    inst.set_glide_scale(0.0);
    inst
}

fn bare_instrument(patch: &Patch) -> Instrument {
    match patch {
        Patch::Init(exciter) => {
            let mut inst = Instrument::new();
            inst.set_param_now(params::EXCITER, *exciter);
            inst.set_param_now(params::MECHANICS, 0.0);
            inst.activate(FS, 256);
            inst
        }
        Patch::Preset(name) => preset::preset_instrument(name, &[("Mechanics", 0.0)], 256),
    }
}

/// Per-partial transfer (dB, bridge force to output, re the fundamental's),
/// partials 1..=24 at `key`.
fn transfer(patch: &Patch, key: u8) -> Vec<f64> {
    let mut inst = instrument(patch);
    let (spec, _) = inst.note_spec(key, V100);
    let f0 = spec.string.f0;
    let n = (0.6 * FS) as usize;
    let mut engine = Engine::new(Instrument::engine_config(FS));
    engine.note_on(&spec).unwrap();
    let force: Vec<f32> = (0..n).map(|_| engine.step().force as f32).collect();
    inst.note_on(key, V100, 0);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    let out = preset::mono(&l, &r);
    let window = (0.05 * FS) as usize..(0.45 * FS) as usize;
    let level = |x: &[f32], p: usize| {
        let seg = &x[window.clone()];
        let f = peak_frequency(seg, FS, f0 * p as f64, 0.015);
        db(dtft_magnitude(seg, f, FS))
    };
    let (f1, o1) = (level(&force, 1), level(&out, 1));
    (1..=24)
        .map(|p| (level(&out, p) - o1) - (level(&force, p) - f1))
        .collect()
}

/// The mean transfer over partials 3..=24 and a few single partials.
pub fn plateau(t: &[f64]) -> f64 {
    t[2..].iter().sum::<f64>() / (t.len() - 2) as f64
}

/// `cargo test --release --test radiation diag_radiation_transfer --
/// --ignored --nocapture`
#[test]
#[ignore]
fn diag_radiation_transfer() {
    let patches = [
        ("Init pick", Patch::Init(0.0)),
        ("Init finger", Patch::Init(1.0)),
        ("Init hammer", Patch::Init(2.0)),
        ("Concert Grand", Patch::Preset("Concert Grand")),
        ("Old Upright", Patch::Preset("Old Upright")),
        ("Concert Harp", Patch::Preset("Concert Harp")),
        ("Tango 12-string", Patch::Preset("Tango 12-string")),
    ];
    for (name, patch) in &patches {
        for key in [45u8, 57, 69] {
            let t = transfer(patch, key);
            println!(
                "{name} key {key}: p2 {:+.1} p3 {:+.1} p4 {:+.1} p6 {:+.1} p8 {:+.1} p12 {:+.1} p16 {:+.1} p24 {:+.1} | mean p3-24 {:+.1} dB",
                t[1], t[2], t[3], t[5], t[7], t[11], t[15], t[23], plateau(&t)
            );
        }
    }
}

/// Above the first partials the body + mic stage no longer sits at a flat
/// -14 dB re the fundamental on the Init Rounded A3: the radiativity shelf
/// on the directs brings partials 3 to 24 to -6...-10 dB, for every
/// exciter (review C1; it was -14.3 / -13.7 / -14.3).
#[test]
fn the_upper_partials_radiate_better_than_the_fundamental_alone_would() {
    for (name, patch) in [
        ("pick", Patch::Init(0.0)),
        ("finger", Patch::Init(1.0)),
        ("hammer", Patch::Init(2.0)),
    ] {
        let t = transfer(&patch, 57);
        let mean = plateau(&t);
        println!("Init {name} A3: partials 3-24 at {mean:+.1} dB re the fundamental");
        assert!((-10.5..=-6.0).contains(&mean), "{name}: {mean:+.1} dB");
        // Flat enough to be a plateau, not one loud partial.
        for (p, v) in t.iter().enumerate().skip(3) {
            assert!((v - mean).abs() < 3.5, "{name} partial {}: {v:+.1}", p + 1);
        }
    }
}
