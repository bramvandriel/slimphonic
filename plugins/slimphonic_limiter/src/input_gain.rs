//! The Limiter's input Gain and its Match: the gain pushed into the detector and the delay
//! line, and the amount that takes it back off the output.
//!
//! The output is the input `delay` frames late, so the amount taken off is the Gain the
//! audio now leaving was pushed with, read back from a history of the smoothed gain: an
//! automated Gain does not dip.

use biquad::OnePoleSmoother;
use delay_line::DelayLine;

/// Both the Gain and the Match ramp take this long (the 63 % time constant).
const SMOOTH_MS: f32 = 10.0;
/// A smoother's exponential stalls short of its target: this close, it has arrived, and
/// the stage rests exactly (a Gain of 0 dB is the factor 1, skipped bit for bit).
const ARRIVED: f32 = 1e-4;

pub struct InputGain {
    /// The linear factor pushed into the limiter, 1 or more.
    gain: OnePoleSmoother,
    /// 0 with Match off, 1 with it on, gliding between.
    matched: OnePoleSmoother,
    /// `1 - 1 / gain` per frame: how much of the signal Match takes off. 0 is unity, so a
    /// reset line (all zeros) already says "no Gain was pushed".
    taken_off: DelayLine,
    /// Frames the audio is late: the history is read this far back.
    delay: usize,
}

impl InputGain {
    /// Everything allocated here; `history` is the audio's delay line length. Both
    /// smoothers rest at the values given.
    pub fn new(history: usize, delay: usize, rate: f32, gain_db: f32, matched: bool) -> Self {
        let mut stage = Self {
            gain: OnePoleSmoother::new(1.0, SMOOTH_MS, rate),
            matched: OnePoleSmoother::new(0.0, SMOOTH_MS, rate),
            taken_off: DelayLine::new(history),
            delay,
        };
        stage.set_targets(gain_db, matched);
        stage.rest();
        stage
    }

    pub fn set_targets(&mut self, gain_db: f32, matched: bool) {
        self.gain.set_target(decibel::db_to_gain(gain_db));
        self.matched.set_target(f32::from(u8::from(matched)));
    }

    /// Forgets the history and jumps to the targets (activate, reset).
    pub fn reset(&mut self) {
        self.taken_off.reset();
        self.rest();
    }

    fn rest(&mut self) {
        self.gain.snap(self.gain.target());
        self.matched.snap(self.matched.target());
    }

    /// One frame: the factor to push into the input, and the factor for the output
    /// (the audio now leaving), at most 1.
    #[inline]
    pub fn next(&mut self) -> (f32, f32) {
        let push = Self::step(&mut self.gain);
        self.taken_off.write(1.0 - 1.0 / push);
        let amount = Self::step(&mut self.matched);
        (push, 1.0 - amount * self.taken_off.read_int(self.delay + 1))
    }

    fn step(smoother: &mut OnePoleSmoother) -> f32 {
        let value = smoother.tick();
        let target = smoother.target();
        if (value - target).abs() <= ARRIVED * target.max(1.0) {
            smoother.snap(target);
            return target;
        }
        value
    }
}
