//! A by-hand check that two takes recorded together are aligned (the MOTU
//! M4 loopback test in `plans/20260927.JackAndRecordingRobustness.md`):
//!
//! ```text
//! SLIMPHONIC_TAKE_A="<a>.wav" SLIMPHONIC_TAKE_B="<b>.wav" \
//!   cargo test compare_two_takes -- --ignored --nocapture
//! ```
//!
//! It prints each file's length and first loud sample, the lag at which
//! the two correlate best (0 = sample-aligned), and how close they are at
//! lag 0. Two inputs fed one signal never match bit for bit (two
//! converters, two gains, their own noise), so the lag is the verdict.

use std::path::Path;

/// The first channel of a mono or multichannel WAV (float32, or 16/24/32
/// bit PCM) and its rate.
fn read_first_channel(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{}: not a WAV file", path.display()));
    }
    let (mut format, mut channels, mut rate, mut bits) = (0u16, 0u16, 0u32, 0u16);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            format = u16::from_le_bytes([body[0], body[1]]);
            channels = u16::from_le_bytes([body[2], body[3]]).max(1);
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes([body[14], body[15]]);
            if format == 0xFFFE && body.len() >= 26 {
                format = u16::from_le_bytes([body[24], body[25]]);
            }
        } else if id == b"data" {
            let width = (bits / 8) as usize;
            let frame = width * channels as usize;
            if frame == 0 {
                return Err(format!("{}: no format chunk", path.display()));
            }
            let samples = body
                .chunks_exact(frame)
                .map(|f| match (format, bits) {
                    (3, 32) => f32::from_le_bytes(f[..4].try_into().unwrap()),
                    (1, 16) => i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0,
                    (1, 24) => (i32::from_le_bytes([0, f[0], f[1], f[2]]) >> 8) as f32 / 8388608.0,
                    (1, 32) => i32::from_le_bytes(f[..4].try_into().unwrap()) as f32 / 2147483648.0,
                    _ => f32::NAN,
                })
                .collect::<Vec<f32>>();
            if samples.first().is_some_and(|s| s.is_nan()) {
                return Err(format!("{}: format {format}/{bits} bit", path.display()));
            }
            return Ok((samples, rate));
        }
        at += 8 + size + (size & 1);
    }
    Err(format!("{}: no data chunk", path.display()))
}

/// The first sample at half the peak or louder: a click's onset.
fn onset(samples: &[f32]) -> Option<usize> {
    let peak = samples.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    (peak > 0.0).then(|| samples.iter().position(|s| s.abs() >= peak * 0.5))?
}

/// The lag in `-max_lag..=max_lag` at which `b[i + lag]` correlates best
/// with `a[i]` over `window` (normalized, so different gains don't
/// matter), and that correlation.
fn best_lag(a: &[f32], b: &[f32], window: std::ops::Range<usize>, max_lag: i64) -> (i64, f64) {
    let mut best = (0, f64::MIN);
    for lag in -max_lag..=max_lag {
        let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
        for i in window.clone() {
            let j = i as i64 + lag;
            if j < 0 || j as usize >= b.len() || i >= a.len() {
                continue;
            }
            let (x, y) = (a[i] as f64, b[j as usize] as f64);
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        let r = if aa > 0.0 && bb > 0.0 {
            ab / (aa * bb).sqrt()
        } else {
            0.0
        };
        if r > best.1 {
            best = (lag, r);
        }
    }
    best
}

#[test]
fn best_lag_finds_a_shifted_copy_at_another_gain() {
    let a: Vec<f32> = (0..4000)
        .map(|i| ((i * 7919) % 1000) as f32 / 500.0 - 1.0)
        .collect();
    let mut b = vec![0.0; 13];
    b.extend(a.iter().map(|s| s * 0.3));
    assert_eq!(best_lag(&a, &b, 100..3000, 50).0, 13);
    assert_eq!(best_lag(&a, &a, 100..3000, 50), (0, 1.0));
}

#[test]
#[ignore]
fn compare_two_takes() {
    let path = |var| std::env::var(var).unwrap_or_else(|_| panic!("set {var} to a take's path"));
    let (a, rate_a) = read_first_channel(Path::new(&path("SLIMPHONIC_TAKE_A"))).unwrap();
    let (b, rate_b) = read_first_channel(Path::new(&path("SLIMPHONIC_TAKE_B"))).unwrap();
    println!(
        "A: {} frames at {rate_a} Hz, first loud sample {:?}",
        a.len(),
        onset(&a)
    );
    println!(
        "B: {} frames at {rate_b} Hz, first loud sample {:?}",
        b.len(),
        onset(&b)
    );
    let start = onset(&a).unwrap_or(0).saturating_sub(1000);
    let window = start..(start + rate_a as usize).min(a.len());
    let (lag, r) = best_lag(&a, &b, window, 2400);
    println!("best lag: {lag} samples (correlation {r:.4}); 0 means sample-aligned");
    let n = a.len().min(b.len());
    let max_diff = (0..n).fold(0.0f32, |m, i| m.max((a[i] - b[i]).abs()));
    let identical = (0..n).filter(|&i| a[i] == b[i]).count();
    println!("at lag 0: max difference {max_diff:.5}, {identical} of {n} samples identical");
}
