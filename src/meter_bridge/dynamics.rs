//! The Loudness and dynamics accumulator: per side a `loudness::LoudnessMeter` (momentary,
//! short-term, integrated, loudness range, true peak since Reset) and, per tenth of a second,
//! the true peak and the below-120 Hz peak and energy, so PSR and the low-end crest read the
//! newest 3 s. It reads every frame the drain brings, whether or not the panel is open, and counts them
//! while the transport plays; a frame that never arrived is simply not counted.

use crate::effects::PairSlice;
use crossover::Lr4Crossover;
use loudness::LoudnessMeter;
use std::collections::VecDeque;

const LOW_BAND_HZ: f32 = 120.0;
const WINDOW_BUCKETS: usize = 30;
const BUCKETS_PER_SECOND: u32 = 10;
/// The range shows a dash until this many seconds are counted.
const LRA_MIN_SECONDS: u64 = 60;

/// One tenth of a second of the 3 s window.
#[derive(Clone, Copy, Default)]
struct Bucket {
    frames: u32,
    true_peak: f32,
    low_peak: f32,
    low_squares: f64,
}

/// What one side shows; a `None` is a dash.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SideReadings {
    pub momentary: Option<f32>,
    pub short_term: Option<f32>,
    pub integrated: Option<f32>,
    pub lra: Option<f32>,
    /// dBTP, the highest since Reset.
    pub true_peak: Option<f32>,
    /// True peak minus integrated.
    pub plr: Option<f32>,
    /// The true peak of the last 3 s minus short-term.
    pub psr: Option<f32>,
    /// Peak minus RMS of the band below 120 Hz over the last 3 s, in dB.
    pub low_crest: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoudnessReadings {
    pub song: SideReadings,
    pub reference: SideReadings,
    /// A block of frames was dropped since Reset: the integrated figures lack it.
    pub incomplete: bool,
}

struct Side {
    meter: LoudnessMeter,
    low: Lr4Crossover,
    buckets: VecDeque<Bucket>,
    current: Bucket,
    bucket_len: u32,
    rate: u32,
    counted: u64,
    /// Reused between feeds.
    interleaved: Vec<f32>,
}

fn finite(db: f64) -> Option<f32> {
    db.is_finite().then_some(db as f32)
}

fn peak_db(linear: f32) -> Option<f32> {
    (linear > 0.0).then(|| decibel::gain_to_db(linear))
}

impl Side {
    fn new(rate: u32) -> Self {
        Self {
            meter: LoudnessMeter::new(rate, 2),
            low: Lr4Crossover::new(LOW_BAND_HZ, rate as f32),
            buckets: VecDeque::with_capacity(WINDOW_BUCKETS + 1),
            current: Bucket::default(),
            bucket_len: (rate / BUCKETS_PER_SECOND).max(1),
            rate,
            counted: 0,
            interleaved: Vec::new(),
        }
    }

    fn feed(&mut self, left: &[f32], right: &[f32], counting: bool) {
        self.meter.set_counting(counting);
        let mut at = 0;
        while at < left.len() {
            let take = (left.len() - at).min((self.bucket_len - self.current.frames) as usize);
            let (l, r) = (&left[at..at + take], &right[at..at + take]);
            self.interleaved.clear();
            self.interleaved
                .extend(l.iter().zip(r).flat_map(|(&l, &r)| [l, r]));
            self.meter.push_interleaved(&self.interleaved);
            let current = &mut self.current;
            current.true_peak = current.true_peak.max(self.meter.take_recent_true_peak());
            for (&l, &r) in l.iter().zip(r) {
                let low = self.low.split(0.5 * (l + r)).0;
                current.low_peak = current.low_peak.max(low.abs());
                current.low_squares += f64::from(low * low);
            }
            current.frames += take as u32;
            if counting {
                self.counted += take as u64;
            }
            at += take;
            if current.frames == self.bucket_len {
                if self.buckets.len() == WINDOW_BUCKETS {
                    self.buckets.pop_front();
                }
                self.buckets.push_back(*current);
                *current = Bucket::default();
            }
        }
    }

    fn readings(&self) -> SideReadings {
        let window = || self.buckets.iter().chain(std::iter::once(&self.current));
        let short_term = finite(self.meter.short_term_lufs());
        let integrated = finite(self.meter.integrated_lufs());
        let lra = (self.counted >= LRA_MIN_SECONDS * u64::from(self.rate))
            .then(|| self.meter.loudness_range().and_then(finite))
            .flatten();
        let true_peak = peak_db(self.meter.true_peak());
        let window_peak = peak_db(window().map(|b| b.true_peak).fold(0.0, f32::max));
        let low_peak = peak_db(window().map(|b| b.low_peak).fold(0.0, f32::max));
        let frames: u32 = window().map(|b| b.frames).sum();
        let squares: f64 = window().map(|b| b.low_squares).sum();
        let low_rms = (frames > 0)
            .then(|| squares / f64::from(frames))
            .filter(|&mean| mean > 0.0)
            .map(|mean| (10.0 * mean.log10()) as f32);
        SideReadings {
            momentary: self.meter.momentary_lufs().and_then(finite),
            short_term,
            integrated,
            lra,
            true_peak,
            plr: true_peak.zip(integrated).map(|(p, i)| p - i),
            psr: window_peak.zip(short_term).map(|(p, s)| p - s),
            low_crest: low_peak.zip(low_rms).map(|(p, r)| p - r),
        }
    }
}

/// Both sides' accumulators.
#[derive(Default)]
pub(super) struct Dynamics {
    sides: Option<[Side; 2]>,
    incomplete: bool,
}

impl Dynamics {
    /// Reads `frames`; `gap`: frames were dropped before them. A new `rate` starts over. Not
    /// `counting` (the transport is stopped), they move the momentary and short-term readings
    /// only: the integrated loudness, the range and the peaks are the song's.
    pub(super) fn feed(&mut self, frames: &PairSlice, rate: u32, gap: bool, counting: bool) {
        if self.sides.as_ref().is_some_and(|s| s[0].rate != rate) {
            self.reset();
        }
        let sides = self
            .sides
            .get_or_insert_with(|| [Side::new(rate), Side::new(rate)]);
        self.incomplete |= gap && counting;
        sides[0].feed(&frames.main_left, &frames.main_right, counting);
        sides[1].feed(&frames.second_left, &frames.second_right, counting);
    }

    pub(super) fn reset(&mut self) {
        self.sides = None;
        self.incomplete = false;
    }

    pub(super) fn readings(&self) -> LoudnessReadings {
        let Some([song, reference]) = &self.sides else {
            return LoudnessReadings::default();
        };
        LoudnessReadings {
            song: song.readings(),
            reference: reference.readings(),
            incomplete: self.incomplete,
        }
    }

    /// Frames the song side has counted since Reset.
    #[cfg(test)]
    pub(super) fn counted(&self) -> u64 {
        self.sides.as_ref().map_or(0, |s| s[0].counted)
    }
}
