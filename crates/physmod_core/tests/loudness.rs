//! Bram #13: every exciter plays the Init note (A3, v100) as loud as the
//! pick, on both tiers: BS.1770 K-weighted loudness over the note's first
//! 400 ms, within 1 LU.

mod common;

use common::loudness;
use physmod_core::instrument::{self, Instrument};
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

/// Peak dBFS of `keys` at v127 over `seconds` with the knobs `set`.
fn v127_peak(set: &[(u32, f64)], keys: &[u8], seconds: f64) -> f64 {
    let mut inst = Instrument::new();
    for &(id, v) in set {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, 256);
    for &k in keys {
        inst.note_on(k, 1.0, 0);
    }
    let n = (seconds * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    20.0 * (l.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
}

/// Plan 27.10's headroom (phase 4 unit 2): the loudest cases measured
/// before the output stage — +6.6 dBFS (Eco Violin hammer at 17.5 cm,
/// C#5), +4.1 (High Violin pick at 17.5 cm, C#5), +1.1 (Eco Upright
/// finger at 1 cm, A7), a 6-note v127 finger chord +7.6 — all peak at or
/// under -1 dBFS now, while the Init A3 at v100 (-12 dBFS) and a pick's
/// v127 A3 (-8.5) never reach the -6 dBFS knee, so the pick's loudness is
/// what it was.
#[test]
fn the_output_stage_bounds_every_v127_note() {
    use params::{EXCITER, POSITION, SHAPE, TIER};
    type Case = (&'static str, [(u32, f64); 4], &'static [u8]);
    let cases: [Case; 4] = [
        (
            "Eco Violin hammer",
            [
                (TIER, 0.0),
                (SHAPE, 2.0),
                (EXCITER, 2.0),
                (POSITION + 4, 17.5),
            ],
            &[73],
        ),
        (
            "High Violin pick",
            [(TIER, 1.0), (SHAPE, 2.0), (EXCITER, 0.0), (POSITION, 17.5)],
            &[73],
        ),
        (
            "Eco Upright finger",
            [
                (TIER, 0.0),
                (SHAPE, 0.0),
                (EXCITER, 1.0),
                (POSITION + 2, 1.0),
            ],
            &[105],
        ),
        (
            "Eco finger chord",
            [
                (TIER, 0.0),
                (SHAPE, 1.0),
                (EXCITER, 1.0),
                (POSITION + 2, 6.0),
            ],
            &[48, 52, 55, 60, 64, 67],
        ),
    ];
    for (name, set, keys) in cases {
        let peak = v127_peak(&set, keys, 1.0);
        println!("{name}: v127 peak {peak:+.2} dBFS");
        assert!(peak <= -1.0 + 1e-6, "{name}: {peak}");
    }
    let (init, _) = level(0.0, 0, V100);
    let (pick_loud, _) = level(0.0, 0, 1.0);
    println!("Init A3 v100 {init:.2} dBFS, pick A3 v127 {pick_loud:.2} dBFS");
    assert!((init + 12.0).abs() <= 1.5);
    assert!(
        pick_loud < instrument::OUTPUT_KNEE_DB,
        "the pick's v127 A3 hits the knee"
    );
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
