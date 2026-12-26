//! The Tonal balance accumulator: per side (song, reference) the band powers of the newest
//! 3 s, at two resolutions. The shared `BandAnalysis` (the EQ's two cross-faded FFTs) runs once
//! per hop of one short FFT on a mono mix of the side; a hop's powers are kept for 3 s and
//! averaged when read. Powers are as measured: no level matching, no tilt (the panel adds that).

use crate::spectrum::{band_plan, SPECTRUM_FFT_SIZE, SPECTRUM_LOW_FFT_SIZE};
use fft::BandAnalysis;
use std::collections::VecDeque;

/// Third-octave bands (ten per decade) and twelfth-octave bands (forty per decade), centred on
/// 10^(k/10) and 10^(k/40) Hz: 1 kHz is a centre, and the first and last centres are 20 Hz and
/// 20 kHz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    #[default]
    Coarse,
    Fine,
}

const COARSE_BANDS: usize = 31;
const FINE_BANDS: usize = 121;
/// A hop's powers: the coarse bands, then the fine ones.
const HOP_VALUES: usize = COARSE_BANDS + FINE_BANDS;
/// One analysis per this many new frames: the short FFT, so its windows do not overlap.
const HOP: usize = SPECTRUM_FFT_SIZE;
/// The averaging window.
const AVERAGE_SECONDS: f32 = 3.0;
/// A stall leaves many hops unread; only the newest this many are analysed per call.
pub(super) const MAX_HOPS_PER_FEED: usize = 4;
/// Silence reads this, not `-inf`.
const FLOOR_DB: f32 = -120.0;

impl Resolution {
    pub fn bands(self) -> usize {
        match self {
            Self::Coarse => COARSE_BANDS,
            Self::Fine => FINE_BANDS,
        }
    }

    fn per_decade(self) -> f32 {
        match self {
            Self::Coarse => 10.0,
            Self::Fine => 40.0,
        }
    }

    /// The log index of band 0's centre: 10^1.3 Hz is 20 Hz.
    fn first_step(self) -> f32 {
        1.3 * self.per_decade()
    }

    pub fn centre_hz(self, i: usize) -> f32 {
        10f32.powf((self.first_step() + i as f32) / self.per_decade())
    }

    /// The lower edge of band `i` (`bands()` is the top edge): half a band below its centre.
    pub fn edge_hz(self, i: usize) -> f32 {
        10f32.powf((self.first_step() + i as f32 - 0.5) / self.per_decade())
    }

    fn offset(self) -> usize {
        match self {
            Self::Coarse => 0,
            Self::Fine => COARSE_BANDS,
        }
    }
}

/// The averaged band levels in dB, one per band of a resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct Curves {
    pub song: Vec<f32>,
    pub reference: Vec<f32>,
}

impl Curves {
    /// Song minus reference per band: negative where the reference is louder.
    pub fn difference(&self) -> Vec<f32> {
        self.song
            .iter()
            .zip(&self.reference)
            .map(|(s, r)| s - r)
            .collect()
    }
}

#[derive(Default)]
struct Side {
    /// The newest `SPECTRUM_LOW_FFT_SIZE` mono frames, circular.
    ring: Vec<f32>,
    /// Frames since the last reset; the ring's write position.
    written: usize,
    since_hop: usize,
    hops: VecDeque<[f32; HOP_VALUES]>,
}

impl Side {
    fn reset(&mut self) {
        self.written = 0;
        self.since_hop = 0;
        self.hops.clear();
    }

    /// Takes `left`/`right` into the ring; every `HOP` frames, when `rate` is known, runs one
    /// analysis, but only for the newest `MAX_HOPS_PER_FEED` hops of this call.
    fn feed(&mut self, left: &[f32], right: &[f32], rate: u32, scratch: &mut Vec<f32>) {
        if self.ring.is_empty() {
            self.ring = vec![0.0; SPECTRUM_LOW_FFT_SIZE];
        }
        if rate == 0 {
            // Nothing watches: the ring keeps its history, the averages would only go stale.
            self.hops.clear();
        }
        let mut at = 0;
        while at < left.len() {
            let take = (left.len() - at).min(HOP - self.since_hop);
            for i in at..at + take {
                self.ring[self.written % SPECTRUM_LOW_FFT_SIZE] = 0.5 * (left[i] + right[i]);
                self.written += 1;
            }
            at += take;
            self.since_hop += take;
            if self.since_hop == HOP {
                self.since_hop = 0;
                if rate > 0 && (left.len() - at) / HOP < MAX_HOPS_PER_FEED {
                    self.analyse(rate, scratch);
                }
            }
        }
    }

    fn analyse(&mut self, rate: u32, scratch: &mut Vec<f32>) {
        let valid = self.written.min(SPECTRUM_LOW_FFT_SIZE);
        let (older, newer) = self.ring.split_at(self.written % SPECTRUM_LOW_FFT_SIZE);
        scratch.clear();
        if self.written >= SPECTRUM_LOW_FFT_SIZE {
            scratch.extend_from_slice(newer);
        }
        scratch.extend_from_slice(older);
        let Some(analysis) = BandAnalysis::new(band_plan(), scratch, valid, rate as f32) else {
            return;
        };
        let mut hop = [0.0; HOP_VALUES];
        for res in [Resolution::Coarse, Resolution::Fine] {
            for i in 0..res.bands() {
                hop[res.offset() + i] = analysis.power_between(res.edge_hz(i), res.edge_hz(i + 1));
            }
        }
        let kept = (AVERAGE_SECONDS * rate as f32 / HOP as f32).ceil() as usize;
        while self.hops.len() >= kept.max(1) {
            self.hops.pop_front();
        }
        self.hops.push_back(hop);
    }

    fn averaged_db(&self, res: Resolution) -> Option<Vec<f32>> {
        if self.hops.is_empty() {
            return None;
        }
        let n = self.hops.len() as f32;
        Some(
            (0..res.bands())
                .map(|i| {
                    let mean = self.hops.iter().map(|h| h[res.offset() + i]).sum::<f32>() / n;
                    (10.0 * mean.max(1e-12).log10()).max(FLOOR_DB)
                })
                .collect(),
        )
    }
}

/// Both sides' accumulators.
#[derive(Default)]
pub(super) struct Tonal {
    sides: [Side; 2],
    rate: u32,
    scratch: Vec<f32>,
}

impl Tonal {
    /// `rate` is the stream's sample rate while the panel is shown, `0` while it is not (the
    /// frames are kept, nothing is analysed). A new rate starts the averages over.
    pub(super) fn feed(&mut self, frames: &crate::effects::PairSlice, rate: u32) {
        if rate != 0 && rate != self.rate {
            self.reset();
            self.rate = rate;
        }
        let [song, reference] = &mut self.sides;
        song.feed(
            &frames.main_left,
            &frames.main_right,
            rate,
            &mut self.scratch,
        );
        reference.feed(
            &frames.second_left,
            &frames.second_right,
            rate,
            &mut self.scratch,
        );
    }

    pub(super) fn reset(&mut self) {
        self.sides.iter_mut().for_each(Side::reset);
    }

    /// `None` until a hop has been analysed.
    pub(super) fn curves(&self, res: Resolution) -> Option<Curves> {
        Some(Curves {
            song: self.sides[0].averaged_db(res)?,
            reference: self.sides[1].averaged_db(res)?,
        })
    }

    #[cfg(test)]
    pub(super) fn hops_held(&self) -> usize {
        self.sides[0].hops.len()
    }
}
