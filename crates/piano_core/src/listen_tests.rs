//! `#[ignore]`d: renders phrases from a real built set for the ear and measures the level
//! law and the pitch from the renders. Not part of CI.

use crate::keymap::stretch_cents;
use crate::{Caps, Engine, SoundSet};
use std::path::PathBuf;

const RATE: u32 = 48_000;

/// Plays `notes` (key, velocity, start second, length in seconds) for `secs` seconds.
fn play(set: &std::sync::Arc<SoundSet>, notes: &[(u8, f64, f64, f64)], secs: f64) -> Vec<f32> {
    let mut engine = Engine::new(set.clone(), Caps::default(), f64::from(RATE));
    let frames = (secs * f64::from(RATE)) as usize;
    let mut events: Vec<(usize, bool, u8, f64)> = Vec::new();
    for &(key, velocity, start, length) in notes {
        events.push(((start * f64::from(RATE)) as usize, true, key, velocity));
        events.push((
            ((start + length) * f64::from(RATE)) as usize,
            false,
            key,
            0.0,
        ));
    }
    events.sort_by_key(|e| (e.0, e.1));
    let (mut out, mut left, mut right) = (
        Vec::with_capacity(frames * 2),
        vec![0.0; 512],
        vec![0.0; 512],
    );
    let mut next = 0;
    let mut at = 0;
    while at < frames {
        while next < events.len() && events[next].0 < at + 512 {
            let (frame, on, key, velocity) = events[next];
            if on {
                engine.note_on(key, velocity, frame - at);
            } else {
                engine.note_off(key, 0.0, frame - at);
            }
            next += 1;
        }
        engine.render(&mut left, &mut right);
        for i in 0..512.min(frames - at) {
            out.push(left[i]);
            out.push(right[i]);
        }
        at += 512;
    }
    out
}

fn out_dir() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME");
    let dir = PathBuf::from(home).join(".cache/slimphonic/live/piano-listen/E2a");
    std::fs::create_dir_all(&dir).expect("create the listening folder");
    dir
}

fn write(name: &str, set: &SoundSet, audio: &[f32]) {
    let path = out_dir().join(format!("{}-{name}.wav", set.name));
    wav_writer::write_wav_f32(&path, 2, RATE, audio).expect("write a WAV");
    println!("wrote {}", path.display());
}

/// The note's level in dB: RMS of its first 200 ms, both channels.
fn level_db(set: &std::sync::Arc<SoundSet>, key: u8, velocity: f64) -> f64 {
    let audio = play(set, &[(key, velocity, 0.0, 1.0)], 0.2);
    let sum: f64 = audio.iter().map(|&x| f64::from(x).powi(2)).sum();
    10.0 * (sum / audio.len() as f64).log10()
}

/// The strongest frequency within 60 ct of `expected_hz` in `x` (left channel, Hann window,
/// 0.5 ct grid), in cents from `expected_hz`.
fn fundamental_offset_cents(x: &[f32], expected_hz: f64) -> f64 {
    let n = x.len();
    let window: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos())
        .collect();
    let magnitude = |cents: f64| {
        let w = std::f64::consts::TAU * expected_hz * 2f64.powf(cents / 1200.0) / f64::from(RATE);
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let v = f64::from(s) * window[i];
            re += v * (w * i as f64).cos();
            im += v * (w * i as f64).sin();
        }
        re * re + im * im
    };
    (-120..=120)
        .map(|c| f64::from(c) * 0.5)
        .max_by(|&a, &b| magnitude(a).total_cmp(&magnitude(b)))
        .unwrap_or(0.0)
}

/// `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release listen_phrases -- --ignored --nocapture`
#[test]
#[ignore]
fn listen_phrases() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to render");
        return;
    };
    let set = std::sync::Arc::new(SoundSet::load(dir.as_ref()).expect("the real set loads"));
    let first = set.roots[0].midi;
    let last = set.roots[set.roots.len() - 1].midi;
    println!(
        "{}: {} Hz, {} ch, roots {first}..{last}",
        set.name, set.sample_rate, set.channels
    );

    let scale: Vec<_> = (21..=108u8)
        .map(|k| (k, 90.0, f64::from(k - 21) * 0.2, 0.35))
        .collect();
    write("scale", &set, &play(&set, &scale, 88.0 * 0.2 + 2.0));

    for (name, key) in [("c2", 36u8), ("c4", 60), ("c6", 84)] {
        let notes: Vec<_> = (0..14)
            .map(|i| {
                (
                    key,
                    20.0 + f64::from(i) * 107.0 / 13.0,
                    f64::from(i) * 0.6,
                    0.5,
                )
            })
            .collect();
        write(
            &format!("velocities-{name}"),
            &set,
            &play(&set, &notes, 14.0 * 0.6 + 1.5),
        );
    }

    let machine_gun: Vec<_> = (0..16)
        .map(|i| (60u8, 80.0, f64::from(i) * 0.3, 0.25))
        .collect();
    write(
        "repeats-v80-c4",
        &set,
        &play(&set, &machine_gun, 16.0 * 0.3 + 1.5),
    );

    let chord: Vec<_> = [48u8, 52, 55, 60, 64]
        .iter()
        .map(|&k| (k, 70.0, 0.0, 3.0))
        .collect();
    write("chord", &set, &play(&set, &chord, 5.0));

    // The level of every velocity on C4, against the law and the step between neighbours.
    let levels: Vec<f64> = (1..=127)
        .map(|v| level_db(&set, 60, f64::from(v)))
        .collect();
    let boundaries: Vec<usize> = set
        .layers
        .windows(2)
        .map(|p| (usize::from(p[0].velocity_centre) + usize::from(p[1].velocity_centre)) / 2)
        .collect();
    println!("C4 level by velocity (dB re velocity 127; step to the next; law):");
    let top = levels[126];
    let (mut worst, mut worst_at) = (0.0f64, 0);
    for v in 1..=127usize {
        let step = levels.get(v).map(|next| next - levels[v - 1]);
        if let Some(s) = step {
            if s.abs() > worst.abs() {
                (worst, worst_at) = (s, v);
            }
        }
        let law = 20.0 * f64::from(crate::touch::level(v as f64, 0.5)).log10();
        let at_change = boundaries.contains(&v);
        if v == 1 || v % 8 == 0 || v == 127 || at_change || step.is_some_and(|s| s.abs() > 0.5) {
            println!(
                "  v{v:<3} {:7.2} dB  step {:>6}  law {law:7.2}{}",
                levels[v - 1] - top,
                step.map_or(String::new(), |s| format!("{s:.2}")),
                if at_change { "  <- layer change" } else { "" }
            );
        }
    }
    let over = (1..127usize)
        .filter(|&v| (levels[v] - levels[v - 1]).abs() > 0.5)
        .count();
    println!(
        "largest step {worst:.2} dB at v{worst_at}->v{}; {over} of 126 steps above 0.5 dB",
        worst_at + 1
    );

    // The pitch of every 12th key against where the stretch puts it.
    println!("pitch error of every 12th key (measured - expected, ct):");
    for key in (21..=105u8).step_by(12) {
        let audio = play(&set, &[(key, 100.0, 0.0, 3.0)], 1.5);
        let left: Vec<f32> = audio
            .chunks(2)
            .map(|f| f[0])
            .skip(RATE as usize / 5)
            .take(RATE as usize)
            .collect();
        let stretch = stretch_cents(&set, f64::from(key));
        let expected_hz = 440.0 * 2f64.powf((f64::from(key) - 69.0 + stretch / 100.0) / 12.0);
        println!(
            "  key {key:>3}: {:+5.1} ct (stretch {stretch:+.1} ct)",
            fundamental_offset_cents(&left, expected_hz)
        );
    }
}
