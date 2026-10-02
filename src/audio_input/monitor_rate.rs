//! Rate control for a tap's monitor ring
//! (`plans/20260927.JackAndRecordingRobustness.md` S7).
//!
//! The capture thread fills the monitor ring at the input device's rate,
//! the audio callback drains it at the output's. When the two clocks
//! drift apart (`clock_drift`; 58 ppm between this laptop's onboard input
//! and its output, measured), the ring slowly fills up or runs dry, and
//! the backlog cap's discard or a starved block clicks, every few
//! minutes.
//!
//! [`MonitorReader`] reads the ring through a 4-point cubic at a ratio a
//! little off 1, steered by how full the ring is: a PI controller on the
//! fill level smoothed over a second, held at the level the monitor
//! settled at when it started. Inside a deadband around that level
//! nothing is steered and the ratio stays exactly 1 -- the cubic at
//! fraction 0 is the input sample itself -- so a device locked to the
//! output (PipeWire's shared graph clock) monitors bit for bit as before;
//! outside it the ratio moves by at most 0.1 % (under 2 cents), slowly.
//! The two frames of lookahead the cubic needs are only pulled while it
//! interpolates. It starts (and restarts after running dry) only once the
//! ring holds the first block plus one capture block, the margin the
//! monitor used to reach only by running dry a few times first.
//! Audio-thread only: no allocation, no lock, no syscall.

/// The fill level is smoothed over about this long.
const FILL_SECONDS: f64 = 1.0;
/// The level the monitor settles at over this long is the one held.
const SETTLE_SECONDS: f64 = 2.0;
/// No steering while the smoothed level is within this of its target.
const DEADBAND_SECONDS: f64 = 0.002;
/// The PI controller's time constants: proportional and integral, the
/// integral four times slower for a critically damped loop.
const TAU_P_SECONDS: f64 = 4.0;
const TAU_I_SECONDS: f64 = 16.0;
/// The most the read rate may differ from 1.
const MAX_DEVIATION: f64 = 1e-3;
/// Frames pulled from the ring at a time.
const CHUNK_FRAMES: usize = 64;

/// See the module doc. One per tap, used by the audio callback alone.
pub(crate) struct MonitorReader {
    started: bool,
    /// The last four input frames pulled, oldest first.
    window: [[f32; 2]; 4],
    /// The newest pulled frame's distance ahead of the read position's
    /// whole frame (negative: frames still to pull before it).
    lead: i64,
    /// The read position's fraction past its whole frame.
    frac: f64,
    ratio: f64,
    /// Frames pulled from the ring, not yet in `hist`.
    chunk: [f32; CHUNK_FRAMES * 2],
    chunk_pos: usize,
    chunk_len: usize,
    /// Smoothed ring level (frames), and how long it has been watched.
    fill: f64,
    watched: f64,
    /// The lowest level seen while settling, and the level held once
    /// settled.
    settle_min: f64,
    target: Option<f64>,
    integral: f64,
}

impl Default for MonitorReader {
    fn default() -> Self {
        Self {
            started: false,
            window: [[0.0; 2]; 4],
            lead: -1,
            frac: 0.0,
            ratio: 1.0,
            chunk: [0.0; CHUNK_FRAMES * 2],
            chunk_pos: 0,
            chunk_len: 0,
            fill: 0.0,
            watched: 0.0,
            settle_min: f64::MAX,
            target: None,
            integral: 0.0,
        }
    }
}

impl MonitorReader {
    /// Starts over (the ring was emptied: muted, or the backlog cut).
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The current read rate: input frames per output frame.
    #[cfg(test)]
    pub(crate) fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Fills `out` (stereo, interleaved) from `ring` (stereo frames at
    /// `rate`); returns the frames written, fewer when the ring ran dry or
    /// holds less than `out` plus `margin` frames to start with.
    pub(crate) fn read(
        &mut self,
        ring: &rt_handoff::SpscRing,
        out: &mut [f32],
        rate: u32,
        margin: usize,
    ) -> usize {
        let wanted = out.len() / 2;
        let queued = ring.queued() / 2 + (self.chunk_len - self.chunk_pos);
        if !self.started {
            if queued < wanted + margin {
                return 0;
            }
            self.started = true;
        }
        self.steer(queued as f64, wanted, rate.max(1) as f64);
        for k in 0..wanted {
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                self.lead -= 1;
            }
            // The cubic reads two frames past the position, unless it sits
            // on a whole frame.
            let needed = if self.frac > 0.0 { 2 } else { 0 };
            while self.lead < needed {
                let Some(frame) = self.next_frame(ring) else {
                    return k;
                };
                self.window = [self.window[1], self.window[2], self.window[3], frame];
                self.lead += 1;
            }
            let at = (3 - self.lead) as usize;
            if needed == 0 {
                out[k * 2..k * 2 + 2].copy_from_slice(&self.window[at]);
            } else {
                let t = self.frac as f32;
                for c in 0..2 {
                    let w = |i: usize| self.window[i][c];
                    out[k * 2 + c] = cubic(w(0), w(1), w(2), w(3), t);
                }
            }
            self.frac += self.ratio;
        }
        wanted
    }

    /// Updates the ratio from the ring's level before a read of `wanted`.
    fn steer(&mut self, level: f64, wanted: usize, rate: f64) {
        let dt = wanted as f64 / rate;
        if self.watched == 0.0 {
            self.fill = level;
        } else {
            self.fill += (dt / FILL_SECONDS).min(1.0) * (level - self.fill);
        }
        self.watched += dt;
        let Some(target) = self.target else {
            self.settle_min = self.settle_min.min(level);
            if self.watched >= SETTLE_SECONDS {
                // Held where it settled, unless that sits so low that a
                // dip to the deadband's edge could run the ring dry.
                let band = DEADBAND_SECONDS * rate;
                let short = (wanted as f64 + band - self.settle_min).max(0.0);
                self.target = Some(self.fill + short);
            }
            return;
        };
        let band = DEADBAND_SECONDS * rate;
        let error = self.fill - target;
        let excess = error - error.clamp(-band, band);
        let integral_limit = MAX_DEVIATION * TAU_I_SECONDS * TAU_P_SECONDS * rate;
        self.integral = (self.integral + excess * dt).clamp(-integral_limit, integral_limit);
        let deviation = excess / (TAU_P_SECONDS * rate)
            + self.integral / (TAU_I_SECONDS * TAU_P_SECONDS * rate);
        self.ratio = 1.0 + deviation.clamp(-MAX_DEVIATION, MAX_DEVIATION);
    }

    fn next_frame(&mut self, ring: &rt_handoff::SpscRing) -> Option<[f32; 2]> {
        if self.chunk_pos == self.chunk_len {
            self.chunk_len = ring.pop(&mut self.chunk) / 2;
            self.chunk_pos = 0;
            if self.chunk_len == 0 {
                return None;
            }
        }
        let at = self.chunk_pos * 2;
        self.chunk_pos += 1;
        Some([self.chunk[at], self.chunk[at + 1]])
    }
}

/// 4-point Catmull-Rom between `y1` and `y2` at `t`.
#[inline]
fn cubic(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

#[cfg(test)]
mod tests;
