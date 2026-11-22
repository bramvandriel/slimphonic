//! The loop of a kept note and the flattening of its span.
//!
//! The file holds the real note up to the loop's start; from there the engine wraps `start..end`
//! and applies `measure::decay_level(t) / decay_level(t_start)` itself (t in seconds after the
//! strike, which sits at the pre-roll), so the span is stored divided by that same ratio.

use crate::measure::decay_level;
use piano_core::manifest::{Decay, LoopPoints};
use sample_asset::{zero_crossing_near, CrossingSearch};

const LOOP_MIN_SECS: f32 = 0.5;
const LOOP_MAX_SECS: f32 = 2.0;
/// The seam is judged on this much signal before the loop's start and before its end; a slow
/// beat shows in it, which is why a long window beats a short one.
const COMPARE_MAX_SECS: f32 = 0.4;
const COMPARE_MIN_SECS: f32 = 0.1;
/// The loop never starts inside the attack: this long after the pre-roll at the earliest.
const ATTACK_SECS: f32 = 0.05;
/// A loop whose seam differs from the signal before the loop start by more than this share
/// (rms of the difference over rms of the signal) is not used. Real piano tails are partly
/// noise, so it is loose: uncorrelated noise (1.41) is refused, a half-correlated tail passes
/// and the engine's cross-fade hides the seam.
const MAX_MISMATCH: f64 = 1.1;
/// Candidates this close to the best (in 1 − correlation) are equals; the register decides.
const TIE_RATIO: f32 = 1.25;
const TIE_SLACK: f32 = 0.01;
/// Below this root the longest of the equals is taken (slow beats), above it the shortest.
const BASS_BELOW_MIDI: u8 = 60;
/// The flattening never boosts more than 80 dB, however steep a fitted decay.
const MAX_FLATTEN_GAIN: f32 = 1e4;
/// Crossings that fail to match the end's slope are skipped at most this many times.
const SLOPE_TRIES: usize = 8;

/// 1 − the normalised correlation of `a` and `b`, in f64.
pub(crate) fn decorrelation(a: &[f32], b: &[f32]) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0f64, 0.0f64, 0.0f64);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    1.0 - ab / (aa * bb).sqrt().max(1e-30)
}

/// The relative rms difference two signals of equal level would have at that decorrelation.
pub(crate) fn mismatch(decorrelation: f64) -> f64 {
    (2.0 * decorrelation).max(0.0).sqrt()
}

/// Cross-correlation of `a` against every shift of `y`: `out[m] = sum_j a[j] * y[m + j]`.
fn correlate(a: &[f32], y: &[f32]) -> Vec<f32> {
    let size = fft::next_pow2(y.len() + a.len());
    let transform = |x: &[f32]| {
        let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
        re[..x.len()].copy_from_slice(x);
        fft::fft_in_place(&mut re, &mut im);
        (re, im)
    };
    let ((yr, yi), (ar, ai)) = (transform(y), transform(a));
    let mut re: Vec<f32> = (0..size).map(|k| yr[k] * ar[k] + yi[k] * ai[k]).collect();
    let mut im: Vec<f32> = (0..size).map(|k| yi[k] * ar[k] - yr[k] * ai[k]).collect();
    fft::ifft_real_in_place(&mut re, &mut im);
    re.truncate(y.len().saturating_sub(a.len()) + 1);
    re
}

/// A loop over the end of `mono` (the kept note; the strike at frame `pre`), 0.5-2 s long and a
/// whole number of periods, its ends on zero crossings of the same slope where a snapped seam
/// still passes, else the best-scored seam as it is; either way the one whose seam is least
/// audible. The error says whether the note is too short or too noisy for one.
pub fn find_loop(mono: &[f32], rate: u32, pre: usize, midi: u8) -> Result<LoopPoints, String> {
    let secs = |s: f32| (s * rate as f32) as usize;
    let n = mono.len();
    let avail = n.saturating_sub(pre + secs(ATTACK_SECS));
    let window = (((avail as f32 / rate as f32 - LOOP_MIN_SECS) * 0.5)
        .clamp(COMPARE_MIN_SECS, COMPARE_MAX_SECS)
        * rate as f32) as usize;
    let lmax = secs(LOOP_MAX_SECS).min(avail.saturating_sub(window));
    if lmax < secs(LOOP_MIN_SECS / 2.0) {
        return Err(format!(
            "too short for a loop: {:.2} s after the attack",
            avail as f32 / rate as f32
        ));
    }
    let lmin = secs(LOOP_MIN_SECS).min(lmax);
    let a = &mono[n - window..];
    let a_energy: f64 = a.iter().map(|x| f64::from(*x).powi(2)).sum();
    if a_energy < 1e-12 {
        return Err("the end of the note is silent: no loop".into());
    }
    // 1 − correlation at every lag in lmin..=lmax, by FFT.
    let base = n - window - lmax;
    let y = &mono[base..n - lmin];
    let cross = correlate(a, y);
    let mut prefix = vec![0.0f64; n - base + 1];
    for (i, x) in mono[base..].iter().enumerate() {
        prefix[i + 1] = prefix[i] + f64::from(*x).powi(2);
    }
    let score = |lag: usize| -> f32 {
        let from = n - window - lag - base;
        let b_energy = prefix[from + window] - prefix[from];
        let c = f64::from(cross[lmax - lag]);
        (1.0 - c / (a_energy * b_energy).sqrt().max(1e-30)) as f32
    };
    let scores: Vec<f32> = (lmin..=lmax).map(score).collect();
    let minima: Vec<usize> = (0..scores.len())
        .filter(|&i| {
            (i.saturating_sub(2)..=(i + 2).min(scores.len() - 1)).all(|j| scores[i] <= scores[j])
        })
        .collect();
    let best_at = *minima
        .iter()
        .min_by(|&&a, &&b| scores[a].total_cmp(&scores[b]))
        .expect("a window of scores has a minimum");
    let best = scores[best_at];
    if mismatch(f64::from(best)) > MAX_MISMATCH {
        return Err(format!(
            "too noisy for a loop: the best seam differs by {:.0} %",
            100.0 * mismatch(f64::from(best))
        ));
    }
    let mut equals: Vec<usize> = minima
        .into_iter()
        .filter(|&i| scores[i] <= best * TIE_RATIO + TIE_SLACK)
        .map(|i| lmin + i)
        .collect();
    if midi < BASS_BELOW_MIDI {
        equals.reverse();
    }
    let period = rate as f32 / (440.0 * 2f32.powf((f32::from(midi) - 69.0) / 12.0));
    let snap_window = (period / 2.0).ceil() as usize + 2;
    for lag in equals {
        if let Some(lp) = snap(mono, n, lag, snap_window, window, pre) {
            return Ok(lp);
        }
    }
    // No snapped seam passes: the best-scored seam stays, unsnapped. Its mismatch is stored
    // so the engine can cross-fade it longer.
    Ok(LoopPoints {
        start: (n - lmin - best_at) as u64,
        end: n as u64,
        seam_mismatch: mismatch(f64::from(best)) as f32,
    })
}

/// The loop of about `lag` frames at the end of `mono`, both ends on zero crossings of one
/// slope, if its seam still passes once snapped.
fn snap(
    mono: &[f32],
    n: usize,
    lag: usize,
    snap_window: usize,
    compare: usize,
    pre: usize,
) -> Option<LoopPoints> {
    let start = zero_crossing_near(mono, 0.0, n - 1 - lag, snap_window, CrossingSearch::Outward);
    let rising = |i: usize| i > 0 && mono[i] > mono[i - 1];
    let mut from = n - 1;
    let end = (0..SLOPE_TRIES).find_map(|_| {
        let e = zero_crossing_near(mono, 0.0, from, snap_window, CrossingSearch::Backward);
        from = e.saturating_sub(1);
        (e > start && e < n && rising(e) == rising(start)).then_some(e)
    })?;
    if start < pre + compare || end - start < lag / 2 {
        return None;
    }
    let d = decorrelation(&mono[end - compare..end], &mono[start - compare..start]);
    (mismatch(d) <= MAX_MISMATCH).then_some(LoopPoints {
        start: start as u64,
        end: end as u64,
        seam_mismatch: mismatch(d) as f32,
    })
}

/// Divides the loop span of `interleaved` by the decay's level relative to the loop's start, so
/// the engine can apply the decay itself without a jump at every wrap.
pub fn flatten(
    interleaved: &mut [f32],
    channels: u16,
    rate: u32,
    pre: usize,
    lp: LoopPoints,
    decay: &Decay,
) {
    let ch = usize::from(channels);
    let at = |frame: usize| decay_level(decay, frame.saturating_sub(pre) as f32 / rate as f32);
    let start_level = at(lp.start as usize);
    for frame in lp.start as usize..lp.end as usize {
        let gain = (start_level / at(frame).max(1e-30)).min(MAX_FLATTEN_GAIN);
        interleaved[frame * ch..(frame + 1) * ch]
            .iter_mut()
            .for_each(|s| *s *= gain);
    }
}
