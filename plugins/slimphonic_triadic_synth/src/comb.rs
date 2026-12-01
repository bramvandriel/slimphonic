//! The comb filters, Filter Type C1 and C2: a feedback comb per voice and
//! channel tuned to the note, which keeps the harmonics and drops what lies
//! between them (what a chaos generator or noise adds that isn't the note).
//!
//! One stage, per sample: the input through a 10 Hz DC block, times
//! (1 − g), plus ±g times the loop's read, through a soft clip, written to
//! the delay line. C1 feeds back positively over one period (peaks on every
//! harmonic); C2 negatively over half a period (peaks on the odd
//! harmonics, troughs on the even ones). Twice is two identical stages in
//! series: steeper cleaning, the same tuning.
//!
//! In tune (the 2026-10-17 research; Mutable Instruments Rings, MIT, and
//! JOS on feedback combs): the read is a 4-point (3rd-order) Lagrange
//! interpolation, which has no transients under modulation; the damping in
//! the loop is the linear-phase 3-tap FIR [a, 1 − 2a, a], exactly one
//! sample of delay at every frequency, subtracted from the read (a one-pole
//! there detunes the comb by tens of cents). The loop delay follows the
//! voice's nominal pitch, slewed over `DELAY_SLEW_SECS` so a bend step
//! doesn't click. Within 2 cents for harmonics below a third of the sample
//! rate; the interpolator's phase error near Nyquist reaches about 3 cents
//! at C7's 8th harmonic at 44.1 kHz (`comb_tests`).
//!
//! Resonance sets the decay in periods, N = 2·350^(R/100) (60 dB in N
//! periods of the fundamental, the same on every key, capped at
//! `MAX_T60_SECS`), and so the cleaning: broadband energy drops by
//! 10·log10((1 + g)/(1 − g)) dB, 16.7 dB at R 75.

use std::f64::consts::PI;

use crate::dsp::smoothstep;

/// The lowest pitch a delay line holds a period of; below it the comb sits
/// at this pitch.
pub(crate) const MIN_COMB_HZ: f64 = 12.0;
/// Room past the longest delay for the interpolator's taps.
const LINE_MARGIN: usize = 8;
/// The input's DC block: a chaos generator may carry DC, which would push
/// the soft clip off centre.
const DC_BLOCK_HZ: f64 = 10.0;
/// The loop delay's slew toward the pitch: a bend step glides over this
/// rather than jumping (a jump in the read clicks).
const DELAY_SLEW_SECS: f64 = 0.003;
/// The loop gain's slew toward a new Resonance (or pitch): a step in g is a
/// step in the output.
const GAIN_SLEW_SECS: f64 = 0.005;
/// The loop gain's ceiling, whatever Resonance asks.
pub(crate) const MAX_LOOP_GAIN: f64 = 0.995;
/// The longest decay, so the bass doesn't ring forever.
pub(crate) const MAX_T60_SECS: f64 = 4.0;
/// The shortest loop: the interpolator reads at least two samples back and
/// the damping filter adds one. A shorter loop (a note above a third of
/// the rate) is a whole multiple of it, which keeps the harmonics on peaks.
const MIN_LOOP_SAMPLES: f64 = 3.0;
/// The damping: the loop loses this much per pass at `DAMP_REF_HZ`, the
/// same at every rate (so a given frequency rings the same number of
/// periods on every key, as the fundamental's decay does). Gentle: at
/// R 75 a C4 saw's 8th harmonic passes at -0.2 dB, its 24th at -4 dB.
const DAMP_REF_HZ: f64 = 10_000.0;
const DAMP_REF_GAIN: f64 = 0.92;
/// The soft clip in the loop: transparent below `CLIP_KNEE` (four times a
/// full-scale oscillator), never past `CLIP_CEILING`, so the loop stays
/// bounded whatever comes in.
const CLIP_KNEE: f32 = 4.0;
const CLIP_CEILING: f32 = 8.0;

/// Which comb.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CombKind {
    /// C1: positive feedback over one period, every harmonic.
    All,
    /// C2: negative feedback over half a period, the odd harmonics.
    Odd,
}

impl CombKind {
    fn sign(self) -> f32 {
        match self {
            CombKind::All => 1.0,
            CombKind::Odd => -1.0,
        }
    }
}

/// Resonance (0..100) as the decay in periods of the fundamental: 2 at 0,
/// 37 at 50, 162 at 75, 700 at 100.
pub(crate) fn decay_periods(resonance: f64) -> f64 {
    2.0 * 350f64.powf(resonance.clamp(0.0, 100.0) / 100.0)
}

/// The loop's length in samples for pitch `f0`: a period for C1, half a
/// period for C2, a whole (C1) or odd (C2) multiple of it when that would
/// be shorter than `MIN_LOOP_SAMPLES`, and never past `max`.
pub(crate) fn loop_samples(kind: CombKind, sample_rate: f64, f0: f64, max: f64) -> f64 {
    let period = sample_rate / f0.max(MIN_COMB_HZ);
    let base = match kind {
        CombKind::All => period,
        CombKind::Odd => 0.5 * period,
    };
    let loop_len = if base >= MIN_LOOP_SAMPLES {
        base
    } else {
        let times = (MIN_LOOP_SAMPLES / base).ceil();
        match kind {
            CombKind::All => times * base,
            // An odd multiple of half a period still peaks on every odd
            // harmonic.
            CombKind::Odd => (times + 1.0 - times % 2.0) * base,
        }
    };
    loop_len.min(max)
}

/// The damping filter's `a` at `sample_rate` (see `DAMP_REF_HZ`).
pub(crate) fn damping_coef(sample_rate: f64) -> f64 {
    let w = 2.0 * PI * DAMP_REF_HZ.min(0.5 * sample_rate) / sample_rate;
    ((1.0 - DAMP_REF_GAIN) / (2.0 * (1.0 - w.cos()))).min(0.25)
}

/// The damping filter's gain at `w` radians per sample (it is real: linear
/// phase, one sample of delay).
fn damping_gain(a: f64, w: f64) -> f64 {
    1.0 - 2.0 * a * (1.0 - w.cos())
}

/// A stage's gains for one note and Resonance: the feedback, and the
/// input's (1 − g) with g the loop gain at the fundamental.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LoopGains {
    pub(crate) feedback: f64,
    /// The damping filter's gain at the fundamental, which the feedback
    /// makes up, so the fundamental decays exactly as Resonance says.
    pub(crate) fundamental_damping: f64,
}

impl LoopGains {
    /// For pitch `f0` (a loop `loop_len` samples long) at `resonance`.
    pub(crate) fn new(resonance: f64, f0: f64, loop_len: f64, sample_rate: f64, a: f64) -> Self {
        let f0 = f0.max(MIN_COMB_HZ);
        let periods = decay_periods(resonance).min(MAX_T60_SECS * f0);
        // 60 dB over `periods` periods: per pass of `loop_len` samples.
        let passes = periods * (sample_rate / f0) / loop_len;
        let g = 10f64.powf(-3.0 / passes);
        let fundamental_damping = damping_gain(a, 2.0 * PI * f0 / sample_rate);
        Self {
            feedback: (g / fundamental_damping).min(MAX_LOOP_GAIN),
            fundamental_damping,
        }
    }

    /// The input's gain for feedback `feedback`: 1 − (the loop gain at the
    /// fundamental), so the harmonics pass at unity.
    pub(crate) fn input_gain(&self, feedback: f64) -> f64 {
        1.0 - feedback * self.fundamental_damping
    }
}

/// The 4-point Lagrange interpolator's taps for a fractional delay `frac`
/// (0..1) past the second tap: taps at delays i − 1, i, i + 1, i + 2.
fn lagrange3(frac: f32) -> [f32; 4] {
    let f = frac;
    let (fm1, fm2, fp1) = (f - 1.0, f - 2.0, f + 1.0);
    [
        -f * fm1 * fm2 * (1.0 / 6.0),
        fp1 * fm1 * fm2 * 0.5,
        -fp1 * f * fm2 * 0.5,
        fp1 * f * fm1 * (1.0 / 6.0),
    ]
}

/// The loop's limiter: identity up to the knee, then a tanh toward the
/// ceiling (slope 1 at the knee); a NaN becomes silence.
fn soft_clip(v: f32) -> f32 {
    let mag = v.abs();
    if mag <= CLIP_KNEE {
        return v;
    }
    if v.is_nan() {
        return 0.0;
    }
    let room = CLIP_CEILING - CLIP_KNEE;
    (CLIP_KNEE + room * ((mag - CLIP_KNEE) / room).tanh()).copysign(v)
}

/// A one-pole DC block (a first-order high-pass at `DC_BLOCK_HZ`).
#[derive(Clone, Copy, Default)]
struct DcBlock {
    x1: f64,
    y1: f64,
}

impl DcBlock {
    fn process(&mut self, x: f32, pole: f64) -> f32 {
        let y = x as f64 - self.x1 + pole * self.y1;
        if !y.is_finite() {
            // A NaN or infinity in: drop it, start clean.
            *self = Self::default();
            return 0.0;
        }
        self.x1 = x as f64;
        self.y1 = y;
        y as f32
    }
}

/// One stage's state besides its line: the damping filter's last two reads.
#[derive(Clone, Copy, Default)]
struct StageState {
    r1: f32,
    r2: f32,
}

/// The delay lines: per voice slot, per channel, per stage, `len` samples
/// (a power of two), allocated at `activate`, never in `process`.
pub(crate) struct CombLines {
    buf: Box<[f32]>,
    len: usize,
}

/// Lines per voice: 2 channels x 2 stages.
const LINES_PER_VOICE: usize = 4;

impl CombLines {
    /// No lines: a comb before `activate` passes its input dry.
    pub(crate) fn empty() -> Self {
        Self {
            buf: Box::new([]),
            len: 0,
        }
    }

    /// Lines for `voices` voice slots at `sample_rate`.
    pub(crate) fn new(voices: usize, sample_rate: f64) -> Self {
        let len = ((sample_rate / MIN_COMB_HZ).ceil() as usize + LINE_MARGIN).next_power_of_two();
        Self {
            buf: vec![0.0; voices * LINES_PER_VOICE * len].into_boxed_slice(),
            len,
        }
    }

    /// Voice slot `idx`'s lines (empty before `activate`).
    pub(crate) fn voice_mut(&mut self, idx: usize) -> VoiceLines<'_> {
        let per_voice = LINES_PER_VOICE * self.len;
        let start = (idx * per_voice).min(self.buf.len());
        let end = (start + per_voice).min(self.buf.len());
        VoiceLines {
            buf: &mut self.buf[start..end],
            len: self.len,
        }
    }
}

/// One voice's four lines.
pub(crate) struct VoiceLines<'a> {
    buf: &'a mut [f32],
    len: usize,
}

impl VoiceLines<'_> {
    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The longest loop these lines hold.
    pub(crate) fn max_loop(&self) -> f64 {
        (self.len.saturating_sub(LINE_MARGIN)) as f64
    }

    fn line(&mut self, channel: usize, stage: usize) -> &mut [f32] {
        let start = (channel * 2 + stage) * self.len;
        &mut self.buf[start..start + self.len]
    }

    /// Clears stage `stage` of both channels.
    fn clear(&mut self, stage: usize) {
        for channel in 0..2 {
            self.line(channel, stage).fill(0.0);
        }
    }

    /// Copies stage 0's lines over stage 1's.
    fn copy_first_to_second(&mut self) {
        for channel in 0..2 {
            let start = channel * 2 * self.len;
            let (first, second) = self.buf[start..start + 2 * self.len].split_at_mut(self.len);
            second.copy_from_slice(first);
        }
    }
}

/// What a comb needs per sample besides its state: the same for every
/// voice in a block, but for the pitch.
#[derive(Clone, Copy)]
pub(crate) struct CombSettings {
    pub(crate) kind: CombKind,
    /// Two stages (the button's "twice").
    pub(crate) twice: bool,
    pub(crate) resonance: f64,
    pub(crate) sample_rate: f64,
    /// `damping_coef(sample_rate)`.
    pub(crate) damping: f64,
    /// The per-sample steps of the slews and the DC block's pole.
    delay_coef: f64,
    gain_coef: f64,
    twice_step: f64,
    onset_step: f64,
    dc_pole: f64,
}

/// How long the switch between one and two stages takes.
const TWICE_FADE_SECS: f64 = 0.01;
/// After a cold start the input fades in over this: a comb starting on a
/// sound already playing sees it begin at once, and every echo of that
/// edge, a loop later, would be a click.
const ONSET_SECS: f64 = 0.005;

impl CombSettings {
    pub(crate) fn new(kind: CombKind, twice: bool, resonance: f64, sample_rate: f64) -> Self {
        Self {
            kind,
            twice,
            resonance,
            sample_rate,
            damping: damping_coef(sample_rate),
            delay_coef: smoothing::one_pole_gain_secs(DELAY_SLEW_SECS, sample_rate),
            gain_coef: smoothing::one_pole_gain_secs(GAIN_SLEW_SECS, sample_rate),
            twice_step: 1.0 / (TWICE_FADE_SECS * sample_rate),
            onset_step: 1.0 / (ONSET_SECS * sample_rate),
            dc_pole: 1.0 - 2.0 * PI * DC_BLOCK_HZ / sample_rate,
        }
    }
}

/// One voice's combs (both channels): everything but the lines.
#[derive(Clone, Copy)]
pub(crate) struct CombVoice {
    /// The next sample's place in every line (masked on use).
    pos: usize,
    /// The loop's length in samples, slewed toward the pitch; negative
    /// until the first sample after a reset, which takes it as is.
    delay: f64,
    /// The feedback, slewed toward `gains.feedback`.
    feedback: f64,
    gains: LoopGains,
    dc: [DcBlock; 2],
    /// Per channel, per stage.
    stages: [[StageState; 2]; 2],
    /// 0 one stage .. 1 two, slewed toward the button (along an S-curve).
    twice: f64,
    /// The input's fade-in after a cold start, 0..1 (along an S-curve).
    onset: f64,
}

impl Default for CombVoice {
    fn default() -> Self {
        Self {
            pos: 0,
            delay: -1.0,
            feedback: 0.0,
            gains: LoopGains {
                feedback: 0.0,
                fundamental_damping: 1.0,
            },
            dc: Default::default(),
            stages: Default::default(),
            twice: 0.0,
            onset: 0.0,
        }
    }
}

impl CombVoice {
    /// A cold start (a note-on, or a switch to a comb): silent lines, no
    /// state, the second stage already in or out as `s` says.
    pub(crate) fn reset(&mut self, lines: &mut VoiceLines, s: &CombSettings) {
        *self = Self {
            twice: if s.twice { 1.0 } else { 0.0 },
            ..Self::default()
        };
        if lines.is_empty() {
            return;
        }
        lines.clear(0);
        if s.twice {
            lines.clear(1);
        }
    }

    /// The loop's length in samples now (negative before its first sample).
    #[cfg(test)]
    pub(crate) fn delay(&self) -> f64 {
        self.delay
    }

    /// The gains for a block, from the note's nominal pitch `f0`.
    pub(crate) fn begin_block(&mut self, s: &CombSettings, f0: f64, max_loop: f64) {
        let loop_len = loop_samples(s.kind, s.sample_rate, f0, max_loop);
        self.gains = LoopGains::new(s.resonance, f0, loop_len, s.sample_rate, s.damping);
    }

    /// One frame through the comb(s), at pitch `f0` (the note with its bend
    /// and vibrato this frame): (left, right). Dry with no lines.
    pub(crate) fn process(
        &mut self,
        lines: &mut VoiceLines,
        s: &CombSettings,
        f0: f64,
        input: [f32; 2],
    ) -> [f32; 2] {
        if lines.is_empty() {
            return input;
        }
        let target = loop_samples(s.kind, s.sample_rate, f0, lines.max_loop());
        if self.delay < 0.0 {
            self.delay = target;
            self.feedback = self.gains.feedback;
        } else {
            self.delay += s.delay_coef * (target - self.delay);
            self.feedback += s.gain_coef * (self.gains.feedback - self.feedback);
        }
        // The second stage joins warm: its line starts as the first's
        // output so far, which a periodic signal leaves unchanged.
        let twice_target = if s.twice { 1.0 } else { 0.0 };
        if self.twice == 0.0 && s.twice {
            lines.copy_first_to_second();
            for channel in &mut self.stages {
                channel[1] = channel[0];
            }
        }
        self.twice += (twice_target - self.twice).clamp(-s.twice_step, s.twice_step);
        let onset = if self.onset < 1.0 {
            self.onset = (self.onset + s.onset_step).min(1.0);
            smoothstep(self.onset) as f32
        } else {
            1.0
        };

        // The read: the loop less the damping filter's one sample, at
        // least two back.
        let read = (self.delay - 1.0).max(2.0);
        let whole = read.floor();
        let taps = lagrange3((read - whole) as f32);
        let whole = whole as usize;
        let mask = lines.len - 1;
        let a = s.damping as f32;
        let feedback = s.kind.sign() * self.feedback as f32;
        let input_gain = self.gains.input_gain(self.feedback) as f32;
        let stage = |line: &mut [f32], state: &mut StageState, x: f32, pos: usize| {
            let at = |k: usize| line[pos.wrapping_sub(k) & mask];
            let r = taps[0] * at(whole - 1)
                + taps[1] * at(whole)
                + taps[2] * at(whole + 1)
                + taps[3] * at(whole + 2);
            let damped = a * r + (1.0 - 2.0 * a) * state.r1 + a * state.r2;
            state.r2 = state.r1;
            state.r1 = r;
            let y = soft_clip(input_gain * x + feedback * damped);
            line[pos & mask] = y;
            y
        };
        let mut out = [0.0f32; 2];
        let twice = smoothstep(self.twice) as f32;
        for (channel, sample) in out.iter_mut().enumerate() {
            let x = onset * self.dc[channel].process(input[channel], s.dc_pole);
            let [first, second] = &mut self.stages[channel];
            let one = stage(lines.line(channel, 0), first, x, self.pos);
            *sample = if twice > 0.0 {
                let two = stage(lines.line(channel, 1), second, one, self.pos);
                one + twice * (two - one)
            } else {
                one
            };
        }
        self.pos = self.pos.wrapping_add(1);
        out
    }
}

#[cfg(test)]
#[path = "comb_tests.rs"]
mod comb_tests;
