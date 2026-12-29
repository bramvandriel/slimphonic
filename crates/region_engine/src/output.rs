//! The player's Tone and Level over all voices: a stereo low pass, open
//! meaning not there at all, and a ramped gain. Both count frames, so any block
//! cut gives the same bits.

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use smoothing::LinearRamp;

use crate::voice::CELL;

/// From this cutoff on the Tone filter is open.
const OPEN_HZ: f32 = 20_000.0;
const RAMP_SECS: f32 = 0.01;
/// A filter quieter than this on silence has rung out.
const SILENT: f32 = 1e-6;

pub(crate) struct Output {
    rate: f32,
    level: LinearRamp,
    /// log2 of the cutoff in Hz.
    tone: LinearRamp,
    filter: [Biquad; 2],
    /// The cutoff the filter is made for, 0 when it has none.
    made: f32,
    /// The frame in the cell, and the loudest input and output of the cell.
    phase: usize,
    peak: (f32, f32),
    pub ringing: bool,
}

impl Output {
    pub fn new(rate: f32) -> Self {
        let frames = (RAMP_SECS * rate) as u32;
        Output {
            rate,
            level: LinearRamp::at_rest(1.0, frames),
            tone: LinearRamp::at_rest(OPEN_HZ.log2(), frames),
            filter: [Biquad::default(); 2],
            made: 0.0,
            phase: 0,
            peak: (0.0, 0.0),
            ringing: false,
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

    /// Drops the filter's ring.
    pub fn rest(&mut self) {
        self.filter.iter_mut().for_each(Biquad::reset);
        (self.made, self.phase, self.peak) = (0.0, 0, (0.0, 0.0));
        self.ringing = false;
    }

    fn open(&self) -> bool {
        self.tone.settled() && self.tone.target() >= OPEN_HZ.log2()
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            if !self.open() {
                self.tone_frame(l, r);
            } else if self.made > 0.0 {
                self.rest();
            }
            if !self.level.settled() || self.level.target() != 1.0 {
                let gain = self.level.tick();
                (*l, *r) = (*l * gain, *r * gain);
            }
        }
    }

    fn tone_frame(&mut self, l: &mut f32, r: &mut f32) {
        if self.phase == 0 {
            let hz = self.tone.value().exp2().min(0.45 * self.rate);
            if hz != self.made {
                let params = FilterParams {
                    kind: FilterKind::LowPass,
                    freq_hz: hz,
                    gain_db: 0.0,
                    q: BUTTERWORTH_Q,
                };
                let coeffs = BiquadCoeffs::from_params(&params, self.rate);
                self.filter.iter_mut().for_each(|f| f.set_coeffs(coeffs));
                self.made = hz;
            }
        }
        self.tone.step();
        let input = l.abs().max(r.abs());
        *l = self.filter[0].process(*l);
        *r = self.filter[1].process(*r);
        self.peak.0 = self.peak.0.max(input);
        self.peak.1 = self.peak.1.max(l.abs().max(r.abs()));
        self.phase = (self.phase + 1) % CELL;
        if self.phase == 0 {
            self.ringing = self.peak.0 > 0.0 || self.peak.1 >= SILENT;
            if !self.ringing {
                self.filter.iter_mut().for_each(Biquad::reset);
            }
            self.peak = (0.0, 0.0);
        }
    }
}
