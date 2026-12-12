//! A stereo phaser: N first-order all-passes (TPT) swept as a triangle in log frequency.
//! The loop `u = x + fb * H(A(u))` is solved in closed form (`A(u)` is linear in `u` at one
//! instant), so the notches do not detune; `H` is a 60 Hz high-pass for `fb > 0` only.
//! At Mix 1 (the knob's 100 %) the notches are full and fixed at every Feedback ([`response`]);
//! the knob's `m'` is the older law's Mix at `m = m' / 2`: dry `1 - m`, shifted `m`.
//!
//! The output is scaled by [`level_gain`] so white noise keeps the level it has at Feedback 0:
//! with `H = (a0 + b A) / (1 - f A)`, `a0 = 1 - m`, `b = m - f (1 - m) (1 - 2 m)`, `p = prod(2G - 1)`
//! (the chain's `A` at `z^-1 = 0`), the mean of `|H|^2` over the circle is
//! `((a0^2 + b^2)(1 + f p) + 2 a0 b (f + p)) / ((1 - f p)(1 - f^2))`; the gain is `1 / sqrt` of
//! it over its value at `f = 0`, set per channel once per cell and ramped across it. The loop
//! high-pass is left out of the law (it only lowers the level).
//! The sweep is `sweep_clock::LogSweep`'s, so a block cut anywhere gives the same bits.
//! Env: its follower on the input's peak moves the centre up to [`ENV_REACH_OCT`] octaves (up for
//! a positive Env) in `read_cell`; the level gain reads the moved centre. Env 0 adds exactly 0.
//! Style Vintage (an analog pedal) moves a ramp `b` (0..1 over [`VINTAGE_FADE_MS`]): each stage's
//! prewarped frequency is scaled by its [`STAGE_FACTORS`] entry (uneven stages, one `tan` per
//! channel per cell), the loop's clip morphs into a driven cubic ([`VINTAGE_DRIVE`]) and the
//! sweep falls for [`VINTAGE_SKEW`] of its cycle. At `b == 0` every factor is exactly 1 and the
//! skew 0.5: Clean is bit exact.
//! Real-time safe: nothing allocates.

use smoothing::{LinearRamp, OnePoleSmoother};
use sweep_clock::{Cell, LogSweep};
pub use sweep_clock::{Clock, CELL, CLOCK_RATE_RANGE, ENV_REACH_OCT};

/// Env release's range, in milliseconds.
pub const ENV_RELEASE_RANGE_MS: (f32, f32) = (20.0, 2000.0);
/// The most stages a chain has; Stages is a choice of the even numbers up to this.
pub const MAX_STAGES: usize = 12;
/// Centre's range in Hz.
pub const CENTRE_RANGE_HZ: (f32, f32) = (50.0, 8000.0);
/// Feedback's limit as a fraction.
pub const MAX_FEEDBACK: f32 = 0.9;
/// The sweep never goes below this, in Hz.
const MIN_FC_HZ: f32 = 30.0;
/// The feedback path's high-pass.
const LOOP_HP_HZ: f32 = 60.0;
/// Depth, Width, the rate's scale and Centre glide over this long.
const GLIDE_MS: f32 = 20.0;
/// Feedback moves over this long (the Flanger's).
const FEEDBACK_GLIDE_MS: f32 = 10.0;
/// The mix moves to a new target in a straight line over this long (the Flanger's).
const MIX_RAMP_MS: f32 = 10.0;
/// A change of Stages dips the loop and the shifted share over this long, down and up again.
const DIP_MS: f32 = 5.0;
/// The loop term is clamped to this before the soft clip, whose ceiling it is.
const LOOP_LIMIT: f32 = 1.5;
/// How far Depth 1 swings the sweep either side of Centre, in octaves.
const SWING_OCTAVES: f32 = 2.5;
/// The Style switch moves the Vintage ramp over this long.
const VINTAGE_FADE_MS: f32 = 20.0;
/// Vintage's loop is clipped after this gain (and divided by it again): its ceiling is `1 / drive`.
const VINTAGE_DRIVE: f32 = 1.5;
/// In Vintage the sweep's fall takes this much of its cycle (the rise the rest).
const VINTAGE_SKEW: f32 = 0.55;
/// Each stage's frequency in Vintage as a factor of the chain's, within +-6 %. By ear, unverified.
/// The first stays 1, so the left channel's readout ([`Phaser::left_fc_hz`]) is the chain's own.
const STAGE_FACTORS: [f32; MAX_STAGES] = [
    1.0, 0.94, 0.97, 0.95, 1.05, 1.02, 0.96, 1.06, 0.98, 0.94, 1.03, 0.99,
];

/// The phaser's character.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// Even, exact stages.
    #[default]
    Clean,
    /// An analog pedal: uneven stages, a driven loop, a lopsided sweep.
    Vintage,
}

impl Style {
    /// The Vintage ramp's resting value.
    fn ramp(self) -> f32 {
        f32::from(u8::from(self == Style::Vintage))
    }
}

/// The factors at the ramp's value `b`: all exactly 1 at 0.
fn factors(b: f32) -> [f32; MAX_STAGES] {
    STAGE_FACTORS.map(|f| 1.0 + b * (f - 1.0))
}

/// What the knobs say. Out-of-range and non-finite values are clamped on [`Phaser::set`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhaserSettings {
    pub centre_hz: f32,
    /// 0..1: how far the sweep moves around Centre.
    pub depth: f32,
    /// Free sweep rate in Hz ([`CLOCK_RATE_RANGE`]); a [`Clock`] overrides it.
    pub rate_hz: f32,
    /// 2, 4, .. 12; an odd number rounds up to even, one out of range is clamped. (The plugin's
    /// choice index `i` maps to `2 (i + 1)`.)
    pub stages: usize,
    /// -0.9..0.9.
    pub feedback: f32,
    /// 0..1: the right channel's sweep phase, 0 to 180 degrees.
    pub width: f32,
    /// 0..1: 1 is the full phaser.
    pub mix: f32,
    /// -1..1: how far the input's level pushes the sweep, up (positive) or down; 0 is off.
    pub env: f32,
    /// How fast the sweep falls back when the input gets quieter, in ms.
    pub env_release_ms: f32,
    pub style: Style,
}

impl Default for PhaserSettings {
    fn default() -> Self {
        Self {
            centre_hz: 700.0,
            depth: 0.6,
            rate_hz: 0.5,
            stages: 4,
            feedback: 0.35,
            width: 0.5,
            mix: 1.0,
            env: 0.0,
            env_release_ms: 250.0,
            style: Style::Clean,
        }
    }
}

impl PhaserSettings {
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
            centre_hz: pick(self.centre_hz, CENTRE_RANGE_HZ, d.centre_hz),
            depth: pick(self.depth, (0.0, 1.0), d.depth),
            rate_hz: pick(self.rate_hz, CLOCK_RATE_RANGE, d.rate_hz),
            stages: self.stages.clamp(2, MAX_STAGES).div_ceil(2) * 2,
            feedback: pick(self.feedback, (-MAX_FEEDBACK, MAX_FEEDBACK), 0.0),
            width: pick(self.width, (0.0, 1.0), d.width),
            mix: pick(self.mix, (0.0, 1.0), 0.0),
            env: pick(self.env, (-1.0, 1.0), d.env),
            env_release_ms: pick(self.env_release_ms, ENV_RELEASE_RANGE_MS, d.env_release_ms),
            style: self.style,
        }
    }
}

/// The TPT integrator gain `G = g / (1 + g)`, `g = tan(pi fc / fs)`.
fn stage_gain(fc: f32, sample_rate: f32) -> f32 {
    stage_gains(fc, sample_rate, &[1.0; MAX_STAGES])[0]
}

/// Each stage's `G`: `g = r tan(pi fc / fs)`, one `tan` for all.
fn stage_gains(fc: f32, sample_rate: f32, r: &[f32; MAX_STAGES]) -> [f32; MAX_STAGES] {
    let g = (std::f32::consts::PI * fc / sample_rate).tan();
    r.map(|r| {
        let g = g * r;
        g / (1.0 + g)
    })
}

/// The chain's `p = prod(2G - 1)` over its stages' `G`. Even stages take one `powi`, the way
/// Clean always has (a product in another order differs in the last bit).
fn chain_p(gs: &[f32]) -> f32 {
    let a = |g: f32| 2.0 * g - 1.0;
    match gs.first() {
        Some(&g0) if gs.iter().all(|&g| g == g0) => a(g0).powi(gs.len() as i32),
        _ => gs.iter().fold(1.0, |p, &g| p * a(g)),
    }
}

/// The mean of `|H|^2` over the circle (see the crate docs) for Feedback `f`, the chain's `p` and
/// the knob's Mix `mix`.
fn mean_square(f: f32, p: f32, mix: f32) -> f32 {
    let m = 0.5 * mix;
    let (a0, b) = (1.0 - m, m - f * (1.0 - m) * (1.0 - 2.0 * m));
    ((a0 * a0 + b * b) * (1.0 + f * p) + 2.0 * a0 * b * (f + p)) / ((1.0 - f * p) * (1.0 - f * f))
}

/// The output gain that keeps white noise at its Feedback 0 level.
pub fn level_gain(f: f32, p: f32, mix: f32) -> f32 {
    // Mix 0 is the input bit for bit, whatever Feedback says.
    if mix == 0.0 {
        return 1.0;
    }
    (mean_square(0.0, p, mix) / mean_square(f, p, mix).max(1e-9)).sqrt()
}

/// A cubic soft clip: unity gain at 0, flat at the ceiling 1 from 1.5 on.
fn sat(x: f32) -> f32 {
    x - x * x * x * (4.0 / 27.0)
}

/// The loop's clip: the cubic `sat`, morphed by `b` into the driven one. A raw cubic, no ADAA (the
/// exception to `plugins/CLAUDE.md`): ADAA's half-sample memory would detune the notches, and the
/// loop is solved in closed form.
fn loop_clip(y: f32, b: f32) -> f32 {
    let clip = sat(y.clamp(-LOOP_LIMIT, LOOP_LIMIT));
    if b == 0.0 {
        return clip;
    }
    let driven = sat((VINTAGE_DRIVE * y).clamp(-LOOP_LIMIT, LOOP_LIMIT)) / VINTAGE_DRIVE;
    clip + b * (driven - clip)
}

/// The sweep's half-width in octaves (before the rate's scale): cut on both sides near an edge.
fn swing(centre_log2: f32, depth: f32, fmax_log2: f32) -> f32 {
    (SWING_OCTAVES * depth)
        .min(centre_log2 - MIN_FC_HZ.log2())
        .min(fmax_log2 - centre_log2)
        .max(0.0)
}

/// One channel's states: the stages' and the loop high-pass's.
#[derive(Clone, Copy, Default)]
struct Channel {
    s: [f32; MAX_STAGES],
    hp: f32,
}

impl Channel {
    /// One frame: the loop solved at once, the states updated with its answer. Returns `u`
    /// (the signal entering the chain) and `A(u)`. `g` holds the stages' `G`, `hp_g` the loop
    /// high-pass's, `b` the Vintage ramp; `fb` already carries the Stages dip.
    fn run(&mut self, x: f32, g: &[f32], hp_g: f32, n: usize, fb: f32, b: f32) -> (f32, f32) {
        let (mut acc, mut p) = (0.0, 1.0);
        for (s, g) in self.s[..n].iter().zip(g) {
            let alpha = 2.0 * g - 1.0;
            acc = alpha * acc + 2.0 * (1.0 - g) * s;
            p *= alpha;
        }
        let (ah, bh) = if fb > 0.0 {
            (1.0 - hp_g, -(1.0 - hp_g) * self.hp)
        } else {
            (1.0, 0.0)
        };
        let lin = (x + fb * (ah * acc + bh)) / (1.0 - fb * ah * p);
        let lin = if lin.is_finite() { lin } else { x };
        let u = x + loop_clip(lin - x, b);
        let mut v = u;
        for (s, g) in self.s[..n].iter_mut().zip(g) {
            let lp = g * (v - *s) + *s;
            *s = 2.0 * lp - *s;
            v = 2.0 * lp - v;
        }
        let lp = hp_g * (v - self.hp) + self.hp;
        self.hp = 2.0 * lp - self.hp;
        (u, v)
    }
}

/// A stereo phaser. See the crate docs.
pub struct Phaser {
    sample_rate: f32,
    /// The highest centre of any stage, log2 Hz: 16 kHz, or 0.45 of the sample rate.
    fmax_log2: f32,
    settings: PhaserSettings,
    chans: [Channel; 2],
    hp_g: f32,
    /// The stages in the chain now, and the count Stages asks for.
    stages: usize,
    wanted: usize,
    /// 1 normally; the loop and the shifted share ride it down and up around a Stages change.
    dip: LinearRamp,
    log: LogSweep,
    /// Centre in log2 Hz, one tick per cell.
    centre: OnePoleSmoother,
    /// Every stage's `G` of each channel at the start of the cell and of the next, and the step
    /// per frame.
    from: [[f32; MAX_STAGES]; 2],
    to: [[f32; MAX_STAGES]; 2],
    step: [[f32; MAX_STAGES]; 2],
    /// 1 when the Style is Vintage: the ramp `b` of the crate docs.
    vintage: LinearRamp,
    feedback: OnePoleSmoother,
    mix: LinearRamp,
    /// [`level_gain`] of each channel, read at each cell start and ramped across the cell.
    level: [LinearRamp; 2],
}

impl Phaser {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate > 1.0 {
            sample_rate
        } else {
            48_000.0
        };
        let frames = |ms: f32| ((ms * 0.001 * sample_rate).round() as u32).max(1);
        let s = PhaserSettings::default();
        let mut p = Self {
            sample_rate,
            fmax_log2: (0.45 * sample_rate).clamp(MIN_FC_HZ, 16_000.0).log2(),
            settings: s,
            chans: [Channel::default(); 2],
            hp_g: stage_gain(LOOP_HP_HZ, sample_rate),
            stages: s.stages,
            wanted: s.stages,
            dip: LinearRamp::at_rest(1.0, frames(DIP_MS)),
            log: LogSweep::new(
                sample_rate,
                GLIDE_MS,
                (s.depth, s.width, s.rate_hz),
                (s.env, s.env_release_ms),
            ),
            centre: OnePoleSmoother::new(s.centre_hz.log2(), GLIDE_MS, sample_rate / CELL as f32),
            from: [[0.0; MAX_STAGES]; 2],
            to: [[0.0; MAX_STAGES]; 2],
            step: [[0.0; MAX_STAGES]; 2],
            vintage: LinearRamp::at_rest(0.0, frames(VINTAGE_FADE_MS)),
            feedback: OnePoleSmoother::new(s.feedback, FEEDBACK_GLIDE_MS, sample_rate),
            mix: LinearRamp::at_rest(s.mix, frames(MIX_RAMP_MS)),
            level: [LinearRamp::at_rest(1.0, CELL); 2],
        };
        p.set(&s);
        p
    }

    /// Back to silence with the knobs as they are; allocates nothing. The caller sets the clock
    /// again after a reset.
    pub fn reset(&mut self) {
        let s = self.settings;
        *self = Self::new(self.sample_rate);
        self.set(&s);
    }

    /// A centre in log2 Hz held between the lowest and highest the sweep reaches.
    fn clamp_centre(&self, log2_hz: f32) -> f32 {
        log2_hz.clamp(MIN_FC_HZ.log2(), self.fmax_log2)
    }

    /// Sets the knobs, clamped. Before any audio the values just land; later they glide
    /// (Centre, Depth, Width 20 ms, Feedback and Mix 10 ms; Stages dips, see the crate docs).
    pub fn set(&mut self, settings: &PhaserSettings) {
        let s = settings.clamped();
        let glide = self.log.started();
        self.settings = s;
        self.log
            .set((s.depth, s.width, s.rate_hz), (s.env, s.env_release_ms));
        let centre = s.centre_hz.log2();
        self.wanted = s.stages;
        self.log
            .set_skew(0.5 + (VINTAGE_SKEW - 0.5) * s.style.ramp());
        if glide {
            self.vintage.retarget(s.style.ramp());
            self.centre.set_target(centre);
            self.feedback.set_target(s.feedback);
            self.mix.retarget(s.mix);
            self.dip
                .retarget(if self.wanted == self.stages { 1.0 } else { 0.0 });
        } else {
            self.vintage.snap(s.style.ramp());
            self.centre.snap(centre);
            self.feedback.snap(s.feedback);
            self.mix.snap(s.mix);
            self.swap_stages();
        }
    }

    /// The chain takes the wanted count; stages that join start from rest.
    fn swap_stages(&mut self) {
        for c in &mut self.chans {
            if self.wanted > self.stages {
                c.s[self.stages..self.wanted].fill(0.0);
            }
        }
        self.stages = self.wanted;
        self.dip.retarget(1.0);
    }

    /// Follows `clock` from the first frame rendered next (set it when
    /// [`Self::frames_to_next_cell`] is [`CELL`]), or free-runs again from the phase reached.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        self.log.set_clock(clock);
    }

    /// Frames until the sweep reads its next cell (1 to [`CELL`]).
    pub fn frames_to_next_cell(&self) -> u32 {
        self.log.frames_to_next_cell()
    }

    /// The lowest centre the sweep reaches with the current knobs (at a rate of 2 Hz or less,
    /// Env at its furthest down): what [`tail_seconds`] wants.
    pub fn lowest_fc_hz(&self) -> f32 {
        let reach = ENV_REACH_OCT * self.settings.env.abs();
        let c = self.clamp_centre(self.settings.centre_hz.log2() - reach);
        let lowest = STAGE_FACTORS.iter().copied().fold(1.0, f32::min);
        let tail = if self.settings.style == Style::Vintage {
            lowest
        } else {
            1.0
        };
        (c - swing(c, self.settings.depth, self.fmax_log2)).exp2() * tail
    }

    /// The left channel's stage frequency in Hz at the next frame: the live readout
    /// (inverse of `stage_gain`).
    pub fn left_fc_hz(&self) -> f32 {
        let x = self.from[0][0] + self.step[0][0] * self.log.pos() as f32;
        let g = x / (1.0 - x);
        g.atan() * self.sample_rate / std::f32::consts::PI
    }

    /// The state `frames` of silence would have left, for a host that let the plugin sleep: the
    /// sweep moved on, the states at rest, the glides and the mix ramp run out. The level gain is
    /// not advanced: it re-converges within two cells.
    pub fn advance(&mut self, frames: u64) {
        if self.log.primed() && frames < 4 * CELL as u64 {
            for _ in 0..frames {
                if let Some(cell) = self.log.tick() {
                    self.read_cell(&cell);
                }
            }
        } else {
            self.log.jump(frames);
            self.centre.snap(self.centre.target());
        }
        self.chans = [Channel::default(); 2];
        self.feedback.snap(self.feedback.target());
        self.mix.advance(frames);
        self.vintage.advance(frames);
        self.wanted = self.settings.stages;
        self.stages = self.wanted;
        self.dip.snap(1.0);
    }

    fn read_cell(&mut self, cell: &Cell) {
        let arriving = self.centre.tick_arriving();
        let c = self.clamp_centre(arriving + cell.offset_oct);
        let k = swing(c, cell.depth, self.fmax_log2) * cell.scale;
        self.from = self.to;
        let r = factors(self.vintage.value());
        self.to = cell
            .tri
            .map(|t| stage_gains((c + k * t).exp2(), self.sample_rate, &r));
        self.step = [0, 1]
            .map(|i| std::array::from_fn(|n| (self.to[i][n] - self.from[i][n]) / CELL as f32));
        let f = self.feedback.value() * self.dip.value();
        for (level, g) in self.level.iter_mut().zip(self.to) {
            let p = chain_p(&g[..self.stages]);
            level.set_target(level_gain(f, p, self.mix.value()), CELL);
        }
    }

    /// Processes a stereo block in place; the slices have one length (the shorter counts).
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if let Some(cells) = self.log.ensure_primed() {
            // The first cell already has its level: the ramp runs from it to the second's.
            self.read_cell(&cells[0]);
            self.level.iter_mut().for_each(|l| l.snap(l.target()));
            self.read_cell(&cells[1]);
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if self.dip.value() == 0.0 && self.wanted != self.stages {
                self.swap_stages();
            }
            let dip = self.dip.value();
            self.dip.step();
            let fb = self.feedback.tick() * dip;
            let m = 0.5 * self.mix.value();
            self.mix.step();
            let pos = self.log.pos() as f32;
            let n = self.stages;
            let gs = [0, 1].map(|i| {
                let mut g = [0.0; MAX_STAGES];
                for ((g, f), s) in g[..n].iter_mut().zip(&self.from[i]).zip(&self.step[i]) {
                    *g = f + s * pos;
                }
                g
            });
            let b = self.vintage.value();
            self.vintage.step();
            let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
            self.log.push(finite(*l), finite(*r));
            for (i, io) in [&mut *l, &mut *r].into_iter().enumerate() {
                let x = finite(*io);
                let (u, v) = self.chans[i].run(x, &gs[i], self.hp_g, self.stages, fb, b);
                let d = x + (2.0 * m).min(1.0) * (u - x);
                let a = if dip != 1.0 { u + dip * (v - u) } else { v };
                *io = self.level[i].value() * ((1.0 - m) * d + m * a);
            }
            self.level.iter_mut().for_each(LinearRamp::step);
            if let Some(cell) = self.log.tick() {
                self.read_cell(&cell);
            }
        }
    }
}

/// The seconds the ring-out takes to fall about 130 dB: each stage rings for a few periods of
/// the lowest centre, and the loop for 0.01 s per `-ln |fb|` (the plugin adds its padding).
pub fn tail_seconds(stages: usize, feedback: f32, fc_min_hz: f32) -> f32 {
    let loop_decay = 0.01 / -feedback.abs().clamp(0.01, 0.999).ln();
    stages as f32 * (1.0 / fc_min_hz + loop_decay)
}

/// The magnitude (linear) at `f` Hz of `((1-m)(1-2m) + (2m(1-m) + m A) / (1 - fb H A))` with
/// `m = mix / 2` (at Mix 1 that is `0.5 (1 + A) / (1 - fb H A)`), times the [`level_gain`], for a
/// chain at one centre, `H` the loop's high-pass for `fb > 0` only: what [`Phaser`] measures
/// with its sweep parked.
pub fn response(
    centre_hz: f32,
    stages: usize,
    feedback: f32,
    sample_rate: f32,
    f: f32,
    mix: f32,
    style: Style,
) -> f32 {
    let r = factors(style.ramp());
    let gs = &stage_gains(centre_hz, sample_rate, &r)[..stages];
    let p = chain_p(gs);
    let warp = |hz: f32| (std::f64::consts::PI * f64::from(hz) / f64::from(sample_rate)).tan();
    let t = warp(f);
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    // A = e^(-2j sum atan(t / g_k)), `g_k` the stage's prewarped frequency.
    let turn: f64 = r[..stages]
        .iter()
        .map(|&r| (t / (warp(centre_hz) * f64::from(r))).atan())
        .sum();
    let (sin, cos) = (-2.0 * turn).sin_cos();
    let a = (cos, sin);
    // H = j r / (1 + j r) = (r^2, r) / (1 + r^2), r = t / g_h.
    let r = t / warp(LOOP_HP_HZ);
    let h = if feedback > 0.0 {
        (r * r / (1.0 + r * r), r / (1.0 + r * r))
    } else {
        (1.0, 0.0)
    };
    let ha = mul(h, a);
    let fb = f64::from(feedback);
    let m = 0.5 * f64::from(mix);
    let k = (1.0 - m) * (1.0 - 2.0 * m);
    let den = (1.0 - fb * ha.0, -fb * ha.1);
    let num = (
        k * den.0 + 2.0 * m * (1.0 - m) + m * a.0,
        k * den.1 + m * a.1,
    );
    level_gain(feedback, p, mix) * (num.0.hypot(num.1) / den.0.hypot(den.1)) as f32
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod tests;
