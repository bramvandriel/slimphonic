//! Voicing toward the real instruments (the open-items plan, 2026-10-06):
//! a brighter piano, its two-stage sustain, a bright harp, the split bow,
//! the bow's attack, the power-saver ladder. The tests hold the targets
//! through the factory preset files; `diag_voicing` prints the numbers and
//! writes WAVs (`--ignored --nocapture`, `SLIMPHONIC_VOICING=<step>`,
//! `SLIMPHONIC_VOICING_TAG=<name>`).

mod common;
#[path = "common/preset.rs"]
mod preset;

use preset::*;

/// Spectral centroid (Hz) of a 4096-point Hann window centred at `t` s.
fn centroid_at(x: &[f32], t: f64) -> f64 {
    let n = 4096;
    let from = ((t * FS) as usize).saturating_sub(n / 2);
    let w = fft::hann_window(n);
    let mut re: Vec<f32> = (0..n)
        .map(|i| x.get(from + i).copied().unwrap_or(0.0) * w[i])
        .collect();
    let mut im = vec![0.0f32; n];
    fft::fft_in_place(&mut re, &mut im);
    let (mut num, mut den) = (0.0f64, 1e-30f64);
    for k in 1..n / 2 {
        let f = k as f64 * FS / n as f64;
        let m = f64::from(re[k] * re[k] + im[k] * im[k]).sqrt();
        num += f * m;
        den += m;
    }
    num / den
}

fn strike(keys: &[u8], vel: u8, at: f64, off: f64) -> Vec<(f64, Ev)> {
    keys.iter()
        .map(|&k| (at, Ev::On(k, vel)))
        .chain(keys.iter().map(|&k| (off, Ev::Off(k))))
        .collect()
}

/// One note of `preset` (`set` on top), held `hold` s, `len` s rendered.
fn note(preset: &str, set: &[(&str, f64)], key: u8, vel: u8, hold: f64, len: f64) -> Vec<f32> {
    let mut all = env_set();
    all.extend_from_slice(set);
    let mut inst = preset_instrument(preset, &all, 512);
    let (l, r) = render_events(&mut inst, &strike(&[key], vel, 0.0, hold), len, 512);
    mono(&l, &r)
}

/// Chord RMS (dBFS) as the preset generator measures it: C3 G3 C4 E4 at
/// v100, held `hold` s, `len` s.
fn chord_rms_db(preset: &str, hold: f64, len: f64) -> f64 {
    let mut inst = preset_instrument(preset, &env_set(), 256);
    inst.set_budget_ns_at_48k(1e9);
    let (l, r) = render_events(
        &mut inst,
        &strike(&[48, 55, 60, 64], 100, 0.0, hold),
        len,
        256,
    );
    db(rms(&mono(&l, &r)))
}

/// `SLIMPHONIC_SET="Param_name=v|Param=v"` (`_` for a space): params
/// changed on top of a preset in the diagnostics.
fn env_set() -> Vec<(&'static str, f64)> {
    std::env::var("SLIMPHONIC_SET")
        .ok()
        .map(|s| {
            s.split('|')
                .filter(|kv| !kv.is_empty())
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    let k: &'static str = Box::leak(k.replace('_', " ").into_boxed_str());
                    (k, v.parse().unwrap())
                })
                .collect()
        })
        .unwrap_or_default()
}

const WAV_ROOT: &str = "/home/bramvandriel/Projects/Slimphonic/target/live/build";

/// `keys` one after another 0.9 s apart at `vel` into
/// `<WAV_ROOT>/<step>/<name>.wav`.
fn scale_wav(step: &str, name: &str, preset: &str, keys: &[u8], vel: u8) {
    let mut ev = Vec::new();
    for (i, &k) in keys.iter().enumerate() {
        let t = i as f64 * 0.9;
        ev.push((t, Ev::On(k, vel)));
        ev.push((t + 0.8, Ev::Off(k)));
    }
    let mut inst = preset_instrument(preset, &env_set(), 512);
    let len = keys.len() as f64 * 0.9 + 1.5;
    let (l, r) = render_events(&mut inst, &ev, len, 512);
    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/{step}"));
    write_wav(name, &l, &r);
}

/// Step 1, a brighter piano: the Concert Grand's C4 at v100 has a
/// centroid of at least 600 Hz 0.1 s in (326 Hz before: the felt and the
/// board's lowest modes took the top), its v127 at least 1.5 times its
/// v40's, the Brightness knob reaches the attack (0.3 -> 1.0 at least
/// x1.3; 502 vs 507 Hz before), and the hard end stays short of metallic:
/// C6 at v127 under a 4.5 kHz centroid half a second in.
#[test]
fn the_piano_brightens_with_its_hammer_and_board() {
    let grand = |set: &[(&str, f64)], key: u8, vel: u8, t: f64| {
        centroid_at(&note("Concert Grand", set, key, vel, 1.0, 0.6), t)
    };
    let (v40, v100, v127) = (
        grand(&[], 60, 40, 0.1),
        grand(&[], 60, 100, 0.1),
        grand(&[], 60, 127, 0.1),
    );
    let (dull, bright) = (
        grand(&[("Brightness", 0.3)], 60, 100, 0.1),
        grand(&[("Brightness", 1.0)], 60, 100, 0.1),
    );
    let c6 = grand(&[], 84, 127, 0.5);
    println!(
        "Grand C4 at 0.1 s: v40 {v40:.0}, v100 {v100:.0}, v127 {v127:.0} Hz; Brightness \
         0.3 {dull:.0}, 1.0 {bright:.0} Hz; C6 v127 at 0.5 s {c6:.0} Hz"
    );
    assert!(v100 >= 600.0, "C4 v100: {v100:.0} Hz");
    assert!(v127 >= 1.5 * v40, "C4 v127 {v127:.0} vs v40 {v40:.0} Hz");
    assert!(
        bright >= 1.3 * dull,
        "Brightness 0.3 {dull:.0}, 1.0 {bright:.0} Hz"
    );
    assert!(c6 < 4500.0, "C6 v127: {c6:.0} Hz");
}

/// ns of `process` per sample for a pedalled 10-note chord (C2-E5, v89)
/// on each preset and tier, no budget cap, timed over 2 s after 0.3 s;
/// `SLIMPHONIC_SET` changes params on top. `cargo test --release --test
/// voicing bench_preset_chords -- --ignored --nocapture`, nothing else
/// running, `powerprofilesctl get` beside the numbers.
#[test]
#[ignore]
fn bench_preset_chords() {
    let chord: [u8; 10] = [36, 43, 48, 52, 55, 60, 64, 67, 72, 76];
    for preset in [
        "Concert Grand",
        "Old Upright",
        "Concert Harp",
        "Resonant Cello",
    ] {
        for q in [0.0, 1.0] {
            let mut set = env_set();
            set.push(("Quality", q));
            let mut inst = preset_instrument(preset, &set, 256);
            inst.set_budget_ns_at_48k(1e9);
            inst.sustain_pedal(true, 0);
            for &k in &chord {
                inst.note_on(k, 0.7, 0);
            }
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            for _ in 0..(0.3 * FS / 256.0) as usize {
                inst.process(&mut l, &mut r);
            }
            let blocks = (2.0 * FS / 256.0) as usize;
            let start = std::time::Instant::now();
            for _ in 0..blocks {
                inst.process(&mut l, &mut r);
            }
            let ns = start.elapsed().as_nanos() as f64 / (blocks * 256) as f64;
            println!(
                "{preset:15} {}: {ns:6.0} ns/sample, {:2} voices, {:.1} % of the 20.8 us period",
                if q > 0.5 { "High" } else { "Eco " },
                inst.readouts().voices,
                ns / 20_833.0 * 100.0
            );
        }
    }
}

#[test]
#[ignore]
fn diag_voicing() {
    let step = std::env::var("SLIMPHONIC_VOICING").unwrap_or("1".into());
    let tag = std::env::var("SLIMPHONIC_VOICING_TAG").unwrap_or("after".into());
    match step.as_str() {
        "1" => {
            for (preset, hold, len) in [("Concert Grand", 3.0, 5.0), ("Old Upright", 2.5, 4.0)] {
                println!(
                    "{preset} [{tag}]: chord {:.1} dBFS",
                    chord_rms_db(preset, hold, len)
                );
                for key in [36u8, 48, 60, 72, 84, 96] {
                    let mut line = format!("  k{key}:");
                    for vel in [40u8, 100, 127] {
                        let x = note(preset, &[], key, vel, 1.0, 0.6);
                        line += &format!(
                            " v{vel} {:5.0}/{:5.0} Hz {:5.1} LU pk {:.2} |",
                            centroid_at(&x, 0.1),
                            centroid_at(&x, 0.5),
                            common::loudness(&x[..(0.4 * FS) as usize]),
                            peak(&x)
                        );
                    }
                    println!("{line}");
                }
                let keys = [36u8, 43, 48, 55, 60, 67, 72, 79, 84, 96];
                for vel in [40u8, 100, 127] {
                    let name = format!("{}_{tag}_v{vel}", preset.replace(' ', "_"));
                    scale_wav("1-brightness", &name, preset, &keys, vel);
                }
            }
        }
        "1b" => {
            for (preset, hold, len, keys) in [
                ("Resonant Cello", 2.0, 3.0, [36u8, 48, 60]),
                ("Three-String Violin", 2.0, 3.0, [55, 69, 81]),
                ("Tango 12-string", 2.0, 3.0, [40, 52, 64]),
                ("Concert Harp", 3.0, 4.0, [48, 60, 72]),
            ] {
                let mut line = format!(
                    "{preset} [{tag}]: chord {:.1} dBFS |",
                    chord_rms_db(preset, hold, len)
                );
                for key in keys {
                    let x = note(preset, &[], key, 100, 1.0, 0.6);
                    line += &format!(
                        " k{key} {:.0}/{:.0} Hz {:.1} LU",
                        centroid_at(&x, 0.1),
                        centroid_at(&x, 0.5),
                        common::loudness(&x[..(0.4 * FS) as usize])
                    );
                }
                println!("{line}");
            }
        }
        _ => println!("no step {step}"),
    }
}
