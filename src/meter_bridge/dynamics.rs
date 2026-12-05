//! The Loudness and dynamics accumulator: per side a `loudness::LoudnessMeter` (momentary,
//! short-term, integrated, loudness range, true peak since Reset) and, per tenth of a second,
//! the true peak and the below-120 Hz peak and energy, so PSR and the low-end crest read the
//! newest 3 s. It counts every frame the drain brings, whether or not the panel is open; a
//! frame that never arrived is simply not counted.
//!
//! The integrated value and the range walk the whole history, so they are recomputed once per
//! counted second and every fifth second: a reading is at most that stale.

use crate::effects::PairSlice;
use crossover::Lr4Crossover;
use loudness::{LoudnessMeter, TruePeak};
use std::collections::VecDeque;

const LOW_BAND_HZ: f32 = 120.0;
const WINDOW_BUCKETS: usize = 30;
const BUCKETS_PER_SECOND: u32 = 10;
/// The range shows a dash until this many seconds are counted.
const LRA_MIN_SECONDS: u64 = 60;
const LRA_EVERY_SECONDS: u64 = 5;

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
    peaks: [TruePeak; 2],
    low: Lr4Crossover,
    buckets: VecDeque<Bucket>,
    current: Bucket,
    bucket_len: u32,
    rate: u32,
    counted: u64,
    /// Reused between feeds.
    interleaved: Vec<f32>,
    integrated: Option<f32>,
    lra: Option<f32>,
}

fn finite(db: f64) -> Option<f32> {
    db.is_finite().then_some(db as f32)
}

fn peak_db(linear: f32) -> Option<f32> {
    (linear > 0.0).then(|| 20.0 * linear.log10())
}

impl Side {
    fn new(rate: u32) -> Self {
        Self {
            meter: LoudnessMeter::new(rate, 2),
            peaks: [TruePeak::new(), TruePeak::new()],
            low: Lr4Crossover::new(LOW_BAND_HZ, rate as f32),
            buckets: VecDeque::with_capacity(WINDOW_BUCKETS + 1),
            current: Bucket::default(),
            bucket_len: (rate / BUCKETS_PER_SECOND).max(1),
            rate,
            counted: 0,
            interleaved: Vec::new(),
            integrated: None,
            lra: None,
        }
    }

    fn feed(&mut self, left: &[f32], right: &[f32]) {
        let seconds_before = self.counted / u64::from(self.rate);
        let mut at = 0;
        while at < left.len() {
            let take = (left.len() - at).min((self.bucket_len - self.current.frames) as usize);
            let (l, r) = (&left[at..at + take], &right[at..at + take]);
            self.interleaved.clear();
            self.interleaved
                .extend(l.iter().zip(r).flat_map(|(&l, &r)| [l, r]));
            self.meter.push_interleaved(&self.interleaved);
            let current = &mut self.current;
            current.true_peak = current
                .true_peak
                .max(self.peaks[0].process(l))
                .max(self.peaks[1].process(r));
            for (&l, &r) in l.iter().zip(r) {
                let low = self.low.split(0.5 * (l + r)).0;
                current.low_peak = current.low_peak.max(low.abs());
                current.low_squares += f64::from(low * low);
            }
            current.frames += take as u32;
            self.counted += take as u64;
            at += take;
            if current.frames == self.bucket_len {
                if self.buckets.len() == WINDOW_BUCKETS {
                    self.buckets.pop_front();
                }
                self.buckets.push_back(*current);
                *current = Bucket::default();
            }
        }
        let seconds = self.counted / u64::from(self.rate);
        if seconds > seconds_before {
            self.integrated = finite(self.meter.integrated_lufs());
            if seconds >= LRA_MIN_SECONDS
                && seconds / LRA_EVERY_SECONDS > seconds_before / LRA_EVERY_SECONDS
            {
                self.lra = self.meter.loudness_range().and_then(finite);
            }
        }
    }

    fn readings(&self) -> SideReadings {
        let window = || self.buckets.iter().chain(std::iter::once(&self.current));
        let short_term = finite(self.meter.short_term_lufs());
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
            integrated: self.integrated,
            lra: self.lra,
            true_peak,
            plr: true_peak.zip(self.integrated).map(|(p, i)| p - i),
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
    /// Counts `frames`; `gap`: frames were dropped before them. A new `rate` starts over.
    pub(super) fn feed(&mut self, frames: &PairSlice, rate: u32, gap: bool) {
        if self.sides.as_ref().is_some_and(|s| s[0].rate != rate) {
            self.reset();
        }
        let sides = self
            .sides
            .get_or_insert_with(|| [Side::new(rate), Side::new(rate)]);
        self.incomplete |= gap;
        sides[0].feed(&frames.main_left, &frames.main_right);
        sides[1].feed(&frames.second_left, &frames.second_right);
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
