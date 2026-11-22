//! `#[ignore]`d: the pitch of a real set through the engine, key by key, against equal
//! temperament plus the tuner's stretch the key plan interpolates.

use crate::keymap::stretch_cents;
use crate::test_support::render;
use crate::{Caps, Engine, SoundSet};

/// Above this the fundamental is read from the spectrum (YIN's range ends near it).
const YIN_LIMIT_HZ: f64 = 2000.0;

/// The strongest partial within 60 ct of `expected_hz` in `x` (Hann window, zero-padded FFT,
/// parabola through the log magnitude of the peak bin and its neighbours), in cents from
/// `expected_hz`.
fn spectral_offset_cents(x: &[f32], rate: u32, expected_hz: f64) -> Option<f64> {
    let size = 131_072;
    let window = fft::hann_window(x.len());
    let mut re: Vec<f32> = x.iter().zip(&window).map(|(s, w)| s * w).collect();
    re.resize(size, 0.0);
    let mut im = vec![0.0; size];
    fft::fft_in_place(&mut re, &mut im);
    let log_mag = |bin: usize| {
        f64::from(re[bin] * re[bin] + im[bin] * im[bin])
            .max(1e-30)
            .ln()
    };
    let bin_hz = f64::from(rate) / size as f64;
    let (lo, hi) = (
        (expected_hz * 2f64.powf(-0.05) / bin_hz) as usize,
        (expected_hz * 2f64.powf(0.05) / bin_hz) as usize,
    );
    let peak = (lo..=hi).max_by(|&a, &b| log_mag(a).total_cmp(&log_mag(b)))?;
    let (a, b, c) = (log_mag(peak - 1), log_mag(peak), log_mag(peak + 1));
    let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
    let hz = (peak as f64 + shift) * bin_hz;
    Some(1200.0 * (hz / expected_hz).log2())
}

/// The pitch error of `left` (a mono note, strike first, 1.2 s at `rate`) against
/// `expected_hz`, in cents; the same two readers for the engine and for the raw file.
fn read_error(left: &[f32], rate: u32, expected_hz: f64) -> Option<f64> {
    let heard = |from: usize, len: usize| &left[from..from + len];
    if expected_hz < YIN_LIMIT_HZ {
        let found = pitch_detect::detect_root(heard(rate as usize / 10, rate as usize), rate)?;
        let expected = 1200.0 * (expected_hz / 440.0).log2() + 6900.0;
        Some(f64::from(found.note) * 100.0 + f64::from(found.cents) - expected)
    } else {
        spectral_offset_cents(
            heard(rate as usize / 50, rate as usize / 2),
            rate,
            expected_hz,
        )
    }
}

fn expected_hz(key: u8, stretch: f64) -> f64 {
    440.0 * 2f64.powf((f64::from(key) - 69.0 + stretch / 100.0) / 12.0)
}

/// The key's pitch error in cents (heard minus expected) at `host_rate`, playing `velocity`.
fn pitch_error(
    set: &std::sync::Arc<SoundSet>,
    host_rate: u32,
    key: u8,
    velocity: f64,
) -> Option<f64> {
    let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(host_rate));
    engine.note_on(key, velocity, 0);
    let (left, right) = render(&mut engine, host_rate as usize * 12 / 10);
    // The mono mix, as the set builder reads a root: the channels of a stereo piano hold
    // strings of a unison a few cents apart.
    let mono: Vec<f32> = left
        .iter()
        .zip(&right)
        .map(|(l, r)| 0.5 * (l + r))
        .collect();
    read_error(
        &mono,
        host_rate,
        expected_hz(key, stretch_cents(set, f64::from(key))),
    )
}

/// The same reading of the decoded file itself (mono mix, from the strike), against the
/// root's equal-tempered pitch plus the manifest's `cents`.
fn file_error(set: &SoundSet, root: usize, layer: usize) -> Option<f64> {
    let r = &set.roots[root];
    let audio = &r.samples[layer].audio;
    let from = set.pre_roll_frames as usize;
    let mono: Vec<f32> = (from..audio.frames.min(from + set.sample_rate as usize * 12 / 10))
        .map(|i| {
            let frame = &audio.samples[i * audio.channels..(i + 1) * audio.channels];
            frame.iter().map(|&s| f32::from(s)).sum::<f32>() / audio.channels as f32 / 32768.0
        })
        .collect();
    if mono.len() < set.sample_rate as usize * 12 / 10 {
        return None;
    }
    read_error(
        &mono,
        set.sample_rate,
        expected_hz(r.midi, f64::from(r.cents)),
    )
}

fn cell(e: Option<f64>) -> String {
    e.map_or("  none".to_string(), |e| format!("{e:+6.1}"))
}

/// `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release real_set_pitch -- --ignored --nocapture`
#[test]
#[ignore]
fn real_set_pitch_table() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to measure");
        return;
    };
    let set = std::sync::Arc::new(SoundSet::load(dir.as_ref()).expect("the real set loads"));
    let roots: Vec<u8> = set.roots.iter().map(|r| r.midi).collect();
    let first = *roots.iter().min().unwrap();
    let last = *roots.iter().max().unwrap();
    let mut others = (first..=last).filter(|k| !roots.contains(k));
    let sixth: Vec<u8> = std::iter::from_fn(|| others.nth(5)).collect();
    let keys: Vec<(u8, bool)> = {
        let mut all: Vec<(u8, bool)> = roots.iter().map(|&k| (k, true)).collect();
        all.extend(sixth.iter().map(|&k| (k, false)));
        all.sort();
        all
    };
    println!(
        "{}: pitch error in cents (heard minus equal temperament + stretch), set rate {} Hz and 44100 Hz",
        set.name, set.sample_rate
    );
    let mut worst = (0.0f64, 0u8, 0u32);
    for (key, is_root) in keys {
        let cells: Vec<String> = [set.sample_rate, 44_100]
            .iter()
            .map(|&rate| {
                let e = pitch_error(&set, rate, key, 100.0);
                if let Some(e) = e.filter(|e| e.abs() > worst.0.abs()) {
                    worst = (e, key, rate);
                }
                cell(e)
            })
            .collect();
        println!(
            "  key {key:>3} {:<5} stretch {:+5.1}: {}",
            if is_root { "root" } else { "" },
            stretch_cents(&set, f64::from(key)),
            cells.join("  ")
        );
    }
    println!(
        "largest error {:+.1} ct at key {} ({} Hz)",
        worst.0, worst.1, worst.2
    );

    // At a root the engine plays the file as recorded (ratio 1 at the set's rate): each layer
    // played at its own centre must read what the file itself reads, whatever the manifest's
    // cents say.
    println!("per root and layer: file | engine at the set's rate | engine at 44100 Hz (error vs manifest cents)");
    let mut engine_off = 0.0f64;
    for (r, root) in set.roots.iter().enumerate() {
        let mut line = format!("  root {:>3} cents {:+5.1}:", root.midi, root.cents);
        for (l, layer) in set.layers.iter().enumerate() {
            let velocity = f64::from(layer.velocity_centre);
            let file = file_error(&set, r, l);
            let own = pitch_error(&set, set.sample_rate, root.midi, velocity);
            let other = pitch_error(&set, 44_100, root.midi, velocity);
            if let (Some(f), Some(o)) = (file, own) {
                engine_off = engine_off.max((f - o).abs());
            }
            line += &format!("  [{} | {} | {}]", cell(file), cell(own), cell(other));
        }
        println!("{line}");
    }
    println!(
        "largest difference between the engine at the set's rate and the file: {engine_off:.2} ct"
    );
}
