//! A stereo flanger, normal mode: a feedback comb (Dattorro's form) whose delay sweeps as a
//! triangle in the logarithm of the delay, added to the dry signal: `out = dry + mix * wet`.
//!
//! Per channel, with `u` the delay of D samples, `g` the Feedback and `s` its sign (+1 at 0):
//! `w = x + sat(g * hp(read))` is written into the line and `wet = (g + s) * hp(read)`, so
//! at Mix 1 `H = (1 + s * hp * u) / (1 - g * hp * u)` ([`response`]): full notches at every
//! Feedback, at `(2n+1) fs / 2D` for `g >= 0`, at `n fs / D` (DC included) for `g < 0`. At Mix
//! `m` it is `(1 + b * hp * u) / (1 - g * hp * u)`, `b = m (g + s) - g`. `hp` is one first-order
//! high-pass at Low cut on the read, in the loop and in the wet; Off bypasses it bit for bit.
//!
//! The output is scaled by [`level_gain`] so white noise keeps the level it has at Feedback 0:
//! the mean of `|H|^2` over the circle is `(1 + b^2 + 2 b g) / (1 - g^2)`, and the gain is
//! `1 / sqrt` of that over its value at `g = 0`; it is set once per cell and ramps across it, and
//! follows Mix frame by frame while Mix moves.
//!
//! The sweep reads its delays once per [`CELL`] frames and moves in a straight line between
//! (`sweep.rs`); every glide counts cells or frames, so a block cut anywhere gives the same bits,
//! and a phase difference to the [`Clock`] is chased, never stepped.
//!
//! Env: a follower on the input's peak (`sweep_clock::Follower`: 5 ms attack, Env release) pushes
//! the sweep's centre up to [`ENV_REACH_OCT`] octaves, shorter for a positive Env. That offset is
//! its own state, limited to [`ENV_SLOPE_SAMPLES`] per sample and added after Manual's limiter;
//! at Env 0 nothing is added, bit for bit.
//!
//! The input is always delayed by D0, the whole samples nearest 2 ms ([`pre_delay_samples`], the
//! latency): that is the dry, and the comb's input. Mix 0 returns the input delayed by D0 bit for
//! bit. Tape swaps the wet for the input line read at D0 plus a linear triangle offset that
//! crosses zero (no loop; Feedback's sign alone is the polarity), crossfaded over 20 ms.
//!
//! Style Bucket (an analog bucket-brigade pedal) morphs the one loop with a ramp `b` (0..1 over
//! [`BUCKET_FADE_MS`]): a 2-pole low-pass on the read (`hp` followed by it, `h = h + b (lp(h) - h)`,
//! cutoff [`bucket_cutoff_hz`]: darker as the delay grows), a driven cubic clip in the loop and a
//! delay floor of 1 ms (`sweep.rs`). At `b == 0`, settled, none of it runs: Clean is bit exact.
//!
//! Real-time safe: everything is allocated in [`Flanger::new`].

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use delay_line::DelayLine;
use smoothing::{LinearRamp, OnePoleSmoother};
use sweep::Sweep;
pub use sweep_clock::{Clock, CELL, CLOCK_RATE_RANGE, ENV_REACH_OCT};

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
/// Env release's range, in milliseconds.
pub const ENV_RELEASE_RANGE_MS: (f32, f32) = (20.0, 2000.0);
/// Env moves the delay by at most this many samples per sample (the Manual limit's four times):
/// two octaves up from 2 ms take 12.5 ms.
const ENV_SLOPE_SAMPLES: f32 = 0.12;
/// Feedback's limit as a fraction.
pub const MAX_FEEDBACK: f32 = 0.95;
/// Depth, Width and the rate's scale glide over this long.
pub const DEPTH_GLIDE_MS: f32 = 20.0;
/// Feedback and the sign of its polarity move over this long.
pub const FEEDBACK_GLIDE_MS: f32 = 10.0;
/// The mix moves to a new target in a straight line over this long.
pub const MIX_RAMP_MS: f32 = 10.0;
/// The Tape switch crossfades the two wets over this long.
const TAPE_FADE_MS: f32 = 20.0;
/// Manual moves the delay by at most this many samples per sample (a pitch within 50 cents).
const SLOPE_SAMPLES: f32 = 0.03;
/// The loop term is clamped to this before the soft clip, whose ceiling it is.
const LOOP_LIMIT: f32 = 1.5;
/// Samples the interpolator reads beyond the longest delay.
const MARGIN: usize = 4;
/// The Style switch moves the Bucket ramp over this long.
const BUCKET_FADE_MS: f32 = 20.0;
/// Bucket never sweeps below this delay, in ms.
const BUCKET_FLOOR_MS: f32 = 1.0;
/// Bucket's loop is clipped after this gain (and divided by it again): its ceiling is `1 / drive`.
const BUCKET_DRIVE: f32 = 1.5;
/// Bucket's low-pass on the read stops at this cutoff at the latest.
const BUCKET_MAX_HZ: f32 = 9000.0;
/// A bucket brigade clocked at 256 kHz passes up to 0.4 of its clock over the delay: the cutoff is
/// this divided by the delay in ms.
const BUCKET_HZ_MS: f32 = 0.4 * 256_000.0;

/// The comb's character.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// The exact digital comb.
    #[default]
    Clean,
    /// An analog pedal: darker as the delay grows, a driven loop, never under 1 ms.
    Bucket,
}

/// Bucket's low-pass cutoff for a delay of `delay_samples`.
fn bucket_cutoff_hz(delay_samples: f32, sample_rate: f32) -> f32 {
    BUCKET_MAX_HZ.min(BUCKET_HZ_MS * sample_rate / (1000.0 * delay_samples))
}

/// Bucket's low-pass section for a delay of `delay_samples`.
fn bucket_lowpass(delay_samples: f32, sample_rate: f32) -> BiquadCoeffs {
    let params = FilterParams {
        kind: FilterKind::LowPass,
        freq_hz: bucket_cutoff_hz(delay_samples, sample_rate),
        gain_db: 0.0,
        q: BUTTERWORTH_Q,
    };
    BiquadCoeffs::from_params(&params, sample_rate)
}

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
    /// 0..1: the wet added to the dry; 1 is the full effect.
    pub mix: f32,
    /// Through-zero: the wet reads the input around the dry instead of the comb.
    pub tape: bool,
    /// -1..1: how far the input's level pushes the sweep, up (positive) or down; 0 is off.
    pub env: f32,
    /// How fast the sweep falls back when the input gets quieter, in ms.
    pub env_release_ms: f32,
    pub style: Style,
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
            mix: 1.0,
            tape: false,
            env: 0.0,
            env_release_ms: 250.0,
            style: Style::Clean,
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
            tape: self.tape,
            env: pick(self.env, (-1.0, 1.0), d.env),
            env_release_ms: pick(self.env_release_ms, ENV_RELEASE_RANGE_MS, d.env_release_ms),
            style: self.style,
        }
    }
}

/// The constant pre-delay D0 the plugin always has (its latency): the whole number of samples
/// nearest 2 ms.
pub fn pre_delay_samples(sample_rate: f32) -> usize {
    ((0.002 * sample_rate).round() as usize).max(1)
}

/// Tape's wet for one channel: the input line (always finite) read at `delay` (D0 plus the
/// offset), high-passed like the comb's, signed by `s`. No loop, so Feedback's amount plays no part.
fn tape_wet(line: &DelayLine, hp: Option<&mut Biquad>, delay: f32, s: f32) -> f32 {
    let read = line.read_lagrange3(delay);
    s * hp.map_or(read, |f| f.process(read))
}

/// A cubic soft clip: unity gain at 0, 4 % down at 0.5, flat at the ceiling 1 from 1.5 on.
fn sat(x: f32) -> f32 {
    x - x * x * x * (4.0 / 27.0)
}

/// What a channel's read passes through: the Low cut, and while Bucket is live its low-pass and
/// the ramp `b` that morphs the low-pass and the clip.
struct Filters<'a> {
    hp: Option<&'a mut Biquad>,
    lp: Option<&'a mut Biquad>,
    b: f32,
}

/// The loop's clip: the cubic `sat`, morphed by `b` into the driven one. A raw cubic, no ADAA
/// (the exception to `plugins/CLAUDE.md`): ADAA's half-sample memory would detune the comb, whose
/// wet and loop share this read, and the loop is solved in closed form by the response.
fn loop_clip(y: f32, b: f32) -> f32 {
    let clip = sat(y.clamp(-LOOP_LIMIT, LOOP_LIMIT));
    if b == 0.0 {
        return clip;
    }
    let driven = sat((BUCKET_DRIVE * y).clamp(-LOOP_LIMIT, LOOP_LIMIT)) / BUCKET_DRIVE;
    clip + b * (driven - clip)
}

/// One channel's comb for one frame: reads the line, writes `x` plus the loop into it and
/// returns the wet. A non-finite read counts as silence, so nothing non-finite circulates (the
/// filter's state included), and the clamp keeps even a huge loop term finite.
fn comb(line: &mut DelayLine, f: Filters, delay: f32, x: f32, g: f32, s: f32) -> f32 {
    let read = line.read_lagrange3(delay);
    let read = if read.is_finite() { read } else { 0.0 };
    let mut h = f.hp.map_or(read, |f| f.process(read));
    if let Some(lp) = f.lp {
        h += f.b * (lp.process(h) - h);
    }
    line.write(x + loop_clip(g * h, f.b));
    (g + s) * h
}

/// The mean of `|H|^2` over the circle at Mix `mix`, Feedback `g` and polarity `s` (see the
/// crate docs).
fn mean_square(g: f32, s: f32, mix: f32) -> f32 {
    let b = mix * (g + s) - g;
    (1.0 + b * b + 2.0 * b * g) / (1.0 - g * g)
}

/// The output gain that keeps white noise at its Feedback 0 level.
pub fn level_gain(g: f32, s: f32, mix: f32) -> f32 {
    (mean_square(0.0, 1.0, mix) / mean_square(g, s, mix).max(1e-9)).sqrt()
}

/// A stereo flanger. See the crate docs.
pub struct Flanger {
    sample_rate: f32,
    /// D0: the dry's delay and the comb's input, whatever Tape says.
    d0: usize,
    /// Line A, the input; the comb's lines B are `lines`.
    input: [DelayLine; 2],
    lines: [DelayLine; 2],
    hp: [Biquad; 2],
    /// Tape's own instance of the Low cut, fed only while Tape is on or fading.
    tape_hp: [Biquad; 2],
    /// Bucket's low-pass on the read, retuned per cell while the ramp is off 0.
    lp: [Biquad; 2],
    /// The low-pass has been running since it was last started clean.
    lp_live: bool,
    /// 1 when the Style is Bucket: the ramp `b` of the module docs.
    bucket: LinearRamp,
    /// 1 when Tape is on: the crossfade between the two wets.
    tape: LinearRamp,
    sweep: Sweep,
    feedback: OnePoleSmoother,
    /// The comb's polarity, ramped through 0 so a Feedback that crosses 0 passes through silence.
    sign: LinearRamp,
    mix: LinearRamp,
    /// [`level_gain`], ramped across each cell, or set every frame while Mix moves.
    level: LinearRamp,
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
        let d0 = pre_delay_samples(sample_rate);
        // D0 plus Tape's reach (under D0) and the interpolator's margin.
        let input_capacity = 2 * d0 + MARGIN;
        let mut f = Self {
            sample_rate,
            d0,
            input: [
                DelayLine::new(input_capacity),
                DelayLine::new(input_capacity),
            ],
            lines: [DelayLine::new(capacity), DelayLine::new(capacity)],
            hp: [Biquad::default(); 2],
            tape_hp: [Biquad::default(); 2],
            lp: [Biquad::default(); 2],
            lp_live: false,
            bucket: LinearRamp::at_rest(0.0, frames(BUCKET_FADE_MS)),
            tape: LinearRamp::at_rest(0.0, frames(TAPE_FADE_MS)),
            sweep: Sweep::new(sample_rate, s),
            feedback: OnePoleSmoother::new(s.feedback, FEEDBACK_GLIDE_MS, sample_rate),
            sign: LinearRamp::at_rest(1.0, frames(FEEDBACK_GLIDE_MS)),
            mix: LinearRamp::at_rest(0.0, frames(MIX_RAMP_MS)),
            level: LinearRamp::at_rest(1.0, CELL),
        };
        f.set(&s);
        f.engage_low_cut();
        f
    }

    /// Sets the knobs, clamped. Before any audio the values just land; later they glide
    /// (Manual, Depth, Width, Low cut over 20 ms, Feedback 10 ms, Mix 10 ms).
    pub fn set(&mut self, settings: &FlangerSettings) {
        let s = settings.clamped();
        let glide = self.sweep.log.started();
        let engage = s.low_cut_hz.is_some() && !self.sweep.cut_active();
        self.sweep.set(s);
        let sign = if s.feedback < 0.0 { -1.0 } else { 1.0 };
        let bucket = f32::from(u8::from(s.style == Style::Bucket));
        if glide {
            self.feedback.set_target(s.feedback);
            self.sign.retarget(sign);
            self.bucket.retarget(bucket);
        } else {
            self.feedback.snap(s.feedback);
            self.sign.snap(sign);
            self.bucket.snap(bucket);
        }
        self.mix.retarget(s.mix);
        let tape = if s.tape { 1.0 } else { 0.0 };
        if !glide {
            self.tape.snap(tape);
        } else if tape != self.tape.target() {
            if !self.tape_live() {
                // Tape's filter was not running: it starts clean at the current cutoff.
                self.tape_hp = self.hp.map(|f| Biquad::new(f.coeffs()));
            }
            self.tape.retarget(tape);
        }
        if engage {
            self.engage_low_cut();
        }
    }

    /// A Low cut that was Off starts from a clean section.
    fn engage_low_cut(&mut self) {
        let coeffs = self.sweep.cut_coeffs();
        self.hp = [Biquad::new(coeffs); 2];
        self.tape_hp = self.hp;
    }

    /// Tape's wet is read: the switch is on or still fading.
    fn tape_live(&self) -> bool {
        self.tape.value() != 0.0 || self.tape.target() != 0.0
    }

    /// The latency in frames, constant for a sample rate: Mix 0 is the input delayed by this.
    pub fn latency(&self) -> u32 {
        self.d0 as u32
    }

    /// Follows `clock` from the first frame rendered next (set it when
    /// [`Self::frames_to_next_cell`] is [`CELL`]), or free-runs again from the phase reached.
    /// A difference to the line is chased the shortest way round, never stepped.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        self.sweep.log.set_clock(clock);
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
        self.sweep.log.frames_to_next_cell()
    }

    /// The left channel's delay at the next frame, in ms (the readout). With Tape on it is the
    /// signed offset from the dry instead: negative when the wet is ahead of the dry.
    pub fn left_delay_ms(&self) -> f32 {
        let samples = if self.tape.target() != 0.0 {
            self.sweep.tape_offsets()[0]
        } else {
            self.sweep.delays()[0]
        };
        samples * 1000.0 / self.sample_rate
    }

    /// Back to the start-up state: lines silent, the sweep at its start, mix 0. The knobs stay.
    pub fn reset(&mut self) {
        let s = self.sweep.settings();
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.input.iter_mut().for_each(DelayLine::reset);
        self.sweep = Sweep::new(self.sample_rate, s);
        self.tape.snap(self.tape.target());
        self.bucket.snap(self.bucket.target());
        self.lp_live = false;
        self.feedback.snap(s.feedback);
        self.sign.snap(if s.feedback < 0.0 { -1.0 } else { 1.0 });
        self.mix.snap(0.0);
        self.mix.set_target(s.mix, self.mix.length());
        if self.sweep.cut_active() {
            self.engage_low_cut();
        }
    }

    /// The state `frames` of silence would have left, for a host that let the plugin sleep: the
    /// sweep moved on, the lines holding silence, the glides and the mix ramp run out. The level
    /// gain is not advanced: it re-converges within two cells.
    pub fn advance(&mut self, frames: u64) {
        self.sweep.skip(frames);
        for (input, comb) in self.input.iter_mut().zip(&mut self.lines) {
            if frames >= comb.capacity() as u64 {
                input.reset();
                comb.reset();
            } else {
                // The comb is fed what the input line still holds of the sound, then silence.
                for _ in 0..frames {
                    comb.write(input.read_int(self.d0));
                    input.write(0.0);
                }
            }
        }
        self.tape.advance(frames);
        self.bucket.advance(frames);
        self.lp_live = false;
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
            let wet = self.mix.value();
            let xf = self.tape.value();
            // Tape's wet has no loop: its share counts as Feedback 0. While Mix moves the gain
            // follows it frame by frame, so reaching 0 (the early return below) steps nothing.
            if !self.mix.settled() {
                self.level.snap(level_gain(g * (1.0 - xf), s, wet));
            } else if self.sweep.log.pos() == 0 {
                self.level
                    .set_target(level_gain(g * (1.0 - xf), s, wet), CELL);
            }
            let gain = self.level.value();
            self.level.step();
            self.mix.step();
            let live = self.tape_live();
            self.tape.step();
            let delays = self.sweep.delays();
            let on = self.sweep.cut_active();
            // The dry is the input D0 samples back; the comb runs on it, Tape or not.
            let a = self.input.each_ref().map(|line| line.read_int(self.d0));
            // Bucket's low-pass runs while the ramp is off 0, started clean and retuned per cell.
            let b = self.bucket.value();
            let lp_on = b != 0.0 || self.bucket.target() != 0.0;
            self.bucket.step();
            if lp_on && (!self.lp_live || self.sweep.log.pos() == 0) {
                if !self.lp_live {
                    self.lp = [Biquad::default(); 2];
                }
                for (f, d) in self.lp.iter_mut().zip(delays) {
                    f.set_coeffs(bucket_lowpass(d, self.sample_rate));
                }
            }
            self.lp_live = lp_on;
            let [hp_l, hp_r] = &mut self.hp;
            let [lp_l, lp_r] = &mut self.lp;
            let [line_l, line_r] = &mut self.lines;
            let read = |hp, lp| Filters {
                hp: on.then_some(hp),
                lp: lp_on.then_some(lp),
                b,
            };
            let mut wets = [
                comb(line_l, read(hp_l, lp_l), delays[0], a[0], g, s),
                comb(line_r, read(hp_r, lp_r), delays[1], a[1], g, s),
            ];
            if live {
                let reach = self.sweep.tape_offsets();
                let [hp_l, hp_r] = &mut self.tape_hp;
                let [in_l, in_r] = &self.input;
                let d0 = self.d0 as f32;
                let tape = [
                    tape_wet(in_l, on.then_some(hp_l), d0 + reach[0], s),
                    tape_wet(in_r, on.then_some(hp_r), d0 + reach[1], s),
                ];
                for (w, t) in wets.iter_mut().zip(tape) {
                    *w = xf * t + (1.0 - xf) * *w;
                }
            }
            // A non-finite input is silence in the lines, so nothing non-finite circulates.
            let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
            let (x_l, x_r) = (finite(*l), finite(*r));
            self.input[0].write(x_l);
            self.input[1].write(x_r);
            self.sweep.log.push(x_l, x_r);
            // Mix 0 is the delayed input untouched, whatever the wet holds.
            (*l, *r) = if wet != 0.0 {
                (gain * (a[0] + wet * wets[0]), gain * (a[1] + wet * wets[1]))
            } else {
                (a[0], a[1])
            };
            if let Some(coeffs) = self.sweep.tick() {
                let filters = self.hp.iter_mut().chain(&mut self.tape_hp);
                filters.for_each(|f| f.set_coeffs(coeffs));
            }
        }
    }
}

/// The comb's magnitude response `|H|` (linear) at `freq_hz` for a delay of `delay_samples`,
/// the Feedback as a fraction and an optional Low cut, with the high-pass in the loop and in the
/// wet, at Mix `mix` and with the [`level_gain`]: what [`Flanger`] measures with its sweep parked
/// (Bucket's low-pass included; its clip is nonlinear and plays no part).
pub fn response(
    delay_samples: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
    style: Style,
) -> f32 {
    let polarity = if feedback < 0.0 { -1.0 } else { 1.0 };
    comb_response(
        delay_samples,
        (feedback, polarity),
        low_cut_hz,
        sample_rate,
        freq_hz,
        mix,
        style,
    )
}

/// Tape's magnitude response: the dry plus the delayed input crossed with it, no loop, so
/// Feedback's sign is all that is left (`negative` flips the wet). The same arguments as
/// [`response`] otherwise; Tape has no Bucket.
pub fn tape_response(
    delay_samples: f32,
    negative: bool,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
) -> f32 {
    let polarity = if negative { -1.0 } else { 1.0 };
    comb_response(
        delay_samples,
        (0.0, polarity),
        low_cut_hz,
        sample_rate,
        freq_hz,
        mix,
        Style::Clean,
    )
}

/// What a comb does over the one tooth around `freq_hz` (a delay turns its phase once round in
/// `sample_rate / delay_samples` Hz, while the Low cut and Bucket's low-pass hardly change):
/// `(mean, lowest, highest)` of `|H|` (linear, [`response`]'s arguments), the mean as a power
/// mean. A graph column holding many teeth draws these instead of sampling between them.
pub fn tooth_envelope(
    delay_samples: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
    style: Style,
) -> (f32, f32, f32) {
    let polarity = if feedback < 0.0 { -1.0 } else { 1.0 };
    comb_envelope(
        delay_samples,
        (feedback, polarity),
        low_cut_hz,
        sample_rate,
        freq_hz,
        mix,
        style,
    )
}

/// [`tooth_envelope`] for Tape, as [`tape_response`] is [`response`] for it.
pub fn tape_tooth_envelope(
    delay_samples: f32,
    negative: bool,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
) -> (f32, f32, f32) {
    let polarity = if negative { -1.0 } else { 1.0 };
    comb_envelope(
        delay_samples,
        (0.0, polarity),
        low_cut_hz,
        sample_rate,
        freq_hz,
        mix,
        Style::Clean,
    )
}

/// The one body of the two envelopes. With `v = hp u` going round the circle `|v| = rho`:
/// `|H| = gain |1 + b v| / |1 - g v|`, its extremes on the real axis and its power mean in
/// closed form (the sum of the series' squared terms).
fn comb_envelope(
    delay_samples: f32,
    (feedback, polarity): (f32, f32),
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
    style: Style,
) -> (f32, f32, f32) {
    let w = std::f64::consts::TAU * f64::from(freq_hz) / f64::from(sample_rate);
    let (re, im) = hp_response(delay_samples, low_cut_hz, sample_rate, w, style);
    let rho = re.hypot(im);
    let (g, s) = (f64::from(feedback), f64::from(polarity));
    let b = f64::from(mix) * (g + s) - g;
    let gain = f64::from(level_gain(feedback, polarity, mix));
    let mean =
        ((1.0 + b * b * rho * rho + 2.0 * b * g * rho * rho) / (1.0 - g * g * rho * rho)).sqrt();
    let at_one = (1.0 + b * rho).abs() / (1.0 - g * rho).abs();
    let at_minus_one = (1.0 - b * rho).abs() / (1.0 + g * rho).abs();
    let (lowest, highest) = (at_one.min(at_minus_one), at_one.max(at_minus_one));
    (
        (gain * mean) as f32,
        (gain * lowest) as f32,
        (gain * highest) as f32,
    )
}

fn complex_mul(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// The Low cut's and (Bucket) the low-pass's complex response at `w` rad/sample.
fn hp_response(
    delay_samples: f32,
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    w: f64,
    style: Style,
) -> (f64, f64) {
    let mul = complex_mul;
    // A section's complex response at `w`.
    let (z1, z2) = ((w.cos(), -w.sin()), ((2.0 * w).cos(), -(2.0 * w).sin()));
    let section = |c: BiquadCoeffs| {
        let num = (c.b0 + c.b1 * z1.0 + c.b2 * z2.0, c.b1 * z1.1 + c.b2 * z2.1);
        let den = (1.0 + c.a1 * z1.0 + c.a2 * z2.0, c.a1 * z1.1 + c.a2 * z2.1);
        let n = mul(num, (den.0, -den.1));
        let d = den.0 * den.0 + den.1 * den.1;
        (n.0 / d, n.1 / d)
    };
    let hp = low_cut_hz.map_or((1.0, 0.0), |fc| {
        section(BiquadCoeffs::first_order(true, fc, sample_rate))
    });
    match style {
        Style::Clean => hp,
        Style::Bucket => mul(hp, section(bucket_lowpass(delay_samples, sample_rate))),
    }
}

/// The one body of [`response`] and [`tape_response`]: Feedback `g` and polarity `s` given
/// apart, so a comb without a loop can still have a negative wet.
fn comb_response(
    delay_samples: f32,
    (feedback, polarity): (f32, f32),
    low_cut_hz: Option<f32>,
    sample_rate: f32,
    freq_hz: f32,
    mix: f32,
    style: Style,
) -> f32 {
    let w = std::f64::consts::TAU * f64::from(freq_hz) / f64::from(sample_rate);
    let hp = hp_response(delay_samples, low_cut_hz, sample_rate, w, style);
    // hp * u, with u = e^(-j w D).
    let u = (-w * f64::from(delay_samples)).sin_cos();
    let hu = complex_mul(hp, (u.1, u.0));
    let g = f64::from(feedback);
    let s = f64::from(polarity);
    let b = f64::from(mix) * (g + s) - g;
    let (num, den) = ((1.0 + b * hu.0, b * hu.1), (1.0 - g * hu.0, -g * hu.1));
    level_gain(feedback, polarity, mix) * (num.0.hypot(num.1) / den.0.hypot(den.1)) as f32
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod tests;
