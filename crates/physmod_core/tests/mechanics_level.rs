//! Bram #14: the Mechanics knob means the same on every exciter: its
//! layer's loudness relative to the string's, within 2 LU of the
//! pick's, both tiers, at Mechanics 0.5 and 1.

mod common;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn render(tier: f64, exciter: usize, mechanics: f64) -> Vec<f32> {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, tier);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.set_param_now(params::MECHANICS, mechanics);
    inst.activate(FS, 256);
    inst.note_on(57, V100, 0);
    let (mut l, mut r) = (vec![0.0f32; 19_200], vec![0.0f32; 19_200]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

/// The mechanics layer re the string (LU): the layer alone (the render
/// with it minus the render without) in its loudest 100 ms, against the
/// string's first 400 ms. A pick's scrape lasts milliseconds and a bow's
/// hair noise the whole stroke; the ear judges each at its loudest.
fn ratio(tier: f64, exciter: usize, mechanics: f64) -> f64 {
    let dry = render(tier, exciter, 0.0);
    let wet = render(tier, exciter, mechanics);
    let layer: Vec<f32> = wet.iter().zip(&dry).map(|(a, b)| a - b).collect();
    let loudest = (0..=layer.len() - 4_800)
        .step_by(480)
        .map(|i| common::loudness(&layer[i..i + 4_800]))
        .fold(f64::MIN, f64::max);
    loudest - common::loudness(&dry)
}

#[test]
fn mechanics_means_the_same_on_every_exciter() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        for m in [0.5, 1.0] {
            let r: Vec<f64> = (0..4).map(|e| ratio(tier, e, m)).collect();
            println!(
                "{name} Mechanics {m}: Pick {:+.1}, Finger {:+.1}, Hammer {:+.1}, Bow {:+.1} LU re the string",
                r[0], r[1], r[2], r[3]
            );
            for (e, v) in r.iter().enumerate() {
                assert!(
                    (v - r[0]).abs() <= 2.0,
                    "{name} Mechanics {m} {}: {:+.1} LU vs the pick's {:+.1}",
                    params::EXCITER_LABELS[e],
                    v,
                    r[0]
                );
            }
        }
    }
}
