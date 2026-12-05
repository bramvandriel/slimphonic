//! The streaming BS.1770-4 meter.

use crate::histogram::Histogram;
use crate::range::{mean_square, short_term, WINDOW};
use crate::sub_blocks::SubBlocks;
use crate::TruePeak;

/// BS.1770 measures in 400 ms gating blocks stepped by 100 ms (75 %
/// overlap), so the meter keeps 100 ms sub-blocks and a block is the last
/// four.
const SUB_BLOCKS_PER_BLOCK: usize = 4;
const RELATIVE_GATE_LU: f64 = -10.0;
/// Tech 3342's relative gate for the loudness range.
const RANGE_GATE_LU: f64 = -20.0;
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
    /// The highest true-peak reading since `take_recent_true_peak`.
    recent_true_peak: f32,
    peaks: Vec<TruePeak>,
    /// Mean square (channels summed) of the last 30 sub-blocks (100 ms each), oldest first:
    /// all the 400 ms blocks (the mean of four in a row) and the 3 s windows still need.
    recent: [f64; WINDOW],
    /// Sub-blocks closed so far.
    sub_blocks_done: u64,
    /// The 400 ms blocks, for the integrated loudness.
    blocks: Histogram,
    /// The 3 s windows, for the loudness range.
    windows: Histogram,
    /// The loudest 3 s window: its mean square and the sub-block it starts at.
    loudest: Option<(f64, u64)>,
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
            recent_true_peak: 0.0,
            peaks: (0..channels).map(|_| TruePeak::new()).collect(),
            recent: [0.0; WINDOW],
            sub_blocks_done: 0,
            blocks: Histogram::new(),
            windows: Histogram::new(),
            loudest: None,
        }
    }

    /// Feeds interleaved frames.
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        debug_assert_eq!(samples.len() % self.channels, 0);
        for frame in samples.chunks_exact(self.channels) {
            for (peak, &s) in self.peaks.iter_mut().zip(frame) {
                self.sample_peak = self.sample_peak.max(s.abs());
                let reading = peak.push(s);
                self.recent_true_peak = self.recent_true_peak.max(reading);
                if reading > self.true_peak {
                    self.true_peak = reading;
                    // The reading belongs to the sample fed `GROUP_DELAY_FRAMES` ago.
                    self.true_peak_frame = Some(self.frames.saturating_sub(GROUP_DELAY));
                }
            }
            self.frames += 1;
            if let Some(mean_square) = self.sub_blocks.push_frame(frame) {
                self.close_sub_block(mean_square);
            }
        }
    }

    /// Takes a closed sub-block into the history: a few adds, no allocation.
    fn close_sub_block(&mut self, sub_block: f64) {
        self.recent.rotate_left(1);
        self.recent[WINDOW - 1] = sub_block;
        self.sub_blocks_done += 1;
        if self.sub_blocks_done >= SUB_BLOCKS_PER_BLOCK as u64 {
            self.blocks.add(block_mean(self.last_block()));
        }
        if self.sub_blocks_done >= WINDOW as u64 {
            let window = mean_square(&self.recent);
            self.windows.add(window);
            // The earliest of equals wins.
            if self.loudest.is_none_or(|(best, _)| window > best) {
                self.loudest = Some((window, self.sub_blocks_done - WINDOW as u64));
            }
        }
    }

    fn last_block(&self) -> &[f64] {
        &self.recent[WINDOW - SUB_BLOCKS_PER_BLOCK..]
    }

    /// The highest true-peak reading since the last call, linear; then starts over.
    pub fn take_recent_true_peak(&mut self) -> f32 {
        std::mem::take(&mut self.recent_true_peak)
    }

    /// Integrated loudness of everything fed so far, in LUFS: the 400 ms
    /// blocks above -70 LUFS, then those within 10 LU of their own mean (to the 0.1 LU
    /// bin). `-inf` while no block passes.
    pub fn integrated_lufs(&self) -> f64 {
        self.blocks
            .gated(RELATIVE_GATE_LU)
            .map_or(f64::NEG_INFINITY, |g| g.mean_lufs())
    }

    /// Loudness of the latest complete 400 ms block (momentary), if any.
    pub fn momentary_lufs(&self) -> Option<f64> {
        (self.sub_blocks_done >= SUB_BLOCKS_PER_BLOCK as u64)
            .then(|| lufs(block_mean(self.last_block())))
    }

    /// Loudness of the last 3 s in LUFS (EBU Tech 3341 short-term); `-inf`
    /// before 3 s have been fed.
    pub fn short_term_lufs(&self) -> f64 {
        if self.sub_blocks_done < WINDOW as u64 {
            return f64::NEG_INFINITY;
        }
        short_term(&self.recent)
    }

    /// The highest short-term loudness so far, `-inf` before 3 s.
    pub fn max_short_term_lufs(&self) -> f64 {
        self.loudest.map_or(f64::NEG_INFINITY, |(z, _)| lufs(z))
    }

    /// Loudness range in LU (EBU Tech 3342) of everything fed so far: the 3 s windows above
    /// -70 LUFS, then those within 20 LU of their power mean; the 95th percentile minus the
    /// 10th, each read from a 0.1 LU bin. `None` until a 3 s window passes the gates.
    pub fn loudness_range(&self) -> Option<f64> {
        let gated = self.windows.gated(RANGE_GATE_LU)?;
        Some(gated.percentile_lufs(0.95) - gated.percentile_lufs(0.10))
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
        let (_, first) = self.loudest?;
        // Sub-block `j` starts where `j - 1` ended: frame `(j * rate + 5) / 10`.
        Some((first * u64::from(self.sample_rate) + 5) / 10)
    }

    /// Complete 400 ms blocks measured so far.
    #[cfg(test)]
    pub(crate) fn block_count(&self) -> usize {
        (self
            .sub_blocks_done
            .saturating_sub(SUB_BLOCKS_PER_BLOCK as u64 - 1)) as usize
    }

    /// Bytes the meter holds: it must not depend on how long it has run.
    #[cfg(test)]
    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(self) + self.peaks.capacity() * std::mem::size_of::<TruePeak>()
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
