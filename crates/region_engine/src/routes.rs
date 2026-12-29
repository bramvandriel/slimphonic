//! Routes: what a controller or a value of the note moves in a voice, as
//! sfizz's modulation matrix adds it up. A voice reads its routes at its birth
//! and then at the start of a cell, when a source of one has moved.

use std::sync::Arc;

use crate::region::{BEND, PRESSURE};

/// 128 values over a source's 0 to 1, linear between them.
pub type Curve = [f32; 128];

/// The first and the number of the controllers a voice keeps for itself:
/// velocity, release velocity, key (0 to 1), another key held, random (0 to 1
/// and -1 to 1), alternate, then at 140 the keys from the note before.
pub(crate) const NOTE_FIRST: u16 = 131;
pub(crate) const NOTE_SOURCES: usize = 11;
/// Routes of one region that glide; the rest of them jump.
pub(crate) const SMOOTHED: usize = 8;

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
}

/// One modulation of a region.
#[derive(Clone, Debug)]
pub struct Route {
    /// A controller, below [`CONTROLLERS`](crate::CONTROLLERS).
    pub source: u16,
    /// `None` is the source as it is. The bend wheel, the pressure and the
    /// values that run below 0 take none, as in sfizz.
    pub curve: Option<Arc<Curve>>,
    /// A second source and its curve, multiplied with the first.
    pub also: Option<(u16, Option<Arc<Curve>>)>,
    pub to: Target,
    pub amount: f32,
    /// What the amount moves in, 0 for no steps.
    pub step: f32,
    /// The time constant of a glide to a new value, seconds.
    pub smooth: f32,
}

impl Route {
    pub fn new(source: u16, to: Target, amount: f32) -> Self {
        Route {
            source,
            curve: None,
            also: None,
            to,
            amount,
            step: 0.0,
            smooth: 0.0,
        }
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
    /// Whether a source of `route` changed after `seen`.
    pub fn moved_since(&self, route: &Route, seen: u64) -> bool {
        let moved = |n: u16| self.moved[n as usize] > seen;
        moved(route.source) || route.also.as_ref().is_some_and(|(n, _)| moved(*n))
    }
}

/// What a voice's routes add up to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sums {
    pub gain_db: f32,
    pub amplitude: f32,
    pub pan: f32,
    pub width: f32,
    pub position: f32,
    pub cents: f32,
    pub offset: f32,
    pub delay: f32,
    /// Delay, attack, hold, decay, sustain, release.
    pub eg: [f32; 6],
}

/// A voice's own side of its routes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sources {
    pub note: [f32; NOTE_SOURCES],
    /// Where each gliding route stands.
    glide: [f32; SMOOTHED],
    /// The stamp of the controllers as last read.
    pub seen: u64,
    /// No glide is under way.
    pub settled: bool,
}

impl Sources {
    pub fn new(note: [f32; NOTE_SOURCES]) -> Self {
        Sources {
            note,
            glide: [0.0; SMOOTHED],
            seen: 0,
            settled: true,
        }
    }

    fn value(&self, live: Live, number: u16, curve: &Option<Arc<Curve>>) -> f32 {
        let own = number
            .checked_sub(NOTE_FIRST)
            .and_then(|i| self.note.get(usize::from(i)));
        let x = *own.unwrap_or(&live.values[number as usize]);
        match (number, curve) {
            (BEND | PRESSURE | 136 | 140 | 141, _) | (_, None) => x,
            (_, Some(table)) => lookup(table, x),
        }
    }

    /// Reads every route. `glide` is the seconds since the last read; `None`
    /// at birth, where each route stands at its value.
    pub fn read(&mut self, routes: &[Route], live: Live, glide: Option<f32>) -> Sums {
        let mut sums = Sums {
            gain_db: 0.0,
            amplitude: 1.0,
            pan: 0.0,
            width: 0.0,
            position: 0.0,
            cents: 0.0,
            offset: 0.0,
            delay: 0.0,
            eg: [0.0; 6],
        };
        self.seen = live.stamp;
        self.settled = true;
        let mut smoothed = 0;
        for route in routes {
            let mut x = self.value(live, route.source, &route.curve);
            if let Some((number, curve)) = &route.also {
                x *= self.value(live, *number, curve);
            }
            let (mut v, size) = match route.to {
                Target::Bend(down) => (
                    if x < 0.0 { -x * down } else { x * route.amount },
                    route.amount.abs() + down.abs(),
                ),
                _ => (x * route.amount, route.amount.abs()),
            };
            if route.step > 0.0 {
                v = (v / route.step).trunc() * route.step;
            }
            if route.smooth > 0.0 && smoothed < SMOOTHED {
                let at = &mut self.glide[smoothed];
                smoothed += 1;
                if let Some(secs) = glide {
                    *at += (v - *at) * (1.0 - (-secs / route.smooth).exp());
                    if (v - *at).abs() > 1e-4 * size {
                        v = *at;
                        self.settled = false;
                    }
                }
                *at = v;
            }
            match route.to {
                Target::Gain => sums.gain_db += v,
                Target::Amplitude => sums.amplitude *= v,
                Target::Pan => sums.pan += v,
                Target::Width => sums.width += v,
                Target::Position => sums.position += v,
                Target::Pitch | Target::Bend(_) => sums.cents += v,
                Target::Offset => sums.offset += v,
                Target::Delay => sums.delay += v,
                Target::EgDelay => sums.eg[0] += v,
                Target::EgAttack => sums.eg[1] += v,
                Target::EgHold => sums.eg[2] += v,
                Target::EgDecay => sums.eg[3] += v,
                Target::EgSustain => sums.eg[4] += v,
                Target::EgRelease => sums.eg[5] += v,
            }
        }
        sums
    }
}
