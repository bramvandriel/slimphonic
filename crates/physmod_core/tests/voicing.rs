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

/// Level (dB) of the partial nearest `f` in Hann frames of `frame` s.
fn partial_track(x: &[f32], f: f64, frame: f64) -> Vec<f64> {
    let n = (frame * FS) as usize;
    let w = 2.0 * std::f64::consts::PI * f / FS;
    x.chunks(n)
        .filter(|c| c.len() == n)
        .map(|c| {
            let (mut a, mut b) = (0.0, 0.0);
            for (i, v) in c.iter().enumerate() {
                let h = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
                a += f64::from(*v) * h * (w * i as f64).cos();
                b += f64::from(*v) * h * (w * i as f64).sin();
            }
            db((a * a + b * b).sqrt() / n as f64)
        })
        .collect()
}

/// T60 (s) of the partial at `f`: a least-squares slope from `t0` until
/// 40 dB down or the end.
fn t60_of(x: &[f32], f: f64, t0: f64) -> f64 {
    let frame = 0.1f64.max(8.0 / f);
    let tr = partial_track(x, f, frame);
    let i0 = (t0 / frame) as usize;
    let Some(&start) = tr.get(i0) else {
        return f64::NAN;
    };
    let pts: Vec<(f64, f64)> = tr
        .iter()
        .enumerate()
        .skip(i0)
        .take_while(|(_, v)| **v > start - 40.0)
        .map(|(i, v)| (i as f64 * frame, *v))
        .collect();
    let n = pts.len() as f64;
    if n < 3.0 {
        return f64::NAN;
    }
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    -60.0 / (sxy / sxx)
}

/// The fundamental's level at `t` s re 0.2 s (100 ms frames).
fn f0_drop_db(x: &[f32], f0: f64, t: f64) -> f64 {
    let tr = partial_track(x, f0, 0.1);
    tr[(t / 0.1) as usize] - tr[2]
}

fn hz(key: u8) -> f64 {
    440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0)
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
/// C6 at v127 under a 4.5 kHz centroid over 0.2-0.8 s.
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
    // Averaged over 0.2-0.8 s: at one instant the unison's ~1 Hz beat in
    // the treble can null the fundamental.
    let c6_note = note("Concert Grand", &[], 84, 127, 1.0, 0.9);
    let c6 = (2..=8)
        .map(|i| centroid_at(&c6_note, 0.1 * i as f64))
        .sum::<f64>()
        / 7.0;
    println!(
        "Grand C4 at 0.1 s: v40 {v40:.0}, v100 {v100:.0}, v127 {v127:.0} Hz; Brightness \
         0.3 {dull:.0}, 1.0 {bright:.0} Hz; C6 v127 over 0.2-0.8 s {c6:.0} Hz"
    );
    assert!(v100 >= 600.0, "C4 v100: {v100:.0} Hz");
    assert!(v127 >= 1.5 * v40, "C4 v127 {v127:.0} vs v40 {v40:.0} Hz");
    assert!(
        bright >= 1.3 * dull,
        "Brightness 0.3 {dull:.0}, 1.0 {bright:.0} Hz"
    );
    assert!(c6 < 4500.0, "C6 v127: {c6:.0} Hz");
}

/// Step 2, the piano's sustain: on the Concert Grand (Bridge mobility
/// 0.35, Unison detune 1.5) C4's fundamental at 1 s is within 20 dB of its
/// level at 0.2 s (-32 dB before: three strings in phase drained into a
/// bridge at mobility 1, a 1.4 s T60 against the 25 s set) and E1's
/// fundamental rings a T60 of at least 8 s (6.4 s before).
#[test]
fn the_grand_sustains() {
    let c4 = note("Concert Grand", &[], 60, 100, 2.0, 1.5);
    let drop = f0_drop_db(&c4, hz(60), 1.0);
    let e1 = note("Concert Grand", &[], 28, 100, 9.0, 8.0);
    let t60 = t60_of(&e1, hz(28), 0.3);
    println!("Grand C4 at 1 s: {drop:+.1} dB re 0.2 s; E1 T60 {t60:.1} s");
    assert!(drop > -20.0, "C4: {drop:.1} dB");
    assert!(t60 >= 8.0, "E1: {t60:.1} s");
}

/// Step 3, a bright harp: the Concert Harp's C5 has a centroid of at
/// least 1 kHz 0.1 s in (573 Hz before: the fingertip's 1.2 ms release
/// outlasted the treble's periods) and G6's first 50 ms are within 10 dB
/// of C4's (16 dB under before), on both tiers; Brightness under the
/// knob's middle leaves the release alone.
#[test]
fn the_harp_is_bright() {
    for q in [0.0, 1.0] {
        let harp = |key: u8, set: &[(&str, f64)]| {
            let mut all = vec![("Quality", q)];
            all.extend_from_slice(set);
            note("Concert Harp", &all, key, 100, 1.0, 0.6)
        };
        let onset = |x: &[f32]| db(rms(&x[..(0.05 * FS) as usize]));
        let c5 = centroid_at(&harp(72, &[]), 0.1);
        let (c4, g6) = (harp(60, &[]), harp(91, &[]));
        let gap = onset(&c4) - onset(&g6);
        println!("Harp tier {q}: C5 centroid {c5:.0} Hz, G6 onset {gap:.1} dB under C4's");
        assert!(c5 >= 1000.0, "tier {q}: C5 {c5:.0} Hz");
        assert!(gap <= 10.0, "tier {q}: G6 {gap:.1} dB under C4");
    }
    use physmod_core::instrument::Instrument;
    let mut inst = Instrument::new();
    inst.set_param_now(param_id("Exciter"), 1.0);
    inst.set_param_now(param_id("Brightness"), 0.5);
    let pluck = |inst: &Instrument| match inst.note_spec(96, 0.8).0.exciter {
        physmod_core::engine::ExciterSpec::RaisedCosinePluck(p) => p.release_cap,
        other => panic!("{other:?}"),
    };
    assert_eq!(pluck(&inst), f64::INFINITY);
    inst.set_param_now(param_id("Brightness"), 0.9);
    assert!(pluck(&inst) < 1.0 / hz(96));
}

/// *Unison detune* spreads a note's strings around its pitch, strings 2
/// and 3 either side of string 1, on top of their own Fine; the Init
/// spread is 1.2 cents.
#[test]
fn unison_detune_spreads_the_strings() {
    use physmod_core::instrument::Instrument;
    let mut inst = Instrument::new();
    inst.set_param_now(param_id("Strings"), 2.0);
    let (spec, _) = inst.note_spec(60, 0.8);
    assert_eq!(spec.detune_cents, [0.0, 0.6, -0.6]);
    inst.set_param_now(param_id("Unison detune"), 3.0);
    inst.set_param_now(param_id("Strings"), 1.0);
    let (spec, _) = inst.note_spec(60, 0.8);
    assert_eq!(spec.strings, 2);
    assert_eq!(&spec.detune_cents[..2], &[-1.5, 1.5]);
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

/// `keys` struck 3 s apart and held 2.8 s, into `<WAV_ROOT>/<step>/<name>.wav`.
fn sustain_wav(step: &str, name: &str, preset: &str, keys: &[u8], vel: u8) {
    let mut ev = Vec::new();
    for (i, &k) in keys.iter().enumerate() {
        let t = i as f64 * 3.0;
        ev.push((t, Ev::On(k, vel)));
        ev.push((t + 2.8, Ev::Off(k)));
    }
    let mut inst = preset_instrument(preset, &env_set(), 512);
    let len = keys.len() as f64 * 3.0 + 1.0;
    let (l, r) = render_events(&mut inst, &ev, len, 512);
    std::env::set_var("SLIMPHONIC_BUGHUNT_WAV", format!("{WAV_ROOT}/{step}"));
    write_wav(name, &l, &r);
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
        "2" => {
            for preset in ["Concert Grand", "Old Upright"] {
                println!(
                    "{preset} [{tag}]: chord {:.1} dBFS",
                    chord_rms_db(preset, 3.0, 5.0)
                );
                for key in [21u8, 28, 36, 48, 60, 72, 84] {
                    let f0 = hz(key);
                    let x = note(preset, &[], key, 100, 9.0, 8.0);
                    let tr = partial_track(&x, f0, 0.1);
                    let at =
                        |t: f64| tr.get((t / 0.1) as usize).copied().unwrap_or(f64::NAN) - tr[2];
                    println!(
                        "  k{key}: f0 re 0.2 s: 0.5 s {:+.0}, 1 s {:+.0}, 2 s {:+.0}, 4 s {:+.0}, 7 s {:+.0} dB | T60 0.3-on {:.1} s, from 2 s {:.1} s | rms 0.6-1 s {:.1} dB",
                        at(0.5),
                        at(1.0),
                        at(2.0),
                        at(4.0),
                        at(7.0),
                        t60_of(&x, f0, 0.3),
                        t60_of(&x, f0, 2.0),
                        db(rms(&x[(0.6 * FS) as usize..FS as usize]))
                    );
                }
                let keys = [28u8, 36, 48, 60, 72, 84];
                let name = format!("{}_{tag}_v100", preset.replace(' ', "_"));
                sustain_wav("2-sustain", &name, preset, &keys, 100);
            }
        }
        "3" => {
            let preset = "Concert Harp";
            println!(
                "{preset} [{tag}]: chord {:.1} dBFS",
                chord_rms_db(preset, 3.0, 4.0)
            );
            for q in [0.0, 1.0] {
                for key in [36u8, 48, 60, 72, 84, 91, 96] {
                    let x = note(preset, &[("Quality", q)], key, 100, 1.0, 0.8);
                    let frame = |t: f64| db(rms(&x[(t * FS) as usize..((t + 0.05) * FS) as usize]));
                    println!(
                        "  Q{q} k{key}: centroid {:5.0}/{:5.0} Hz, {:5.1} LU, 0.6 s {:+.0} dB re 0.05 s, pk {:.2}",
                        centroid_at(&x, 0.1),
                        centroid_at(&x, 0.5),
                        common::loudness(&x[..(0.4 * FS) as usize]),
                        frame(0.6) - frame(0.05),
                        peak(&x)
                    );
                }
            }
            let keys = [36u8, 43, 48, 55, 60, 67, 72, 79, 84, 91, 96];
            for vel in [60u8, 100, 127] {
                let name = format!("Concert_Harp_{tag}_v{vel}");
                scale_wav("3-harp", &name, preset, &keys, vel);
            }
        }
        _ => println!("no step {step}"),
    }
}
