//! A stereo flanger, normal mode: a feedback comb (Dattorro's form) whose delay sweeps as a
//! triangle in the logarithm of the delay, mixed with the dry signal by the house law
//! (`mix_law::dry_wet_gains`).
//!
//! Per channel, with `u` the delay of D samples, `g` the Feedback and `s` its sign (+1 at 0):
//! `w = x + sat(g * hp(read))` is written into the line and `wet = (g + s) * hp(read)`, so
//! `H = (1 + s * hp * u) / (1 - g * hp * u)` ([`response`]): full notches at every Feedback, at
//! `(2n+1) fs / 2D` for `g >= 0`, at `n fs / D` (DC included) for `g < 0`. `hp` is one first-order
//! high-pass at Low cut on the read, in the loop and in the wet; Off bypasses it bit for bit.
//!
//! The sweep reads its delays once per [`CELL`] frames and moves in a straight line between
//! (`sweep.rs`); every glide counts cells or frames, so a block cut anywhere gives the same bits,
//! and a phase difference to the [`Clock`] is chased, never stepped. Mix 0 returns the input bit
//! for bit.
//!
//! Real-time safe: everything is allocated in [`Flanger::new`].

use biquad::{Biquad, BiquadCoeffs};
use delay_line::DelayLine;
use mix_law::dry_wet_gains;
use smoothing::{LinearRamp, OnePoleSmoother};
use sweep::Sweep;
pub use sweep_clock::{Clock, CELL, CLOCK_RATE_RANGE};

mod sweep;

/// The delay never leaves this range, in milliseconds.
pub const MIN_MS: f32 = 0.1;
pub const MAX_MS: f32 = 20.0;
/// Manual's range, in milliseconds.
pub const MANUAL_RANGE_MS: (f32, f32) = (0.1, 15.0);
/// Low cut's range in Hz (below it: Off).
pub const LOW_CUT_RANGE_HZ: (f32, f32) = (20.0, 1000.0);
/// Low cut Off glides down to this cutoff and is bypassed there: so low, a bass note meets
/// no audible step (a first-order high-pass leads a 100 Hz tone by 1 degree at 2 Hz).
const BYPASS_HZ: f32 = 2.0;
/// Feedback's limit as a fraction.
pub const MAX_FEEDBACK: f32 = 0.95;
/// Depth, Width and the rate's scale glide over this long.
pub const DEPTH_GLIDE_MS: f32 = 20.0;
/// Feedback and the sign of its polarity move over this long.
pub const FEEDBACK_GLIDE_MS: f32 = 10.0;
/// The mix moves to a new target in a straight line over this long.
pub const MIX_RAMP_MS: f32 = 10.0;
/// Manual moves the delay by at most this many samples per sample (a pitch within 50 cents).
const SLOPE_SAMPLES: f32 = 0.03;
/// The loop term is clamped to this before the soft clip, whose ceiling it is.
const LOOP_LIMIT: f32 = 1.5;
/// Samples the interpolator reads beyond the longest delay.
const MARGIN: usize = 4;

/// What the knobs say. Out-of-range and non-finite values are clamped on [`Flanger::set`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlangerSettings {
    /// The centre of the sweep, in ms.
    pub manual_ms: f32,
    /// 0..1: how far the sweep moves around Manual.
    pub depth: f32,
    /// Free sweep rate in Hz ([`CLOCK_RATE_RANGE`]); a [`Clock`] overrides it.
    pub rate_hz: f32,
    /// -0.95..0.95; its sign is the comb's polarity.
    pub feedback: f32,
    /// A high-pass on the wet and in the loop; `None` is Off.
    pub low_cut_hz: Option<f32>,
    /// 0..1: the right channel's sweep phase, 0 to 180 degrees.
    pub width: f32,
    /// 0..1, through the house dry/wet law.
    pub mix: f32,
}

impl Default for FlangerSettings {
    fn default() -> Self {
        Self {
            manual_ms: 2.0,
            depth: 0.6,
            rate_hz: 0.25,
            feedback: 0.5,
            low_cut_hz: Some(100.0),
            width: 0.5,
            mix: 0.5,
        }
    }
}

impl FlangerSettings {
    fn clamped(&self) -> Self {
        let pick = |v: f32, (lo, hi): (f32, f32), dflt: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                dflt
            }
        };
        let d = Self::default();
        Self {
            manual_ms: pick(self.manual_ms, MANUAL_RANGE_MS, d.manual_ms),
            depth: pick(self.depth, (0.0, 1.0), d.depth),
            rate_hz: pick(self.rate_hz, CLOCK_RATE_RANGE, d.rate_hz),
            feedback: pick(self.feedback, (-MAX_FEEDBACK, MAX_FEEDBACK), 0.0),
            low_cut_hz: self.low_cut_hz.map(|f| pick(f, LOW_CUT_RANGE_HZ, 100.0)),
            width: pick(self.width, (0.0, 1.0), d.width),
            mix: pick(self.mix, (0.0, 1.0), 0.0),
        }
    }
}

/// A cubic soft clip: unity gain at 0, 4 % down at 0.5, flat at the ceiling 1 from 1.5 on.
fn sat(x: f32) -> f32 {
    x - x * x * x * (4.0 / 27.0)
}

/// One channel's comb for one frame: reads the line, writes `x` plus the loop into it and
/// returns the wet. A non-finite read counts as silence, so nothing non-finite circulates (the
/// filter's state included), and the clamp keeps even a huge loop term finite.
fn comb(line: &mut DelayLine, hp: Option<&mut Biquad>, delay: f32, x: f32, g: f32, s: f32) -> f32 {
    let read = line.read_lagrange3(delay);
    let read = if read.is_finite() { read } else { 0.0 };
    let h = hp.map_or(read, |f| f.process(read));
    line.write(x + sat((g * h).clamp(-LOOP_LIMIT, LOOP_LIMIT)));
    (g + s) * h
}

/// A stereo flanger. See the crate docs.
pub struct Flanger {
    sample_rate: f32,
    lines: [DelayLine; 2],
    hp: [Biquad; 2],
    sweep: Sweep,
    feedback: OnePoleSmoother,
    /// The comb's polarity, ramped through 0 so a Feedback that crosses 0 passes through silence.
    sign: LinearRamp,
    mix: LinearRamp,
}

impl Flanger {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate > 1.0 {
            sample_rate
        } else {
            48_000.0
        };
        let capacity = (MAX_MS * 0.001 * sample_rate).ceil() as usize + MARGIN;
        let frames = |ms: f32| ((ms * 0.001 * sample_rate).round() as u32).max(1);
        let s = FlangerSettings::default();
        let mut f = Self {
            sample_rate,
            lines: [DelayLine::new(capacity), DelayLine::new(capacity)],
            hp: [Biquad::default(); 2],
            sweep: Sweep::new(sample_rate, s),
            feedback: OnePoleSmoother::new(s.feedback, FEEDBACK_GLIDE_MS, sample_rate),
            sign: LinearRamp::at_rest(1.0, frames(FEEDBACK_GLIDE_MS)),
            mix: LinearRamp::at_rest(0.0, frames(MIX_RAMP_MS)),
        };
        f.set(&s);
        f.engage_low_cut();
        f
    }

    /// Sets the knobs, clamped. Before any audio the values just land; later they glide
    /// (Manual, Depth, Width, Low cut over 20 ms, Feedback 10 ms, Mix 10 ms).
    pub fn set(&mut self, settings: &FlangerSettings) {
        let s = settings.clamped();
        let glide = self.sweep.started();
        let engage = s.low_cut_hz.is_some() && !self.sweep.cut_active();
        self.sweep.set(s);
        let sign = if s.feedback < 0.0 { -1.0 } else { 1.0 };
        if glide {
            self.feedback.set_target(s.feedback);
            self.sign.retarget(sign);
        } else {
            self.feedback.snap(s.feedback);
            self.sign.snap(sign);
        }
        self.mix.retarget(s.mix);
        if engage {
            self.engage_low_cut();
        }
    }

    /// A Low cut that was Off starts from a clean section.
    fn engage_low_cut(&mut self) {
        let coeffs = self.sweep.cut_coeffs();
        self.hp = [Biquad::new(coeffs); 2];
    }

    /// Follows `clock` from the first frame rendered next (set it when
    /// [`Self::frames_to_next_cell`] is [`CELL`]), or free-runs again from the phase reached.
    /// A difference to the line is chased the shortest way round, never stepped.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        self.sweep.set_clock(clock);
    }

    /// The loop's gain now or at its glide's end, whichever is larger: what a tail must cover.
    pub fn loop_gain(&self) -> f32 {
        self.feedback
            .value()
            .abs()
            .max(self.feedback.target().abs())
    }

    /// Frames until the sweep reads its next cell (1 to [`CELL`]).
    pub fn frames_to_next_cell(&self) -> u32 {
        self.sweep.frames_to_next_cell()
    }

    /// The left channel's delay at the next frame, in ms (the readout).
    pub fn left_delay_ms(&self) -> f32 {
        self.sweep.delays()[0] * 1000.0 / self.sample_rate
    }

    /// Back to the start-up state: lines silent, the sweep at its start, mix 0. The knobs stay.
    pub fn reset(&mut self) {
        let s = self.sweep.settings();
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.sweep = Sweep::new(self.sample_rate, s);
        self.feedback.snap(s.feedback);
        self.sign.snap(if s.feedback < 0.0 { -1.0 } else { 1.0 });
        self.mix.snap(0.0);
        self.mix.set_target(s.mix, self.mix.length());
        if self.sweep.cut_active() {
            self.engage_low_cut();
        }
    }

    /// The state `frames` of silence would have left, for a host that let the plugin sleep: the
    /// sweep moved on, the lines holding silence, the glides and the mix ramp run out.
    pub fn advance(&mut self, frames: u64) {
        self.sweep.skip(frames);
        if frames >= self.lines[0].capacity() as u64 {
            self.lines.iter_mut().for_each(DelayLine::reset);
        } else {
            for line in &mut self.lines {
                (0..frames).for_each(|_| line.write(0.0));
            }
        }
        self.feedback.snap(self.feedback.target());
        self.sign.advance(frames);
        self.mix.advance(frames);
        if self.sweep.cut_active() {
            self.engage_low_cut();
        }
    }

    /// Processes a stereo block in place; the slices have one length (the shorter counts).
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.sweep.ensure_primed();
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (g, s) = (self.feedback.tick(), self.sign.tick());
            let (dry, wet) = dry_wet_gains(self.mix.value());
            self.mix.step();
            let delays = self.sweep.delays();
            let [hp_l, hp_r] = &mut self.hp;
            let [line_l, line_r] = &mut self.lines;
            let on = self.sweep.cut_active();
            let wet_l = comb(line_l, on.then_some(hp_l), delays[0], *l, g, s);
            let wet_r = comb(line_r, on.then_some(hp_r), delays[1], *r, g, s);
            // Mix 0 leaves the input untouched: 0 * wet would turn a -0.0 into 0.0.
            if wet != 0.0 {
                *l = dry * *l + wet * wet_l;
                *r = dry * *r + wet * wet_r;
            }
            if let Some(coeffs) = self.sweep.tick() {
                self.hp.iter_mut().for_each(|f| f.set_coeffs(coeffs));
            }
        }
    }
}

/// The comb's magnitude response `|H|` (linear) at `freq_hz` for a delay of `delay_samples`,
/// the Feedback as a fraction and an optional Low cut, with the high-pass in the loop and in the
/// wet: what [`Flanger`] measures with its sweep parked.
pub fn response(
    delay_samples: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
) -> f32 {
    let w = std::f64::consts::TAU * f64::from(freq_hz) / f64::from(sample_rate);
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    let z1 = (w.cos(), -w.sin());
    let hp = match low_cut_hz {
        Some(fc) => {
            let c = BiquadCoeffs::first_order(true, fc, sample_rate);
            let (num, den) = (
                (c.b0 + c.b1 * z1.0, c.b1 * z1.1),
                (1.0 + c.a1 * z1.0, c.a1 * z1.1),
            );
            let n = mul(num, (den.0, -den.1));
            let d = den.0 * den.0 + den.1 * den.1;
            (n.0 / d, n.1 / d)
        }
        None => (1.0, 0.0),
    };
    // hp * u, with u = e^(-j w D).
    let u = (-w * f64::from(delay_samples)).sin_cos();
    let hu = mul(hp, (u.1, u.0));
    let g = f64::from(feedback);
    let s = if feedback < 0.0 { -1.0 } else { 1.0 };
    let (num, den) = ((1.0 + s * hu.0, s * hu.1), (1.0 - g * hu.0, -g * hu.1));
    (num.0.hypot(num.1) / den.0.hypot(den.1)) as f32
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod tests;
