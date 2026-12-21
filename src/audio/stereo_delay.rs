//! A whole-sample delay over interleaved audio, sized once so the audio
//! thread never allocates: what lines a sidechain tap up with the audio
//! it keys (`EffectSlot::sidechain_delay`) and what makes a track wait
//! for a slower sidechain source (`TrackHandle::sidechain_wait`), and the
//! store behind a slot's `LatencyLine`.

/// Longest delay either use needs, in frames (about 340 ms at 48 kHz); a
/// longer request plays at this and is counted.
pub(crate) const MAX_ALIGN_FRAMES: usize = 16_384;

/// Channels 0 and 1 of an interleaved buffer, each through its own line;
/// other channels pass untouched, like the track compensation delay.
pub(crate) struct StereoDelay {
    left: delay_line::DelayLine,
    right: delay_line::DelayLine,
    /// The block serial `ran_before` last saw: a track's alignment line.
    last_serial: u64,
}

impl StereoDelay {
    pub(crate) fn new() -> Self {
        Self::with_capacity(MAX_ALIGN_FRAMES)
    }

    /// A line that remembers `frames` frames (`tap` reads up to there).
    pub(crate) fn with_capacity(frames: usize) -> Self {
        Self {
            left: delay_line::DelayLine::new(frames + 8),
            right: delay_line::DelayLine::new(frames + 8),
            last_serial: 0,
        }
    }

    /// Notes that the line runs in block `serial` and says whether it also ran in the one
    /// before (a fresh line counts as having: it is empty).
    pub(crate) fn ran_before(&mut self, serial: u64) -> bool {
        let before = self.last_serial.wrapping_add(1) == serial;
        self.last_serial = serial;
        before
    }

    /// Writes `buffer` into the line and leaves it as it is.
    pub(crate) fn feed(&mut self, buffer: &[f32], channels: usize) {
        for frame in buffer.chunks_exact(channels.max(1)) {
            self.left.write(frame[0]);
            if channels >= 2 {
                self.right.write(frame[1]);
            }
        }
    }

    /// Writes one frame.
    pub(crate) fn push(&mut self, left: f32, right: f32) {
        self.left.write(left);
        self.right.write(right);
    }

    /// The frame `frames_back` writes ago (1 is the newest), both channels.
    pub(crate) fn tap(&self, frames_back: usize) -> (f32, f32) {
        (
            self.left.read_int(frames_back),
            self.right.read_int(frames_back),
        )
    }

    pub(crate) fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    /// Delays `buffer` by exactly `delay_frames` (at most `MAX_ALIGN_FRAMES`),
    /// writing every frame so the history is right when the delay changes.
    pub(crate) fn process(&mut self, buffer: &mut [f32], channels: usize, delay_frames: usize) {
        if channels == 0 {
            return;
        }
        // `read_int(1)` is the sample just written.
        let tap = delay_frames.min(MAX_ALIGN_FRAMES) + 1;
        for frame in buffer.chunks_exact_mut(channels) {
            self.left.write(frame[0]);
            frame[0] = self.left.read_int(tap);
            if channels >= 2 {
                self.right.write(frame[1]);
                frame[1] = self.right.read_int(tap);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_both_channels_by_exactly_the_requested_frames() {
        let mut delay = StereoDelay::new();
        let mut buffer = vec![0.0; 16];
        buffer[0] = 1.0;
        buffer[1] = -1.0;
        delay.process(&mut buffer, 2, 3);
        assert_eq!((buffer[6], buffer[7]), (1.0, -1.0));
        assert_eq!(buffer.iter().filter(|s| **s != 0.0).count(), 2);
    }

    #[test]
    fn a_delay_across_two_blocks_keeps_its_history() {
        let mut delay = StereoDelay::new();
        let mut first = vec![0.0; 8];
        first[6] = 1.0;
        delay.process(&mut first, 2, 2);
        let mut second = vec![0.0; 8];
        delay.process(&mut second, 2, 2);
        // Frame 3 of the first block, delayed by 2, is frame 1 of the next.
        assert_eq!(second[2], 1.0);
    }
}
