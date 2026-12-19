//! The loudness balance's relations (`balance.rs`), from the
//! measurements in `loudness_diag.rs`: the basic waveforms as loud as the
//! chaos generators, the filters' typical settings near Filter Off, a
//! resonant BP near C2, and the default patch's chord under 0 dBFS.
//! Loudness is K-weighted (BS.1770); a filter's is the mean of its
//! distance from Off held at C3 and at C4, the register a 1 kHz cutoff is
//! typical for (at C3 alone a BP or HP there sits three octaves over the
//! fundamental and takes more away; `loudness_diag` has both).

use super::loudness_diag::*;
use super::plugin_tests::param;
use super::*;
use chaos_osc::basic::BasicWave;
use chaos_osc::waveform::{OscWave, WAVEFORMS};
use chaos_osc::Kind;
use clap_test_host::TimedEvent;

/// Every basic waveform (Noise included) held at C3 at its default Level
/// and Freedom 0 is within 1.5 dB of the chaos generators' mean (each at
/// Freedom 0 and 0.5).
#[test]
fn the_basic_waveforms_are_as_loud_as_the_chaos_generators() {
    let chaos: Vec<f64> = Kind::ALL
        .iter()
        .flat_map(|&kind| {
            [0.0, 0.5].map(|freedom| held_lufs(&osc1(OscWave::Chaos(kind), freedom), C3))
        })
        .collect();
    let mean = chaos.iter().sum::<f64>() / chaos.len() as f64;
    let mut report = format!("chaos mean {mean:.2} LUFS\n");
    let mut failed = false;
    for w in WAVEFORMS
        .iter()
        .filter(|w| matches!(w.wave, OscWave::Basic(_)))
    {
        let l = held_lufs(&osc1(w.wave, 0.0), C3);
        report += &format!("{:?}: {:.2} LUFS ({:+.2})\n", w.wave, l, l - mean);
        failed |= (l - mean).abs() > 1.5;
    }
    assert!(!failed, "{report}");
}

/// `setting` on `source`, in LU from Off: the mean over C3 and C4.
fn register_relative(source: &[TimedEvent], setting: FilterSetting) -> f64 {
    0.5 * (filter_relative(source, setting, C3) + filter_relative(source, setting, C4))
}

fn named(name: &str) -> FilterSetting {
    *FILTER_SETTINGS
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no setting {name}"))
}

/// Each setting `names` on `source` within `tolerance` dB of Off.
fn assert_near_off(source: &[TimedEvent], what: &str, names: &[&str], tolerance: f64) {
    let mut report = String::new();
    let mut failed = false;
    for &name in names {
        let rel = register_relative(source, named(name));
        report += &format!("{what} {name}: {rel:+.2} dB\n");
        failed |= rel.abs() > tolerance;
    }
    assert!(!failed, "{report}");
}

/// The SVF's typical settings and every comb setting.
const TYPICAL: [&str; 18] = [
    "LPx2 R50",
    "HPx2 R50",
    "BPx2 R50",
    "LP  R0",
    "LP  R50",
    "LP  R90",
    "HP500 R50",
    "BP  R0",
    "BP  R50",
    "BP  R90",
    "C1  R50",
    "C1  R75",
    "C1x2 R50",
    "C1x2 R75",
    "C2  R50",
    "C2  R75",
    "C2x2 R50",
    "C2x2 R75",
];

/// On a saw every filter type's typical setting is within 2 dB of Off.
#[test]
fn every_filter_type_on_a_saw_is_near_off() {
    let saw = osc1(OscWave::Basic(BasicWave::Saw), 0.0);
    assert_near_off(&saw, "saw", &TYPICAL, 2.0);
}

/// On a chaos generator with harmonics up into the kHz range (Duffing at
/// Freedom 0.5) the same, but for a resonant BP at 1 kHz and an HP or BP
/// twice (-2.8, -6.0 dB: the steeper slope takes more), which a generator
/// without much there loses (a saw and the noisier maps keep theirs;
/// `loudness_diag`). No makeup for twice: on a saw it is -0.8 (LP), -1.4
/// (HP) and -1.6 dB (BP) from Off, inside the 2 dB.
#[test]
fn every_filter_type_on_a_chaos_generator_is_near_off() {
    let duffing = osc1(OscWave::Chaos(Kind::Duffing), 0.5);
    let names: Vec<&str> = TYPICAL
        .into_iter()
        .filter(|n| !matches!(*n, "BP  R50" | "BP  R90" | "HPx2 R50" | "BPx2 R50"))
        .collect();
    assert_near_off(&duffing, "Duffing 0.5", &names, 2.0);
}

/// A resonant BP and C2 sound alike on a saw: within 2 dB of each other.
#[test]
fn a_resonant_bp_is_about_as_loud_as_c2() {
    let saw = osc1(OscWave::Basic(BasicWave::Saw), 0.0);
    let bp = register_relative(&saw, named("BP  R90"));
    let c2 = register_relative(&saw, named("C2  R75"));
    assert!(
        (bp - c2).abs() <= 2.0,
        "BP R90 {bp:+.2} dB, C2 R75 {c2:+.2} dB"
    );
}

/// The default patch's chord (C3 E3 G3 C4 at full velocity) peaks at
/// 0 dBFS or under (-0.45 measured; the default Sustain is 100 %, so the
/// beating chord's later peaks count in full).
#[test]
fn the_default_patch_s_chord_does_not_clip() {
    let (l, r) = render(&[], &chord_notes(1.0), 2.0);
    let peak = peak_dbfs(&l, &r);
    assert!(peak <= 0.0, "peak {peak:.2} dBFS");
    assert!(peak > -6.0, "peak {peak:.2} dBFS: too quiet");
}

/// A Resonance jump on C1 (whose makeup rises 1.3 dB from Resonance 50 to
/// 90) slews the makeup: a sine on the comb's pitch, which the comb passes
/// whole, never moves further in one sample around the jump than it does
/// once settled at the higher gain (a step in the makeup would, by about
/// four times).
#[test]
fn a_resonance_jump_slews_the_makeup() {
    let patch = [
        param(osc_env(0, ENV_SUSTAIN), 1.0),
        param(osc_wave(0), OscWave::Basic(BasicWave::Sine).index() as f64),
        param(PARAM_FILTER_TYPE, FILTER_C1 as f64),
        param(PARAM_FILTER_RESONANCE, 50.0),
    ];
    let jump = SR as usize;
    let notes = [
        (0, TimedEvent::On(0, C4, 1.0)),
        (jump, param(PARAM_FILTER_RESONANCE, 90.0)),
    ];
    let (l, _) = render(&patch, &notes, 2.0);
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let steady = step(&l[l.len() - 4800..]);
    let around = step(&l[jump - 480..jump + 4800]);
    assert!(around <= steady * 1.02, "{around} against {steady}");
}
