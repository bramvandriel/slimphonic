//! The 100 ms sub-blocks every K-weighted meter is built from.

use crate::KWeighting;

/// K-weights each channel of the frames pushed and closes a 100 ms
/// sub-block, giving its channel-summed mean square. Sub-block `j` ends at
/// frame `(j * rate + 5) / 10`, so rates not divisible by ten do not
/// drift. No allocation after `new`.
pub struct SubBlocks {
    sample_rate: u64,
    weighting: Vec<KWeighting>,
    /// The open sub-block's sum of squares per channel.
    sums: Vec<f64>,
    /// Frames the open sub-block holds, and the frame number it ends at.
    filled: u64,
    frames: u64,
    done: u64,
    next_end: u64,
}

impl SubBlocks {
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        assert!(sample_rate > 0 && channels > 0);
        let rate = u64::from(sample_rate);
        Self {
            sample_rate: rate,
            weighting: (0..channels)
                .map(|_| KWeighting::new(f64::from(sample_rate)))
                .collect(),
            sums: vec![0.0; channels],
            filled: 0,
            frames: 0,
            done: 0,
            next_end: (rate + 5) / 10,
        }
    }

    /// Takes one frame (a channel missing from a short frame reads as
    /// silence); returns the finished sub-block's mean square, the channels
    /// summed, when this frame closes one.
    pub fn push_frame(&mut self, frame: &[f32]) -> Option<f64> {
        debug_assert!(frame.len() <= self.sums.len());
        for ((filter, sum), &s) in self.weighting.iter_mut().zip(&mut self.sums).zip(frame) {
            let k = f64::from(filter.process(s));
            *sum += k * k;
        }
        self.filled += 1;
        self.frames += 1;
        if self.frames != self.next_end {
            return None;
        }
        let mean_square = self.sums.iter().map(|s| s / self.filled as f64).sum();
        self.sums.iter_mut().for_each(|s| *s = 0.0);
        self.filled = 0;
        self.done += 1;
        self.next_end = ((self.done + 1) * self.sample_rate + 5) / 10;
        Some(mean_square)
    }

    /// Whether no frame of the next sub-block has arrived yet.
    pub fn at_boundary(&self) -> bool {
        self.filled == 0
    }

    /// Forgets everything, filters included; allocates nothing.
    pub fn reset(&mut self) {
        self.weighting.iter_mut().for_each(KWeighting::reset);
        self.sums.iter_mut().for_each(|s| *s = 0.0);
        (self.filled, self.frames, self.done) = (0, 0, 0);
        self.next_end = (self.sample_rate + 5) / 10;
    }
}
