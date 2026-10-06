//! Bram #13: every exciter plays the Init note (A3, v100) as loud as the
//! pick, on both tiers: BS.1770 K-weighted loudness over the note's first
//! 400 ms, within 1 LU.

mod common;
#[path = "common/preset.rs"]
mod preset;

use common::loudness;
use physmod_core::instrument::{self, Instrument};
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

/// (peak dBFS over 1 s, loudness of the first 400 ms) of A3 at `velocity`.
fn level(tier: f64, exciter: usize, velocity: f64) -> (f64, f64) {
    let mut inst = Instrument::new();
    inst.set_param_now(params::QUALITY, tier);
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

/// Plan 27.10's headroom, revised (Bram 2026-10-05: about 9 dB less
/// overall, a quieter Violin only): with `OUTPUT_HEADROOM_DB`, and the
/// Violin's `VIOLIN_LEVEL_DB`, every single v127 note stays under the
/// output stage's -6 dBFS knee, so the soft ceiling never shapes one.
/// The loudest cases of `diag_headroom_survey` (with neither: +8.1 dBFS
/// Eco Violin hammer at 17.5 cm on the wolf, A#4; +4.8 High Violin pick
/// there; +2.7 Eco Rounded hammer at 17.5 cm, G3; +1.3 Eco Upright
/// finger, C8; and the Grand's loudest, -6.5 dBFS with the headroom, an
/// Eco bow at its home point on D#6) are swept key by key around their
/// worst note. The
/// ceiling stays the last guard: the loudest 6-note v127 chord with the
/// Output knob at its +12 dB top still peaks at or under -1 dBFS. The
/// Init A3 at v100 sits at `INIT_PEAK_DBFS`.
#[test]
fn single_v127_notes_stay_under_the_knee() {
    use params::{EXCITER, POSITION, QUALITY, SHAPE};
    type Case = (&'static str, [(u32, f64); 4], std::ops::RangeInclusive<u8>);
    let cases: [Case; 5] = [
        (
            "Eco Violin hammer",
            [
                (QUALITY, 0.0),
                (SHAPE, 2.0),
                (EXCITER, 2.0),
                (POSITION + 4, 17.5),
            ],
            65..=81,
        ),
        (
            "High Violin pick",
            [
                (QUALITY, 1.0),
                (SHAPE, 2.0),
                (EXCITER, 0.0),
                (POSITION, 17.5),
            ],
            65..=81,
        ),
        (
            "Eco Upright finger",
            [
                (QUALITY, 0.0),
                (SHAPE, 0.0),
                (EXCITER, 1.0),
                (POSITION + 2, 1.0),
            ],
            97..=108,
        ),
        (
            "Eco Rounded hammer",
            [
                (QUALITY, 0.0),
                (SHAPE, 1.0),
                (EXCITER, 2.0),
                (POSITION + 4, 17.5),
            ],
            47..=63,
        ),
        (
            "Eco Grand bow",
            [
                (QUALITY, 0.0),
                (SHAPE, 3.0),
                (EXCITER, 3.0),
                (POSITION + 6, 8.75),
            ],
            82..=94,
        ),
    ];
    for (name, set, keys) in cases {
        let seconds = if name.ends_with("bow") { 1.0 } else { 0.4 };
        let (key, peak) = keys
            .map(|k| (k, v127_peak(&set, &[k], seconds)))
            .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
        println!("{name}: loudest v127 peak {peak:+.2} dBFS (key {key})");
        assert!(peak < instrument::OUTPUT_KNEE_DB, "{name} {key}: {peak}");
    }
    let chord = [
        (QUALITY, 0.0),
        (SHAPE, 0.0),
        (EXCITER, 1.0),
        (POSITION + 2, 6.0),
        (params::OUTPUT, 12.0),
    ];
    let peak = v127_peak(&chord, &[48, 52, 55, 60, 64, 67], 1.0);
    println!("Eco Upright finger chord, Output +12 dB: v127 peak {peak:+.2} dBFS");
    assert!(
        peak <= instrument::OUTPUT_CEILING_DB + 1e-6,
        "chord: {peak}"
    );
    let (init, _) = level(0.0, 0, V100);
    println!("Init A3 v100 {init:.2} dBFS");
    assert!((init - instrument::INIT_PEAK_DBFS).abs() <= 1.5);
}

/// Renders `keys` at v127 for `seconds` with the knobs `set`.
fn v127_render(set: &[(u32, f64)], keys: &[u8], seconds: f64) -> Vec<f32> {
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
    l
}

/// The headroom survey behind `OUTPUT_HEADROOM_DB`: the loudest single
/// v127 note per tier, Shape, exciter and position (min, default, 10,
/// 14 and 17.5 cm; every key 21..108) as it reaches the output stage (rendered
/// with Output at -24 dB, so the ceiling never acts, then +24 dB), and
/// the share of samples a 6-note v127 chord (C3 E3 G3 C4 E4 G4, default
/// position, 2 s) spends above the knee. `cargo test --test loudness
/// diag_headroom -- --ignored --nocapture`.
#[test]
#[ignore]
fn diag_headroom_survey() {
    use params::{EXCITER, OUTPUT, POSITION, QUALITY, SHAPE};
    let knee = 10f64.powf(instrument::OUTPUT_KNEE_DB / 20.0) as f32;
    let mut worst = f64::MIN;
    for tier in [0.0, 1.0] {
        for shape in 0..params::SHAPE_LABELS.len() {
            for exciter in 0..4 {
                let pos = POSITION + 2 * exciter as u32;
                let spec = params::spec(pos).unwrap();
                let mut line = format!(
                    "tier {tier} {:<7} {:<6}:",
                    params::SHAPE_LABELS[shape],
                    params::EXCITER_LABELS[exciter]
                );
                for p in [spec.min, spec.default, 10.0, 14.0, spec.max] {
                    let seconds = if exciter == 3 { 1.0 } else { 0.4 };
                    let set = [
                        (QUALITY, tier),
                        (SHAPE, shape as f64),
                        (EXCITER, exciter as f64),
                        (pos, p),
                        (OUTPUT, -24.0),
                    ];
                    let (key, peak) = (21u8..=108)
                        .map(|k| {
                            let y = v127_render(&set, &[k], seconds);
                            let peak = y.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
                            (k, 20.0 * peak.log10() + 24.0)
                        })
                        .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
                    worst = worst.max(peak);
                    line += &format!(" {p:>5.2}cm {peak:+5.1} @{key:<3}");
                }
                let chord = v127_render(
                    &[
                        (QUALITY, tier),
                        (SHAPE, shape as f64),
                        (EXCITER, exciter as f64),
                    ],
                    &[48, 52, 55, 60, 64, 67],
                    2.0,
                );
                let over = chord.iter().filter(|v| v.abs() > knee).count();
                let peak = chord.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
                line += &format!(
                    " | chord {:+5.1} dBFS, {:.2} % over the knee",
                    20.0 * peak.log10(),
                    100.0 * over as f64 / chord.len() as f64
                );
                println!("{line}");
            }
        }
    }
    let (init, _) = level(0.0, 0, V100);
    println!("worst single v127 note {worst:+.1} dBFS before the stage; Init A3 v100 {init:.2}");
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

/// Per Shape and tier: the Init A3 v100 (peak, loudness), the mean
/// loudness of each exciter at v100 over six keys (G2 to E5), and the
/// loudest v127 note at 17.5 cm (hammer, pick) over G4..C6, around the
/// Violin's wolf. `cargo test --release --test loudness diag_shape --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn diag_shape_levels() {
    use params::{EXCITER, POSITION, QUALITY, SHAPE};
    let pk = |x: &[f32]| 20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10();
    for shape in 0..params::SHAPE_LABELS.len() {
        for tier in [0.0, 1.0] {
            let render = |key: u8, vel: f64, set: &[(u32, f64)], secs: f64| {
                let mut inst = Instrument::new();
                inst.set_param_now(SHAPE, shape as f64);
                inst.set_param_now(QUALITY, tier);
                for &(id, v) in set {
                    inst.set_param_now(id, v);
                }
                inst.activate(FS, 256);
                inst.note_on(key, vel, 0);
                let n = (secs * FS) as usize;
                let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
                for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                    inst.process(cl, cr);
                }
                l
            };
            let init = render(57, V100, &[], 1.0);
            let keys = [43u8, 50, 57, 64, 69, 76];
            let mut typical = [0.0; 4];
            for (e, t) in typical.iter_mut().enumerate() {
                let set = [(EXCITER, e as f64)];
                let sum: f64 = keys
                    .iter()
                    .map(|&k| loudness(&render(k, V100, &set, 0.4)[..19_200]))
                    .sum();
                *t = sum / keys.len() as f64;
            }
            let worst = |set: &[(u32, f64)]| {
                (67u8..=84)
                    .map(|k| (k, pk(&render(k, 1.0, set, 0.4))))
                    .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a })
            };
            let (hk, hp) = worst(&[(EXCITER, 2.0), (POSITION + 4, 17.5)]);
            let (ck, cp) = worst(&[(EXCITER, 0.0), (POSITION, 17.5)]);
            println!(
                "{:<7} tier {tier}: Init {:+5.1} dBFS {:5.1} LUFS | v100 LUFS pick {:5.1} \
                 finger {:5.1} hammer {:5.1} bow {:5.1} | v127 hammer {hp:+5.1} @{hk} \
                 pick {cp:+5.1} @{ck}",
                params::SHAPE_LABELS[shape],
                pk(&init),
                loudness(&init[..19_200]),
                typical[0],
                typical[1],
                typical[2],
                typical[3],
            );
        }
    }
}

/// The piano presets as shipped (round 3): every single v127 note over
/// the 88 keys stays under the -6 dBFS knee. Before, the treble's first
/// 3 ms were the board knocked by the hammer's push through the short end
/// of the string (`engine::strike_relief`) and the key's knock
/// (`instrument::KNOCK_CONTACT_S`): from C4 up they went over it, C7 at
/// 0.85; and the Old Upright's D#3-E4 sat on a wolf (`body::hold_wolves`).
/// A v127 chord may touch the soft ceiling, lightly: its share over the
/// knee is printed.
#[test]
fn the_piano_presets_play_every_v127_note_under_the_knee() {
    use preset::{peak, preset_instrument, render_events, Ev};
    let knee = 10f64.powf(instrument::OUTPUT_KNEE_DB / 20.0) as f32;
    for name in ["Concert Grand", "Old Upright"] {
        let (mut worst, mut at) = (0.0f32, 0u8);
        for key in 21..=108u8 {
            let mut inst = preset_instrument(name, &[], 256);
            let (l, r) = render_events(&mut inst, &[(0.0, Ev::On(key, 127))], 0.6, 256);
            let p = peak(&l).max(peak(&r));
            if p > worst {
                (worst, at) = (p, key);
            }
        }
        let mut inst = preset_instrument(name, &[], 256);
        let chord: Vec<(f64, Ev)> = [48u8, 55, 60, 64, 67, 72]
            .iter()
            .map(|&k| (0.0, Ev::On(k, 127)))
            .collect();
        let (l, r) = render_events(&mut inst, &chord, 1.0, 256);
        let over = l.iter().chain(&r).filter(|v| v.abs() > knee).count();
        println!(
            "{name}: loudest v127 note {:+.2} dBFS (key {at}); v127 chord {:+.2} dBFS, \
             {:.2} % of its samples over the knee",
            20.0 * (worst as f64).log10(),
            20.0 * (peak(&l).max(peak(&r)) as f64).log10(),
            100.0 * over as f64 / (l.len() + r.len()) as f64
        );
        assert!(worst < knee, "{name} {at}: {worst}");
    }
}
