//! The streaming BS.1770-4 meter.

use crate::range::{loudest_window, loudness_range, max_short_term, short_term};
use crate::sub_blocks::SubBlocks;
use crate::TruePeak;

/// BS.1770 measures in 400 ms gating blocks stepped by 100 ms (75 %
/// overlap), so the meter keeps 100 ms sub-blocks and a block is the last
/// four.
const SUB_BLOCKS_PER_BLOCK: usize = 4;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
/// The offset that makes a 0 dBFS 997 Hz sine read -3.01 LUFS.
pub(crate) const LUFS_OFFSET: f64 = -0.691;

/// Mean square (K-weighted, channels summed) to LUFS: the one place for the
/// -0.691 offset. Zero or negative reads `-inf`, as silence does.
pub fn lufs(mean_square: f64) -> f64 {
    if mean_square <= 0.0 {
        f64::NEG_INFINITY
    } else {
        LUFS_OFFSET + 10.0 * mean_square.log10()
    }
}

/// Loudness and peak of a stream of interleaved frames. All channels count
/// with weight 1.0 (mono and stereo; the surround weights of BS.1770 are
/// not applied).
pub struct LoudnessMeter {
    sample_rate: u32,
    channels: usize,
    sub_blocks: SubBlocks,
    sample_peak: f32,
    true_peak: f32,
    /// The input frame the highest true-peak reading was centred on (the first of equals).
    true_peak_frame: Option<u64>,
    /// Frames fed so far.
    frames: u64,
    peaks: Vec<TruePeak>,
    /// Mean square (channels summed) of every 100 ms sub-block: the one
    /// history the 400 ms blocks (the mean of four in a row), short-term and range all
    /// read from.
    sub_means: Vec<f64>,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        assert!(sample_rate > 0 && channels > 0);
        Self {
            sample_rate,
            channels,
            sub_blocks: SubBlocks::new(channels, sample_rate),
            sample_peak: 0.0,
            true_peak: 0.0,
            true_peak_frame: None,
            frames: 0,
            peaks: (0..channels).map(|_| TruePeak::new()).collect(),
            sub_means: Vec::new(),
        }
    }

    /// Feeds interleaved frames.
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        debug_assert_eq!(samples.len() % self.channels, 0);
        for frame in samples.chunks_exact(self.channels) {
            for (peak, &s) in self.peaks.iter_mut().zip(frame) {
                self.sample_peak = self.sample_peak.max(s.abs());
                let reading = peak.push(s);
                if reading > self.true_peak {
                    self.true_peak = reading;
                    // The reading belongs to the sample fed `GROUP_DELAY_FRAMES` ago.
                    self.true_peak_frame = Some(self.frames.saturating_sub(GROUP_DELAY));
                }
            }
            self.frames += 1;
            if let Some(mean_square) = self.sub_blocks.push_frame(frame) {
                self.sub_means.push(mean_square);
            }
        }
    }

    /// Mean square of every 400 ms block: four sub-blocks in a row, stepped by one.
    fn blocks(&self) -> impl Iterator<Item = f64> + '_ {
        self.sub_means.windows(SUB_BLOCKS_PER_BLOCK).map(block_mean)
    }

    /// Integrated loudness of everything fed so far, in LUFS: the 400 ms
    /// blocks above -70 LUFS, then those within 10 LU of their own mean.
    /// `-inf` while no block passes.
    pub fn integrated_lufs(&self) -> f64 {
        let mean = |blocks: &mut dyn Iterator<Item = f64>| {
            let (sum, n) = blocks.fold((0.0, 0usize), |(s, n), z| (s + z, n + 1));
            (n > 0).then(|| sum / n as f64)
        };
        let above_absolute = || self.blocks().filter(|&z| lufs(z) > ABSOLUTE_GATE_LUFS);
        let Some(ungated) = mean(&mut above_absolute()) else {
            return f64::NEG_INFINITY;
        };
        let relative = lufs(ungated) + RELATIVE_GATE_LU;
        match mean(&mut above_absolute().filter(|&z| lufs(z) > relative)) {
            Some(z) => lufs(z),
            None => f64::NEG_INFINITY,
        }
    }

    /// Loudness of the latest complete 400 ms block (momentary), if any.
    pub fn momentary_lufs(&self) -> Option<f64> {
        self.sub_means
            .last_chunk::<SUB_BLOCKS_PER_BLOCK>()
            .map(|w| lufs(block_mean(w)))
    }

    /// Loudness of the last 3 s in LUFS (EBU Tech 3341 short-term); `-inf`
    /// before 3 s have been fed.
    pub fn short_term_lufs(&self) -> f64 {
        short_term(&self.sub_means)
    }

    /// The highest short-term loudness so far, `-inf` before 3 s.
    pub fn max_short_term_lufs(&self) -> f64 {
        max_short_term(&self.sub_means)
    }

    /// Loudness range in LU (EBU Tech 3342) of everything fed so far;
    /// `None` until a 3 s window passes the gates.
    pub fn loudness_range(&self) -> Option<f64> {
        loudness_range(&self.sub_means)
    }

    /// The input frame (counted from 0) the highest true-peak reading sits on, to within the
    /// interpolator's reach; `None` for silence. Frames fed since are counted: feed
    /// `TruePeak::GROUP_DELAY_FRAMES` of silence first for a peak at the very end.
    pub fn true_peak_frame(&self) -> Option<u64> {
        self.true_peak_frame
    }

    /// The input frame where the loudest 3 s window starts (to one 100 ms sub-block); `None`
    /// before 3 s have been fed.
    pub fn loudest_window_frame(&self) -> Option<u64> {
        let (first, _) = loudest_window(&self.sub_means)?;
        // Sub-block `j` starts where `j - 1` ended: frame `(j * rate + 5) / 10`.
        Some((first as u64 * u64::from(self.sample_rate) + 5) / 10)
    }

    /// Complete 400 ms blocks measured so far.
    #[cfg(test)]
    pub(crate) fn block_count(&self) -> usize {
        self.sub_means
            .len()
            .saturating_sub(SUB_BLOCKS_PER_BLOCK - 1)
    }

    /// Highest sample magnitude fed so far, linear.
    pub fn sample_peak(&self) -> f32 {
        self.sample_peak
    }

    /// Highest 8x-oversampled magnitude so far, linear. The last few
    /// samples of a stream are interpolated from a zero-padded future
    /// only once more input arrives, so a peak in the final 12 samples is
    /// read slightly low.
    pub fn true_peak(&self) -> f32 {
        self.true_peak
    }

    pub fn sample_peak_db(&self) -> f64 {
        to_db(self.sample_peak)
    }

    pub fn true_peak_dbtp(&self) -> f64 {
        to_db(self.true_peak)
    }
}

/// The frames a true-peak reading lags its sample by.
const GROUP_DELAY: u64 = TruePeak::GROUP_DELAY_FRAMES as u64;

fn block_mean(sub_means: &[f64]) -> f64 {
    sub_means.iter().sum::<f64>() / SUB_BLOCKS_PER_BLOCK as f64
}

fn to_db(linear: f32) -> f64 {
    decibel::gain_to_db_f64(f64::from(linear))
}
