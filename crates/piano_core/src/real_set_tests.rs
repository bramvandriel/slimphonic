//! `#[ignore]`d: runs against a real built set, not part of CI.

use crate::set::{fade_frames, SoundSet};
use crate::test_support::{natural_range_db, worst_window_db, wrap_level_db};
use resampling::{cubic_interpolate, PlaybackSource};
use std::hint::black_box;
use std::time::Instant;

fn median(sorted: &[f64]) -> f64 {
    sorted[sorted.len() / 2]
}

/// `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release load_real_sets -- --ignored --nocapture`
#[test]
#[ignore]
fn load_real_sets() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to load");
        return;
    };
    let t = Instant::now();
    let set = SoundSet::load(dir.as_ref()).expect("the real set loads");
    println!(
        "{}: loaded in {:.3} s, {} files decoded, {:.2} MB held ({} Hz, {} ch)",
        set.name,
        t.elapsed().as_secs_f64(),
        set.files_decoded,
        set.bytes as f64 / 1e6,
        set.sample_rate,
        set.channels,
    );
    let (mut at_wrap, mut worst_in_fade) = (Vec::new(), Vec::new());
    let mut outside_natural = 0;
    let (mut unlooped, mut fade_clamped_by_start) = (0, 0);
    for root in &set.roots {
        for (layer, s) in root.samples.iter().enumerate() {
            let Some(l) = s.loop_points else {
                unlooped += 1;
                continue;
            };
            let fade = fade_frames(&l, set.sample_rate);
            if fade == l.start as usize {
                fade_clamped_by_start += 1;
            }
            if let (Some(w), Some(f)) = (
                wrap_level_db(s, set.sample_rate),
                worst_window_db(s, set.sample_rate, fade),
            ) {
                let natural = natural_range_db(s, set.sample_rate, fade);
                if natural.is_some_and(|(lo, hi)| w < lo || w > hi) {
                    outside_natural += 1;
                }
                at_wrap.push((w, root.midi, layer, l.seam_mismatch, fade, natural));
                worst_in_fade.push(f);
            }
        }
    }
    println!("{} loops measured, {unlooped} samples without a loop, {fade_clamped_by_start} fades clamped by the loop start", at_wrap.len());
    let report = |what: &str, mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        println!(
            "{what}: min {:+.2} dB, median {:+.2} dB, max {:+.2} dB",
            v[0],
            median(&v),
            v[v.len() - 1]
        );
    };
    println!(
        "{outside_natural} of {} wraps are outside the loop's own 20 ms range",
        at_wrap.len()
    );
    report(
        "20 ms around the wrap vs loop mean",
        at_wrap.iter().map(|w| w.0).collect(),
    );
    report("worst 20 ms anywhere in the fade", worst_in_fade);
    at_wrap.sort_by(|a, b| b.0.abs().total_cmp(&a.0.abs()));
    println!("ten worst by the wrap window:");
    for (db, midi, layer, mismatch, fade, natural) in at_wrap.iter().take(10) {
        println!("  midi {midi} layer {layer}: {db:+.2} dB (seam mismatch {mismatch:.2}, fade {fade} frames, loop's own range {natural:.1?})");
    }
}

/// Cubic reads per voice block from the 16-bit looped source against an `[f32]` of the same
/// data, interleaved, in ns per frame.
#[test]
#[ignore]
fn bench_i16_read() {
    const FRAMES: usize = 262_144;
    const BLOCK: usize = 256;
    let data: Vec<i16> = (0..FRAMES)
        .map(|i| ((i * 977) % 20_000) as i16 - 10_000)
        .collect();
    let floats: Vec<f32> = data.iter().map(|&s| f32::from(s) / 32768.0).collect();
    let loop_points = Some(crate::manifest::LoopPoints {
        start: 1000,
        end: FRAMES as u64,
        seam_mismatch: 0.5,
    });
    let source = crate::source::LoopedI16::new(&data, 1, 0, loop_points);
    let blocks = 20_000;
    let (mut t_i16, mut t_f32) = (0.0f64, 0.0f64);
    for round in 0..10 {
        let mut pos = 1000.0f64;
        let t = Instant::now();
        let mut sum = 0.0f32;
        for _ in 0..blocks {
            for _ in 0..BLOCK {
                sum += cubic_interpolate(black_box(&source), pos, None);
                pos += 1.0594;
            }
            if pos > (FRAMES - 2 * BLOCK) as f64 {
                pos = 1000.0;
            }
        }
        black_box(sum);
        t_i16 += t.elapsed().as_secs_f64();

        let mut pos = 1000.0f64;
        let t = Instant::now();
        let mut sum = 0.0f32;
        for _ in 0..blocks {
            for _ in 0..BLOCK {
                sum += cubic_interpolate(black_box(floats.as_slice()), pos, None);
                pos += 1.0594;
            }
            if pos > (FRAMES - 2 * BLOCK) as f64 {
                pos = 1000.0;
            }
        }
        black_box(sum);
        t_f32 += t.elapsed().as_secs_f64();
        let _ = round;
    }
    let frames = (10 * blocks * BLOCK) as f64;
    println!(
        "cubic read per frame: i16 looped {:.2} ns, f32 slice {:.2} ns (ratio {:.2})",
        t_i16 / frames * 1e9,
        t_f32 / frames * 1e9,
        t_i16 / t_f32
    );
    let _ = source.len();
}

/// `SLIMPHONIC_PIANO_SET=<set folder> cargo test --release engine_new_on_real_set -- --ignored --nocapture`
#[test]
#[ignore]
fn engine_new_on_real_set() {
    let Some(dir) = std::env::var_os("SLIMPHONIC_PIANO_SET") else {
        println!("SLIMPHONIC_PIANO_SET is not set: nothing to time");
        return;
    };
    let set = std::sync::Arc::new(SoundSet::load(dir.as_ref()).expect("the real set loads"));
    let mut times: Vec<f64> = (0..5)
        .map(|_| {
            let t = Instant::now();
            black_box(crate::Engine::new(
                set.clone(),
                crate::Caps::default(),
                48_000.0,
            ));
            t.elapsed().as_secs_f64()
        })
        .collect();
    times.sort_by(|a, b| a.total_cmp(b));
    println!(
        "{}: Engine::new median {:.2} ms of 5 (best {:.2} ms)",
        set.name,
        1e3 * median(&times),
        1e3 * times[0]
    );
}
