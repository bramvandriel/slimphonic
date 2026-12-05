//! The fixed-size history behind the gated readings: a histogram of block loudness in 0.1 LU
//! bins from -70 to +30 LUFS (the form of EBU R 128 and libebur128), each bin holding a count
//! and the sum of its blocks' mean squares. Memory and the cost of a reading never grow.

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

    /// The blocks within `relative_lu` of the power mean of all stored ones, as the first bin
    /// they sit in, their count and the sum of their mean squares; `None` while none is stored.
    /// The bin the threshold falls in counts whole.
    pub(crate) fn gated(&self, relative_lu: f64) -> Option<Gated<'_>> {
        let (count, sum) = tally(&self.counts, &self.sums);
        if count == 0 {
            return None;
        }
        let threshold = lufs(sum / count as f64) + relative_lu;
        let first =
            (((threshold - FLOOR_LUFS) * BINS_PER_LU).floor().max(0.0) as usize).min(BINS - 1);
        let (count, sum) = tally(&self.counts[first..], &self.sums[first..]);
        Some(Gated {
            counts: &self.counts[first..],
            sums: &self.sums[first..],
            count,
            sum,
        })
    }
}

fn tally(counts: &[u64], sums: &[f64]) -> (u64, f64) {
    (counts.iter().sum(), sums.iter().sum())
}

/// The gated blocks of a [`Histogram`].
pub(crate) struct Gated<'a> {
    counts: &'a [u64],
    sums: &'a [f64],
    count: u64,
    sum: f64,
}

impl Gated<'_> {
    /// Loudness of the power mean of the gated blocks.
    pub(crate) fn mean_lufs(&self) -> f64 {
        lufs(self.sum / self.count as f64)
    }

    /// Nearest-rank percentile `p` (0..1) of the gated blocks' loudness, read as the power mean
    /// of the bin the rank falls in.
    pub(crate) fn percentile_lufs(&self, p: f64) -> f64 {
        let rank = (p * (self.count - 1) as f64).round() as u64;
        let mut seen = 0;
        for (&count, &sum) in self.counts.iter().zip(self.sums) {
            seen += count;
            if seen > rank {
                return lufs(sum / count as f64);
            }
        }
        unreachable!("the rank is below the count")
    }
}
