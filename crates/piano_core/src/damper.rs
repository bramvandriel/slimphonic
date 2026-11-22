//! The damper and the sustain pedal.
//!
//! A released note falls on, at a T60 (seconds to -60 dB) that depends on the pedal `p` (CC64,
//! 0..1): `T60 = damper^(1-p) * natural^p`, `damper` the key's own (`damper_t60`), `natural`
//! the note's decay at that moment. In rates (nepers per frame, the inverse of T60) that is the
//! same geometric mean, and the note's gain is its decay times a release factor `x` that falls
//! by the part of the total rate the decay does not already supply. A pedal event recomputes
//! the factor of every released voice; `PedalLane` coalesces a dense CC lane so that costs a
//! bounded number of recomputes per block.

/// The T60 of the lowest damped key (A0) and of the highest (F6), in seconds; between them it
/// moves geometrically with the key, above F6 there is no damper.
pub const T60_LOWEST_S: f64 = 0.4;
pub const T60_HIGHEST_S: f64 = 0.1;
pub const LOWEST_KEY: u8 = 21;
pub const HIGHEST_DAMPED_KEY: u8 = 89;
/// A decay slower than this (T60 of a minute) is taken as that: the geometric mean of a
/// damper and a note that does not decay needs a finite natural rate.
const SLOWEST_NATURAL_T60_S: f64 = 60.0;
/// Nepers over 60 dB (a factor of 1000).
const NEPERS_60_DB: f64 = 6.907_755_278_982_137;

/// The damper's T60 for `key`, `None` above the highest damped key.
pub fn damper_t60(key: u8) -> Option<f64> {
    (key <= HIGHEST_DAMPED_KEY).then(|| {
        let t =
            (f64::from(key) - f64::from(LOWEST_KEY)) / f64::from(HIGHEST_DAMPED_KEY - LOWEST_KEY);
        T60_LOWEST_S * (T60_HIGHEST_S / T60_LOWEST_S).powf(t.clamp(0.0, 1.0))
    })
}

/// The damper's fall for `key` in nepers per frame at `host_rate`; 0 where there is none.
pub fn damper_rate(key: u8, host_rate: f64) -> f64 {
    damper_t60(key).map_or(0.0, |t60| NEPERS_60_DB / (t60 * host_rate))
}

/// A voice's release factor.
#[derive(Clone, Copy, Debug)]
pub struct Damping {
    damper: f64,
    pedal: f32,
    released: bool,
    x: f64,
    step: f64,
}

impl Damping {
    pub fn new(damper: f64, pedal: f32) -> Self {
        Self {
            damper,
            pedal,
            released: false,
            x: 1.0,
            step: 1.0,
        }
    }

    pub fn is_released(&self) -> bool {
        self.released
    }

    /// The factor for this frame; then one frame on.
    #[inline]
    pub fn advance(&mut self) -> f64 {
        let x = self.x;
        self.x *= self.step;
        x
    }

    /// The key came up; `natural` is the decay's own rate now (nepers per frame, 0 if none).
    pub fn release(&mut self, natural: f64, host_rate: f64) {
        self.released = true;
        self.recompute(natural, host_rate);
    }

    /// The pedal moved; a released voice re-derives its fall.
    pub fn set_pedal(&mut self, pedal: f32, natural: f64, host_rate: f64) {
        self.pedal = pedal;
        if self.released {
            self.recompute(natural, host_rate);
        }
    }

    fn recompute(&mut self, natural: f64, host_rate: f64) {
        if self.damper <= 0.0 {
            self.step = 1.0;
            return;
        }
        let slowest = NEPERS_60_DB / (SLOWEST_NATURAL_T60_S * host_rate);
        let p = f64::from(self.pedal);
        let total = self.damper.powf(1.0 - p) * natural.max(slowest).powf(p);
        self.step = (-(total - natural).max(0.0)).exp();
    }
}

/// The pedal is applied at most once per this many frames: the first change in a window lands
/// on its own frame, the later ones fold into the window's last value, applied at its end.
pub const WINDOW_FRAMES: u64 = 32;
/// Events the lane holds before a full one folds the newest into the last.
const LANE_CAPACITY: usize = 512;

/// The pedal events of the coming frames, coalesced, in order. Frames are absolute (frames
/// rendered so far plus the offset in the next block), so cutting blocks elsewhere changes
/// nothing.
pub struct PedalLane {
    events: Box<[(u64, f32)]>,
    head: usize,
    len: usize,
    window_end: u64,
    pending: Option<f32>,
}

impl PedalLane {
    pub fn new() -> Self {
        Self {
            events: vec![(0, 0.0); LANE_CAPACITY].into_boxed_slice(),
            head: 0,
            len: 0,
            window_end: 0,
            pending: None,
        }
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.window_end = 0;
        self.pending = None;
    }

    fn push_back(&mut self, frame: u64, value: f32) {
        if self.len == LANE_CAPACITY {
            let last = (self.head + self.len - 1) % LANE_CAPACITY;
            self.events[last].1 = value;
            return;
        }
        self.events[(self.head + self.len) % LANE_CAPACITY] = (frame, value);
        self.len += 1;
    }

    /// Applies the folded value when its window has ended by `frame`.
    fn close_window(&mut self, frame: u64) {
        while frame >= self.window_end {
            match self.pending.take() {
                Some(v) => {
                    self.push_back(self.window_end, v);
                    self.window_end += WINDOW_FRAMES;
                }
                None => break,
            }
        }
    }

    /// A pedal value at absolute `frame` (not before the last one given).
    pub fn push(&mut self, frame: u64, value: f32) {
        self.close_window(frame);
        if frame >= self.window_end {
            self.push_back(frame, value);
            self.window_end = frame + WINDOW_FRAMES;
        } else {
            self.pending = Some(value);
        }
    }

    /// Makes every event due before `end` visible to `pop_before`.
    pub fn close_until(&mut self, end: u64) {
        if end > 0 {
            self.close_window(end - 1);
        }
    }

    /// The frame of the next event waiting (after `close_until`), if any.
    pub fn next_frame(&self) -> Option<u64> {
        (self.len > 0).then(|| self.events[self.head].0)
    }

    /// The next event before `end`, removed.
    pub fn pop_before(&mut self, end: u64) -> Option<(u64, f32)> {
        if self.len == 0 || self.events[self.head].0 >= end {
            return None;
        }
        let e = self.events[self.head];
        self.head = (self.head + 1) % LANE_CAPACITY;
        self.len -= 1;
        Some(e)
    }

    /// The pedal as it will stand at `frame`, given the value applied so far.
    pub fn value_at(&self, frame: u64, applied: f32) -> f32 {
        let mut v = applied;
        for k in 0..self.len {
            let (f, value) = self.events[(self.head + k) % LANE_CAPACITY];
            if f <= frame {
                v = value;
            }
        }
        match self.pending {
            Some(p) if self.window_end <= frame => p,
            _ => v,
        }
    }
}

impl Default for PedalLane {
    fn default() -> Self {
        Self::new()
    }
}
