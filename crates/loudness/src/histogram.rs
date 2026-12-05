//! The fixed-size history behind the gated readings: a histogram of block loudness in 0.1 LU
//! bins from -70 to +30 LUFS (the form of EBU R 128 and libebur128), each bin holding a count
//! and the sum of its blocks' mean squares. Memory and the cost of a reading never grow. The
//! gated mean comes from exact per-bin sums, so Integrated equals the list form unless blocks lie
//! within 0.05 LU of the relative gate (a bin-centre decision can include or exclude them, and
//! the list form is itself discontinuous there); a percentile is read from a bin, so a Loudness
//! Range is typically within 0.1 LU of the list form, at worst about 0.2.

use crate::lufs;

const BINS: usize = 1000;
const BINS_PER_LU: f64 = 10.0;
/// Blocks at or below this (the absolute gate) are never stored.
const FLOOR_LUFS: f64 = -70.0;

pub(crate) struct Histogram {
    counts: [u64; BINS],
    sums: [f64; BINS],
}

impl Histogram {
    pub(crate) fn new() -> Self {
        Self {
            counts: [0; BINS],
            sums: [0.0; BINS],
        }
    }

    /// Counts a block by its mean square; one that does not pass the absolute gate is dropped.
    pub(crate) fn add(&mut self, mean_square: f64) {
        let level = lufs(mean_square);
        if level > FLOOR_LUFS {
            let bin = (((level - FLOOR_LUFS) * BINS_PER_LU) as usize).min(BINS - 1);
            self.counts[bin] += 1;
            self.sums[bin] += mean_square;
        }
    }

    /// The first bin of the blocks within `relative_lu` of the power mean of all stored ones:
    /// a bin whose centre lies below that threshold is left out. `None` while none is stored.
    pub(crate) fn gate(&self, relative_lu: f64) -> Option<usize> {
        let count: u64 = self.counts.iter().sum();
        if count == 0 {
            return None;
        }
        let threshold = lufs(self.sums.iter().sum::<f64>() / count as f64) + relative_lu;
        let first = ((threshold - FLOOR_LUFS) * BINS_PER_LU - 0.5)
            .ceil()
            .max(0.0) as usize;
        Some(first.min(BINS - 1))
    }

    /// Loudness of the power mean of the blocks from bin `first` up.
    pub(crate) fn mean_lufs(&self, first: usize) -> f64 {
        let count: u64 = self.counts[first..].iter().sum();
        lufs(self.sums[first..].iter().sum::<f64>() / count as f64)
    }

    /// Nearest-rank percentile `p` (0..1) of the loudness of the blocks from bin `first` up,
    /// read as the power mean of the bin the rank falls in.
    pub(crate) fn percentile_lufs(&self, first: usize, p: f64) -> f64 {
        let count: u64 = self.counts[first..].iter().sum();
        let rank = (p * (count - 1) as f64).round() as u64;
        let mut seen = 0;
        for (&count, &sum) in self.counts[first..].iter().zip(&self.sums[first..]) {
            seen += count;
            if seen > rank {
                return lufs(sum / count as f64);
            }
        }
        unreachable!("the rank is below the count")
    }
}
