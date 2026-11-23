//! A note's own expressions as one voice applies them: pan, tuning, pressure and brightness,
//! in the ranges a CLAP host sends. Neutral values (pan 0.5, tuning 0, pressure 0, brightness
//! 0.5) leave a voice's output bit for bit as it was and cost it nothing; the voice asks
//! [`NoteExpressions::gains_are_unity`] / [`NoteExpressions::brightness_is_neutral`] and skips
//! the work.
//!
//! Real-time safe: no allocation, no lock. Transcendental maths (`powf`) runs on an event
//! only; per frame there are ramps (linear, and geometric ones for the tilt's gain and the
//! cutoff factor, one multiply each) that count frames, so the result does not depend on how a host cuts blocks.

mod tilt;

use decibel::db_to_gain;

pub use tilt::{Tilt, TILT_CORNER_HZ};

/// The four expressions an instrument can answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pan,
    Tuning,
    Pressure,
    Brightness,
}

/// A pan's left and right gains: the balance law, a plain linear split (not equal-power),
/// `(1, 1)` at the centre and full level on the nearer side. `pan` is -1 (left) to 1 (right).
pub fn balance_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan.max(0.0)).min(1.0), (1.0 + pan.min(0.0)).min(1.0))
}

/// How long a change of pan, pressure or brightness takes to arrive.
const RAMP_SECS: f32 = 0.005;
/// Tuning is clamped to this many semitones either way.
const TUNING_LIMIT: f64 = 48.0;
/// The swell at pressure 1.
const PRESSURE_DB: f32 = 6.0;
/// The filter cutoff's swing at brightness 1 (and its drop at 0), in octaves.
const CUTOFF_OCTAVES: f32 = 3.0;
/// The tilt's gain above its corner at brightness 1 (and its cut at 0).
const TILT_DB: f32 = 12.0;

/// A linear ramp that counts frames.
#[derive(Clone, Copy, Debug)]
struct Ramp {
    now: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl Ramp {
    const fn at(value: f32) -> Self {
        Self {
            now: value,
            target: value,
            step: 0.0,
            left: 0,
        }
    }

    fn aim(&mut self, target: f32, frames: u32, jump: bool) {
        self.target = target;
        if jump || frames == 0 || target == self.now {
            self.now = target;
            self.left = 0;
        } else {
            self.step = (target - self.now) / frames as f32;
            self.left = frames;
        }
    }

    #[inline]
    fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.now = if self.left == 0 {
                self.target
            } else {
                self.now + self.step
            };
        }
        self.now
    }
}

/// A ramp that multiplies by a constant ratio per frame, for a quantity that is an exponential
/// of the linear brightness offset (it needs no `powf` per frame). It runs beside the offset's
/// own [`Ramp`] and ends on the frame that one ends on.
#[derive(Clone, Copy, Debug)]
struct Geometric {
    now: f32,
    target: f32,
    ratio: f32,
}

impl Geometric {
    const fn at(value: f32) -> Self {
        Self {
            now: value,
            target: value,
            ratio: 1.0,
        }
    }

    fn aim(&mut self, target: f32, frames: u32, ramping: bool) {
        self.target = target;
        if ramping {
            self.ratio = (target / self.now).powf(1.0 / frames as f32);
        } else {
            self.now = target;
            self.ratio = 1.0;
        }
    }

    #[inline]
    fn next(&mut self, last: bool) {
        self.now = if last {
            self.target
        } else {
            self.now * self.ratio
        };
    }
}

/// One voice's expressions. `Copy`: a pool keeps a neutral one made for its sample rate and
/// hands each new voice a copy.
#[derive(Clone, Copy, Debug)]
pub struct NoteExpressions {
    ramp_frames: u32,
    /// Stored values, to know what is neutral without comparing ramped floats.
    pan: f32,
    pressure_db: f32,
    tune_ratio: f32,
    tune_semitones: f32,
    gain_l: Ramp,
    gain_r: Ramp,
    /// Brightness offset `o = 2v - 1`, linear; the tilt's gain `10^(12 o / 20)` and the
    /// cutoff factor `2^(3 o)` follow it geometrically.
    offset: Ramp,
    tilt_gain: Geometric,
    cutoff_ratio: Geometric,
    /// No frame has used the values yet: a value set now is the voice's starting value, not
    /// a change to ramp to (a hit's pan arrives right after its note-on).
    fresh: bool,
}

/// Neutral at 48 kHz, only to fill a slot before its first note-on (which makes the voice's
/// own for the real rate).
impl Default for NoteExpressions {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl NoteExpressions {
    /// Neutral expressions for a voice at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        Self::neutral((RAMP_SECS * sample_rate).round().max(1.0) as u32)
    }

    fn neutral(ramp_frames: u32) -> Self {
        Self {
            ramp_frames,
            pan: 0.0,
            pressure_db: 0.0,
            tune_ratio: 1.0,
            tune_semitones: 0.0,
            gain_l: Ramp::at(1.0),
            gain_r: Ramp::at(1.0),
            offset: Ramp::at(0.0),
            tilt_gain: Geometric::at(1.0),
            cutoff_ratio: Geometric::at(1.0),
            fresh: true,
        }
    }

    /// Back to neutral, at a note-on.
    pub fn reset(&mut self) {
        *self = Self::neutral(self.ramp_frames);
    }

    /// Takes one expression at the host's value: pan 0..1 (0.5 centre), tuning in semitones
    /// (clamped to +-48), pressure 0..1, brightness 0..1 (0.5 neutral). A value that is not
    /// finite is ignored.
    pub fn set(&mut self, kind: Kind, value: f64) {
        if !value.is_finite() {
            return;
        }
        match kind {
            Kind::Pan => self.set_pan((value.clamp(0.0, 1.0) * 2.0 - 1.0) as f32),
            Kind::Tuning => {
                let semitones = value.clamp(-TUNING_LIMIT, TUNING_LIMIT) as f32;
                self.tune_semitones = semitones;
                self.tune_ratio = 2f32.powf(semitones / 12.0);
            }
            Kind::Pressure => {
                self.pressure_db = (value.clamp(0.0, 1.0) as f32) * PRESSURE_DB;
                self.aim_gains();
            }
            Kind::Brightness => {
                let offset = (value.clamp(0.0, 1.0) * 2.0 - 1.0) as f32;
                self.offset.aim(offset, self.ramp_frames, self.fresh);
                let ramping = self.offset.left > 0;
                self.tilt_gain
                    .aim(db_to_gain(TILT_DB * offset), self.ramp_frames, ramping);
                self.cutoff_ratio
                    .aim((CUTOFF_OCTAVES * offset).exp2(), self.ramp_frames, ramping);
            }
        }
    }

    /// Every expression back to neutral on a voice that keeps sounding (a legato or glide-back
    /// note-on): pan, pressure and brightness ramp, tuning steps.
    pub fn ramp_to_neutral(&mut self) {
        for (kind, neutral) in [
            (Kind::Pan, 0.5),
            (Kind::Tuning, 0.0),
            (Kind::Pressure, 0.0),
            (Kind::Brightness, 0.5),
        ] {
            self.set(kind, neutral);
        }
    }

    /// Pan as -1 (left) to 1 (right), for a caller that holds it that way (an SFZ region's).
    pub fn set_pan(&mut self, pan: f32) {
        self.pan = pan.clamp(-1.0, 1.0);
        self.aim_gains();
    }

    fn aim_gains(&mut self) {
        let (l, r) = balance_gains(self.pan);
        let swell = db_to_gain(self.pressure_db);
        self.gain_l.aim(l * swell, self.ramp_frames, self.fresh);
        self.gain_r.aim(r * swell, self.ramp_frames, self.fresh);
    }

    /// The voice is about to render its first frame: a value set from now on ramps (a value
    /// set before is the voice's starting value).
    pub fn begin_playing(&mut self) {
        self.fresh = false;
    }

    /// The factor on the voice's playback ratio, 2^(semitones / 12): a step, not smoothed.
    #[inline]
    pub fn tune_ratio(&self) -> f32 {
        self.tune_ratio
    }

    /// The tuning in semitones (clamped), for a voice that adds it to its pitch.
    #[inline]
    pub fn tune_semitones(&self) -> f32 {
        self.tune_semitones
    }

    /// The next frame's left and right gains: the balance law times the pressure swell,
    /// ramped over about 5 ms from the event; exactly `(1.0, 1.0)` while neutral.
    #[inline]
    pub fn next_gains(&mut self) -> (f32, f32) {
        (self.gain_l.next(), self.gain_r.next())
    }

    /// The next frame's brightness offset `o = 2v - 1` (-1..1, 0 neutral), ramped over about
    /// 5 ms. [`Self::tilt_gain`] is the matching tilt gain.
    #[inline]
    pub fn next_brightness(&mut self) -> f32 {
        if self.offset.left > 0 {
            let last = self.offset.left == 1;
            self.tilt_gain.next(last);
            self.cutoff_ratio.next(last);
        }
        self.offset.next()
    }

    /// `10^(12 o / 20)` for the offset [`Self::next_brightness`] last returned.
    #[inline]
    pub fn tilt_gain(&self) -> f32 {
        self.tilt_gain.now
    }

    /// `2^(3 o)`, the factor on a filter's cutoff, for the same offset.
    #[inline]
    pub fn cutoff_ratio(&self) -> f32 {
        self.cutoff_ratio.now
    }

    /// Whether pan and pressure leave the gains at exactly 1 (the voice may skip the multiply).
    #[inline]
    pub fn gains_are_unity(&self) -> bool {
        self.pan == 0.0
            && self.pressure_db == 0.0
            && self.gain_l.left == 0
            && self.gain_r.left == 0
            && self.gain_l.now == 1.0
            && self.gain_r.now == 1.0
    }

    /// Whether brightness is at neutral and settled (the voice may skip its tilt).
    #[inline]
    pub fn brightness_is_neutral(&self) -> bool {
        self.offset.left == 0 && self.offset.now == 0.0
    }

    /// Everything neutral: the voice's output is what it would be with no expressions.
    pub fn is_neutral(&self) -> bool {
        self.tune_ratio == 1.0 && self.gains_are_unity() && self.brightness_is_neutral()
    }
}

#[cfg(test)]
mod tests;
