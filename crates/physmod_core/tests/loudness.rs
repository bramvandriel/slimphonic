//! Bram #13: every exciter plays the Init note (A3, v100) as loud as the
//! pick, on both tiers: BS.1770 K-weighted loudness over the note's first
//! 400 ms, within 1 LU.

mod common;

use common::loudness;
use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

/// (peak dBFS over 1 s, loudness of the first 400 ms) of A3 at `velocity`.
fn level(tier: f64, exciter: usize, velocity: f64) -> (f64, f64) {
    let mut inst = Instrument::new();
    inst.set_param_now(params::TIER, tier);
    inst.set_param_now(params::EXCITER, exciter as f64);
    inst.activate(FS, 256);
    inst.note_on(57, velocity, 0);
    let (mut l, mut r) = (vec![0.0f32; 48_000], vec![0.0f32; 48_000]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    let peak = l.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    (20.0 * peak.log10(), loudness(&l[..19_200]))
}

#[test]
fn every_exciter_is_as_loud_as_the_pick() {
    for (tier, name) in [(0.0, "Eco"), (1.0, "High")] {
        let (_, pick) = level(tier, 0, V100);
        for e in 0..4 {
            let (peak, lufs) = level(tier, e, V100);
            println!(
                "{name} {:<6}: peak {peak:>6.1} dBFS, loudness {lufs:>6.1} LUFS ({:+.1} LU re pick)",
                params::EXCITER_LABELS[e],
                lufs - pick
            );
            assert!(
                (lufs - pick).abs() <= 1.0,
                "{name} {}: {:+.1} LU",
                params::EXCITER_LABELS[e],
                lufs - pick
            );
        }
    }
}
