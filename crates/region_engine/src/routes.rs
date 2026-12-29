//! Routes: what a controller, a value of the note or an LFO moves in a voice,
//! as sfizz's modulation matrix adds it up. A voice reads its routes at its
//! birth and then at the start of a cell: the LFOs' in every cell, the others
//! when a source of one has moved.

use std::sync::Arc;

use crate::lfo::MAX_LFOS;
use crate::region::{BEND, PRESSURE};

/// 128 values over a source's 0 to 1, linear between them.
pub type Curve = [f32; 128];

/// The first and the number of the controllers sfizz has for a note's own
/// values: velocity, release velocity, key (0 to 1), another key held, random
/// (0 to 1 and -1 to 1), alternate, then at 140 the keys from the note before.
pub(crate) const NOTE_FIRST: u16 = crate::VELOCITY_CC;
pub(crate) const NOTE_SOURCES: usize = 11;
/// Routes of one region that glide; the rest of them jump.
pub(crate) const SMOOTHED: usize = 8;

/// What moves a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A controller, below [`CONTROLLERS`](crate::CONTROLLERS).
    Cc(u16),
    /// One of the note's own values, counted from controller 131.
    Note(u8),
    /// The LFO of this place in `Region::lfos`; the route's amount is its
    /// depth.
    Lfo(u8),
    /// The envelope of this place in `Region::mod_egs`, likewise.
    Eg(u8),
}

/// A controller's number, as SFZ writes a source.
impl From<u16> for Source {
    fn from(number: u16) -> Self {
        match number.checked_sub(NOTE_FIRST) {
            Some(i) if usize::from(i) < NOTE_SOURCES => Source::Note(i as u8),
            _ => Source::Cc(number),
        }
    }
}

/// What a route moves, and the unit of its amount.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// dB, added.
    Gain,
    /// A gain factor, multiplied: 1 is `amplitude_onccN=100`.
    Amplitude,
    /// -1 to 1, added, as [`Amp`](crate::Amp) has them.
    Pan,
    Width,
    Position,
    /// Cents, added.
    Pitch,
    /// The bend wheel on the pitch: the amount is the cents at its top, this
    /// the cents at its bottom.
    Bend(f32),
    /// Frames, added to where the voice starts.
    Offset,
    /// Seconds, added to the region's delay.
    Delay,
    /// The envelope's times in seconds and its sustain as 0 to 1, added at
    /// the voice's birth, and after it with `Eg::dynamic`.
    EgDelay,
    EgAttack,
    EgHold,
    EgDecay,
    EgSustain,
    EgRelease,
    /// Cents and dB, added to the filter of this place in `Region::filters`.
    Cutoff(u8),
    Resonance(u8),
    /// Hz, added to the rate of the LFO of this place.
    LfoRate(u8),
    /// dB, Hz and octaves, added to the band of this place in `Region::eq`.
    EqGain(u8),
    EqFreq(u8),
    EqBw(u8),
    /// Seconds, seconds and periods, added at the voice's birth to the LFO of
    /// this place.
    LfoDelay(u8),
    LfoFade(u8),
    LfoPhase(u8),
    /// Added at the voice's birth to a stage of an envelope of
    /// `Region::mod_egs`, the stages counted as `EgDelay` to `EgRelease`.
    ModEg(u8, u8),
    /// Added at the voice's birth to `Amp::velocity_tracking`.
    Veltrack,
}

/// The places of the destinations there are one of, and of the two filters'.
const SINGLE: usize = 14;
const CUTOFF: usize = SINGLE;
const RESONANCE: usize = CUTOFF + 2;
const LFO_RATE: usize = RESONANCE + 2;
const EQ_GAIN: usize = LFO_RATE + MAX_LFOS;
const EQ_FREQ: usize = EQ_GAIN + 3;
const EQ_BW: usize = EQ_FREQ + 3;
/// What is read at a voice's birth only is summed on its own ([`Sources::sum`]).
const UNSUMMED: usize = EQ_BW + 3;
const DESTINATIONS: usize = UNSUMMED + 1;

impl Target {
    /// Its place in [`Sums`].
    fn slot(self) -> usize {
        match self {
            Target::Gain => 0,
            Target::Amplitude => 1,
            Target::Pan => 2,
            Target::Width => 3,
            Target::Position => 4,
            Target::Pitch | Target::Bend(_) => 5,
            Target::Offset => 6,
            Target::Delay => 7,
            Target::EgDelay => 8,
            Target::EgAttack => 9,
            Target::EgHold => 10,
            Target::EgDecay => 11,
            Target::EgSustain => 12,
            Target::EgRelease => 13,
            // `Bank::new` has checked the places.
            Target::Cutoff(i) => CUTOFF + usize::from(i),
            Target::Resonance(i) => RESONANCE + usize::from(i),
            Target::LfoRate(i) => LFO_RATE + usize::from(i),
            Target::EqGain(i) => EQ_GAIN + usize::from(i),
            Target::EqFreq(i) => EQ_FREQ + usize::from(i),
            Target::EqBw(i) => EQ_BW + usize::from(i),
            Target::LfoDelay(_)
            | Target::LfoFade(_)
            | Target::LfoPhase(_)
            | Target::ModEg(..)
            | Target::Veltrack => UNSUMMED,
        }
    }
}

/// One modulation of a region.
#[derive(Clone, Debug)]
pub struct Route {
    pub source: Source,
    /// `None` is the source as it is. The bend wheel, the pressure and the
    /// values that run below 0 take none, as in sfizz.
    pub curve: Option<Arc<Curve>>,
    /// A second source and its curve, multiplied with the first.
    pub also: Option<(Source, Option<Arc<Curve>>)>,
    pub to: Target,
    pub amount: f32,
    /// What the amount moves in, 0 for no steps.
    pub step: f32,
    /// The time constant of the first source's glide to a new value, seconds.
    pub smooth: f32,
}

impl Route {
    /// From the controller `number`.
    pub fn new(number: u16, to: Target, amount: f32) -> Self {
        Route {
            source: number.into(),
            curve: None,
            also: None,
            to,
            amount,
            step: 0.0,
            smooth: 0.0,
        }
    }

    /// From what moves by itself, read in every cell.
    fn by_itself(&self) -> bool {
        matches!(self.source, Source::Lfo(_) | Source::Eg(_))
    }
}

/// `table` at `x` of 0 to 1.
pub(crate) fn lookup(table: &Curve, x: f32) -> f32 {
    let at = x.clamp(0.0, 1.0) * 127.0;
    let i = (at as usize).min(126);
    table[i] + (table[i + 1] - table[i]) * (at - i as f32)
}

/// sfizz's built-in curves: 0 linear, 1 bipolar, 2 inverted, 3 bipolar
/// inverted, 4 squared, 5 square root, 6 square root inverted; linear past them.
pub fn builtin_curve(index: u32) -> Curve {
    std::array::from_fn(|i| {
        let x = i as f32 / 127.0;
        match index {
            1 => 2.0 * x - 1.0,
            2 => 1.0 - x,
            3 => 1.0 - 2.0 * x,
            4 => x * x,
            5 => x.sqrt(),
            6 => (1.0 - x).sqrt(),
            _ => x,
        }
    })
}

/// The controllers as they are now.
#[derive(Clone, Copy)]
pub(crate) struct Live<'a> {
    pub values: &'a [f32],
    /// Per controller, the `stamp` of its last change.
    pub moved: &'a [u64],
    /// Rises with every change.
    pub stamp: u64,
}

impl Live<'_> {
    /// Whether a controller of `route` changed after `seen`.
    pub fn moved_since(&self, route: &Route, seen: u64) -> bool {
        let moved = |source| match source {
            Source::Cc(n) => self.moved[usize::from(n)] > seen,
            Source::Note(_) | Source::Lfo(_) | Source::Eg(_) => false,
        };
        moved(route.source) || route.also.as_ref().is_some_and(|a| moved(a.0))
    }
}

/// What a voice's routes add up to, by [`Target`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sums([f32; DESTINATIONS]);

impl Sums {
    fn new() -> Self {
        let mut sums = Sums([0.0; DESTINATIONS]);
        sums.0[Target::Amplitude.slot()] = 1.0;
        sums
    }

    pub fn get(&self, to: Target) -> f32 {
        self.0[to.slot()]
    }

    fn add(&mut self, to: Target, v: f32) {
        let sum = &mut self.0[to.slot()];
        if to == Target::Amplitude {
            *sum *= v;
        } else {
            *sum += v;
        }
    }

    /// Delay, attack, hold, decay, sustain, release.
    pub fn eg(&self) -> [f32; 6] {
        std::array::from_fn(|i| self.0[Target::EgDelay.slot() + i])
    }

    /// Gain, amplitude, pan, width, position and pitch: what places a voice.
    pub fn place(&self) -> [f32; 6] {
        std::array::from_fn(|i| self.0[i])
    }

    /// The gain, frequency and bandwidth added to EQ band `i`.
    pub fn eq(&self, i: usize) -> [f32; 3] {
        [EQ_GAIN, EQ_FREQ, EQ_BW].map(|first| self.0[first + i])
    }

    pub fn lfo_rates(&self) -> [f32; MAX_LFOS] {
        std::array::from_fn(|i| self.get(Target::LfoRate(i as u8)))
    }
}

/// A voice's own side of its routes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sources {
    pub note: [f32; NOTE_SOURCES],
    /// Where the voice's LFOs, then its two envelopes, stand, as the voice
    /// sets them.
    pub moving: [f32; MAX_LFOS + 2],
    /// The sum of all routes but theirs, as last read.
    steady: Sums,
    /// Where each gliding route stands, and how far a cell takes it.
    glide: [f32; SMOOTHED],
    factor: [f32; SMOOTHED],
    /// The stamp of the controllers as last read.
    pub seen: u64,
    /// No glide is under way.
    pub settled: bool,
}

impl Sources {
    pub fn new(note: [f32; NOTE_SOURCES]) -> Self {
        Sources {
            note,
            moving: [0.0; MAX_LFOS + 2],
            steady: Sums::new(),
            glide: [0.0; SMOOTHED],
            factor: [0.0; SMOOTHED],
            seen: 0,
            settled: true,
        }
    }

    fn value(&self, live: Live, source: Source, curve: &Option<Arc<Curve>>) -> f32 {
        let (x, as_it_is) = match source {
            Source::Cc(n) => (live.values[usize::from(n)], matches!(n, BEND | PRESSURE)),
            // Bipolar random and the keys from the note before.
            Source::Note(i) => (self.note[usize::from(i)], matches!(i, 5 | 9 | 10)),
            Source::Lfo(i) => (self.moving[usize::from(i)], true),
            Source::Eg(i) => (self.moving[MAX_LFOS + usize::from(i)], true),
        };
        match curve {
            Some(table) if !as_it_is => lookup(table, x),
            _ => x,
        }
    }

    /// Reads every route but the LFOs'. At a voice's birth `cell` is the
    /// seconds between the reads to come and each route stands at its value;
    /// after it `None`, and a glide goes one cell on.
    pub fn read(&mut self, routes: &[Route], live: Live, cell: Option<f32>) {
        let mut sums = Sums::new();
        self.seen = live.stamp;
        self.settled = true;
        let mut smoothed = 0;
        for route in routes.iter().filter(|r| !r.by_itself()) {
            let x = self.value(live, route.source, &route.curve);
            let (mut v, size) = match route.to {
                Target::Bend(down) => (
                    if x < 0.0 { -x * down } else { x * route.amount },
                    route.amount.abs() + down.abs(),
                ),
                _ => (x * route.amount, route.amount.abs()),
            };
            if route.step > 0.0 {
                // A value on a step, but for rounding, is that step.
                v = (v / route.step + 1e-4f32.copysign(v)).trunc() * route.step;
            }
            if route.smooth > 0.0 && smoothed < SMOOTHED {
                let at = &mut self.glide[smoothed];
                let factor = &mut self.factor[smoothed];
                smoothed += 1;
                if let Some(secs) = cell {
                    *factor = 1.0 - (-secs / route.smooth).exp();
                } else {
                    *at += (v - *at) * *factor;
                    if (v - *at).abs() > 1e-4 * size {
                        v = *at;
                        self.settled = false;
                    }
                }
                *at = v;
            }
            if let Some((source, curve)) = &route.also {
                v *= self.value(live, *source, curve);
            }
            sums.add(route.to, v);
        }
        self.steady = sums;
    }

    /// A route as it stands, without step or glide.
    fn now(&self, live: Live, route: &Route) -> f32 {
        let mut v = self.value(live, route.source, &route.curve) * route.amount;
        if let Some((source, curve)) = &route.also {
            v *= self.value(live, *source, curve);
        }
        v
    }

    /// What the routes onto `to` add up to, for a target read at a voice's
    /// birth only.
    pub fn sum(&self, routes: &[Route], live: Live, to: Target) -> f32 {
        let onto = routes.iter().filter(|r| r.to == to);
        onto.map(|r| self.now(live, r)).sum()
    }

    /// The last read's sum with the routes of the LFOs and envelopes, at
    /// their values now.
    pub fn with_moving(&self, routes: &[Route], live: Live) -> Sums {
        let mut sums = self.steady;
        for route in routes.iter().filter(|r| r.by_itself()) {
            sums.add(route.to, self.now(live, route));
        }
        sums
    }
}
