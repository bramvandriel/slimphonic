//! Rendering a slice of a block: all voices from the installed (derived) asset, through the
//! band-limited copies on the cubic path above the root pitch. Owns no events (`notes`).

use crate::AudioState;
use resampling::InterpolationQuality;
use sample_asset::{LoopSettings, LoopedSampleSource};

/// Renders `[start, end)` for both channels from one shared playhead per
/// voice, appending finished voices to `finished_voices`. The cubic path
/// above the root pitch reads the installed band-limited copies (filtered
/// from the raw finite signal, never a looping source); until the worker
/// has built them it renders unfiltered. The fastest active voice's ratio
/// picks the shared cutoff; a slower voice gets a stricter cutoff than it
/// needs.
pub(crate) fn render_segment(
    inst: &mut AudioState,
    quality: InterpolationQuality,
    loop_settings: LoopSettings,
    out_l: &mut [f32],
    out_r: &mut [f32],
    start: usize,
    end: usize,
) {
    if start >= end {
        return;
    }
    let AudioState {
        asset,
        derived,
        voice_pool,
        finished_voices,
        ..
    } = inst;
    let render_asset = derived.as_ref().map_or(&**asset, |d| &d.asset);
    let right_channel = if render_asset.channels >= 2 { 1 } else { 0 };
    let max_ratio = voice_pool.max_active_playback_ratio().unwrap_or(1.0);
    let band = derived.as_ref().and_then(|d| d.band.as_ref());
    let out_l = &mut out_l[start..end];
    let out_r = &mut out_r[start..end];

    match band {
        Some(band) if quality == InterpolationQuality::Cubic && max_ratio > 1.0 => {
            let left = LoopedSampleSource {
                asset: &band.left,
                channel: 0,
                loop_settings,
            };
            let right = LoopedSampleSource {
                asset: &band.right,
                channel: 0,
                loop_settings,
            };
            voice_pool.render_stereo_and_collect_finished(
                &left,
                &right,
                InterpolationQuality::Cubic,
                out_l,
                out_r,
                finished_voices,
            );
        }
        _ => {
            let left = LoopedSampleSource {
                asset: render_asset,
                channel: 0,
                loop_settings,
            };
            let right = LoopedSampleSource {
                asset: render_asset,
                channel: right_channel,
                loop_settings,
            };
            voice_pool.render_stereo_and_collect_finished(
                &left,
                &right,
                quality,
                out_l,
                out_r,
                finished_voices,
            );
        }
    }
}
