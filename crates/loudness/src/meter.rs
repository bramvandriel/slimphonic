//! The streaming BS.1770-4 meter.

use crate::range::{loudness_range, max_short_term, short_term};
use crate::{KWeighting, TruePeak};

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
    channels: usize,
    sample_rate: u64,
    weighting: Vec<KWeighting>,
    /// The sub-block being filled: sum of squares per channel and frames.
    sub_sums: Vec<f64>,
    sub_frames: u64,
    /// Sub-blocks completed so far; sub-block `j` ends at frame
    /// `(j * rate + 5) / 10`, so rates not divisible by 10 stay exact.
    subs_done: u64,
    next_sub_end: u64,
    frames: u64,
    /// The last sub-blocks: (per-channel sums of squares, frames).
    recent: std::collections::VecDeque<(Vec<f64>, u64)>,
    /// Mean square (channels summed) of every 400 ms block.
    blocks: Vec<f64>,
    sample_peak: f32,
    true_peak: f32,
    peaks: Vec<TruePeak>,
    /// Mean square (channels summed) of every 100 ms sub-block: the one
    /// history the 400 ms blocks, short-term and range all read from.
    sub_means: Vec<f64>,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        assert!(sample_rate > 0 && channels > 0);
        let rate = sample_rate as u64;
        Self {
            channels,
            sample_rate: rate,
            weighting: (0..channels)
                .map(|_| KWeighting::new(sample_rate as f64))
                .collect(),
            sub_sums: vec![0.0; channels],
            sub_frames: 0,
            subs_done: 0,
            next_sub_end: (rate + 5) / 10,
            frames: 0,
            recent: std::collections::VecDeque::new(),
            blocks: Vec::new(),
            sample_peak: 0.0,
            true_peak: 0.0,
            peaks: (0..channels).map(|_| TruePeak::new()).collect(),
            sub_means: Vec::new(),
        }
    }

    /// Feeds interleaved frames.
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        debug_assert_eq!(samples.len() % self.channels, 0);
        for frame in samples.chunks_exact(self.channels) {
            for (c, &s) in frame.iter().enumerate() {
                self.sample_peak = self.sample_peak.max(s.abs());
                self.true_peak = self.true_peak.max(self.peaks[c].push(s));
                let k = self.weighting[c].process(s) as f64;
                self.sub_sums[c] += k * k;
            }
            self.sub_frames += 1;
            self.frames += 1;
            if self.frames == self.next_sub_end {
                self.end_sub_block();
            }
        }
    }

    fn end_sub_block(&mut self) {
        let sub_frames = self.sub_frames as f64;
        self.sub_means
            .push(self.sub_sums.iter().map(|s| s / sub_frames).sum());
        self.recent
            .push_back((self.sub_sums.clone(), self.sub_frames));
        self.sub_sums.iter_mut().for_each(|s| *s = 0.0);
        self.sub_frames = 0;
        self.subs_done += 1;
        self.next_sub_end = ((self.subs_done + 1) * self.sample_rate + 5) / 10;
        if self.recent.len() > SUB_BLOCKS_PER_BLOCK {
            self.recent.pop_front();
        }
        if self.recent.len() == SUB_BLOCKS_PER_BLOCK {
            let frames: u64 = self.recent.iter().map(|(_, n)| n).sum();
            let z: f64 = (0..self.channels)
                .map(|c| self.recent.iter().map(|(sums, _)| sums[c]).sum::<f64>() / frames as f64)
                .sum();
            self.blocks.push(z);
        }
    }

    /// Integrated loudness of everything fed so far, in LUFS: the 400 ms
    /// blocks above -70 LUFS, then those within 10 LU of their own mean.
    /// `-inf` while no block passes.
    pub fn integrated_lufs(&self) -> f64 {
        let mean = |blocks: &mut dyn Iterator<Item = f64>| {
            let (sum, n) = blocks.fold((0.0, 0usize), |(s, n), z| (s + z, n + 1));
            (n > 0).then(|| sum / n as f64)
        };
        let above_absolute = || {
            self.blocks
                .iter()
                .copied()
                .filter(|&z| lufs(z) > ABSOLUTE_GATE_LUFS)
        };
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
        self.blocks.last().map(|&z| lufs(z))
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

    /// Complete 400 ms blocks measured so far.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Highest sample magnitude fed so far, linear.
    pub fn sample_peak(&self) -> f32 {
        self.sample_peak
    }

    /// Highest 4x-oversampled magnitude so far, linear. The last few
    /// samples of a stream are interpolated from a zero-padded future
    /// only once more input arrives, so a peak in the final 8 samples is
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

fn to_db(linear: f32) -> f64 {
    decibel::gain_to_db_f64(f64::from(linear))
}
