//! Short-term loudness: the last 3 s of the 100 ms sub-blocks the meter keeps. A sub-block
//! value is the K-weighted mean square over 100 ms with the channels summed (the unit `lufs`
//! takes). A 3 s window is 30 consecutive values.

use crate::lufs;

/// 100 ms values in the 3 s short-term window.
pub const WINDOW: usize = 30;

pub(crate) fn mean_square(window: &[f64]) -> f64 {
    window.iter().sum::<f64>() / WINDOW as f64
}

/// Short-term loudness: the last 3 s. `-inf` with fewer than 30 values,
/// because the standard defines no window shorter than 3 s.
pub fn short_term(sub_blocks: &[f64]) -> f64 {
    match sub_blocks.last_chunk::<WINDOW>() {
        Some(w) => lufs(mean_square(w)),
        None => f64::NEG_INFINITY,
    }
}
