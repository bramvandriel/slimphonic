//! `com.slimphonic.sampler.playhead`: where the newest voice is, as a fraction of the
//! unstretched sample, for the panel's playhead line. Owns no state.

use crate::Plugin;
use clap_abi::*;
use sample_asset::LoopedSampleSource;

unsafe extern "C" fn sampler_playhead_get(
    plugin: *const ClapPlugin,
    out_position: *mut f32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let params = &Plugin::shared_of(plugin).params;
        let inst = Plugin::audio_of(plugin);
        let Some((raw_playhead, release_anchor)) = inst.voice_pool.newest_voice_playhead() else {
            return false;
        };
        let frame_count = inst.sample_frames();
        if frame_count == 0 {
            return false;
        }
        let asset_frames = inst.render_asset().frame_count();
        let loop_settings = inst.loop_settings(params);
        let source = LoopedSampleSource {
            asset: inst.render_asset(),
            channel: 0,
            loop_settings,
        };
        let wrapped = source.wrapped_index(raw_playhead.round() as i64, release_anchor);
        if wrapped < 0 || wrapped as usize >= asset_frames {
            // Past the sample's real end (an UntilRelease tail that's fully
            // played out) — no meaningful position to show.
            return false;
        }
        // Only a mirror reaches past L: its frame f is the sample's 2L - f, so a reversed slice
        // runs right to left over the frames the forward one covers.
        let wrapped = if wrapped as usize >= frame_count {
            2 * frame_count as i64 - wrapped
        } else {
            wrapped
        };
        if out_position.is_null() {
            return false;
        }
        // The panel draws fractions of the unstretched sample.
        let fraction = wrapped as f32 / frame_count as f32;
        *out_position = match inst.derived.as_ref().and_then(|d| d.map.as_ref()) {
            Some(map) => map.unmap_fraction(fraction as f64) as f32,
            None => fraction,
        };
        true
    })
}

pub(crate) static SAMPLER_PLAYHEAD_EXT: ClapPluginSamplerPlayhead = ClapPluginSamplerPlayhead {
    get: sampler_playhead_get,
};
