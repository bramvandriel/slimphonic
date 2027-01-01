//! The player's Tone and Level over all voices: a stereo low pass, open
//! meaning not there at all, and a ramped gain. Both count frames, so any block
//! cut gives the same bits.

use biquad::{BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use smoothing::LinearRamp;

use crate::filter::VoiceFilter;
use crate::voice::CELL;

/// From this cutoff on the Tone filter is open.
const OPEN_HZ: f32 = 20_000.0;
const RAMP_SECS: f32 = 0.01;

pub(crate) struct Output {
    rate: f32,
    level: LinearRamp,
    /// log2 of the cutoff in Hz.
    tone: LinearRamp,
    /// Tone's low pass, none while it is open.
    filter: Option<VoiceFilter>,
    /// The input frame before, kept while Tone is open: what a filter that
    /// closes under a sound starts from, silence after a rest.
    last: (f32, f32),
    /// The frame in the cell.
    phase: usize,
}

impl Output {
    pub fn new(rate: f32) -> Self {
        let frames = (RAMP_SECS * rate) as u32;
        Output {
            rate,
            level: LinearRamp::at_rest(1.0, frames),
            tone: LinearRamp::at_rest(OPEN_HZ.log2(), frames),
            filter: None,
            last: (0.0, 0.0),
            phase: 0,
        }
    }

    /// The knobs stay, the filter starts anew.
    pub fn set_sample_rate(&mut self, rate: f32) {
        let (level, tone) = (self.level.target(), self.tone.target());
        *self = Output::new(rate);
        self.level.snap(level);
        self.tone.snap(tone);
    }

    pub fn set_level(&mut self, gain: f32) {
        if gain.is_finite() {
            self.level.retarget(gain.clamp(0.0, 16.0));
        }
    }

    pub fn set_tone(&mut self, cutoff: f32) {
        // No number opens too.
        let cutoff = if cutoff < OPEN_HZ {
            cutoff.max(20.0)
        } else {
            OPEN_HZ
        };
        self.tone.retarget(cutoff.log2());
    }

    /// Drops the filter's ring and what it would start from; the knobs stand where they were
    /// heading.
    pub fn rest(&mut self) {
        (self.filter, self.last, self.phase) = (None, (0.0, 0.0), 0);
        self.level.snap(self.level.target());
        self.tone.snap(self.tone.target());
    }

    pub fn ringing(&self) -> bool {
        self.filter.is_some_and(|f| f.ringing())
    }

    fn open(&self) -> bool {
        self.tone.settled() && self.tone.target() >= OPEN_HZ.log2()
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            if !self.open() {
                self.tone_frame(l, r);
            } else {
                (self.filter, self.last, self.phase) = (None, (*l, *r), 0);
            }
            if !self.level.settled() || self.level.target() != 1.0 {
                let gain = self.level.tick();
                (*l, *r) = (*l * gain, *r * gain);
            }
        }
    }

    fn tone_frame(&mut self, l: &mut f32, r: &mut f32) {
        if self.phase == 0 {
            let params = FilterParams {
                kind: FilterKind::LowPass,
                freq_hz: self.tone.value().exp2().min(0.45 * self.rate),
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            };
            let to = BiquadCoeffs::from_params(&params, self.rate);
            if let Some(filter) = &mut self.filter {
                filter.land();
                filter.head_for(to, CELL);
            } else {
                let mut filter = VoiceFilter::at(to, 1);
                filter.prime(self.last.0, self.last.1);
                self.filter = Some(filter);
            }
        }
        self.tone.step();
        if let Some(filter) = &mut self.filter {
            (*l, *r) = filter.process(*l, *r, true);
        }
        self.phase = (self.phase + 1) % CELL;
    }
}
