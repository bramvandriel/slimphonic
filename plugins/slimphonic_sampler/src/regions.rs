//! Which stretch of the playing sample a note plays and loops: the marker params as fractions
//! of the (possibly stretched) asset, the play region and loop in frames.
//! Owns no voices; a start frame goes to `VoicePool::note_on_at`.

use crate::params::{loop_mode_from_param, Params};
use crate::AudioState;
use sample_asset::{LoopSettings, MarkerSet, SampleAsset};

/// The largest usable crossfade for a loop of `loop_len` frames:
/// everything short of the whole loop. The tail and head windows only
/// collapse onto the same samples at `crossfade_len == loop_len`; an
/// earlier `loop_len / 2` cap silently discarded anything above 50%.
pub(crate) fn max_crossfade_len(loop_len: usize) -> usize {
    loop_len.saturating_sub(1)
}

impl AudioState {
    /// A fraction of the unstretched sample as a fraction of the playing
    /// asset.
    pub(crate) fn played_fraction(&self, p: f32) -> f32 {
        match self.derived.as_ref().and_then(|d| d.map.as_ref()) {
            Some(map) => map.map_fraction(p as f64) as f32,
            None => p,
        }
    }

    /// The asset that actually plays: the derived copy once installed.
    pub(crate) fn render_asset(&self) -> &SampleAsset {
        self.derived.as_ref().map_or(&*self.asset, |d| &d.asset)
    }

    /// The marker params as fractions, clamped against the playing asset
    /// (a fixed CLAP range can't depend on which sample is loaded).
    pub(crate) fn markers(&self, params: &Params) -> MarkerSet {
        MarkerSet {
            play_start: self.played_fraction(params.play_start.get()),
            play_end: self.played_fraction(params.play_end.get()),
            loop_start: self.played_fraction(params.loop_start.get()),
            loop_end: self.played_fraction(params.loop_end.get()),
        }
        .clamped(self.render_asset().frame_count())
    }

    /// Loop settings and play region in real frames of the playing asset.
    pub(crate) fn loop_settings(&self, params: &Params) -> LoopSettings {
        let frame_count = self.render_asset().frame_count();
        if frame_count == 0 {
            return LoopSettings::default();
        }
        let mode = loop_mode_from_param(params.loop_mode.get());
        let (play, (start, end)) = self.markers(params).regions(frame_count);
        let loop_len = end - start;
        let crossfade = ((params.loop_crossfade.get().clamp(0.0, 1.0) as f64 * loop_len as f64)
            as usize)
            .min(max_crossfade_len(loop_len));
        LoopSettings {
            mode,
            start,
            end,
            crossfade_len: crossfade,
            play_end: play.end,
        }
    }
}
