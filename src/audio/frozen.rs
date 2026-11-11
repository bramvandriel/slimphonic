//! The frozen player: a track whose signal comes from a rendered buffer
//! instead of its plugins. `render_track` calls `copy_block` where the
//! buffer's tap sits (`render::TapPoint::Dry` or `Wet`).

use super::render::TapPoint;
use super::wrap_split::for_each_run;
use super::AudioBuffer;
use std::sync::Arc;

/// What a frozen track plays. The buffer is at the device rate, interleaved
/// stereo, and its frame 0 is song sample `start_sample`.
#[derive(Clone)]
pub struct FrozenAudio {
    buffer: Arc<AudioBuffer>,
    start_sample: u64,
    tap: TapPoint,
}

impl FrozenAudio {
    /// `tap` is where the buffer replaces the strip: `Dry` or `Wet`.
    pub fn new(buffer: Arc<AudioBuffer>, start_sample: u64, tap: TapPoint) -> Self {
        assert!(
            tap != TapPoint::PostFader,
            "a frozen buffer is a dry or wet tap"
        );
        Self {
            buffer,
            start_sample,
            tap,
        }
    }

    pub fn tap(&self) -> TapPoint {
        self.tap
    }

    /// The block `render_track` plays: see `copy_block`. Silence from `stop_offset` on (a
    /// render's stop in this block), where the clip player cuts too.
    pub(super) fn copy_block(
        &self,
        base: u64,
        loop_start: u64,
        wrap_at: Option<u32>,
        stop_offset: Option<u32>,
        out: &mut [f32],
        channels: usize,
    ) {
        let play_frames = stop_offset.map_or(usize::MAX, |s| s as usize);
        let (play, silent) =
            out.split_at_mut((play_frames.saturating_mul(channels)).min(out.len()));
        silent.fill(0.0);
        copy_block(
            &self.buffer,
            self.start_sample,
            base,
            loop_start,
            wrap_at,
            play,
            channels,
        );
    }
}

/// Writes the buffer's frames for the block's song time into `out` (`channels`
/// interleaved; the whole block is overwritten). The block starts at song
/// sample `base`; if `wrap_at` is `Some(w)` the loop wrapped after `w` frames
/// and song time continues from `loop_start`. Silence where the buffer has
/// nothing. A mono `out` gets the mid of the stereo frame, channels past the
/// second stay silent.
pub(super) fn copy_block(
    buffer: &AudioBuffer,
    start_sample: u64,
    base: u64,
    loop_start: u64,
    wrap_at: Option<u32>,
    out: &mut [f32],
    channels: usize,
) {
    if channels == 0 {
        return;
    }
    let frames = out.len() / channels;
    for_each_run(base, loop_start, wrap_at, frames, |from, offset, n| {
        copy_segment(
            buffer,
            start_sample,
            from,
            &mut out[offset * channels..(offset + n) * channels],
            channels,
        );
    });
}

/// One run of consecutive song samples starting at `from`.
fn copy_segment(
    buffer: &AudioBuffer,
    start_sample: u64,
    from: u64,
    out: &mut [f32],
    channels: usize,
) {
    out.fill(0.0);
    let frames = (out.len() / channels) as u64;
    let buffer_frames = (buffer.samples.len() / 2).min(buffer.frames) as u64;
    // The overlap of [from, from + frames) and the buffer's span, in song samples.
    let lo = from.max(start_sample);
    let hi = from
        .saturating_add(frames)
        .min(start_sample.saturating_add(buffer_frames));
    if lo >= hi {
        return;
    }
    for song in lo..hi {
        let src = ((song - start_sample) * 2) as usize;
        let dst = ((song - from) as usize) * channels;
        let (l, r) = (buffer.samples[src], buffer.samples[src + 1]);
        if channels == 1 {
            out[dst] = (l + r) * 0.5;
        } else {
            out[dst] = l;
            out[dst + 1] = r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame `n` holds `(n + 1, -(n + 1))`, so every frame is told apart.
    fn ramp(frames: usize) -> AudioBuffer {
        let samples = (0..frames)
            .flat_map(|n| [(n + 1) as f32, -((n + 1) as f32)])
            .collect();
        AudioBuffer { samples, frames }
    }

    fn lefts(out: &[f32], channels: usize) -> Vec<f32> {
        out.chunks(channels).map(|f| f[0]).collect()
    }

    #[test]
    fn a_block_inside_the_buffer_copies_its_frames() {
        let buffer = ramp(100);
        let mut out = vec![9.0; 8];
        copy_block(&buffer, 10, 12, 0, None, &mut out, 2);
        assert_eq!(lefts(&out, 2), [3.0, 4.0, 5.0, 6.0]);
        assert_eq!(out[1], -3.0, "the right channel follows");
    }

    #[test]
    fn a_block_straddling_the_start_is_silent_before_it() {
        let buffer = ramp(100);
        let mut out = vec![9.0; 8];
        copy_block(&buffer, 10, 8, 0, None, &mut out, 2);
        assert_eq!(lefts(&out, 2), [0.0, 0.0, 1.0, 2.0]);
    }

    #[test]
    fn a_block_straddling_the_end_is_silent_after_it() {
        let buffer = ramp(5);
        let mut out = vec![9.0; 8];
        copy_block(&buffer, 10, 13, 0, None, &mut out, 2);
        assert_eq!(lefts(&out, 2), [4.0, 5.0, 0.0, 0.0]);
    }

    #[test]
    fn a_block_wholly_outside_the_buffer_is_silent() {
        let buffer = ramp(5);
        let mut out = vec![9.0; 8];
        copy_block(&buffer, 10, 100, 0, None, &mut out, 2);
        assert!(out.iter().all(|&s| s == 0.0));
        copy_block(&buffer, 10, 0, 0, None, &mut out, 2);
        assert!(out.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn a_wrap_continues_from_the_loop_start() {
        let buffer = ramp(100);
        let mut out = vec![9.0; 12];
        // Song samples 20, 21, then back to the loop start 5, 6, 7, 8.
        copy_block(&buffer, 0, 20, 5, Some(2), &mut out[..12], 2);
        assert_eq!(lefts(&out, 2), [21.0, 22.0, 6.0, 7.0, 8.0, 9.0]);
    }

    #[test]
    fn a_wrap_at_the_first_or_past_the_last_frame_is_a_plain_block() {
        let buffer = ramp(100);
        let mut out = vec![9.0; 8];
        copy_block(&buffer, 0, 20, 5, Some(0), &mut out, 2);
        assert_eq!(lefts(&out, 2), [6.0, 7.0, 8.0, 9.0]);
        copy_block(&buffer, 0, 20, 5, Some(4), &mut out, 2);
        assert_eq!(lefts(&out, 2), [21.0, 22.0, 23.0, 24.0]);
        copy_block(&buffer, 0, 20, 5, Some(40), &mut out, 2);
        assert_eq!(lefts(&out, 2), [21.0, 22.0, 23.0, 24.0]);
    }

    #[test]
    fn a_mono_output_gets_the_mid_and_more_channels_keep_silence_past_the_second() {
        let buffer = AudioBuffer {
            samples: vec![1.0, 0.5, 0.25, 0.75],
            frames: 2,
        };
        let mut mono = vec![9.0; 2];
        copy_block(&buffer, 0, 0, 0, None, &mut mono, 1);
        assert_eq!(mono, [0.75, 0.5]);
        let mut wide = vec![9.0; 8];
        copy_block(&buffer, 0, 0, 0, None, &mut wide, 4);
        assert_eq!(wide, [1.0, 0.5, 0.0, 0.0, 0.25, 0.75, 0.0, 0.0]);
    }

    #[test]
    fn a_stop_offset_cuts_the_block_to_silence() {
        let frozen = FrozenAudio::new(Arc::new(ramp(100)), 0, TapPoint::Wet);
        let mut out = vec![9.0; 16];
        frozen.copy_block(0, 0, None, Some(3), &mut out, 2);
        assert_eq!(lefts(&out, 2), vec![1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }
}
