//! A whole-sample delay over interleaved audio, sized once so the audio
//! thread never allocates: what lines a sidechain tap up with the audio
//! it keys (`EffectSlot::sidechain_delay`), what makes a track wait
//! for a slower sidechain source (`TrackHandle::sidechain_wait`), the
//! delay compensation on a track's output and the store behind a slot's
//! `LatencyLine`.

/// Longest delay an alignment use needs, in frames (about 340 ms at 48 kHz); a
/// longer request plays at this and is counted.
pub(crate) const MAX_ALIGN_FRAMES: usize = 16_384;

/// Channels 0 and 1 of an interleaved buffer, each through its own line;
/// other channels pass untouched, like the track compensation delay.
pub(crate) struct StereoDelay {
    left: delay_line::DelayLine,
    right: delay_line::DelayLine,
    /// The longest delay `process` plays; a longer request plays at it.
    capacity: usize,
    /// The block serial `ran_before` last saw: a track's alignment line.
    last_serial: u64,
    /// Frames written since the last `reset`: a read further back than this is 0, so a reset
    /// costs no memset (the audio thread resets on every gap, and a Group waking many
    /// members would clear megabytes in one block).
    written: usize,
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
            capacity: frames,
            last_serial: 0,
            written: 0,
        }
    }

    /// Notes that the line runs in block `serial` and says whether it also ran in the one
    /// before (a fresh line counts as having only when its first serial is 1).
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
            self.written += 1;
        }
    }

    /// Writes one frame.
    pub(crate) fn push(&mut self, left: f32, right: f32) {
        self.left.write(left);
        self.right.write(right);
        self.written += 1;
    }

    /// The frame `frames_back` writes ago (1 is the newest), both channels; silence for one
    /// from before the last `reset`.
    pub(crate) fn tap(&self, frames_back: usize) -> (f32, f32) {
        if frames_back > self.written {
            return (0.0, 0.0);
        }
        (
            self.left.read_int(frames_back),
            self.right.read_int(frames_back),
        )
    }

    /// Forgets everything written so far: no audio from before is heard again.
    pub(crate) fn reset(&mut self) {
        self.written = 0;
    }

    /// Delays `buffer` by exactly `delay_frames` (at most the line's capacity),
    /// writing every frame so the history is right when the delay changes.
    pub(crate) fn process(&mut self, buffer: &mut [f32], channels: usize, delay_frames: usize) {
        if channels == 0 {
            return;
        }
        // `read_int(1)` is the sample just written.
        let tap = delay_frames.min(self.capacity) + 1;
        for frame in buffer.chunks_exact_mut(channels) {
            self.written += 1;
            let heard = tap <= self.written;
            self.left.write(frame[0]);
            frame[0] = if heard { self.left.read_int(tap) } else { 0.0 };
            if channels >= 2 {
                self.right.write(frame[1]);
                frame[1] = if heard { self.right.read_int(tap) } else { 0.0 };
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
    fn a_reset_hears_nothing_from_before_it_and_everything_written_after() {
        let mut delay = StereoDelay::new();
        let mut before = vec![1.0; 16];
        delay.process(&mut before, 2, 3);
        delay.reset();
        let mut after = vec![0.0; 16];
        after[0] = 0.5;
        after[1] = -0.5;
        delay.process(&mut after, 2, 3);
        // Frame 3 of this block is the first frame written after the reset, delayed by 3.
        assert_eq!((after[6], after[7]), (0.5, -0.5));
        assert_eq!(after.iter().filter(|s| **s != 0.0).count(), 2, "{after:?}");
        assert_eq!(delay.tap(1), (0.0, 0.0));
        delay.push(0.25, 0.75);
        assert_eq!(delay.tap(1), (0.25, 0.75));
        assert_eq!(delay.tap(2), (0.0, 0.0), "from before the reset");
    }

    #[test]
    fn a_fresh_line_ran_before_only_at_serial_one() {
        for (serial, expected) in [(1, true), (7, false)] {
            assert_eq!(StereoDelay::new().ran_before(serial), expected);
        }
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
