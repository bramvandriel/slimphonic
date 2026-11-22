//! Synthetic sets for the tests: a few short WAV files and the manifest that describes them,
//! written into a `TestDir`, plus the wrap-level measurement the real-set run shares.

use crate::manifest::{Layer, LoopPoints, Manifest, Root, Sample};
use crate::set::SetSample;
use resampling::PlaybackSource;
use std::path::Path;

pub struct SampleSpec {
    pub file: &'static str,
    /// Interleaved float audio.
    pub audio: Vec<f32>,
    pub loop_points: Option<LoopPoints>,
}

pub fn tone(frames: usize, channels: usize, rate: u32, hz: f32, amp: f32) -> Vec<f32> {
    (0..frames * channels)
        .map(|i| {
            let t = (i / channels) as f32 / rate as f32;
            let phase = if i % channels == 0 { 0.0 } else { 1.0 };
            amp * (std::f32::consts::TAU * hz * t + phase).sin()
        })
        .collect()
}

pub fn noise(frames: usize, seed: u32, amp: f32) -> Vec<f32> {
    let mut s = seed.max(1);
    (0..frames)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            amp * ((s as f32 / u32::MAX as f32) * 2.0 - 1.0)
        })
        .collect()
}

/// Writes `manifest.json` and every distinct file of `roots` (one `Vec<SampleSpec>` per root,
/// one spec per layer; root `i` is MIDI `40 + 12 i`). Specs sharing a file name share one file.
pub fn write_set(dir: &Path, rate: u32, channels: u16, roots: Vec<Vec<SampleSpec>>) {
    let layers = roots[0].len();
    let mut written: Vec<&str> = Vec::new();
    let mut manifest_roots = Vec::new();
    for (r, specs) in roots.iter().enumerate() {
        let mut samples = Vec::new();
        for spec in specs {
            if !written.contains(&spec.file) {
                written.push(spec.file);
                wav_writer::write_wav_f32(&dir.join(spec.file), channels, rate, &spec.audio)
                    .expect("write a test file");
            }
            samples.push(Sample {
                file: spec.file.into(),
                frames: (spec.audio.len() / channels as usize) as u64,
                gain: 1.5,
                loop_points: spec.loop_points,
                decay: None,
            });
        }
        manifest_roots.push(Root {
            midi: 40 + 12 * r as u8,
            cents: 0.0,
            samples,
        });
    }
    let manifest = Manifest {
        version: crate::manifest::VERSION,
        name: "synthetic".into(),
        sample_rate: rate,
        channels,
        codec: "wav".into(),
        pre_roll_frames: 0,
        layers: (0..layers)
            .map(|i| Layer {
                source_layer: i as u32,
                level_db: -10.0,
                velocity_centre: 30 * (i as u8 + 1),
            })
            .collect(),
        roots: manifest_roots,
    };
    manifest
        .write(&dir.join("manifest.json"))
        .expect("write the manifest");
}

fn rms_db(sum_squares: f64, count: usize) -> f64 {
    10.0 * (sum_squares / count.max(1) as f64).max(1e-30).log10()
}

/// The mean power of the loop (channel 0), in dB.
fn loop_db(source: &dyn PlaybackSource, l: &LoopPoints) -> f64 {
    let sum: f64 = (l.start as i64..l.end as i64)
        .map(|i| f64::from(source.read(i, None)).powi(2))
        .sum();
    rms_db(sum, (l.end - l.start) as usize)
}

/// Power of channel 0 over `from..to` read through the wrap, in dB.
fn window_db(source: &dyn PlaybackSource, from: i64, to: i64) -> f64 {
    let sum: f64 = (from..to)
        .map(|i| f64::from(source.read(i, None)).powi(2))
        .sum();
    rms_db(sum, (to - from) as usize)
}

/// The 20 ms RMS around the loop's wrap against the loop's mean RMS, in dB (negative: a dip).
/// `None` for a sample without a loop or a loop shorter than the window.
pub fn wrap_level_db(sample: &SetSample, rate: u32) -> Option<f64> {
    let l = sample.loop_points?;
    let half = (rate as i64 / 100).max(1);
    if (l.end - l.start) as i64 <= 2 * half {
        return None;
    }
    let source = sample.source(0);
    let end = l.end as i64;
    Some(window_db(&source, end - half, end + half) - loop_db(&source, &l))
}

/// The same, for the most deviating 20 ms window anywhere from the fade's start to its end
/// (steps of 5 ms); the dB with the largest magnitude.
pub fn worst_window_db(sample: &SetSample, rate: u32, fade: usize) -> Option<f64> {
    let l = sample.loop_points?;
    let window = (rate as i64 / 50).max(1);
    if (l.end - l.start) as i64 <= window {
        return None;
    }
    let source = sample.source(0);
    let mean = loop_db(&source, &l);
    let step = (rate as i64 / 200).max(1);
    let end = l.end as i64;
    let mut from = end - fade as i64 - window / 2;
    let mut worst = 0.0f64;
    while from <= end {
        let d = window_db(&source, from, from + window) - mean;
        if d.abs() > worst.abs() {
            worst = d;
        }
        from += step;
    }
    Some(worst)
}

/// The loop's own spread: the lowest and highest 20 ms window (steps of 5 ms) in the part the
/// fade does not touch, in dB against the loop's mean. A wrap inside this range is as steady
/// as the recording itself.
pub fn natural_range_db(sample: &SetSample, rate: u32, fade: usize) -> Option<(f64, f64)> {
    let l = sample.loop_points?;
    let window = (rate as i64 / 50).max(1);
    let (from, to) = (l.start as i64, l.end as i64 - fade as i64);
    if to - from <= window {
        return None;
    }
    let source = sample.source(0);
    let mean = loop_db(&source, &l);
    let step = (rate as i64 / 200).max(1);
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    let mut at = from;
    while at + window <= to {
        let d = window_db(&source, at, at + window) - mean;
        lo = lo.min(d);
        hi = hi.max(d);
        at += step;
    }
    Some((lo, hi))
}
