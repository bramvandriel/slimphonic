//! A unison of three strings beats; real ones never null deeply because
//! no two strings are exactly alike (review C5). The probe: the fundamental's
//! envelope in the output, its deepest notch under its own trend.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::band_envelope_db;
use preset::Ev;

const FS: f64 = 48_000.0;

/// How far (dB) the fundamental's envelope falls under its straight-line
/// trend at its deepest, between 0.4 s and 4 s.
pub fn null_depth(preset_name: &str, key: u8, changes: &[(&str, f64)]) -> f64 {
    let mut inst = preset::preset_instrument(preset_name, changes, 256);
    inst.set_budget_ns_at_48k(1e9);
    let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
    let f0 = spec.string.f0;
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(key, 100))], 4.0, 256);
    let x = preset::mono(&l, &r);
    let env: Vec<(f64, f64)> = band_envelope_db(&x, FS, f0, 0.05, 0.025)
        .into_iter()
        .filter(|p| p.0 >= 0.4)
        .collect();
    // Least-squares line through the envelope.
    let n = env.len() as f64;
    let (st, sv) = env.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    let (mt, mv) = (st / n, sv / n);
    let (num, den) = env.iter().fold((0.0, 0.0), |a, p| {
        (a.0 + (p.0 - mt) * (p.1 - mv), a.1 + (p.0 - mt).powi(2))
    });
    let slope = num / den;
    env.iter()
        .map(|p| (mv + slope * (p.0 - mt)) - p.1)
        .fold(0.0, f64::max)
}

/// `cargo test --release --test unison_beats diag_unison_beats --
/// --ignored --nocapture`
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test unison_beats diag_unison_beats -- --ignored --nocapture"]
fn diag_unison_beats() {
    for preset_name in ["Concert Grand", "Old Upright"] {
        for mobility in [0.35, 1.0] {
            let mut line = format!("{preset_name} mobility {mobility}:");
            for detune in [0.0, 0.5, 0.7, 1.2, 1.5, 3.0] {
                let depths: Vec<String> = [48u8, 57, 64]
                    .iter()
                    .map(|&k| {
                        let d = null_depth(
                            preset_name,
                            k,
                            &[
                                ("Unison detune", detune),
                                ("Bridge mobility", mobility),
                                ("Age", 0.0),
                            ],
                        );
                        format!("{d:.0}")
                    })
                    .collect();
                line += &format!(" | {detune} ct: {} dB", depths.join("/"));
            }
            println!("{line}");
        }
    }
}

/// The presets as they ship: their keys' nulls at their own Unison detune.
#[test]
#[ignore = "diag: cargo test --release -p physmod_core --test unison_beats diag_unison_beats_presets -- --ignored --nocapture"]
fn diag_unison_beats_presets() {
    for preset_name in ["Concert Grand", "Old Upright", "Tango 12-string"] {
        let depths: Vec<String> = [43u8, 48, 52, 57, 60, 64, 69, 76]
            .iter()
            .map(|&k| format!("{k}: {:.0}", null_depth(preset_name, k, &[])))
            .collect();
        println!("{preset_name}: null depth {} dB", depths.join(", "));
    }
}

/// The Concert Grand's three strings lock at its Unison detune (0.6 ct)
/// and at the Init's 1.2 ct, in the keys where its unisons carry the note:
/// the fundamental's deepest notch under its trend stays under 10 dB (a
/// lock between identical strings nulls 14-17 dB).
#[test]
fn the_grand_unison_does_not_null() {
    for key in [43u8, 48, 52, 57, 60, 64] {
        let d = null_depth("Concert Grand", key, &[]);
        println!("Grand default, key {key}: {d:.1} dB");
        assert!(d < 10.0, "key {key}: {d:.1} dB");
    }
    for key in [48u8, 57] {
        let d = null_depth("Concert Grand", key, &[("Unison detune", 1.2)]);
        println!("Grand at 1.2 ct, key {key}: {d:.1} dB");
        assert!(d < 10.0, "key {key} at 1.2 ct: {d:.1} dB");
    }
}
