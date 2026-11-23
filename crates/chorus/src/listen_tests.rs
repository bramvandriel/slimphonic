//! Listening files: a synthetic Rhodes-like phrase dry and through `electric_piano()` at mix
//! 0.25, 0.5 and 1 (the house law: 0.5 is the classic chorus, dry and wet in equal parts),
//! 16-bit stereo under `~/.cache/slimphonic/live/piano-listen/C1/`.
//! `cargo test --release listen_ -- --ignored --nocapture`.
//! The input is synthetic, not the real electric set: `piano_core` will depend on this crate,
//! so a dev-dependency on it here would be circular.

use super::*;
use crate::tests::rhodes_phrase;

const SR: f32 = 48_000.0;

#[test]
#[ignore]
fn listen_a_rhodes_like_phrase_through_the_chorus() {
    let dry = rhodes_phrase();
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
        ("phrase_chorus_0.25.wav", 0.25),
        ("phrase_chorus_0.5.wav", 0.5),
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
    std::fs::write(
        dir.join("README.txt"),
        "The same Rhodes-like phrase (synthetic, not the real electric set) dry and through \
         electric_piano() at mix 0.25, 0.5 and 1 under the house dry/wet law (mix_law): dry stays \
         at full gain while the wet rises to full at 0.5 (the classic chorus, dry + wet in equal \
         parts, about 3 dB louder), then the dry fades out to pure vibrato at 1. The piano maps \
         its Chorus knob onto mix 0..0.5.\n",
    )
    .unwrap();
    println!("written to {}", dir.display());
}

/// The three Types on the phrase (looped to 10 s), wet at mix 0.5, 16-bit stereo under
/// `~/.cache/slimphonic/live/chorus-listen/`. Files only.
#[test]
#[ignore]
fn listen_the_three_types() {
    let dry: Vec<f32> = rhodes_phrase()
        .into_iter()
        .cycle()
        .take(10 * SR as usize)
        .collect();
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/chorus-listen");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, s) in [
        ("classic.wav", ChorusSettings::classic()),
        ("ensemble.wav", ChorusSettings::ensemble()),
        ("wide.wav", ChorusSettings::wide()),
    ] {
        let mut c = Chorus::new(SR);
        c.set(&s);
        let (mut l, mut r) = (dry.clone(), dry.clone());
        for (l, r) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            c.process_stereo(l, r, 0.5);
        }
        let pcm: Vec<i32> = l
            .iter()
            .zip(&r)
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
    }
    println!("written to {}", dir.display());
}
