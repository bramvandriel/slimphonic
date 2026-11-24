//! Short-term loudness and loudness range, as pure functions over the
//! 100 ms sub-blocks the meter keeps. A sub-block value is the K-weighted
//! mean square over 100 ms with the channels summed (the unit `lufs`
//! takes). A 3 s window is 30 consecutive values.

use crate::lufs;

/// 100 ms values in the 3 s short-term window.
pub const WINDOW: usize = 30;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -20.0;

fn mean_square(window: &[f64]) -> f64 {
    window.iter().sum::<f64>() / WINDOW as f64
}

/// Mean square of every 3 s window, stepped one value (so each overlaps the
/// last by 2.9 s); empty under 3 s of input.
fn window_mean_squares(sub_blocks: &[f64]) -> impl Iterator<Item = f64> + '_ {
    sub_blocks.windows(WINDOW).map(mean_square)
}

/// Short-term loudness: the last 3 s. `-inf` with fewer than 30 values,
/// because the standard defines no window shorter than 3 s.
pub fn short_term(sub_blocks: &[f64]) -> f64 {
    match sub_blocks.last_chunk::<WINDOW>() {
        Some(w) => lufs(mean_square(w)),
        None => f64::NEG_INFINITY,
    }
}

/// The loudest 3 s window of the whole input: the index of its first value and its loudness;
/// the earliest of equals. `None` under 3 s.
pub fn loudest_window(sub_blocks: &[f64]) -> Option<(usize, f64)> {
    window_mean_squares(sub_blocks)
        .map(lufs)
        .enumerate()
        .fold(None, |best, (i, l)| match best {
            Some((_, b)) if b >= l => best,
            _ => Some((i, l)),
        })
}

/// The highest short-term loudness over the whole input; `-inf` under 3 s.
pub fn max_short_term(sub_blocks: &[f64]) -> f64 {
    loudest_window(sub_blocks).map_or(f64::NEG_INFINITY, |(_, l)| l)
}

/// Loudness range in LU, EBU Tech 3342: the 3 s windows above -70 LUFS,
/// then those above -20 LU under the power mean of the first set; the 95th
/// percentile minus the 10th (nearest rank: the sorted level at the rounded index). `None` under 3 s of
/// input (no window) or when no window passes the gates.
pub fn loudness_range(sub_blocks: &[f64]) -> Option<f64> {
    let mean_squares: Vec<f64> = window_mean_squares(sub_blocks)
        .filter(|&z| lufs(z) > ABSOLUTE_GATE_LUFS)
        .collect();
    if mean_squares.is_empty() {
        return None;
    }
    let relative =
        lufs(mean_squares.iter().sum::<f64>() / mean_squares.len() as f64) + RELATIVE_GATE_LU;
    let mut levels: Vec<f64> = mean_squares
        .into_iter()
        .map(lufs)
        .filter(|&l| l > relative)
        .collect();
    levels.sort_by(f64::total_cmp);
    let at = |p: f64| levels[(p * (levels.len() - 1) as f64).round() as usize];
    Some(at(0.95) - at(0.10))
}
