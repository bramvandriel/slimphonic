//! The damper and the sustain pedal.
//!
//! A released note falls on, at a T60 (seconds to -60 dB) that depends on the pedal `p` (CC64,
//! 0..1): `T60 = damper^(1-p) * natural^p`, `damper` the key's own (`damper_t60`), `natural`
//! the note's decay at that moment. In rates (nepers per frame, the inverse of T60) that is the
//! same geometric mean, and the note's gain is its decay times a release factor `x` that falls
//! by the part of the total rate the decay does not already supply. A pedal event recomputes
//! the factor of every released voice; `PedalLane` coalesces a dense CC lane so that costs a
//! bounded number of recomputes per block.

use crate::frame_queue::{FrameQueue, Overflow};
use crate::grid::GRID;
use crate::manifest::SetKind;

/// The T60 of the lowest damped key (A0) and of the highest (F6), in seconds; between them it
/// moves geometrically with the key, above F6 there is no damper (F6's acts at half strength,
/// `damper_strength`).
pub const T60_LOWEST_S: f64 = 0.9;
pub const T60_HIGHEST_S: f64 = 0.22;
pub const LOWEST_KEY: u8 = 21;
/// The highest key with any damper (F6): the one above E6's full dampers, a half damper.
pub const HIGHEST_DAMPED_KEY: u8 = 89;
/// The strength of F6's half damper.
const HALF_DAMPER: f64 = 0.5;
/// A decay slower than this (T60 of a minute) is taken as that: the geometric mean of a
/// damper and a note that does not decay needs a finite natural rate.
const SLOWEST_NATURAL_T60_S: f64 = 60.0;
/// Nepers over 60 dB (a factor of 1000).
const NEPERS_60_DB: f64 = 6.907_755_278_982_137;

/// A harpsichord's dampers (quick, so they do not cover the release sound): F1 to F6, the end
/// values beyond, on every key.
const HARPSICHORD_LOWEST_KEY: u8 = 29;
const HARPSICHORD_T60_LOWEST_S: f64 = 0.5;
const HARPSICHORD_T60_HIGHEST_S: f64 = 0.13;

/// The damper's T60 for `key`, `None` where `kind` has no damper (a grand above F6).
pub(crate) fn damper_t60(kind: SetKind, key: u8) -> Option<f64> {
    let (lowest_key, slowest, fastest) = match kind {
        SetKind::Harpsichord => (
            HARPSICHORD_LOWEST_KEY,
            HARPSICHORD_T60_LOWEST_S,
            HARPSICHORD_T60_HIGHEST_S,
        ),
        _ => (LOWEST_KEY, T60_LOWEST_S, T60_HIGHEST_S),
    };
    (damper_strength(kind, key) > 0.0).then(|| {
        let t =
            (f64::from(key) - f64::from(lowest_key)) / f64::from(HIGHEST_DAMPED_KEY - lowest_key);
        slowest * (fastest / slowest).powf(t.clamp(0.0, 1.0))
    })
}

/// How much of the damper acts on `key`: 1 up to E6, 0.5 on F6, 0 above. The source instrument
/// (a Yamaha C5) has full dampers up to E6, a half damper on F6 and none from F#6 up. A half
/// damper falls at the geometric mean of the damped and the natural T60, as a half pedal does.
/// A harpsichord has a full damper on every key.
pub(crate) fn damper_strength(kind: SetKind, key: u8) -> f64 {
    match key {
        _ if kind == SetKind::Harpsichord => 1.0,
        ..HIGHEST_DAMPED_KEY => 1.0,
        HIGHEST_DAMPED_KEY => HALF_DAMPER,
        _ => 0.0,
    }
}

/// The damper's fall for `key` in nepers per frame at `host_rate`; 0 where there is none.
pub(crate) fn damper_rate(kind: SetKind, key: u8, host_rate: f64) -> f64 {
    damper_t60(kind, key).map_or(0.0, |t60| NEPERS_60_DB / (t60 * host_rate))
}

/// A voice's release factor.
#[derive(Clone, Copy, Debug)]
pub struct Damping {
    damper: f64,
    strength: f64,
    pedal: f32,
    released: bool,
    x: f64,
    step: f64,
}

impl Damping {
    pub(crate) fn new(damper: f64, strength: f64, pedal: f32) -> Self {
        Self {
            damper,
            strength,
            pedal,
            released: false,
            x: 1.0,
            step: 1.0,
        }
    }

    pub(crate) fn is_released(&self) -> bool {
        self.released
    }

    /// The factor for this frame; then one frame on.
    #[inline]
    pub(crate) fn advance(&mut self) -> f64 {
        let x = self.x;
        self.x *= self.step;
        x
    }

    /// The key came up; `natural` is the decay's own rate now (nepers per frame, 0 if none).
    pub(crate) fn release(&mut self, natural: f64, host_rate: f64) {
        self.released = true;
        self.recompute(natural, host_rate);
    }

    /// The pedal moved; a released voice re-derives its fall.
    pub(crate) fn set_pedal(&mut self, pedal: f32, natural: f64, host_rate: f64) {
        self.pedal = pedal;
        if self.released {
            self.recompute(natural, host_rate);
        }
    }

    fn recompute(&mut self, natural: f64, host_rate: f64) {
        if self.strength <= 0.0 {
            self.step = 1.0;
            return;
        }
        let slowest = NEPERS_60_DB / (SLOWEST_NATURAL_T60_S * host_rate);
        // A part-strength damper acts as a pedal already that far down.
        let p = 1.0 - self.strength * (1.0 - f64::from(self.pedal));
        let total = self.damper.powf(1.0 - p) * natural.max(slowest).powf(p);
        self.step = (-(total - natural).max(0.0)).exp();
    }
}

/// Events the lane holds before a full one folds the newest into the last.
const LANE_CAPACITY: usize = 512;

/// The pedal events of the coming frames, coalesced, in order: the pedal is applied at most
/// once per `GRID` frames, the first change in a window landing on its own frame, the later
/// ones folding into the window's last value, applied at its end. Frames are absolute (frames
/// rendered so far plus the offset in the next block), so cutting blocks elsewhere changes
/// nothing.
pub struct PedalLane {
    events: FrameQueue<f32, LANE_CAPACITY>,
    window_end: u64,
    pending: Option<f32>,
}

impl PedalLane {
    pub(crate) fn new() -> Self {
        Self {
            events: FrameQueue::new(Overflow::Fold),
            window_end: 0,
            pending: None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.events.clear();
        self.window_end = 0;
        self.pending = None;
    }

    /// Applies the folded value when its window has ended by `frame`.
    fn close_window(&mut self, frame: u64) {
        while frame >= self.window_end {
            match self.pending.take() {
                Some(v) => {
                    self.events.push(self.window_end, v);
                    self.window_end += GRID;
                }
                None => break,
            }
        }
    }

    /// A pedal value at absolute `frame` (not before the last one given).
    pub(crate) fn push(&mut self, frame: u64, value: f32) {
        self.close_window(frame);
        if frame >= self.window_end {
            self.events.push(frame, value);
            self.window_end = frame + GRID;
        } else {
            self.pending = Some(value);
        }
    }

    /// Makes every event due before `end` visible to `pop_before`.
    pub(crate) fn close_until(&mut self, end: u64) {
        if end > 0 {
            self.close_window(end - 1);
        }
    }

    /// The frame of the next event waiting (after `close_until`), if any.
    pub(crate) fn next_frame(&self) -> Option<u64> {
        self.events.next_frame()
    }

    /// The next event before `end`, removed.
    pub(crate) fn pop_before(&mut self, end: u64) -> Option<(u64, f32)> {
        self.events.pop_before(end)
    }
}

impl Default for PedalLane {
    fn default() -> Self {
        Self::new()
    }
}
