//! Measurements of the unison and the cross-mod, run by hand:
//! `cargo test --release diag_ -- --ignored --nocapture --test-threads=1`.
//! Each prints one line per render; with `SLIMPHONIC_UNISON_DIAG_DIR` set,
//! each render is also written there as a float WAV, its name prefixed by
//! `SLIMPHONIC_UNISON_DIAG_TAG` (e.g. `before`/`after`) for an A/B.

use super::plugin_tests::{new_synth, param};
use super::*;
use clap_test_host::{EventList, TimedEvent};

const SR: f64 = 48_000.0;
const BLOCK: usize = 256;
/// MIDI C3 (130.81 Hz).
const C3: i16 = 48;

fn f0(note: i16) -> f64 {
    440.0 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

/// Renders `secs` of `notes` held from frame 0 with `patch` set first.
fn render(patch: &[TimedEvent], notes: &[i16], secs: f64) -> (Vec<f32>, Vec<f32>) {
    let synth = new_synth();
    let mut first: Vec<TimedEvent> = patch.to_vec();
    first.extend(notes.iter().map(|&n| TimedEvent::On(0, n, 1.0)));
    let blocks = (secs * SR) as usize / BLOCK;
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let events = if b == 0 {
            EventList::new(&first)
        } else {
            EventList::new(&[])
        };
        synth.process_events(None, &mut l, &mut r, &events);
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

fn save(name: &str, l: &[f32], r: &[f32]) {
    let Some(dir) = std::env::var_os("SLIMPHONIC_UNISON_DIAG_DIR") else {
        return;
    };
    let tag = std::env::var("SLIMPHONIC_UNISON_DIAG_TAG").unwrap_or_default();
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let interleaved: Vec<f32> = l.iter().zip(r).flat_map(|(&a, &b)| [a, b]).collect();
    let path = dir.join(format!("{tag}-{name}.wav"));
    wav_writer::write_wav_f32(&path, 2, SR as u32, &interleaved).unwrap();
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|&v| v as f64 * v as f64).sum()
}

/// Power spectrum of `x` (zero-padded or cut to 2^17), with the bin width.
fn spectrum(x: &[f32]) -> (Vec<f32>, f64) {
    let n = 1 << 17;
    let mut buf = vec![0.0f32; n];
    let len = x.len().min(n);
    buf[..len].copy_from_slice(&x[..len]);
    let window = fft::hann_window(n);
    let twiddles = fft::precompute_twiddles(n);
    (
        fft::power_spectrum_with_twiddles(&buf, &window, &twiddles),
        SR / n as f64,
    )
}

fn band(p: &[f32], bin_hz: f64, lo: f64, hi: f64) -> f64 {
    let a = (lo / bin_hz).max(0.0) as usize;
    let b = ((hi / bin_hz) as usize).min(p.len() - 1);
    p[a..=b].iter().map(|&v| v as f64).sum()
}

/// The steady part of a held note: 0.5 s .. 3.2 s.
fn steady(x: &[f32]) -> &[f32] {
    &x[(0.5 * SR) as usize..((3.2 * SR) as usize).min(x.len())]
}

struct Stereo {
    mid_db: f64,
    side_over_mid_db: f64,
    correlation: f64,
}

fn stereo(l: &[f32], r: &[f32]) -> Stereo {
    let (mut mm, mut ss, mut lr, mut ll, mut rr) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (&a, &b) in l.iter().zip(r) {
        let (a, b) = (a as f64, b as f64);
        let (m, s) = ((a + b) * 0.5, (a - b) * 0.5);
        mm += m * m;
        ss += s * s;
        lr += a * b;
        ll += a * a;
        rr += b * b;
    }
    let n = l.len() as f64;
    Stereo {
        mid_db: db(mm / n),
        side_over_mid_db: db(ss / mm),
        correlation: lr / (ll * rr).sqrt().max(1e-30),
    }
}

/// How the mid's level wobbles: the standard deviation, in dB, of its
/// 20 ms RMS (the flanging/beating a listener hears as a sweep).
fn level_wobble_db(mid: &[f32]) -> f64 {
    let w = (0.02 * SR) as usize;
    let levels: Vec<f64> = mid
        .chunks_exact(w)
        .map(|c| db(energy(c) / w as f64))
        .collect();
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    (levels.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / levels.len() as f64).sqrt()
}

/// Of the energy within half a fundamental of the first 40 harmonics, the
/// share more than 1 Hz away from the exact harmonic: how far unison has
/// smeared each partial (0 = a pure tone's line spectrum).
fn smear(mid: &[f32], fund: f64) -> f64 {
    let (p, bin_hz) = spectrum(mid);
    let (mut near, mut total) = (0.0, 0.0);
    for h in 1..=40 {
        let c = fund * h as f64;
        near += band(&p, bin_hz, c - 1.0, c + 1.0);
        total += band(&p, bin_hz, c - fund / 2.0, c + fund / 2.0);
    }
    1.0 - near / total
}

fn mid_of(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).map(|(a, b)| (a + b) * 0.5).collect()
}

/// Onset (10..30 ms) RMS over steady RMS, dB: a coherent start shows as
/// a level bump.
fn onset_bump_db(mid: &[f32]) -> f64 {
    let onset = &mid[(0.010 * SR) as usize..(0.030 * SR) as usize];
    let st = steady(mid);
    db(energy(onset) / onset.len() as f64) - db(energy(st) / st.len() as f64)
}

/// Osc 3 alone, a saw, `n` unison voices (the panel's unison oscillator).
fn osc3_unison(n: f64, wave: f64) -> Vec<TimedEvent> {
    vec![
        param(osc_level(0), 0.0),
        param(osc_level(2), 1.0),
        param(osc_wave(2), wave),
        param(PARAM_UNISON_VOICES, n),
        param(PARAM_SUSTAIN, 1.0),
    ]
}

#[test]
#[ignore = "diagnostic: run by hand"]
fn diag_unison_saw() {
    // Each build's own defaults (what a fresh instance plays), then one
    // fixed setting both builds share, so layout and phases compare alone.
    let settings: [(&str, Vec<TimedEvent>); 2] = [
        ("defaults", vec![]),
        (
            "detune 20 width 70",
            vec![
                param(PARAM_UNISON_DETUNE, 20.0),
                param(PARAM_UNISON_WIDTH, 70.0),
            ],
        ),
    ];
    for (label, extra) in settings {
        println!("[diag] Osc 3 saw at C3, {label}, steady 0.5..3.2 s");
        for n in [1.0, 3.0, 5.0, 7.0] {
            let mut patch = osc3_unison(n, SAW_WAVE);
            patch.extend(extra.iter().copied());
            let (l, r) = render(&patch, &[C3], 3.5);
            if extra.is_empty() {
                save(&format!("saw-c3-unison{n}"), &l, &r);
            } else {
                save(&format!("saw-c3-unison{n}-detune20-width70"), &l, &r);
            }
            let mid = mid_of(&l, &r);
            let st = stereo(steady(&l), steady(&r));
            let power =
                db((energy(steady(&l)) + energy(steady(&r))) / 2.0 / steady(&l).len() as f64);
            println!(
                "[diag] voices {n}: L+R power {power:6.2} dB | mid {:6.2} dB | side/mid {:6.2} dB | \
                 corr {:5.3} | wobble {:5.2} dB | smear {:5.3} | onset bump {:+5.2} dB",
                st.mid_db,
                st.side_over_mid_db,
                st.correlation,
                level_wobble_db(steady(&mid)),
                smear(steady(&mid), f0(C3)),
                onset_bump_db(&mid),
            );
        }
    }
    let (l, r) = render(&osc3_unison(5.0, SAW_WAVE), &[C3, C3 + 4, C3 + 7], 3.5);
    save("saw-c3-chord-unison5", &l, &r);
    let st = stereo(steady(&l), steady(&r));
    println!(
        "[diag] chord C3-E3-G3, 5 voices, defaults: mid {:6.2} dB | side/mid {:6.2} dB | corr {:5.3}",
        st.mid_db, st.side_over_mid_db, st.correlation
    );
}

/// Two notes in a row on a fresh voice each time: do they start alike?
#[test]
#[ignore = "diagnostic: run by hand"]
fn diag_unison_repeat() {
    let synth = new_synth();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut starts = Vec::new();
    for _ in 0..2 {
        let mut ev = osc3_unison(5.0, SAW_WAVE);
        ev.push(TimedEvent::On(0, C3, 1.0));
        let mut first = Vec::new();
        for b in 0..20 {
            let events = if b == 0 {
                EventList::new(&ev)
            } else {
                EventList::new(&[])
            };
            synth.process_events(None, &mut l, &mut r, &events);
            first.extend_from_slice(&l);
        }
        synth.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::Off(0, C3)]),
        );
        for _ in 0..100 {
            synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
        }
        starts.push(first);
    }
    let diff = starts[0]
        .iter()
        .zip(&starts[1])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    println!("[diag] 5 voices, two notes' first 107 ms: largest difference {diff:.4}");

    // The onset bump over 16 notes in a row (each its own phases).
    let synth = new_synth();
    let mut bumps = Vec::new();
    for _ in 0..16 {
        let mut ev = osc3_unison(5.0, SAW_WAVE);
        ev.push(TimedEvent::On(0, C3, 1.0));
        let mut mid = Vec::new();
        for b in 0..(3.3 * SR) as usize / BLOCK {
            let events = if b == 0 {
                EventList::new(&ev)
            } else {
                EventList::new(&[])
            };
            synth.process_events(None, &mut l, &mut r, &events);
            mid.extend(l.iter().zip(&r).map(|(a, b)| (a + b) * 0.5));
        }
        synth.process_events(
            None,
            &mut l,
            &mut r,
            &EventList::new(&[TimedEvent::Off(0, C3)]),
        );
        for _ in 0..100 {
            synth.process_events(None, &mut l, &mut r, &EventList::new(&[]));
        }
        bumps.push(onset_bump_db(&mid));
    }
    let mean = bumps.iter().sum::<f64>() / bumps.len() as f64;
    let (lo, hi) = bumps
        .iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    println!(
        "[diag] 5 voices, onset bump over 16 notes: mean {mean:+5.2} dB, {lo:+5.2}..{hi:+5.2}"
    );
}

/// The Osc 2 -> Osc 3 cross-mod with Osc 3 at 1 and at 5 voices. Sine
/// target: the share of the energy the modulation moved off the carrier.
/// Saw target: the energy between
/// the harmonics (inharmonic products, dB of the total) and how far each
/// harmonic's level is from the one-voice render of the same patch (mean
/// |dB| over harmonics 1..40): a stack that keeps the modulated timbre
/// scores near 0 there. Osc 3's Detune 7 and Width 70 throughout.
#[test]
#[ignore = "diagnostic: run by hand"]
fn diag_cross_mod_unison() {
    let fund = f0(C3);
    let base = |n: f64, wave: f64, kind: i32, amount: f64| {
        let mut p = osc3_unison(n, wave);
        p.extend([
            param(osc_level(1), 0.0),
            param(osc_wave(1), SINE_WAVE),
            param(mod_type(1), kind as f64),
            param(mod_amount(1), amount),
            // The old defaults, fixed so both builds compare like for like.
            param(PARAM_UNISON_DETUNE, 7.0),
            param(PARAM_UNISON_WIDTH, 70.0),
        ]);
        p
    };
    let harmonics = |x: &[f32]| -> (Vec<f64>, f64) {
        let (p, bin_hz) = spectrum(x);
        let total = band(&p, bin_hz, 20.0, 20_000.0);
        let per_harmonic: Vec<f64> = (1..=40)
            .map(|h| {
                band(
                    &p,
                    bin_hz,
                    fund * (h as f64 - 0.25),
                    fund * (h as f64 + 0.25),
                )
            })
            .collect();
        let between: f64 = (0..40)
            .map(|h| band(&p, bin_hz, fund * (h as f64 + 0.3), fund * (h as f64 + 0.7)))
            .sum();
        (per_harmonic, db(between / total))
    };
    for (kind, label, amount) in [
        (MOD_FM, "FM", 0.05),
        (MOD_FM, "FM", 0.15),
        (MOD_AM, "AM", 0.8),
    ] {
        {
            let mut mono = Vec::new();
            for n in [1.0, 5.0] {
                let (l, r) = render(&base(n, SINE_WAVE, kind, amount), &[C3], 3.5);
                let mid = mid_of(&l, &r);
                let (p, bin_hz) = spectrum(steady(&mid));
                let moved = 1.0
                    - band(&p, bin_hz, fund * 0.75, fund * 1.25) / band(&p, bin_hz, 20.0, 20_000.0);
                let (sl, sr) = render(&base(n, SAW_WAVE, kind, amount), &[C3], 3.5);
                let (per_harmonic, between_db) = harmonics(steady(&mid_of(&sl, &sr)));
                let (ul, ur) = render(&base(n, SAW_WAVE, kind, 0.0), &[C3], 3.5);
                let added_db = between_db - harmonics(steady(&mid_of(&ul, &ur))).1;
                if n == 1.0 {
                    mono = per_harmonic.clone();
                }
                let vs_mono = per_harmonic
                    .iter()
                    .zip(&mono)
                    .map(|(a, b)| (db(*a) - db(*b)).abs())
                    .sum::<f64>()
                    / mono.len() as f64;
                {
                    save(
                        &format!("{label}{amount}-osc2-to-osc3-sine-unison{n}"),
                        &l,
                        &r,
                    );
                    save(
                        &format!("{label}{amount}-osc2-to-osc3-saw-unison{n}"),
                        &sl,
                        &sr,
                    );
                }
                println!(
                    "[diag] {label} {amount:4.2} Osc 2 -> Osc 3 voices {n}: \
                     sine moved {moved:5.3} | saw: between harmonics {between_db:6.1} dB \
                     ({added_db:+5.1} dB by the mod), harmonics vs 1 voice {vs_mono:5.2} dB"
                );
            }
        }
    }
}
