//! Listening files (ignored): each Type at the plugin's defaults on a sustained chord, a plucked
//! phrase and a noise burst, 32-bit float stereo, 8 s, under
//! `~/.cache/slimphonic/live/chorus-listen/plugin/`; the mono fold-down of each Type's pad;
//! Classic with Colour 50 and 100; and Wide's cross-feed at 0.5 against 1.0, rendered through
//! the crate alone (no Low/High cut, no Colour) because the plugin fixes the cross-feed.
//! `cargo test listen_ -- --ignored --nocapture`.

use super::*;
use crate::tests::{at_start, every, pink, plugin, render};
use std::path::Path;

const SECONDS: usize = 8;
const FRAMES: usize = SECONDS * 48_000;
const SR_F: f64 = 48_000.0;
/// C major seventh across two octaves, in Hz.
const CHORD: [f64; 5] = [130.81, 164.81, 196.0, 246.94, 329.63];

/// A slow-attack chord of detuned saws, softened by a one-pole low-pass.
fn pad() -> Vec<f32> {
    let mut out = vec![0.0f32; FRAMES];
    for (n, f0) in CHORD.iter().enumerate() {
        for detune in [-0.004, 0.0, 0.004] {
            let f = f0 * (1.0 + detune);
            for (i, o) in out.iter_mut().enumerate() {
                let phase = (f * i as f64 / SR_F).fract();
                let t = i as f64 / SR_F;
                let env = (t / 1.5).min(1.0) * (((SECONDS as f64) - t) / 1.0).clamp(0.0, 1.0);
                *o += ((2.0 * phase - 1.0) * env) as f32 * 0.03 / (1.0 + n as f32 * 0.2);
            }
        }
    }
    let mut lp = 0.0f32;
    for o in &mut out {
        lp += 0.12 * (*o - lp);
        *o = lp;
    }
    out
}

/// An arpeggio of decaying plucks, a note every 0.4 s.
fn pluck() -> Vec<f32> {
    let mut out = vec![0.0f32; FRAMES];
    let notes = [60, 64, 67, 71, 72, 71, 67, 64];
    for k in 0..SECONDS * 5 {
        let midi = notes[k % notes.len()] as f64 - 12.0 + if k % 16 >= 8 { 7.0 } else { 0.0 };
        let f0 = 440.0 * 2f64.powf((midi - 69.0) / 12.0);
        let start = (k as f64 * 0.4 * SR_F) as usize;
        for i in 0..(2.0 * SR_F) as usize {
            let Some(o) = out.get_mut(start + i) else {
                break;
            };
            let t = i as f64 / SR_F;
            let tone: f64 = (1..=6)
                .map(|h| (std::f64::consts::TAU * f0 * h as f64 * t).sin() / (h * h) as f64)
                .sum();
            *o += (tone * (-t * 3.0).exp() * 0.3) as f32;
        }
    }
    out
}

/// Half-second pink-noise bursts, one every two seconds.
fn noise_burst() -> Vec<f32> {
    let mut out = pink(11, FRAMES);
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / SR_F % 2.0;
        *o *= if t < 0.5 { 0.5 } else { 0.0 };
    }
    out
}

fn write_wav(path: &Path, l: &[f32], r: &[f32]) {
    let data_len = (l.len() * 8) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend(b"RIFF");
    b.extend((36 + data_len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(3u16.to_le_bytes()); // IEEE float
    b.extend(2u16.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend((48_000u32 * 8).to_le_bytes());
    b.extend(8u16.to_le_bytes());
    b.extend(32u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data_len.to_le_bytes());
    for (a, c) in l.iter().zip(r) {
        b.extend(a.to_le_bytes());
        b.extend(c.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

fn through_plugin(x: &[f32], params: &[(u32, f64)]) -> (Vec<f32>, Vec<f32>) {
    render(&plugin(), (x, x), &at_start(params), &every(512, x.len()))
}

/// `x` through the crate alone: Wide with `cross_feed`, Mix 0.5 (the full chorus).
fn through_crate(x: &[f32], cross_feed: f32) -> (Vec<f32>, Vec<f32>) {
    let mut settings = ChorusSettings::wide();
    settings.voicing.cross_feed = cross_feed;
    let mut c = Chorus::new(SR_F as f32);
    c.set(&settings);
    let (mut l, mut r) = (x.to_vec(), x.to_vec());
    for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
        c.process_stereo(l, r, 0.5);
    }
    (l, r)
}

#[test]
#[ignore]
fn listen_each_type_on_a_pad_a_pluck_and_a_noise_burst() {
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/chorus-listen/plugin");
    std::fs::create_dir_all(&dir).unwrap();
    let (pad, pluck, burst) = (pad(), pluck(), noise_burst());
    let mut written = Vec::new();
    let mut put = |name: String, (l, r): (Vec<f32>, Vec<f32>)| {
        write_wav(&dir.join(&name), &l, &r);
        written.push(name);
    };
    for (kind, name) in TYPE_NAMES.iter().enumerate() {
        let name = name.to_lowercase();
        let type_param = [(PARAM_TYPE, kind as f64)];
        let (pad_l, pad_r) = through_plugin(&pad, &type_param);
        let mono: Vec<f32> = pad_l
            .iter()
            .zip(&pad_r)
            .map(|(a, b)| 0.5 * (a + b))
            .collect();
        put(format!("{name}_pad.wav"), (pad_l, pad_r));
        put(format!("{name}_pad_mono.wav"), (mono.clone(), mono));
        put(
            format!("{name}_pluck.wav"),
            through_plugin(&pluck, &type_param),
        );
        put(
            format!("{name}_noise.wav"),
            through_plugin(&burst, &type_param),
        );
    }
    for colour in [50.0, 100.0] {
        put(
            format!("classic_pad_colour_{colour:.0}.wav"),
            through_plugin(&pad, &[(PARAM_COLOUR, colour)]),
        );
    }
    for cross_feed in [0.5, 1.0] {
        put(
            format!("wide_pad_crate_cross_feed_{cross_feed}.wav"),
            through_crate(&pad, cross_feed),
        );
    }
    std::fs::write(
        dir.join("README.txt"),
        "Slim Chorus at its defaults (Rate 0.5 Hz, Depth 50, Width 100, Low cut 150 Hz, High cut \
         10 kHz, Colour 0, Mix 50): <type>_pad / _pad_mono (the mono fold-down) / _pluck / \
         _noise for each Type; classic_pad_colour_50 and _100; and wide_pad_crate_cross_feed_0.5 \
         against _1.0, through the crate alone (no cuts, no Colour), Mix 50.\n",
    )
    .unwrap();
    println!("written to {}: {written:?}", dir.display());
}
