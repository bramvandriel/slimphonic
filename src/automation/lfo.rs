//! The LFO-macher's model and renderer: an LFO described by a few
//! parameters, turned into the automation points a clip plays. Pure (no UI,
//! no app types): `render` is a function of the LFO, the tempo, the bar
//! length and the clip's length, so a clip's points are a cache that can
//! always be rebuilt, and a seeded random shape renders identically every
//! time.
//!
//! The pipeline, in order: the shape's wave in -1..1 at the phase (a
//! Custom wave is one cycle of the drawn curve, Random hold and Perlin come
//! from a seeded lattice), then steps (quantise to N levels), smooth (a
//! linear slew at the edges of the held shapes), the fade envelope
//! on the depth, the polarity and centre, and a clamp to the lane's 0..100.
//! Cycles are counted from the clip's own start, so the phase never drifts
//! from the tempo: a tempo change re-renders.

use super::{AutomationPoint, HOLD_BEATS};
use xorshift::GOLDEN_GAMMA;

/// Most points one render returns, a safety net only: a render over it is
/// simplified again at twice the tolerance. Ordinary clips stay far below
/// (a 1/16 sine over 32 bars is about 8000 points).
pub(crate) const MAX_POINTS: usize = 1 << 17;

/// How far the points may stray from the exact curve, in lane percent.
const MAX_ERROR_PERCENT: f32 = 0.5;

/// Samples per cycle the renderer looks at before simplifying.
const SAMPLES_PER_CYCLE: f64 = 48.0;

/// The most samples one render looks at (a very long clip at a fast rate).
const MAX_SAMPLES: usize = 1_000_000;

/// The free-rate range in Hz.
pub(crate) const HZ_RANGE: std::ops::RangeInclusive<f32> = 0.01..=20.0;

/// The pulse-width range of a Square, in percent.
pub(crate) const PULSE_WIDTH_RANGE: std::ops::RangeInclusive<f32> = 5.0..=95.0;

/// The most levels `steps` may quantise to; 0 is off.
pub(crate) const MAX_STEPS: u32 = 64;

/// The custom curve's point count.
pub(crate) const CUSTOM_POINTS: std::ops::RangeInclusive<usize> = 2..=64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LfoShape {
    Sine,
    Triangle,
    SawUp,
    SawDown,
    Square,
    RandomHold,
    Perlin,
    Custom,
}

impl LfoShape {
    pub(crate) const ALL: [LfoShape; 8] = [
        LfoShape::Sine,
        LfoShape::Triangle,
        LfoShape::SawUp,
        LfoShape::SawDown,
        LfoShape::Square,
        LfoShape::RandomHold,
        LfoShape::Perlin,
        LfoShape::Custom,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            LfoShape::Sine => "Sine",
            LfoShape::Triangle => "Triangle",
            LfoShape::SawUp => "Saw up",
            LfoShape::SawDown => "Saw down",
            LfoShape::Square => "Square",
            LfoShape::RandomHold => "Random hold",
            LfoShape::Perlin => "Perlin",
            LfoShape::Custom => "Custom",
        }
    }

    /// Whether the wave comes from the seeded lattice.
    pub(crate) fn is_random(self) -> bool {
        matches!(self, LfoShape::RandomHold | LfoShape::Perlin)
    }

    /// Whether `smooth` (a slew at the edges) means anything.
    pub(crate) fn has_smooth(self) -> bool {
        matches!(self, LfoShape::Square | LfoShape::RandomHold)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Polarity {
    /// The wave swings around the centre.
    Bipolar,
    /// The centre is the floor; the wave rises from it.
    UnipolarUp,
    /// The centre is the ceiling; the wave falls from it.
    UnipolarDown,
}

impl Polarity {
    pub(crate) const ALL: [Polarity; 3] = [
        Polarity::Bipolar,
        Polarity::UnipolarUp,
        Polarity::UnipolarDown,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Polarity::Bipolar => "Bipolar",
            Polarity::UnipolarUp => "Up",
            Polarity::UnipolarDown => "Down",
        }
    }
}

/// A tempo-synced cycle length: an index into [`DIVISION_LABELS`], listed
/// slowest first so a clockwise knob is a faster LFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Division(pub(crate) usize);

/// What each division is called, slowest first.
pub(crate) const DIVISION_LABELS: [&str; 19] = [
    "16 bars", "8 bars", "4 bars", "2 bars", "1 bar", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T",
    "1/8.", "1/8", "1/8T", "1/16.", "1/16", "1/16T", "1/32", "1/32T",
];

/// A division's length in beats (a bar's the meter's), the same order as
/// [`DIVISION_LABELS`].
const DIVISION_BEATS: [f64; 19] = [
    16.0,
    8.0,
    4.0,
    2.0,
    1.0,
    3.0,
    2.0,
    4.0 / 3.0,
    1.5,
    1.0,
    2.0 / 3.0,
    0.75,
    0.5,
    1.0 / 3.0,
    0.375,
    0.25,
    1.0 / 6.0,
    0.125,
    1.0 / 12.0,
];

impl Division {
    /// One bar, the default.
    pub(crate) const BAR: Division = Division(4);

    pub(crate) fn label(self) -> &'static str {
        DIVISION_LABELS[self.0.min(DIVISION_LABELS.len() - 1)]
    }

    /// The cycle length in beats; the first five entries are bar multiples.
    pub(crate) fn beats(self, bar_beats: f32) -> f64 {
        let index = self.0.min(DIVISION_BEATS.len() - 1);
        if index < 5 {
            DIVISION_BEATS[index] * f64::from(bar_beats)
        } else {
            DIVISION_BEATS[index]
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LfoRate {
    Synced(Division),
    /// Cycles per second, [`HZ_RANGE`]; rendered at the project tempo.
    Hz(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LfoGenerator {
    pub(crate) shape: LfoShape,
    /// The Custom shape's one cycle: `time_beats` is the phase 0..1, `value`
    /// 0..1 (half-way is the wave's zero), [`CUSTOM_POINTS`] of them.
    pub(crate) custom: Vec<AutomationPoint>,
    pub(crate) rate: LfoRate,
    /// 0..360; random shapes ignore it.
    pub(crate) phase_deg: f32,
    /// Percent of the lane, 0..100 each.
    pub(crate) centre: f32,
    pub(crate) depth: f32,
    pub(crate) polarity: Polarity,
    /// Percent of the cycle the Square is high, [`PULSE_WIDTH_RANGE`].
    pub(crate) pulse_width: f32,
    /// 0..1 of an edge's room that Square and Random hold slew over.
    pub(crate) smooth: f32,
    /// 0 is off, else the wave is quantised to this many levels.
    pub(crate) steps: u32,
    pub(crate) fade_in_beats: f32,
    /// -1..1, the law of `curve::eased`.
    pub(crate) fade_in_tension: f32,
    pub(crate) fade_out_beats: f32,
    pub(crate) fade_out_tension: f32,
    /// The lattice of Random hold and Perlin.
    pub(crate) seed: u64,
}

impl Default for LfoGenerator {
    /// Sine, a bar per cycle, centre and depth 50 %, bipolar, no fades.
    fn default() -> Self {
        let point = |id, time_beats, value| AutomationPoint {
            id,
            time_beats,
            value,
            tension: 0.0,
        };
        Self {
            shape: LfoShape::Sine,
            custom: vec![
                point(1, 0.0, 0.5),
                point(2, 0.25, 1.0),
                point(3, 0.75, 0.0),
                point(4, 1.0, 0.5),
            ],
            rate: LfoRate::Synced(Division::BAR),
            phase_deg: 0.0,
            centre: 50.0,
            depth: 50.0,
            polarity: Polarity::Bipolar,
            pulse_width: 50.0,
            smooth: 0.0,
            steps: 0,
            fade_in_beats: 0.0,
            fade_in_tension: 0.0,
            fade_out_beats: 0.0,
            fade_out_tension: 0.0,
            seed: 0x5eed_1f0a_c0de_0001,
        }
    }
}

impl LfoGenerator {
    /// Hashes every setting the render depends on, so a cache key can follow the generator
    /// without rendering it.
    pub(crate) fn hash_params(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (self.shape as u8, self.polarity as u8, self.steps, self.seed).hash(h);
        match self.rate {
            LfoRate::Synced(division) => (0u8, division.0 as u64).hash(h),
            LfoRate::Hz(hz) => (1u8, u64::from(hz.to_bits())).hash(h),
        }
        for v in [
            self.phase_deg,
            self.centre,
            self.depth,
            self.pulse_width,
            self.smooth,
            self.fade_in_beats,
            self.fade_in_tension,
            self.fade_out_beats,
            self.fade_out_tension,
        ] {
            v.to_bits().hash(h);
        }
        for pt in &self.custom {
            (
                pt.time_beats.to_bits(),
                pt.value.to_bits(),
                pt.tension.to_bits(),
            )
                .hash(h);
        }
    }

    /// One cycle in beats at `bpm`; for Hz, `bpm / (60 * hz)`.
    pub(crate) fn cycle_beats(&self, bpm: f32, bar_beats: f32) -> f64 {
        match self.rate {
            LfoRate::Synced(division) => division.beats(bar_beats),
            LfoRate::Hz(hz) => {
                let hz = f64::from(hz.clamp(*HZ_RANGE.start(), *HZ_RANGE.end()));
                crate::time::beat_at_seconds(hz.recip(), f64::from(bpm.max(1.0)))
            }
        }
    }

    /// The shortest a clip holding this LFO may be: the two fades, rounded
    /// up to whole bars.
    pub(crate) fn minimal_length_beats(&self, bar_beats: f32) -> f32 {
        let bar = bar_beats.max(f32::EPSILON);
        let fades = self.fade_in_beats.max(0.0) + self.fade_out_beats.max(0.0);
        // Rounded before the ceiling so 2.0000001 bars is not three.
        ((fades / bar * 1e4).round() / 1e4).ceil() * bar
    }

    /// The clip's own length: the fades' minimum or four bars, the longer.
    pub(crate) fn natural_length_beats(&self, bar_beats: f32) -> f32 {
        self.minimal_length_beats(bar_beats).max(4.0 * bar_beats)
    }

    /// A key that changes whenever anything `render` reads does.
    pub(crate) fn hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.shape.hash_into(&mut h);
        for p in &self.custom {
            (
                p.id,
                p.time_beats.to_bits(),
                p.value.to_bits(),
                p.tension.to_bits(),
            )
                .hash(&mut h);
        }
        match self.rate {
            LfoRate::Synced(d) => (0u8, d.0, 0u32).hash(&mut h),
            LfoRate::Hz(hz) => (1u8, 0usize, hz.to_bits()).hash(&mut h),
        }
        (
            self.phase_deg.to_bits(),
            self.centre.to_bits(),
            self.depth.to_bits(),
            self.polarity as u8,
            self.pulse_width.to_bits(),
            self.smooth.to_bits(),
            self.steps,
        )
            .hash(&mut h);
        (
            self.fade_in_beats.to_bits(),
            self.fade_in_tension.to_bits(),
            self.fade_out_beats.to_bits(),
            self.fade_out_tension.to_bits(),
            self.seed,
        )
            .hash(&mut h);
        h.finish()
    }
}

impl LfoShape {
    fn hash_into(self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        (self as u8).hash(h);
    }
}

/// The lattice value for step `k`, -1..1: a splitmix64 hash of the seed and
/// the step, so any step is a pure function (no state to replay).
fn lattice(seed: u64, k: i64) -> f32 {
    // `mix` adds the gamma first; subtracting it keeps every saved curve's values.
    let z =
        xorshift::mix((seed ^ (k as u64).wrapping_mul(GOLDEN_GAMMA)).wrapping_sub(GOLDEN_GAMMA));
    ((z >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
}

/// Everything the wave needs that does not change along the clip.
struct Wave<'a> {
    lfo: &'a LfoGenerator,
    cycle: f64,
    /// The phase offset as a fraction of a cycle.
    phase: f64,
    levels: Option<f32>,
}

impl<'a> Wave<'a> {
    fn new(lfo: &'a LfoGenerator, bpm: f32, bar_beats: f32) -> Self {
        let levels = (lfo.steps > 0).then(|| lfo.steps.clamp(2, MAX_STEPS) as f32);
        Self {
            lfo,
            cycle: lfo.cycle_beats(bpm, bar_beats).max(1e-4),
            phase: if lfo.shape.is_random() {
                0.0
            } else {
                f64::from(lfo.phase_deg.rem_euclid(360.0)) / 360.0
            },
            levels,
        }
    }

    /// Steps: the wave snapped to its nearest of N evenly spaced levels.
    fn quantise(&self, wave: f32) -> f32 {
        match self.levels {
            Some(n) => ((wave + 1.0) / 2.0 * (n - 1.0)).round() / (n - 1.0) * 2.0 - 1.0,
            None => wave,
        }
    }

    /// The wave at `t` beats, -1..1, with steps and smooth applied.
    fn at(&self, t: f64) -> f32 {
        let phi = t / self.cycle + self.phase;
        let k = phi.floor();
        let u = (phi - k) as f32;
        match self.lfo.shape {
            LfoShape::Sine => self.quantise((std::f64::consts::TAU * (phi - k)).sin() as f32),
            LfoShape::Triangle => self.quantise(if u < 0.25 {
                4.0 * u
            } else if u < 0.75 {
                2.0 - 4.0 * u
            } else {
                4.0 * u - 4.0
            }),
            LfoShape::SawUp => self.quantise(2.0 * u - 1.0),
            LfoShape::SawDown => self.quantise(1.0 - 2.0 * u),
            LfoShape::Square => self.square(t, k, u),
            LfoShape::RandomHold => self.random_hold(t),
            LfoShape::Perlin => {
                let x = t / self.cycle;
                let k = x.floor();
                let f = (x - k) as f32;
                let (a, b) = (
                    lattice(self.lfo.seed, k as i64),
                    lattice(self.lfo.seed, k as i64 + 1),
                );
                let fade = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
                self.quantise(a + (b - a) * fade)
            }
            LfoShape::Custom => {
                let y = super::evaluate_curve(&self.lfo.custom, u).unwrap_or(0.5);
                self.quantise(y.clamp(0.0, 1.0) * 2.0 - 1.0)
            }
        }
    }

    /// The room an edge may slew over: a fraction of the shorter half.
    fn ramp(&self, room_cycles: f64) -> f64 {
        f64::from(self.lfo.smooth.clamp(0.0, 1.0)) * room_cycles * self.cycle
    }

    fn square(&self, t: f64, k: f64, u: f32) -> f32 {
        let width = f64::from(
            self.lfo
                .pulse_width
                .clamp(*PULSE_WIDTH_RANGE.start(), *PULSE_WIDTH_RANGE.end()),
        ) / 100.0;
        let (high, low) = (self.quantise(1.0), self.quantise(-1.0));
        let u = f64::from(u);
        let ramp = self.ramp(width.min(1.0 - width));
        // An edge at the clip's own start has nothing to slew from.
        let (edge_up, edge_down) = (
            (k - self.phase) * self.cycle,
            (k + width - self.phase) * self.cycle,
        );
        if u < width {
            let since = t - edge_up;
            if ramp > 0.0 && edge_up > 0.0 && since < ramp {
                return low + (high - low) * (since / ramp) as f32;
            }
            high
        } else {
            let since = t - edge_down;
            if ramp > 0.0 && edge_down > 0.0 && since < ramp {
                return high + (low - high) * (since / ramp) as f32;
            }
            low
        }
    }

    fn random_hold(&self, t: f64) -> f32 {
        let k = (t / self.cycle).floor();
        let level = |k: f64| self.quantise(lattice(self.lfo.seed, k as i64));
        let ramp = self.ramp(1.0);
        let since = t - k * self.cycle;
        if k >= 1.0 && ramp > 0.0 && since < ramp {
            let (from, to) = (level(k - 1.0), level(k));
            return from + (to - from) * (since / ramp) as f32;
        }
        level(k)
    }
}

/// The fade envelope's gain at `t` beats into a clip `length` long: 0 to 1 over the
/// fade-in, 1 between, 1 to 0 over the fade-out, each shaped by its tension: a positive
/// tension swells early (the depth comes in fast, goes out late), a negative one holds
/// back (`curve::fade_gain` `Single`, Bram's feel for a fade knob).
fn fade_gain(t: f64, length: f64, lfo: &LfoGenerator) -> f32 {
    let mut gain = 1.0;
    let fade_in = f64::from(lfo.fade_in_beats.max(0.0));
    if fade_in > 0.0 && t < fade_in {
        gain *= curve::fade_gain(
            (t / fade_in) as f32,
            curve::FadeShape::Single,
            lfo.fade_in_tension,
        );
    }
    let fade_out = f64::from(lfo.fade_out_beats.max(0.0));
    if fade_out > 0.0 && t > length - fade_out {
        gain *= curve::fade_gain(
            ((length - t) / fade_out).max(0.0) as f32,
            curve::FadeShape::Single,
            lfo.fade_out_tension,
        );
    }
    gain
}

/// The most the LFO reaches at `t` beats into a clip `length` long, and the least: the
/// envelope the fades shape (the editor draws it and lets the fade curves be dragged).
pub(crate) fn envelope(lfo: &LfoGenerator, t: f32, length: f32) -> (f32, f32) {
    let depth = lfo.depth.clamp(0.0, 100.0) * fade_gain(f64::from(t), f64::from(length), lfo);
    let centre = lfo.centre.clamp(0.0, 100.0);
    let (top, bottom) = match lfo.polarity {
        Polarity::Bipolar => (centre + depth / 2.0, centre - depth / 2.0),
        Polarity::UnipolarUp => (centre + depth, centre),
        Polarity::UnipolarDown => (centre, centre - depth),
    };
    (top.clamp(0.0, 100.0), bottom.clamp(0.0, 100.0))
}

/// The lane value at `t` beats into a clip `length` long.
fn value_at(wave: &Wave, t: f64, length: f64) -> f32 {
    let lfo = wave.lfo;
    let w = wave.at(t);
    let depth = lfo.depth.clamp(0.0, 100.0) * fade_gain(t, length, lfo);
    let centre = lfo.centre.clamp(0.0, 100.0);
    let v = match lfo.polarity {
        Polarity::Bipolar => centre + depth / 2.0 * w,
        Polarity::UnipolarUp => centre + depth * (w + 1.0) / 2.0,
        Polarity::UnipolarDown => centre - depth * (w + 1.0) / 2.0,
    };
    v.clamp(0.0, 100.0)
}

/// Where the curve has a corner or a jump, in beats inside `(0, length)`;
/// each jump also lists the instant before it, `HOLD_BEATS` earlier, so the
/// rendered edge is a near-vertical step and not a ramp over a sample.
fn breakpoints(wave: &Wave, length: f64) -> Vec<f64> {
    let lfo = wave.lfo;
    let hold = f64::from(HOLD_BEATS);
    let mut out = vec![0.0, length];
    let fade_in = f64::from(lfo.fade_in_beats.max(0.0));
    let fade_out = f64::from(lfo.fade_out_beats.max(0.0));
    out.extend([fade_in.min(length), (length - fade_out).max(0.0)]);
    let at = |phases: &[f64], jump: bool, out: &mut Vec<f64>| {
        let first = (-wave.phase).floor() as i64 - 1;
        let last = (length / wave.cycle + 1.0).ceil() as i64 + 1;
        for j in first..=last {
            for &p in phases {
                let t = ((j as f64 + p) - wave.phase) * wave.cycle;
                if t > 0.0 && t < length {
                    out.push(t);
                    if jump && t - hold > 0.0 {
                        out.push(t - hold);
                    }
                }
            }
        }
    };
    let ramp_of = |room: f64| wave.ramp(room) / wave.cycle;
    match lfo.shape {
        LfoShape::Sine | LfoShape::Perlin => {}
        LfoShape::Triangle => at(&[0.0, 0.25, 0.5, 0.75], false, &mut out),
        LfoShape::SawUp | LfoShape::SawDown => at(&[0.0], true, &mut out),
        LfoShape::Square => {
            let width = f64::from(
                lfo.pulse_width
                    .clamp(*PULSE_WIDTH_RANGE.start(), *PULSE_WIDTH_RANGE.end()),
            ) / 100.0;
            let ramp = ramp_of(width.min(1.0 - width));
            if ramp > 0.0 {
                at(&[0.0, ramp, width, width + ramp], false, &mut out);
            } else {
                at(&[0.0, width], true, &mut out);
            }
        }
        LfoShape::RandomHold => {
            let ramp = ramp_of(1.0);
            if ramp > 0.0 {
                at(&[0.0, ramp], false, &mut out);
            } else {
                at(&[0.0], true, &mut out);
            }
        }
        LfoShape::Custom => {
            at(&[0.0], true, &mut out);
            let times: Vec<f64> = lfo.custom.iter().map(|p| f64::from(p.time_beats)).collect();
            at(&times, false, &mut out);
        }
    }
    out
}

/// The points of `lfo` for a clip `length_beats` long at `bpm` in bars of
/// `bar_beats`: at least two, from beat 0 to the length, simplified until no
/// point is further than [`MAX_ERROR_PERCENT`] off the exact curve (and at
/// most [`MAX_POINTS`]). Nothing repeats or loops: the length is explicit.
/// Linear in the clip's cycles, so a drag that changes the length every frame
/// can render every frame.
pub(crate) fn render(
    lfo: &LfoGenerator,
    bpm: f32,
    bar_beats: f32,
    length_beats: f32,
) -> Vec<AutomationPoint> {
    let length = f64::from(length_beats.max(HOLD_BEATS * 2.0));
    let wave = Wave::new(lfo, bpm, bar_beats);
    let mut times = breakpoints(&wave, length);
    let dense = ((length / wave.cycle * SAMPLES_PER_CYCLE).ceil() as usize).clamp(2, MAX_SAMPLES);
    times.extend((0..=dense).map(|i| length * i as f64 / dense as f64));
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    // The end takes the value just before it: a cycle starting exactly there
    // would otherwise turn the last stretch into a slide to its first value.
    let samples: Vec<(f64, f32)> = times
        .iter()
        .map(|&t| (t, value_at(&wave, t.min(length - 1e-9), length)))
        .collect();
    let mut tolerance = MAX_ERROR_PERCENT;
    let mut kept = simplify(&samples, tolerance);
    while kept.len() > MAX_POINTS {
        tolerance *= 2.0;
        kept = simplify(&samples, tolerance);
    }
    kept.iter()
        .enumerate()
        .map(|(i, &index)| AutomationPoint {
            id: i as u64 + 1,
            time_beats: samples[index].0 as f32,
            value: samples[index].1,
            tension: 0.0,
        })
        .collect()
}

/// The indices of the samples a straight-line curve needs so every sample lies
/// within `tolerance` of it (always the first and last): from each kept sample
/// the run reaches the furthest sample whose line still passes every sample
/// between within the tolerance. The slopes allowed so far form a cone that
/// only narrows, so a run costs one pass over its samples.
fn simplify(samples: &[(f64, f32)], tolerance: f32) -> Vec<usize> {
    let last = samples.len() - 1;
    let tolerance = f64::from(tolerance);
    let mut kept = vec![0];
    let mut anchor = 0;
    while anchor < last {
        let (ta, va) = (samples[anchor].0, f64::from(samples[anchor].1));
        let (mut low, mut high) = (f64::NEG_INFINITY, f64::INFINITY);
        // The next sample always qualifies: no sample lies between.
        let mut end = anchor + 1;
        for (i, &(t, v)) in samples.iter().enumerate().skip(anchor + 1) {
            let (dt, rise) = (t - ta, f64::from(v) - va);
            if (low..=high).contains(&(rise / dt)) {
                end = i;
            }
            low = low.max((rise - tolerance) / dt);
            high = high.min((rise + tolerance) / dt);
            if low > high {
                break;
            }
        }
        kept.push(end);
        anchor = end;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::evaluate_curve;

    const BPM: f32 = 120.0;
    const BAR: f32 = 4.0;

    fn lfo(shape: LfoShape) -> LfoGenerator {
        LfoGenerator {
            shape,
            ..LfoGenerator::default()
        }
    }

    fn at(points: &[AutomationPoint], t: f32) -> f32 {
        evaluate_curve(points, t).unwrap()
    }

    fn assert_near(got: f32, want: f32, what: &str) {
        assert!((got - want).abs() < 0.6, "{what}: got {got}, wanted {want}");
    }

    #[test]
    fn the_lattice_keeps_its_pinned_values_so_saved_random_curves_do_not_change() {
        let pinned: [(u64, i64, u32); 8] = [
            (0, 0, 0xbf80_0000),
            (0, 1, 0x3f44_4150),
            (0, -1, 0xbf19_35fa),
            (1, 0, 0xbea5_b7a8),
            (42, 7, 0xbeb1_4b30),
            (42, -7, 0x3f79_f48c),
            (0xDEAD_BEEF, 123_456, 0xbc3b_d880),
            (u64::MAX, i64::MIN, 0xbe96_5f58),
        ];
        for (seed, k, bits) in pinned {
            assert_eq!(lattice(seed, k).to_bits(), bits, "lattice({seed}, {k})");
        }
    }

    #[test]
    fn every_shape_renders_a_valid_clip_inside_the_lane() {
        for shape in LfoShape::ALL {
            let points = render(&lfo(shape), BPM, BAR, 16.0);
            assert!(points.len() >= 2, "{shape:?}");
            assert_eq!(points[0].time_beats, 0.0, "{shape:?}");
            assert_eq!(points.last().unwrap().time_beats, 16.0, "{shape:?}");
            assert!(
                points.windows(2).all(|w| w[0].time_beats < w[1].time_beats),
                "{shape:?}: times strictly rise"
            );
            assert!(
                points.iter().all(|p| (0.0..=100.0).contains(&p.value)),
                "{shape:?}"
            );
            let ids: std::collections::HashSet<u64> = points.iter().map(|p| p.id).collect();
            assert_eq!(ids.len(), points.len(), "{shape:?}: ids are unique");
        }
    }

    #[test]
    fn a_sine_swings_around_the_centre_by_half_the_depth() {
        let points = render(&lfo(LfoShape::Sine), BPM, BAR, 8.0);
        assert_near(at(&points, 0.0), 50.0, "start");
        assert_near(at(&points, 1.0), 75.0, "quarter cycle");
        assert_near(at(&points, 2.0), 50.0, "half");
        assert_near(at(&points, 3.0), 25.0, "three quarters");
        assert_near(at(&points, 5.0), 75.0, "the second cycle repeats");
    }

    #[test]
    fn the_wave_repeats_every_cycle() {
        for shape in [
            LfoShape::Sine,
            LfoShape::Triangle,
            LfoShape::SawUp,
            LfoShape::SawDown,
            LfoShape::Square,
            LfoShape::Custom,
        ] {
            let points = render(&lfo(shape), BPM, BAR, 16.0);
            for t in [0.3, 1.1, 2.6, 3.7] {
                assert_near(
                    at(&points, t + 8.0),
                    at(&points, t),
                    &format!("{shape:?} at {t}"),
                );
            }
        }
    }

    #[test]
    fn triangle_and_saws_have_their_textbook_values() {
        let tri = render(&lfo(LfoShape::Triangle), BPM, BAR, 4.0);
        assert_near(at(&tri, 1.0), 75.0, "triangle peak");
        assert_near(at(&tri, 3.0), 25.0, "triangle trough");
        let up = render(&lfo(LfoShape::SawUp), BPM, BAR, 8.0);
        assert_near(at(&up, 0.01), 25.0, "saw up starts at the bottom");
        assert_near(at(&up, 3.99), 75.0, "and ends at the top");
        let down = render(&lfo(LfoShape::SawDown), BPM, BAR, 8.0);
        assert_near(at(&down, 0.01), 75.0, "saw down starts at the top");
        assert_near(at(&down, 3.99), 25.0, "and ends at the bottom");
    }

    #[test]
    fn the_phase_shifts_the_wave_by_that_fraction_of_a_cycle() {
        let shifted = LfoGenerator {
            phase_deg: 90.0,
            ..lfo(LfoShape::Sine)
        };
        let points = render(&shifted, BPM, BAR, 8.0);
        assert_near(at(&points, 0.0), 75.0, "a quarter cycle in already");
        assert_near(
            at(&points, 1.0),
            50.0,
            "a quarter cycle later it crosses the centre",
        );
    }

    #[test]
    fn the_pulse_width_sets_how_long_a_square_is_high() {
        let square = LfoGenerator {
            pulse_width: 25.0,
            ..lfo(LfoShape::Square)
        };
        let points = render(&square, BPM, BAR, 8.0);
        assert_near(at(&points, 0.5), 75.0, "high for the first quarter");
        assert_near(at(&points, 1.5), 25.0, "then low");
        assert_near(at(&points, 3.5), 25.0, "to the end of the cycle");
        assert_near(at(&points, 4.5), 75.0, "and high again");
    }

    #[test]
    fn a_square_edge_is_a_near_vertical_step() {
        let points = render(&lfo(LfoShape::Square), BPM, BAR, 8.0);
        let edge = points
            .windows(2)
            .find(|w| (w[0].value - 75.0).abs() < 0.1 && (w[1].value - 25.0).abs() < 0.1)
            .expect("a falling edge");
        assert!(edge[1].time_beats - edge[0].time_beats <= HOLD_BEATS * 1.01);
    }

    #[test]
    fn smooth_slews_a_squares_edges() {
        let smooth = LfoGenerator {
            smooth: 1.0,
            ..lfo(LfoShape::Square)
        };
        let points = render(&smooth, BPM, BAR, 12.0);
        // The falling edge at beat 6 (the second cycle's half) now takes two beats.
        assert_near(at(&points, 6.0), 75.0, "starts to fall at the edge");
        assert_near(at(&points, 7.0), 50.0, "half-way down a beat later");
        assert_near(at(&points, 8.0), 25.0, "down after the ramp");
    }

    #[test]
    fn steps_quantise_the_wave_to_that_many_levels() {
        let stepped = LfoGenerator {
            steps: 3,
            ..lfo(LfoShape::Triangle)
        };
        let points = render(&stepped, BPM, BAR, 8.0);
        for p in &points {
            let near = [25.0, 50.0, 75.0].iter().any(|l| (p.value - l).abs() < 0.6);
            assert!(near || p.time_beats > 0.0, "{} is not a level", p.value);
        }
        let levels: std::collections::BTreeSet<i32> = points
            .iter()
            .map(|p| (p.value / 25.0).round() as i32)
            .collect();
        assert_eq!(levels, [1, 2, 3].into_iter().collect());
    }

    #[test]
    fn random_hold_holds_one_level_per_cycle() {
        let hold = LfoGenerator {
            rate: LfoRate::Synced(Division(9)),
            ..lfo(LfoShape::RandomHold)
        };
        let points = render(&hold, BPM, BAR, 8.0);
        for step in 0..8 {
            let t = step as f32;
            assert_near(
                at(&points, t + 0.1),
                at(&points, t + 0.9),
                "a step holds its level",
            );
        }
        let distinct: std::collections::BTreeSet<i32> = (0..8)
            .map(|s| (at(&points, s as f32 + 0.5) * 10.0) as i32)
            .collect();
        assert!(distinct.len() > 4, "the levels differ: {distinct:?}");
    }

    #[test]
    fn a_seed_makes_a_random_shape_render_the_same_every_time_and_a_new_seed_differs() {
        for shape in [LfoShape::RandomHold, LfoShape::Perlin] {
            let a = lfo(shape);
            assert_eq!(
                render(&a, BPM, BAR, 16.0),
                render(&a, BPM, BAR, 16.0),
                "{shape:?}"
            );
            let b = LfoGenerator {
                seed: a.seed + 1,
                ..a.clone()
            };
            assert_ne!(
                render(&a, BPM, BAR, 16.0),
                render(&b, BPM, BAR, 16.0),
                "{shape:?}"
            );
        }
    }

    #[test]
    fn perlin_is_continuous_in_value_and_in_slope() {
        let points = render(&lfo(LfoShape::Perlin), BPM, BAR, 32.0);
        let h = 0.002_f32;
        let mut prev_slope: Option<f32> = None;
        let mut t = h;
        while t < 31.0 {
            let slope = (at(&points, t + h) - at(&points, t)) / h;
            assert!(slope.abs() < 80.0, "a jump at {t}: slope {slope}");
            if let Some(p) = prev_slope {
                assert!((slope - p).abs() < 30.0, "a kink at {t}");
            }
            prev_slope = Some(slope);
            t += h;
        }
    }

    #[test]
    fn a_free_rate_is_hz_at_the_project_tempo() {
        // 1 Hz at 120 bpm is two beats per cycle; 0.5 Hz at 60 bpm is two too.
        let fast = LfoGenerator {
            rate: LfoRate::Hz(1.0),
            ..lfo(LfoShape::Sine)
        };
        assert_eq!(fast.cycle_beats(120.0, BAR), 2.0);
        let points = render(&fast, 120.0, BAR, 8.0);
        assert_near(at(&points, 0.5), 75.0, "a quarter of two beats");
        let slow = LfoGenerator {
            rate: LfoRate::Hz(0.5),
            ..lfo(LfoShape::Sine)
        };
        assert_eq!(slow.cycle_beats(60.0, BAR), 2.0);
        assert_eq!(
            render(&fast, 120.0, BAR, 8.0),
            render(&slow, 60.0, BAR, 8.0)
        );
    }

    #[test]
    fn the_divisions_are_the_listed_lengths() {
        let beats: Vec<f64> = (0..19).map(|i| Division(i).beats(BAR)).collect();
        assert_eq!(beats[0], 64.0, "16 bars of 4 beats");
        assert_eq!(beats[4], 4.0, "one bar");
        assert_eq!(beats[9], 1.0, "a quarter");
        assert!((beats[10] - 2.0 / 3.0).abs() < 1e-12, "a triplet quarter");
        assert_eq!(beats[18], 1.0 / 12.0);
        assert_eq!(Division(0).beats(3.0), 48.0, "bars follow the meter");
        assert_eq!(Division::BAR.label(), "1 bar");
    }

    #[test]
    fn fades_ramp_the_depth_with_their_tension() {
        let faded = |tension: f32| LfoGenerator {
            fade_in_beats: 8.0,
            fade_in_tension: tension,
            fade_out_beats: 8.0,
            fade_out_tension: tension,
            shape: LfoShape::SawUp,
            polarity: Polarity::UnipolarUp,
            centre: 0.0,
            depth: 100.0,
            ..LfoGenerator::default()
        };
        // At the middle of the fade-in a saw-up cycle's peak (just before its wrap) is
        // the depth at that moment.
        let peak = |l: &LfoGenerator, t: f32| at(&render(l, BPM, BAR, 24.0), t);
        assert_near(
            peak(&faded(0.0), 3.99),
            50.0 * 0.99,
            "linear: half way in, half the depth",
        );
        assert!(
            peak(&faded(-1.0), 3.99) < 20.0,
            "negative tension holds low first"
        );
        assert!(
            peak(&faded(1.0), 3.99) > 80.0,
            "positive tension rises early"
        );
        assert_near(peak(&faded(0.0), 11.99), 100.0, "flat between the fades");
        assert_near(peak(&faded(0.0), 19.99), 50.0, "the fade-out mirrors it");
        let silent = render(&faded(0.0), BPM, BAR, 24.0);
        assert_near(at(&silent, 0.0), 0.0, "no depth at the very start");
        assert_near(at(&silent, 24.0), 0.0, "nor at the very end");
    }

    #[test]
    fn the_envelope_is_what_the_wave_swings_inside_and_follows_the_fades() {
        let l = LfoGenerator {
            fade_in_beats: 8.0,
            fade_out_beats: 8.0,
            ..lfo(LfoShape::Sine)
        };
        assert_eq!(
            envelope(&l, 0.0, 24.0),
            (50.0, 50.0),
            "no depth at the start"
        );
        let (top, bottom) = envelope(&l, 4.0, 24.0);
        assert!((top - 62.5).abs() < 1e-3 && (bottom - 37.5).abs() < 1e-3);
        assert_eq!(envelope(&l, 12.0, 24.0), (75.0, 25.0));
        assert_eq!(envelope(&l, 24.0, 24.0), (50.0, 50.0));
        let up = LfoGenerator {
            polarity: Polarity::UnipolarUp,
            centre: 10.0,
            depth: 30.0,
            ..lfo(LfoShape::Sine)
        };
        assert_eq!(envelope(&up, 1.0, 8.0), (40.0, 10.0));
        let down = LfoGenerator {
            polarity: Polarity::UnipolarDown,
            centre: 90.0,
            ..up
        };
        assert_eq!(envelope(&down, 1.0, 8.0), (90.0, 60.0));
        // The wave never leaves it.
        let points = render(&l, BPM, BAR, 24.0);
        for p in &points {
            let (top, bottom) = envelope(&l, p.time_beats, 24.0);
            assert!(p.value <= top + 0.6 && p.value >= bottom - 0.6, "{p:?}");
        }
    }

    #[test]
    fn unipolar_up_and_down_use_the_centre_as_floor_and_ceiling() {
        let up = LfoGenerator {
            polarity: Polarity::UnipolarUp,
            centre: 20.0,
            depth: 40.0,
            ..lfo(LfoShape::Sine)
        };
        let points = render(&up, BPM, BAR, 4.0);
        assert_near(at(&points, 1.0), 60.0, "up: the centre plus the depth");
        assert_near(at(&points, 3.0), 20.0, "up: never below the centre");
        let down = LfoGenerator {
            polarity: Polarity::UnipolarDown,
            centre: 80.0,
            ..up
        };
        let points = render(&down, BPM, BAR, 4.0);
        assert_near(at(&points, 1.0), 40.0, "down: the centre minus the depth");
        assert_near(at(&points, 3.0), 80.0, "down: never above the centre");
    }

    #[test]
    fn the_output_is_clamped_to_the_lane() {
        let wide = LfoGenerator {
            centre: 95.0,
            depth: 100.0,
            ..lfo(LfoShape::Sine)
        };
        let points = render(&wide, BPM, BAR, 8.0);
        assert!(points.iter().all(|p| p.value <= 100.0 && p.value >= 0.0));
        assert_near(at(&points, 1.0), 100.0, "the peak is cut at the top");
    }

    #[test]
    fn a_custom_curve_is_one_cycle_of_the_drawn_shape() {
        let custom = lfo(LfoShape::Custom);
        let points = render(&custom, BPM, BAR, 8.0);
        // The default curve rises to the top at a quarter, falls to the bottom at three quarters.
        assert_near(at(&points, 1.0), 75.0, "the drawn peak");
        assert_near(at(&points, 3.0), 25.0, "the drawn trough");
        assert_near(at(&points, 5.0), 75.0, "repeated");
    }

    #[test]
    fn a_very_fast_long_render_stays_under_the_point_cap() {
        let fast = LfoGenerator {
            rate: LfoRate::Synced(Division(18)),
            ..lfo(LfoShape::Square)
        };
        let points = render(&fast, BPM, BAR, 256.0);
        assert!(points.len() <= MAX_POINTS, "{} points", points.len());
        assert!(points.len() > 100);
        assert_eq!(points.last().unwrap().time_beats, 256.0);
    }

    /// The largest gap between `lfo`'s render and its exact wave away from the
    /// jumps (where the render's hold step lies between two fine samples).
    fn worst_error(l: &LfoGenerator, length: f32) -> f32 {
        let points = render(l, BPM, BAR, length);
        let wave = Wave::new(l, BPM, BAR);
        let n = 20_000;
        (0..n)
            .map(|i| f64::from(length) * f64::from(i) / f64::from(n))
            .filter(|&t| {
                let near_jump = |dt: f64| {
                    (value_at(&wave, t + dt, f64::from(length))
                        - value_at(&wave, t, f64::from(length)))
                    .abs()
                        > 5.0
                };
                !near_jump(0.01) && !near_jump(-0.01)
            })
            .map(|t| (value_at(&wave, t, f64::from(length)) - at(&points, t as f32)).abs())
            .fold(0.0, f32::max)
    }

    /// A fast LFO over a long clip keeps its shape: cutting every render to 4096
    /// points left a 1/32T sine over 16 bars 5 % of the lane off.
    #[test]
    fn a_fast_long_render_stays_within_the_tolerance() {
        for (division, length) in [(15, 128.0), (18, 64.0)] {
            let fast = LfoGenerator {
                rate: LfoRate::Synced(Division(division)),
                ..lfo(LfoShape::Sine)
            };
            let error = worst_error(&fast, length);
            assert!(
                error <= 2.0 * MAX_ERROR_PERCENT,
                "division {division} over {length} beats: {error} % off"
            );
        }
    }

    #[test]
    fn every_shape_stays_within_the_tolerance() {
        for shape in LfoShape::ALL {
            let error = worst_error(&lfo(shape), 32.0);
            assert!(error <= 2.0 * MAX_ERROR_PERCENT, "{shape:?}: {error} % off");
        }
    }

    /// A flat stretch is one segment however many samples it covers.
    #[test]
    fn a_flat_render_is_two_points() {
        let flat = LfoGenerator {
            depth: 0.0,
            ..lfo(LfoShape::Sine)
        };
        assert_eq!(render(&flat, BPM, BAR, 512.0).len(), 2);
    }

    /// The render's cost for the dense cases a resize drag re-renders every frame.
    /// `cargo test --release bench_lfo_render -- --ignored --nocapture`; 2026-10-25,
    /// balanced profile: 1/32T sine over 16 bars 1.5 ms (45-110 ms before the cone
    /// simplifier), 20 Hz sine over 128 bars 8 ms (0.9-2 s).
    #[test]
    #[ignore]
    fn bench_lfo_render() {
        let cases = [
            ("sine 1 bar, 4 bars", lfo(LfoShape::Sine), 16.0),
            (
                "sine 1/32T, 16 bars",
                LfoGenerator {
                    rate: LfoRate::Synced(Division(18)),
                    ..lfo(LfoShape::Sine)
                },
                64.0,
            ),
            (
                "square 1/32T, 64 bars",
                LfoGenerator {
                    rate: LfoRate::Synced(Division(18)),
                    ..lfo(LfoShape::Square)
                },
                256.0,
            ),
            (
                "sine 20 Hz, 128 bars",
                LfoGenerator {
                    rate: LfoRate::Hz(20.0),
                    ..lfo(LfoShape::Sine)
                },
                512.0,
            ),
        ];
        for (name, l, length) in cases {
            let start = std::time::Instant::now();
            let mut points = 0;
            for _ in 0..5 {
                points = render(&l, BPM, BAR, length).len();
            }
            println!(
                "{name}: {:?} a render, {points} points",
                start.elapsed() / 5
            );
        }
    }

    #[test]
    fn a_smooth_shape_needs_few_points() {
        let points = render(&lfo(LfoShape::Sine), BPM, BAR, 16.0);
        assert!(
            points.len() < 200,
            "{} points for 4 sine cycles",
            points.len()
        );
    }

    #[test]
    fn the_minimal_length_is_the_two_fades_rounded_up_to_bars() {
        let mut l = lfo(LfoShape::Sine);
        assert_eq!(l.minimal_length_beats(BAR), 0.0);
        l.fade_in_beats = 8.0;
        l.fade_out_beats = 8.0;
        assert_eq!(l.minimal_length_beats(BAR), 16.0);
        l.fade_in_beats = 5.0;
        assert_eq!(l.minimal_length_beats(BAR), 16.0, "13 beats is four bars");
        assert_eq!(l.minimal_length_beats(3.0), 15.0, "bars follow the meter");
    }

    #[test]
    fn the_hash_key_changes_with_any_parameter() {
        let base = LfoGenerator::default();
        let changed = [
            LfoGenerator {
                depth: 51.0,
                ..base.clone()
            },
            LfoGenerator {
                seed: 1,
                ..base.clone()
            },
            LfoGenerator {
                shape: LfoShape::Perlin,
                ..base.clone()
            },
            LfoGenerator {
                rate: LfoRate::Hz(1.0),
                ..base.clone()
            },
            LfoGenerator {
                fade_in_tension: 0.2,
                ..base.clone()
            },
        ];
        for c in changed {
            assert_ne!(c.hash_key(), base.hash_key());
        }
        assert_eq!(base.hash_key(), base.clone().hash_key());
    }
}
