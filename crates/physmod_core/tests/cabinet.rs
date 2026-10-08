//! The cabinet through the instrument (plan 7, test 12's instrument
//! half): every Shape plays the Init note at the Init level, the Shape
//! pill really changes the body (its air mode, its strings' stiffness
//! slope), and moving any cabinet control under a ringing note never
//! clicks.

mod common;

use common::worst_step_db;

use physmod_core::body::VIOLIN_LEVEL_DB;
use physmod_core::bridge::Template;
use physmod_core::instrument::{Instrument, INIT_PEAK_DBFS};
use physmod_core::params;

const FS: f64 = 48_000.0;
const V100: f64 = 100.0 / 127.0;

fn render(inst: &mut Instrument, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (cl, cr) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
        inst.process(cl, cr);
    }
    l
}

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
}

fn shaped(shape: f64, exciter: f64) -> Instrument {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SHAPE, shape);
    inst.set_param_now(params::EXCITER, exciter);
    inst.activate(FS, 256);
    inst
}

/// Each Shape's per-template trim puts the Init A3 (pick, v100) at the
/// Init level (`INIT_PEAK_DBFS`) within 1.5 dB (plan 18), on both tiers;
/// the Violin's sits `VIOLIN_LEVEL_DB` under it. The open boards (Upright,
/// Grand) are matched on loudness instead, within 3 LU of Rounded's, and
/// may peak lower: their peak was the board's thump, gone under the short
/// circuit (`body::open_board_radiation`), and the Upright's attack now
/// peaks 4 dB under the others at the same loudness.
#[test]
fn every_shape_plays_the_init_note_at_the_init_level() {
    let mut failures = Vec::new();
    for tier in [0.0, 1.0] {
        let rounded = {
            let mut inst = shaped(1.0, 0.0);
            inst.set_param_now(params::QUALITY, tier);
            inst.note_on(57, V100, 0);
            common::loudness(&render(&mut inst, 19_200))
        };
        for shape in 0..params::SHAPE_LABELS.len() {
            let mut inst = shaped(shape as f64, 0.0);
            inst.set_param_now(params::QUALITY, tier);
            inst.note_on(57, V100, 0);
            let out = render(&mut inst, 48_000);
            let peak = peak_db(&out);
            let lufs = common::loudness(&out[..19_200]);
            println!(
                "{} tier {tier}: A3 v100 peak {peak:.1} dBFS, loudness {lufs:.1} LUFS",
                params::SHAPE_LABELS[shape]
            );
            let level = if Template::ALL[shape] == Template::Violin {
                VIOLIN_LEVEL_DB
            } else {
                0.0
            };
            let open = matches!(
                Template::ALL[shape],
                Template::Upright | Template::Grand | Template::Harp
            );
            if open {
                if (lufs - rounded).abs() > 3.0 || peak > INIT_PEAK_DBFS + 1.5 {
                    failures.push(format!("shape {shape} tier {tier}: {lufs:.1} LUFS"));
                }
            } else if (peak - INIT_PEAK_DBFS - level).abs() > 1.5 {
                failures.push(format!("shape {shape} tier {tier}: {peak:.1} dBFS"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Third-octave band levels (dB) of `x`, 80 Hz to 2.5 kHz.
fn third_octaves(x: &[f32]) -> Vec<f64> {
    let n = 32_768;
    let mut re: Vec<f32> = x[..n].to_vec();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    (0..16)
        .map(|b| {
            let centre = 80.0 * 2f64.powf(b as f64 / 3.0);
            let (lo, hi) = (centre / 2f64.powf(1.0 / 6.0), centre * 2f64.powf(1.0 / 6.0));
            let p: f64 = (1..n / 2)
                .filter(|&k| (lo..hi).contains(&(k as f64 * FS / n as f64)))
                .map(|k| (re[k] as f64).powi(2) + (im[k] as f64).powi(2))
                .sum();
            10.0 * p.max(1e-30).log10()
        })
        .collect()
}

/// The Shape pill changes the instrument: the same hammered A3 sounds
/// through a different body (third-octave levels 80 Hz - 2.5 kHz differ
/// by > 6 dB in some band between every pair of templates), and the
/// strings' stiffness slope follows it (plan 19.5: steep on Upright,
/// flat on Violin).
#[test]
fn the_shape_pill_switches_the_body_and_the_strings() {
    let mut stiffness = Vec::new();
    let mut spectra = Vec::new();
    for shape in 0..params::SHAPE_LABELS.len() {
        let mut inst = shaped(shape as f64, 2.0);
        let expected = Template::ALL[shape];
        assert_eq!(inst.template(), expected);
        stiffness.push(inst.note_spec(96, V100).0.string.stiffness);
        inst.note_on(57, V100, 0);
        spectra.push(third_octaves(&render(&mut inst, 36_000)));
    }
    let n = spectra.len();
    for (a, b) in (0..n).flat_map(|a| (a + 1..n).map(move |b| (a, b))) {
        let diff = spectra[a]
            .iter()
            .zip(&spectra[b])
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max);
        println!(
            "{} vs {}: largest third-octave difference {diff:.1} dB",
            params::SHAPE_LABELS[a],
            params::SHAPE_LABELS[b]
        );
        assert!(diff > 6.0, "{a} vs {b}: {diff}");
    }
    println!("B at C7: {stiffness:?}");
    // Grand, Upright, Rounded, Violin: steep to flat.
    assert!(stiffness[3] > stiffness[0] && stiffness[0] > stiffness[1]);
    assert!(stiffness[1] > stiffness[2]);
}

/// Test 16b extended (plan 19.13, Age's body half): Age 0 leaves every
/// body mode exactly as it was; Age 1 scales every mode's Q by 0.7 and the
/// plate modes' frequencies by 0.97 (air mode and bridge hill keep
/// theirs), linearly in between; the residual's key follows Age; and an
/// aged instrument renders bit-identically twice (no randomness), unlike
/// a young one.
#[test]
fn test_16b_age_ages_the_body() {
    use physmod_core::body::{modes_for, template_spec, ModeKind, Shape};
    use physmod_core::residual::ResidualKey;
    for template in Template::ALL {
        let spec = template_spec(template);
        let base = Shape::default();
        let young = modes_for(&spec, &base);
        assert_eq!(young, modes_for(&spec, &base.with_age(0.0)));
        for (age, q_ratio, f_ratio) in [(1.0, 0.7, 0.97), (0.5, 0.85, 0.985)] {
            let old = modes_for(&spec, &base.with_age(age));
            for (i, m) in spec.modes().iter().enumerate() {
                assert!(
                    (old[i].q / young[i].q - q_ratio).abs() < 1e-12,
                    "{template:?} {i}"
                );
                let f = if m.kind == ModeKind::Plate {
                    f_ratio
                } else {
                    1.0
                };
                assert!(
                    (old[i].freq_hz / young[i].freq_hz - f).abs() < 1e-12,
                    "{template:?} {i}"
                );
                assert_eq!(old[i].drive, young[i].drive);
            }
        }
        assert_ne!(
            ResidualKey::new(template, &base),
            ResidualKey::new(template, &base.with_age(1.0))
        );
    }
    let aged = |age: f64| {
        let mut inst = shaped(1.0, 2.0);
        inst.set_param_now(params::AGE, age);
        inst.note_on(57, V100, 0);
        render(&mut inst, 24_000)
    };
    let (a, b) = (aged(1.0), aged(1.0));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
    assert!(a.iter().zip(&aged(0.0)).any(|(x, y)| x != y));
}

/// Test 12's "no click": under a held note (a hammered A2 at Damping
/// 30 s, so the body and the string both ring), jumping each cabinet
/// control across its range in one step — the Shape through all three
/// templates, Size 1 -> 3 -> 0.3 m, Thickness, the Material corners, the
/// holes and the Bridge mobility — steps no sample more than 6 dB above
/// the local envelope, and the energy guard never trips.
#[test]
fn cabinet_moves_under_a_ringing_note_never_click() {
    let moves: &[(&str, u32, &[f64])] = &[
        ("Shape", params::SHAPE, &[0.0, 2.0, 3.0, 1.0]),
        ("Size", params::SIZE, &[3.0, 0.3, 1.0]),
        ("Thickness", params::THICKNESS, &[12.0, 1.5, 3.0]),
        ("Material x", params::MATERIAL_X, &[1.0, 0.0]),
        ("Material y", params::MATERIAL_Y, &[1.0, 0.0]),
        ("Holes", params::HOLE_COUNT, &[3.0, 0.0]),
        ("Hole size", params::HOLE_SIZE, &[10.0, 120.0]),
        ("Age", params::AGE, &[1.0, 0.0]),
        (
            "Bridge mobility",
            params::BRIDGE_MOBILITY,
            &[4.0, 0.25, 1.0],
        ),
    ];
    for tier in [0.0, 1.0] {
        for &(name, id, values) in moves {
            let mut inst = shaped(1.0, 2.0);
            inst.set_param_now(params::QUALITY, tier);
            inst.set_param_now(params::DAMPING, 30.0);
            inst.set_param_now(params::MECHANICS, 0.0);
            inst.note_on(45, V100, 0);
            let mut out = render(&mut inst, (0.3 * FS) as usize);
            let mut at = Vec::new();
            for &v in values {
                at.push(out.len());
                inst.set_param_at(id, v, 0);
                out.extend(render(&mut inst, (0.25 * FS) as usize));
            }
            assert!(out.iter().all(|v| v.is_finite()), "{name}");
            let worst = at
                .iter()
                .map(|&n| worst_step_db(&out, n..n + 4_800))
                .fold(f64::MIN, f64::max);
            let r = inst.readouts().engine;
            println!("{name:>16} (tier {tier}): worst step {worst:+.1} dB");
            assert_eq!(r.runaway_voices + r.network_resets, 0, "{name}: guard");
            assert!(worst <= 6.0, "{name} (tier {tier}) clicks: {worst:+.1} dB");
        }
    }
}
