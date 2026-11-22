//! Making the layers of a root equally loud, so the Touch law alone sets a note's level.
//!
//! The grand's files are level-equalised per layer and the electric's are equal on average
//! (`Layer::level_db`, a mean over the roots), but at one root the layers can still differ by
//! a dB or two, which would show as a step in level where the velocity changes layer. The
//! engine therefore measures what the manifest cannot give per root: each sample's level over
//! the first 200 ms after the strike, `gain` applied (the window `level_db` is defined on), and
//! trims every layer to the top layer's, so velocity 127 plays the sample at its own level.

use crate::set::{SetSample, SoundSet};

/// The window the level is measured over, from the strike.
const WINDOW_SECS: f64 = 0.2;
/// A trim is never more than 12 dB either way: a broken sample must not be boosted to match.
const MAX_TRIM: f64 = 4.0;

/// RMS of the first 200 ms after the strike over all channels, `gain` applied.
fn level(sample: &SetSample, pre_roll: usize, rate: u32) -> f64 {
    let audio = &sample.audio;
    let from = (pre_roll * audio.channels).min(audio.samples.len());
    let window = (WINDOW_SECS * f64::from(rate)) as usize * audio.channels;
    let part = &audio.samples[from..(from + window).min(audio.samples.len())];
    let sum: f64 = part.iter().map(|&s| f64::from(s).powi(2)).sum();
    (sum / part.len().max(1) as f64).sqrt() * f64::from(sample.gain) / 32768.0
}

/// The linear trim of every sample, root-major, one per layer.
pub(crate) fn layer_trims(set: &SoundSet) -> Box<[f32]> {
    let top = set.layers.len() - 1;
    let pre_roll = set.pre_roll_frames as usize;
    set.roots
        .iter()
        .flat_map(|root| {
            let levels: Vec<f64> = root
                .samples
                .iter()
                .map(|s| level(s, pre_roll, set.sample_rate))
                .collect();
            (0..levels.len()).map(move |l| {
                if levels[l] > 0.0 && levels[top] > 0.0 {
                    (levels[top] / levels[l]).clamp(1.0 / MAX_TRIM, MAX_TRIM) as f32
                } else {
                    1.0
                }
            })
        })
        .collect()
}
