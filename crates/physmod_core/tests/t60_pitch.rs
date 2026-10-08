//! A string's T60 falls with its pitch (review C4): the fundamental's T60
//! of each factory preset at C2, A3 and C6.

mod common;
#[path = "common/preset.rs"]
mod preset;

use physmod_core::analysis::{band_envelope_db, fit_t60};
use preset::Ev;

const FS: f64 = 48_000.0;

/// The fundamental's T60 (s) of `preset` at `key`, v100, held.
pub fn t60(preset_name: &str, key: u8) -> f64 {
    let mut inst = preset::preset_instrument(preset_name, &[("Mechanics", 0.0)], 256);
    inst.set_budget_ns_at_48k(1e9);
    let seconds = 9.0;
    let (l, r) = preset::render_events(&mut inst, &[(0.0, Ev::On(key, 100))], seconds, 256);
    let x = preset::mono(&l, &r);
    let (spec, _) = inst.note_spec(key, 100.0 / 127.0);
    let f0 = spec.string.f0;
    let env = band_envelope_db(&x, FS, f0, 0.2, 0.1);
    fit_t60(&env, 0.4, seconds - 1.0)
}

const PRESETS: [&str; 6] = [
    "Concert Grand",
    "Concert Harp",
    "Old Upright",
    "Resonant Cello",
    "Tango 12-string",
    "Three-String Violin",
];

/// `cargo test --release --test t60_pitch diag_t60_pitch -- --ignored --nocapture`
#[test]
#[ignore]
fn diag_t60_pitch() {
    for name in PRESETS {
        let [c2, a3, c6] = [36u8, 57, 84].map(|k| t60(name, k));
        // A bowed preset never decays while played: its model T60 instead.
        let knob = |k: u8| {
            let inst = preset::preset_instrument(name, &[], 256);
            inst.note_spec(k, 100.0 / 127.0).0.string.t60
        };
        println!(
            "{name}: measured T60 C2 {c2:.2} s, A3 {a3:.2} s, C6 {c6:.2} s | string T60 {:.2} / {:.2} / {:.2} s",
            knob(36),
            knob(57),
            knob(84)
        );
    }
}

/// The decay falls with the pitch: the string's own T60 is longer in the
/// bass and shorter in the treble on every preset (Key follow may lean on
/// the law), and
/// the Harp's and Tango's measured fundamentals ring C2 at least 1.3 times
/// A3 and C6 at most 0.8 times, G6 less than C6. (The Upright's unison
/// beats two-stage its decay, which a single fit can't read.)
#[test]
fn a_higher_string_decays_faster() {
    for name in PRESETS {
        let model = |k: u8| {
            let inst = preset::preset_instrument(name, &[], 256);
            inst.note_spec(k, 100.0 / 127.0).0.string.t60
        };
        let (c2, a3, c6) = (model(36), model(57), model(84));
        assert!(c2 > 1.3 * a3 && c6 < 0.8 * a3, "{name}: {c2} {a3} {c6}");
    }
    for name in ["Concert Harp", "Tango 12-string"] {
        let [c2, a3, c6, g6] = [36u8, 57, 84, 91].map(|k| t60(name, k));
        println!("{name}: C2 {c2:.2}, A3 {a3:.2}, C6 {c6:.2}, G6 {g6:.2} s");
        assert!(c2 > 1.3 * a3, "{name}: C2 {c2} vs A3 {a3}");
        assert!(c6 < 0.8 * a3, "{name}: C6 {c6} vs A3 {a3}");
        assert!(g6 < c6, "{name}: G6 {g6} vs C6 {c6}");
    }
}

/// The Concert Harp (Bram's: a real harp's treble dies in under a second
/// and a half, its bass rings 8-12 s): C2 8-12 s, G6 under 1.5 s.
#[test]
fn the_harp_rings_long_in_the_bass_and_short_in_the_treble() {
    let (c2, g6) = (t60("Concert Harp", 36), t60("Concert Harp", 91));
    println!("Concert Harp: C2 {c2:.2} s, G6 {g6:.2} s");
    assert!((8.0..=12.0).contains(&c2), "C2 {c2}");
    assert!(g6 < 1.5, "G6 {g6}");
}
