//! The A/B switch: at the end of the Master stage, what is heard live is the song or one
//! Reference track's block (`TrackHandle::output`), delayed by Master's chain latency so both
//! sit at the same song position. A 5 ms crossfade joins them. Never in a render, never in the
//! meter point: it changes only what the clip, the Master VU and the speakers get.

use super::stereo_delay::{StereoDelay, MAX_ALIGN_FRAMES};
use super::*;
use smoothing::LinearRamp;

/// Length of the crossfade between the song and a reference.
const FADE_MS: u32 = 5;

/// What the A/B switch keeps across blocks. Sized when the stream is built; the callback only
/// resizes `block` within the capacity it was given.
pub(super) struct AbStage {
    /// 0 is the song, 1 the listened reference.
    ramp: LinearRamp,
    /// The track whose audio runs through `delay` (0: none, the stage is at rest).
    source: u64,
    /// The latency `delay` applies; it changes only while the song is heard.
    delay_frames: usize,
    /// Frames of `source` fed since it was adopted: the delayed side has real audio once this
    /// reaches `delay_frames`, so a reference fades in only then.
    filled: usize,
    delay: StereoDelay,
    /// The reference's block of this callback block, then its delayed copy.
    block: Vec<f32>,
}

impl AbStage {
    pub(super) fn new() -> Self {
        Self {
            ramp: LinearRamp::new(0.0),
            source: 0,
            delay_frames: 0,
            filled: 0,
            delay: StereoDelay::new(),
            block: Vec::with_capacity(
                crate::effects::MAX_BLOCK_FRAMES * scratch::MAX_GRAPH_CHANNELS,
            ),
        }
    }

    /// A render never plays the switch; whatever it had is dropped, so live playback after it
    /// starts from the song.
    pub(super) fn rest(&mut self) {
        if self.source != 0 {
            self.ramp = LinearRamp::new(0.0);
            self.source = 0;
            self.filled = 0;
            self.delay.reset();
        }
    }

    /// Mixes the reference `want` (0: the song) into `out`, the metered Master block.
    /// `latency` gives Master's chain latency in frames; it is asked only when the stage works,
    /// so off costs the caller one atomic load.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mix(
        &mut self,
        want: u64,
        tracks: &[Arc<TrackHandle>],
        serial: u64,
        latency: impl FnOnce() -> usize,
        counters: &DropoutCounters,
        out: &mut [f32],
        channels: usize,
        sample_rate: u32,
    ) {
        if want == 0 && self.source == 0 {
            return;
        }
        // A stream wider than the buffer's capacity is never resized for: the song plays.
        if out.len() > self.block.capacity() {
            self.rest();
            return;
        }
        let latency = latency().min(MAX_ALIGN_FRAMES);
        // A listened track that is no reference, or did not render this block, is the song.
        let loaded = want != 0 && self.load(tracks, want, serial, counters, out.len());
        self.plan(if loaded { want } else { 0 }, latency, sample_rate);
        if self.source == 0 {
            return;
        }
        let fresh = (loaded && self.source == want)
            || self.load(tracks, self.source, serial, counters, out.len());
        self.delay
            .process(&mut self.block, channels, self.delay_frames);
        // A lost block is a hole of zeros that comes out `delay_frames` later: the line counts
        // as empty again until it has passed. (At latency 0 the fade-out against that block's
        // silence is one block's step.)
        self.filled = if fresh {
            self.filled.saturating_add(out.len() / channels.max(1))
        } else {
            0
        };
        if self.ramp.settled() {
            if self.ramp.target() >= 1.0 {
                out.copy_from_slice(&self.block);
            }
            return;
        }
        for (frame, heard) in out
            .chunks_exact_mut(channels)
            .zip(self.block.chunks_exact(channels))
        {
            let x = self.ramp.value();
            self.ramp.step();
            for (song, reference) in frame.iter_mut().zip(heard) {
                *song = if x >= 1.0 {
                    *reference
                } else if x <= 0.0 {
                    *song
                } else {
                    *song * (1.0 - x) + *reference * x
                };
            }
        }
    }

    /// Fills `block` with the output of the Reference track `id` for this block; silence (and
    /// `false`) when there is no such track or it did not render.
    fn load(
        &mut self,
        tracks: &[Arc<TrackHandle>],
        id: u64,
        serial: u64,
        counters: &DropoutCounters,
        len: usize,
    ) -> bool {
        let block = &mut self.block;
        block.clear();
        let fresh = tracks
            .iter()
            .find(|t| t.id() == id && t.unity_output())
            .map(|t| {
                t.output.read(serial, counters, |data| {
                    block.extend_from_slice(&data[..data.len().min(len)]);
                })
            });
        block.resize(len, 0.0);
        matches!(fresh, Some(Read::Fresh(())))
    }

    /// Decides where the crossfade heads. The source and the latency change only while the
    /// song is heard alone, so a switch from one reference to another passes through the song
    /// and a new latency is never heard as a jump.
    fn plan(&mut self, goal: u64, latency: usize, sample_rate: u32) {
        let song_only = self.ramp.settled() && self.ramp.target() == 0.0;
        let heard = if song_only {
            if goal != self.source {
                self.source = goal;
                self.filled = 0;
                self.delay.reset();
            }
            self.delay_frames = latency;
            goal != 0 && self.filled >= latency
        } else {
            goal == self.source && latency == self.delay_frames
        };
        let target = if heard { 1.0 } else { 0.0 };
        if self.ramp.target() != target {
            self.ramp.set_target(target, sample_rate * FADE_MS / 1000);
        }
    }
}
