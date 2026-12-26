//! Preparing a whole sample for playback: its edits, then the stretch with each onset's attack
//! kept, then the resample that turns the stretch's surplus into pitch; and the mirror a
//! reversed read plays forward. Allocates and scans the sample: never on the audio thread.
// LINUX-CHECK: rebuild the Sampler's .clap (and the Drum Kit's if its build changed) after S1

use crate::{Measures, SampleAsset, SampleEdits};
use stretch::{stretch_offline, stretch_quick, StretchInput, Stretched, TimeMap};

/// What to make of a source.
#[derive(Clone, Copy, Debug)]
pub struct BakeRequest {
    pub edits: SampleEdits,
    /// Length out over length in, through `stretch::bounded_ratio`.
    pub ratio: f64,
    /// Pitch change that keeps the length.
    pub tune_cents: i32,
    /// Keep each onset's attack unstretched; a quick bake does not.
    pub keep_onsets: bool,
    /// `stretch_quick`'s rough stand-in instead of the full stretch.
    pub quick: bool,
}

/// A prepared sample, at the source's channels and rate.
pub struct Baked {
    pub samples: Vec<f32>,
    /// Where the source's frames landed in `samples`; `None` when neither stretched nor tuned.
    pub map: Option<TimeMap>,
    /// Of the whole source, before the stretch.
    pub measures: Measures,
}

/// Prepares `source` as `request` says; the source's own edits do not count. `None` once
/// `abort` answers true during a stretch.
pub fn bake(
    source: &SampleAsset,
    request: &BakeRequest,
    abort: &dyn Fn() -> bool,
) -> Option<Baked> {
    let mut asset = source.clone();
    asset.set_edits(request.edits);
    let measures = asset.measures();
    let (channels, sample_rate) = (asset.channels as usize, asset.sample_rate);
    let samples = if asset.edits_are_identity() {
        asset.data
    } else {
        edited(&asset)
    };
    let tune = request.tune_cents;
    if request.ratio == 1.0 && tune == 0 {
        return Some(Baked {
            samples,
            map: None,
            measures,
        });
    }
    let input = StretchInput {
        interleaved: &samples,
        channels,
        sample_rate,
    };
    // Stretch by ratio * pitch, then resample back to the length the ratio alone gives:
    // the pitch moves, the length does not. Past `RATIO_RANGE` the stretch is clamped and
    // so is the pitch (the length stays right).
    let stretch_ratio = request.ratio * (f64::from(tune) / 1200.0).exp2();
    let mut stretched = if request.quick {
        stretch_quick(&input, stretch_ratio, abort)?
    } else {
        let onsets = if request.keep_onsets {
            let mono = onsets::mono_of(&samples, channels);
            onsets::detect(&mono, sample_rate, &onsets::Config::DEFAULT)
        } else {
            Vec::new()
        };
        stretch_offline(&input, stretch_ratio, &onsets, abort)?
    };
    if tune != 0 {
        // A build overtaken during the stretch is dropped, never handed on without its tune.
        if abort() {
            return None;
        }
        let frames = samples.len() / channels.max(1);
        let target = frames as f64 * stretch::bounded_ratio(request.ratio);
        stretched = retuned(stretched, channels, sample_rate, target.round() as usize);
    }
    Some(Baked {
        samples: stretched.samples,
        map: Some(stretched.map),
        measures,
    })
}

/// The edit-applied signal of `asset` as plain interleaved samples.
fn edited(asset: &SampleAsset) -> Vec<f32> {
    let channels = asset.channels as usize;
    let mut baked = Vec::with_capacity(asset.frame_count() * channels);
    for frame in 0..asset.frame_count() as i64 {
        for channel in 0..channels {
            baked.push(asset.read_edited(channel, frame));
        }
    }
    baked
}

/// `stretched` resampled to exactly `frames` frames (its pitch moves by the length ratio),
/// with its map's output side scaled to match. The integer rate pair holds the pitch within
/// 0.04 cent.
fn retuned(mut stretched: Stretched, channels: usize, rate: u32, frames: usize) -> Stretched {
    let have = stretched.samples.len() / channels.max(1);
    if have == 0 || frames == 0 {
        return stretched;
    }
    let in_rate = (f64::from(rate) * have as f64 / frames as f64)
        .round()
        .max(1.0) as u32;
    stretched.samples = resampling::batch::convert(channels, in_rate, rate, &stretched.samples);
    stretched.samples.resize(frames * channels, 0.0);
    stretched.map = stretched.map.scaled_to(frames);
    stretched
}

/// `asset` followed by its frames backwards, as a new asset with no edits: the mirror
/// appended. Made after edits, stretch and band-limiting, which never see the mirror.
pub fn with_mirror(asset: &SampleAsset) -> SampleAsset {
    let channels = usize::from(asset.channels.max(1));
    let forward = asset.raw_data();
    let mut data = Vec::with_capacity(forward.len() * 2);
    data.extend_from_slice(forward);
    for frame in forward.chunks_exact(channels).rev() {
        data.extend_from_slice(frame);
    }
    SampleAsset::new(asset.channels, asset.sample_rate, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NormalizeMode;

    #[test]
    fn a_bake_edits_the_sample_first_then_stretches_and_tunes_it() {
        let data = (0..8_000).map(|i| 0.1 + (i as f32 * 0.03).sin() * i as f32 / 10_000.0);
        let source = SampleAsset::new(2, 48_000, data.collect());
        let edits = SampleEdits {
            reverse: true,
            remove_dc_offset: true,
            normalize: Some(NormalizeMode::Peak),
            ..SampleEdits::default()
        };
        let baked = |source: &SampleAsset, edits, ratio, tune_cents| {
            let request = BakeRequest {
                edits,
                ratio,
                tune_cents,
                keep_onsets: true,
                quick: false,
            };
            bake(source, &request, &|| false).unwrap()
        };
        let whole = baked(&source, edits, 1.25, 700);
        let edited = SampleAsset::new(2, 48_000, baked(&source, edits, 1.0, 0).samples);
        let then_stretched = baked(&edited, SampleEdits::default(), 1.25, 700);
        assert!(whole.samples == then_stretched.samples);
        assert_eq!(whole.samples.len(), 10_000, "the ratio's length, tuned");
        // The measures are the source's less its DC, not the normalized result's.
        assert!((whole.measures.mean.0 - 0.1).abs() < 0.02);
        assert!(whole.measures.peak < 0.9 && then_stretched.measures.peak > 0.98);
    }
}
