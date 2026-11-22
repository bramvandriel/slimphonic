//! `#[ignore]`d: the ageing's half-life, fitted against the full source notes, and the
//! baseline comparison of the held grand note with them.
//!
//! `SLIMPHONIC_PIANO_SET=<grand> cargo test --release ageing_fit -- --ignored --nocapture`
//! (the source is read-only at `~/Samples/AccurateSalamander/48khz24bit`).

use crate::ageing::Rate;
use crate::set::SoundSet;
use crate::{Caps, Engine};
use std::path::PathBuf;
use std::sync::Arc;

const RATE: f64 = 48_000.0;
const WINDOW: usize = 16_384;

/// The note's source file (mono mix) and its declared rate.
pub fn source_note(key: u8, name: &str, layer: u32) -> Option<(Vec<f32>, f64)> {
    // `SLIMPHONIC_PIANO_SOURCE` is the Accurate-Salamander folder (the one holding `48khz24bit`).
    let root = match std::env::var_os("SLIMPHONIC_PIANO_SOURCE") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join("Samples/AccurateSalamander"),
    };
    let dir = root.join("48khz24bit");
    let path = dir.join(format!("{key:03}_{name}v{layer:02}.flac"));
    let d = audio_decode::decode_mono_or_stereo(&path).ok()?;
    let ch = usize::from(d.channels);
    let mono = d
        .samples
        .chunks(ch)
        .map(|f| f.iter().sum::<f32>() / ch as f32)
        .collect();
    Some((mono, f64::from(d.sample_rate)))
}

/// The Hann-windowed spectral centroid in Hz of the window centred at `secs`.
pub fn centroid_at(x: &[f32], rate: f64, secs: f64) -> f64 {
    let start = ((secs * rate) as usize).saturating_sub(WINDOW / 2);
    let window = fft::hann_window(WINDOW);
    let twiddles = fft::precompute_twiddles(WINDOW);
    let mut slice = vec![0.0f32; WINDOW];
    for (i, s) in slice.iter_mut().enumerate() {
        *s = x.get(start + i).copied().unwrap_or(0.0);
    }
    let power = fft::power_spectrum_with_twiddles(&slice, &window, &twiddles);
    let (mut sum, mut weighted) = (0.0, 0.0);
    for (bin, &p) in power.iter().enumerate() {
        sum += f64::from(p);
        weighted += f64::from(p) * bin as f64 * rate / WINDOW as f64;
    }
    weighted / sum.max(1e-30)
}

pub(crate) fn held(set: &Arc<SoundSet>, key: u8, velocity: f64, secs: f64) -> Vec<f32> {
    held_aged(set, key, velocity, secs, None)
}

/// `held` with one half-life (seconds) and floor (in partials of the key) for every key's
/// ageing low-pass, as the fit tries them.
fn held_aged(
    set: &Arc<SoundSet>,
    key: u8,
    velocity: f64,
    secs: f64,
    ageing: Option<(f32, f32)>,
) -> Vec<f32> {
    let mut e = Engine::new(set.clone(), Caps::default(), RATE);
    if let Some((half_life_secs, floor)) = ageing {
        for (k, rate) in e.rates.iter_mut().enumerate() {
            let f0 = 440.0 * 2f32.powf((k as f32 - 69.0) / 12.0);
            *rate = Rate {
                half_life_secs,
                floor_hz: floor * f0,
            };
        }
    }
    e.note_on(key, velocity, 0);
    let n = (secs * RATE) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    e.render(&mut l, &mut r);
    l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect()
}

const KEYS: [(u8, &str); 4] = [(21, "A0"), (36, "C2"), (60, "C4"), (84, "C6")];
const TIMES: [f64; 6] = [0.5, 1.0, 2.0, 4.0, 5.0, 8.0];
/// The kept layer nearest velocity 100 is source layer 11 (file v12) in the built grand.
const LAYER: u32 = 12;

pub(crate) fn grand() -> Option<Arc<SoundSet>> {
    let dir = std::env::var_os("SLIMPHONIC_PIANO_SET")?;
    Some(Arc::new(
        SoundSet::load(dir.as_ref()).expect("the grand loads"),
    ))
}

#[test]
#[ignore]
fn ageing_fit_source_centroids() {
    for (key, name) in KEYS {
        let Some((x, rate)) = source_note(key, name, LAYER) else {
            println!("no source for {name}");
            continue;
        };
        let row: Vec<String> = TIMES
            .iter()
            .map(|&t| format!("{:.0}", centroid_at(&x, rate, t)))
            .collect();
        println!(
            "source {name} ({rate} Hz, {:.1} s): centroid at {TIMES:?} s = {row:?}",
            x.len() as f64 / rate
        );
    }
}

/// The half-life and floor, per register, that bring our held note's centroid closest (RMS of
/// the log ratio) to the source's at 0.5, 1.5 and 3 s after the loop starts.
#[test]
#[ignore]
fn ageing_fit_half_lives() {
    let Some(set) = grand() else { return };
    let halves = [
        0.25f32, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 1e6,
    ];
    let floors = [1.0f32, 1.5, 2.0, 3.0];
    for (key, name) in KEYS {
        let Some((src, rate)) = source_note(key, name, LAYER) else {
            continue;
        };
        let root = set.roots.iter().find(|r| r.midi == key).expect("a root");
        let loop_start = root.samples[2].loop_points.expect("a loop").start;
        let from =
            (loop_start - u64::from(set.pre_roll_frames)) as f64 / f64::from(set.sample_rate);
        let times: Vec<f64> = [0.5, 1.5, 3.0]
            .iter()
            .map(|d| from + d)
            .filter(|t| (t + 0.4) * rate < src.len() as f64)
            .collect();
        let want: Vec<f64> = times.iter().map(|&t| centroid_at(&src, rate, t)).collect();
        let mut best = (f64::MAX, 0.0f32, 0.0f32);
        for &h in &halves {
            for &f in &floors {
                let ours = held_aged(&set, key, 100.0, 12.0, Some((h, f)));
                let got: Vec<f64> = times.iter().map(|&t| centroid_at(&ours, RATE, t)).collect();
                let err = got
                    .iter()
                    .zip(&want)
                    .map(|(g, w)| (g / w).ln().powi(2))
                    .sum::<f64>()
                    .sqrt();
                if err < best.0 {
                    best = (err, h, f);
                }
                if f == 1.5 {
                    println!(
                        "{name} half-life {h} floor {f}: error {err:.3}, centroids {:?}",
                        got.iter().map(|c| c.round()).collect::<Vec<_>>()
                    );
                }
            }
        }
        println!("{name}: loop from {from:.2} s; best half-life {} s floor {} partials (error {:.3}); source at {times:?} = {:?}", best.1, best.2, best.0, want.iter().map(|c| c.round()).collect::<Vec<_>>());
    }
}
