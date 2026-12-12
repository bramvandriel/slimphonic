//! A split-band de-esser. The input is split at Frequency (LR4, in phase); the high band's
//! level against the whole signal's, `rel`, says how much of the signal is sibilance, so the
//! threshold does not move with how loud the singer is. A reduction in dB, capped at Range
//! and gated off under about -60 dBFS (digital silence would read as all sibilance), is
//! smoothed once and turns the high band down (Split) or the whole signal (Wide). Listen
//! outputs what was removed. Latency 0; nothing allocates.
//! Frequency retunes the crossover every [`RETUNE_FRAMES`] frames counted across calls, so a
//! block cut anywhere gives the same bits.

use crossover::StereoLr4;
use dynamics_core::{level_db, DetectorMode, EnvelopeFollower, GainComputer, LevelDetector};
use smoothing::OnePoleSmoother;

pub const THRESHOLD_RANGE_DB: (f32, f32) = (-40.0, 0.0);
pub const RANGE_RANGE_DB: (f32, f32) = (0.0, 24.0);
pub const FREQUENCY_RANGE_HZ: (f32, f32) = (2000.0, 12000.0);
/// The crossover is retuned on this grid of frames.
pub const RETUNE_FRAMES: u32 = 32;
/// Threshold, Range, Frequency and Band glide over this long.
const GLIDE_MS: f32 = 20.0;
/// Both detectors' RMS window.
const WINDOW_MS: f32 = 2.0;
const KNEE_DB: f32 = 6.0;
const ATTACK_SECS: f32 = 0.0005;
const RELEASE_SECS: f32 = 0.015;
/// The gate's ramp is 12 dB wide, centred on -60 dBFS.
const GATE_START_DB: f32 = -66.0;
const GATE_WIDTH_DB: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Level of the high band against the whole signal at which the reduction starts, dB.
    pub threshold_db: f32,
    /// The deepest reduction, dB.
    pub range_db: f32,
    pub frequency_hz: f32,
    /// Wide turns the whole signal down, not only the high band.
    pub wide: bool,
    /// Output what is removed.
    pub listen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            threshold_db: -20.0,
            range_db: 8.0,
            frequency_hz: 6000.0,
            wide: false,
            listen: false,
        }
    }
}

pub struct DeEsser {
    crossover: StereoLr4,
    /// The high band's level and the whole signal's, per channel.
    sibilance: [LevelDetector; 2],
    whole: [LevelDetector; 2],
    envelope: EnvelopeFollower,
    threshold: OnePoleSmoother,
    range: OnePoleSmoother,
    frequency: OnePoleSmoother,
    /// 0 Split, 1 Wide.
    wide: OnePoleSmoother,
    listen: bool,
    /// Frames since the last crossover retune, kept across calls.
    retune_counter: u32,
    deepest_gain_db: f32,
}

impl DeEsser {
    pub fn new(sample_rate: f32) -> Self {
        let d = Settings::default();
        let detector = LevelDetector::new(
            DetectorMode::Rms {
                window_ms: WINDOW_MS,
            },
            sample_rate,
        );
        let glide = |v: f32| OnePoleSmoother::new(v, GLIDE_MS, sample_rate);
        let mut de_esser = Self {
            crossover: StereoLr4::new(d.frequency_hz, sample_rate),
            sibilance: [detector; 2],
            whole: [detector; 2],
            envelope: EnvelopeFollower::new(ATTACK_SECS, RELEASE_SECS, sample_rate),
            threshold: glide(d.threshold_db),
            range: glide(d.range_db),
            frequency: glide(d.frequency_hz),
            wide: glide(0.0),
            listen: false,
            retune_counter: 0,
            deepest_gain_db: 0.0,
        };
        de_esser.rearm();
        de_esser
    }

    /// Out-of-range values are clamped. The first call after `new` or `reset` takes its
    /// values at once instead of gliding from the defaults.
    pub fn set(&mut self, s: &Settings) {
        let (t, r, f) = (THRESHOLD_RANGE_DB, RANGE_RANGE_DB, FREQUENCY_RANGE_HZ);
        self.threshold.follow(s.threshold_db.clamp(t.0, t.1));
        self.range.follow(s.range_db.clamp(r.0, r.1));
        self.frequency.follow(s.frequency_hz.clamp(f.0, f.1));
        self.wide.follow(f32::from(u8::from(s.wide)));
        self.listen = s.listen;
    }

    fn rearm(&mut self) {
        for s in [
            &mut self.threshold,
            &mut self.range,
            &mut self.frequency,
            &mut self.wide,
        ] {
            s.rearm();
        }
    }

    pub fn reset(&mut self) {
        self.rearm();
        self.crossover.reset();
        self.sibilance
            .iter_mut()
            .chain(&mut self.whole)
            .for_each(LevelDetector::reset);
        self.envelope.reset();
        self.retune_counter = 0;
        self.deepest_gain_db = 0.0;
    }

    /// The lowest gain (dB, at most 0) the last block applied.
    pub fn deepest_gain_db(&self) -> f32 {
        self.deepest_gain_db
    }

    /// Processes a block in place; the slices have the same length.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut deepest = 0.0_f32;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if self.retune_counter == 0 {
                self.crossover.set_frequency(self.frequency.value());
            }
            self.retune_counter = (self.retune_counter + 1) % RETUNE_FRAMES;
            self.frequency.tick();
            let threshold = self.threshold.tick();
            let (range, wide) = (self.range.tick(), self.wide.tick());

            let (lo_l, hi_l) = self.crossover.l.split(*l);
            let (lo_r, hi_r) = self.crossover.r.split(*r);
            let level = |d: &mut [LevelDetector; 2], a: f32, b: f32| {
                level_db(d[0].process(a).max(d[1].process(b)))
            };
            let s_db = level(&mut self.sibilance, hi_l, hi_r);
            let w_db = level(&mut self.whole, lo_l + hi_l, lo_r + hi_r);
            let reduction =
                (-GainComputer::limiter(threshold, KNEE_DB).gain_db(s_db - w_db)).min(range);
            let gate = ((w_db - GATE_START_DB) / GATE_WIDTH_DB).clamp(0.0, 1.0);
            let gain_db = self.envelope.process(-reduction * gate);
            deepest = deepest.min(gain_db);
            let cut = 1.0 - decibel::db_to_gain(gain_db);

            let apply = |lo: f32, hi: f32| {
                let removed = cut * (hi + wide * lo);
                if self.listen {
                    removed
                } else {
                    lo + hi - removed
                }
            };
            *l = apply(lo_l, hi_l);
            *r = apply(lo_r, hi_r);
        }
        self.deepest_gain_db = deepest;
    }
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod tests;
