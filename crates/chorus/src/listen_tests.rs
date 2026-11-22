//! Listening files: a synthetic Rhodes-like phrase dry and through `electric_piano()` at mix
//! 0.35 and 1, 16-bit stereo under `~/.cache/slimphonic/live/piano-listen/C1/`.
//! `cargo test --release listen_ -- --ignored --nocapture`.
//! The input is synthetic, not the real electric set: `piano_core` will depend on this crate,
//! so a dev-dependency on it here would be circular.

use super::*;

const SR: f32 = 48_000.0;

/// One tine-like note: a fundamental, a bell partial near 7x that dies fast, a soft second
/// partial; a short attack.
fn tine(f0: f64, frames: usize, amp: f32) -> Vec<f32> {
    (0..frames)
        .map(|n| {
            let t = n as f64 / SR as f64;
            let tau = std::f64::consts::TAU;
            let body = (tau * f0 * t).sin() * (-t * 1.1).exp()
                + 0.25 * (tau * 2.0 * f0 * t).sin() * (-t * 1.8).exp()
                + 0.12 * (tau * 7.1 * f0 * t).sin() * (-t * 9.0).exp();
            (amp as f64 * (t / 0.004).min(1.0) * body) as f32
        })
        .collect()
}

#[test]
#[ignore]
fn listen_a_rhodes_like_phrase_through_the_chorus() {
    let frames = (6.0 * SR) as usize;
    // A short phrase, then a chord: (start s, MIDI note).
    let notes = [
        (0.0, 60),
        (0.5, 64),
        (1.0, 67),
        (1.5, 71),
        (2.5, 55),
        (2.5, 62),
        (2.5, 65),
        (2.5, 69),
    ];
    let mut dry = vec![0.0f32; frames];
    for (start, midi) in notes {
        let at = (start * SR as f64) as usize;
        let f0 = 440.0 * 2f64.powf((midi as f64 - 69.0) / 12.0);
        for (d, s) in dry[at..].iter_mut().zip(tine(f0, frames - at, 0.18)) {
            *d += s;
        }
    }
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/piano-listen/C1");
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
    write("phrase_dry.wav", &dry, &dry);
    for (name, mix) in [
        ("phrase_chorus_0.35.wav", 0.35),
        ("phrase_chorus_1.wav", 1.0),
    ] {
        let mut c = Chorus::new(SR);
        c.set(&ChorusSettings::electric_piano());
        let (mut l, mut r) = (dry.clone(), dry.clone());
        for (l, r) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            c.process_stereo(l, r, mix);
        }
        write(name, &l, &r);
    }
    println!("written to {}", dir.display());
}
