//! The pool's render cost, for old-against-new runs (one binary per version, alternated):
//! `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`.

use super::*;
use std::time::Instant;

const BLOCK: usize = 256;
const BLOCKS: usize = 4_000;
/// Blocks between re-triggers, so every timed block renders 64 voices.
const RETRIGGER: usize = 100;

fn noise(seed: u32, len: usize) -> Vec<f32> {
    let mut seed = seed;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

fn chord64(pool: &mut VoicePool) {
    pool.reset();
    for v in 0..64u8 {
        let ratio = 0.5 + v as f32 * 1.5 / 63.0;
        pool.note_on(24 + v, v as i64, ratio, AdsrParams::default(), 0.5);
    }
}

/// Per-block render times of 64 stereo voices, in microseconds: (median, mean, worst).
fn time_64_voices(quality: InterpolationQuality) -> (f64, f64, f64) {
    let rate = 48_000.0;
    let left = noise(3, 96_000);
    let right = noise(5, 96_000);
    let (left, right) = if quality == InterpolationQuality::Cubic {
        let cutoff = anti_alias_cutoff_hz(2.0, rate);
        (
            band_limited_copy(&left[..], cutoff, rate),
            band_limited_copy(&right[..], cutoff, rate),
        )
    } else {
        (left, right)
    };
    let mut pool = VoicePool::new(128, rate);
    pool.set_sinc_bank(Some(Arc::new(SincBank::new(8))));
    let (mut out_l, mut out_r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut times = Vec::with_capacity(BLOCKS);
    for block in 0..BLOCKS {
        if block % RETRIGGER == 0 {
            chord64(&mut pool);
        }
        let started = Instant::now();
        pool.render_stereo(&left[..], &right[..], quality, &mut out_l, &mut out_r);
        times.push(started.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(&out_l);
    }
    assert_eq!(pool.active_voice_count(), 64);
    times.sort_by(f64::total_cmp);
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    (times[times.len() / 2], mean, times[times.len() - 1])
}

#[test]
#[ignore = "benchmark: run in release"]
fn bench_voice_pool_64_voices() {
    for quality in [InterpolationQuality::Cubic, InterpolationQuality::Sinc] {
        let (median, mean, worst) = time_64_voices(quality);
        println!(
            "[bench] 64 voices {quality:?}, {BLOCK}-frame block: median {median:.1} us, mean \
             {mean:.1} us, worst {worst:.1} us"
        );
    }
}

/// Per-block render time (microseconds) of 12 stretched Keys Keep Tempo voices: (median, worst).
fn time_12_stretched_voices() -> (f64, f64) {
    let source = noise(7, 450_000);
    let mut pool = VoicePool::new(16, 48_000.0);
    pool.enable_keep_tempo(48_000, 16);
    let held = AdsrParams {
        sustain_level: 1.0,
        ..Default::default()
    };
    for note in 0..12u8 {
        pool.note_on_keep_tempo(40 + note, note as i64, 1.5, held, 0.0, 0.5, 1.0);
    }
    let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let mut times = Vec::with_capacity(1_000);
    // A thousand blocks of a fifth up read 384k of the source's frames: all voices sound throughout.
    for _ in 0..1_000 {
        let start = Instant::now();
        pool.render_stereo(
            source.as_slice(),
            source.as_slice(),
            InterpolationQuality::Cubic,
            &mut l,
            &mut r,
        );
        times.push(start.elapsed().as_secs_f64() * 1e6);
    }
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

#[test]
#[ignore = "benchmark: run in release"]
fn bench_twelve_stretched_keep_tempo_voices() {
    let (median, worst) = time_12_stretched_voices();
    println!("[bench] 12 stretched voices, {BLOCK}-frame block: median {median:.1} us, worst {worst:.1} us");
}
