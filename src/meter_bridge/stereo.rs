//! The Stereo accumulator: per side and per band (Low below 120 Hz, Mid up to 2 kHz, High
//! above) the width, side energy over mid plus side energy across the newest 3 s, and the
//! correlation (the shared 0.3 s `Correlation`). Both read the mid and side signals through
//! one `crossover` 3-band split each, so the three bands add back to the signal.

use crate::correlation::Correlation;
use crate::effects::PairSlice;
use crossover::Lr4Split3;
use std::collections::VecDeque;

pub const BANDS: usize = 3;
const LOW_EDGE_HZ: f32 = 120.0;
const MID_EDGE_HZ: f32 = 2000.0;
/// The window is this many buckets of a tenth of a second.
const WINDOW_BUCKETS: usize = 30;
const BUCKETS_PER_SECOND: u32 = 10;
/// Under this total energy a band is silent and has no width.
const SILENT_ENERGY: f64 = 1e-12;

/// Squared mid then squared side, summed per band.
type Energies = [[f64; BANDS]; 2];

/// What one side shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StereoReadings {
    /// Low, Mid, High: 0 (mono) to 1 (all side); `None` while the band is silent.
    pub width: [Option<f32>; BANDS],
    /// -1 to +1; `None` while a channel is silent.
    pub correlation: Option<f32>,
}

struct Side {
    mid: Lr4Split3,
    side: Lr4Split3,
    buckets: VecDeque<Energies>,
    current: Energies,
    in_current: u32,
    bucket_len: u32,
    correlation: Correlation,
}

impl Side {
    fn new(rate: u32) -> Self {
        let split = Lr4Split3::new(LOW_EDGE_HZ, MID_EDGE_HZ, rate as f32);
        Self {
            mid: split,
            side: split,
            buckets: VecDeque::with_capacity(WINDOW_BUCKETS + 1),
            current: Energies::default(),
            in_current: 0,
            bucket_len: (rate / BUCKETS_PER_SECOND).max(1),
            correlation: Correlation::default(),
        }
    }

    fn feed(&mut self, left: &[f32], right: &[f32], rate: u32) {
        self.correlation.push(left, right, left.len() as u64, rate);
        for (&l, &r) in left.iter().zip(right) {
            let (m, s) = (0.5 * (l + r), 0.5 * (l - r));
            let (m, s) = (self.mid.split(m), self.side.split(s));
            for (band, (m, s)) in [(m.0, s.0), (m.1, s.1), (m.2, s.2)].into_iter().enumerate() {
                self.current[0][band] += f64::from(m * m);
                self.current[1][band] += f64::from(s * s);
            }
            self.in_current += 1;
            if self.in_current == self.bucket_len {
                if self.buckets.len() == WINDOW_BUCKETS {
                    self.buckets.pop_front();
                }
                self.buckets.push_back(self.current);
                self.current = Energies::default();
                self.in_current = 0;
            }
        }
    }

    fn readings(&self) -> StereoReadings {
        let mut width = [None; BANDS];
        for (band, w) in width.iter_mut().enumerate() {
            let sum = |kind: usize| -> f64 {
                self.buckets
                    .iter()
                    .chain(std::iter::once(&self.current))
                    .map(|e| e[kind][band])
                    .sum()
            };
            let (mid, side) = (sum(0), sum(1));
            *w = (mid + side > SILENT_ENERGY).then_some((side / (mid + side)) as f32);
        }
        StereoReadings {
            width,
            correlation: self.correlation.active.then_some(self.correlation.value),
        }
    }
}

/// Both sides' accumulators, kept only while the panel is shown.
#[derive(Default)]
pub(super) struct Stereo {
    rate: u32,
    sides: Option<[Side; 2]>,
}

impl Stereo {
    /// `rate` is the stream's rate while the panel is shown, `0` while it is not (everything
    /// is dropped: nothing watches, and the next view starts a fresh window).
    pub(super) fn feed(&mut self, frames: &PairSlice, rate: u32) {
        if rate == 0 {
            self.reset();
            self.rate = 0;
            return;
        }
        if rate != self.rate {
            self.rate = rate;
            self.sides = None;
        }
        let sides = self
            .sides
            .get_or_insert_with(|| [Side::new(rate), Side::new(rate)]);
        sides[0].feed(&frames.main_left, &frames.main_right, rate);
        sides[1].feed(&frames.second_left, &frames.second_right, rate);
    }

    pub(super) fn reset(&mut self) {
        self.sides = None;
    }

    pub(super) fn readings(&self) -> [StereoReadings; 2] {
        match &self.sides {
            Some([song, reference]) => [song.readings(), reference.readings()],
            None => Default::default(),
        }
    }
}
