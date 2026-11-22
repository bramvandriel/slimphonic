//! Listening file for the bank: a synthetic struck C major chord (with the bank's strings all
//! free, the pedal down) dry, wet and mixed, 16-bit stereo under
//! `~/.cache/slimphonic/live/piano-listen/E4/`.
//! `cargo test --release listen_ -- --ignored --nocapture`.
//! The input is synthetic, not the real grand: `piano_core` will depend on this crate, so
//! a dev-dependency on it here would be circular.

use super::*;

const SR: f32 = 48_000.0;
/// What the piano will feed the bank: the voices' mid sum times a small gain.
const INPUT_GAIN: f32 = 0.25;

/// One struck tone: ten inharmonic partials, the higher ones dying sooner, a short attack.
fn struck(f0: f64, frames: usize, amp: f32) -> Vec<f32> {
    let b = tuning::inharmonicity(((f0 / 27.5).log2() * 12.0).round().max(0.0) as usize);
    (0..frames)
        .map(|n| {
            let t = n as f64 / SR as f64;
            let attack = (t / 0.003).min(1.0);
            let sum: f64 = (1..=10)
                .map(|p| {
                    let p = p as f64;
                    let hz = f0 * p * (1.0 + b * p * p).sqrt();
                    (std::f64::consts::TAU * hz * t).sin() * (-t * (1.2 + 0.9 * p)).exp() / p
                })
                .sum();
            (amp as f64 * attack * sum) as f32
        })
        .collect()
}

#[test]
#[ignore]
fn listen_c_major_chord_through_the_bank() {
    let frames = (8.0 * SR) as usize;
    let tuning = equal_temperament(440.0);
    // C3 E3 G3 C4 E4, struck 40 ms apart: MIDI 48 52 55 60 64 is key index minus 21.
    let keys = [27usize, 31, 34, 39, 43];
    let mut dry = vec![0.0f32; frames];
    for (i, &k) in keys.iter().enumerate() {
        let start = (i as f64 * 0.04 * SR as f64) as usize;
        for (d, s) in dry[start..]
            .iter_mut()
            .zip(struck(tuning[k] as f64, frames - start, 0.15))
        {
            *d += s;
        }
    }
    let mut bank = Bank::new(SR, &tuning);
    for key in 0..KEYS {
        bank.set_damped(key, 0.0);
    }
    // A string whose key sounds is not fed: its own tone already holds it.
    for &k in &keys {
        bank.set_skip(k, true);
    }
    let input: Vec<f32> = dry.iter().map(|s| s * INPUT_GAIN).collect();
    let (mut wl, mut wr) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    for ((i, l), r) in input
        .chunks(256)
        .zip(wl.chunks_mut(256))
        .zip(wr.chunks_mut(256))
    {
        bank.process(i, l, r);
    }
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/piano-listen/E4");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, l: &[f32], r: &[f32]| {
        let pcm: Vec<i32> = l
            .iter()
            .zip(r)
            .flat_map(|(a, b)| [a, b])
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i32)
            .collect();
        wav_writer::write_wav_pcm(
            &dir.join(name),
            2,
            SR as u32,
            16,
            &pcm,
            &wav_writer::WavTags::default(),
        )
        .unwrap();
    };
    let mixed_l: Vec<f32> = dry.iter().zip(&wl).map(|(d, w)| d + w).collect();
    let mixed_r: Vec<f32> = dry.iter().zip(&wr).map(|(d, w)| d + w).collect();
    write("chord_dry.wav", &dry, &dry);
    write("chord_wet.wav", &wl, &wr);
    write("chord_mixed.wav", &mixed_l, &mixed_r);
    let peak = |v: &[f32]| v.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    println!(
        "peaks: dry {:.3}, wet {:.3}/{:.3}, mixed {:.3}; written to {}",
        peak(&dry),
        peak(&wl),
        peak(&wr),
        peak(&mixed_l),
        dir.display()
    );
}
