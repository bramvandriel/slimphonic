//! Which stretch of the playing sample a note plays and loops: the marker params as fractions
//! of the (possibly stretched) asset, the play region and loop in frames, and a slice's span.
//! Owns no voices; a start frame goes to `VoicePool::note_on_at`, a span to `note_on_slice`.

use crate::params::{loop_mode_from_param, Params};
use crate::slices::PlayedSlice;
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

    /// The playing sample's own length in frames (L), which every fraction of it is taken of:
    /// the installed build's, else the raw asset's.
    pub(crate) fn sample_frames(&self) -> usize {
        self.derived
            .as_ref()
            .map_or(self.asset.frame_count(), |d| d.sample_frames)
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
        .clamped(self.sample_frames())
    }

    /// A slice's `(start, end)` in frames of the playing asset: its start, and its end (the
    /// next slice's start) or, under Play Through, Play End. A reversed slice `[a, b)` is the
    /// ordinary span `[2L - b, 2L - a)` in the installed build's mirror (until it has one, the
    /// slice plays forward, and so it does while Playback voices still hold Playback's
    /// settings, whose play end and loop would cut or wrap it there); under Play Through it
    /// plays on backwards to Play Start.
    pub(crate) fn slice_span(&self, params: &Params, slice: &PlayedSlice) -> (f64, f64) {
        let frames = self.sample_frames();
        let frame =
            |p: f32| (f64::from(self.played_fraction(p.clamp(0.0, 1.0))) * frames as f64).round();
        let through = params.play_through.get() >= 0.5;
        let play = || self.markers(params).regions(frames).0;
        if slice.reverse && self.has_mirror() && self.plays_as_slicer(params) {
            let mirror = |f: f64| 2.0 * frames as f64 - f;
            let end = if through {
                play().start as f64
            } else {
                frame(slice.start)
            };
            return (mirror(frame(slice.end)), mirror(end));
        }
        let end = if through {
            play().end as f64
        } else {
            frame(slice.end)
        };
        (frame(slice.start), end)
    }

    /// Whether the pool plays by Slicer mode's settings. The Mode param decides, except while
    /// voices struck in the other mode still sound (each fading since the Mode change): then
    /// the settings follow them, so none is cut or jumps inside that fade. Only a slice voice
    /// has its own end. A voice struck meanwhile plays by those settings until they are gone.
    pub(crate) fn plays_as_slicer(&self, params: &Params) -> bool {
        if params.slicer_mode() {
            !self.voice_pool.any_voice_with_end(false)
        } else {
            self.voice_pool.any_voice_with_end(true)
        }
    }

    /// Loop settings and play region in real frames of the playing asset. As Slicer
    /// ([`Self::plays_as_slicer`]) none: no loop, no pool-wide play end; each slice voice
    /// carries its own end, the mirror's included.
    pub(crate) fn loop_settings(&self, params: &Params) -> LoopSettings {
        let frame_count = self.sample_frames();
        if frame_count == 0 || self.plays_as_slicer(params) {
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
