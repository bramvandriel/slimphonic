//! Pitch-synchronous grains: a periodic loop played at another pitch with its colour kept (its
//! overtones stay where the recording has them, TD-PSOLA). The period of the loop is known, so
//! the pitch marks are a fixed grid of it: no tracker, no look-ahead, no latency. The source
//! clock runs at the unbent rate; every output period a Hann grain two periods long starts,
//! centred on the grid mark nearest where the clock will be, and the sum is scaled by
//! `ratio^-0.5`. A fixed array of grains, no allocation.

use std::f64::consts::PI;

const GRAINS: usize = 8;

#[derive(Clone, Copy, Default)]
struct Grain {
    /// Where it reads now, and how far into its window (both in source frames).
    x: f64,
    u: f64,
    live: bool,
}

#[derive(Clone, Copy)]
pub struct GrainReader {
    period: f64,
    /// One mark of the grid (source frames); the others are whole periods from it.
    mark: f64,
    /// The share of an output period since the last grain started.
    phase: f64,
    grains: [Grain; GRAINS],
}

impl GrainReader {
    /// Starts at the source position `pos` on a loop of `period` source frames whose pitch
    /// marks are `mark` (the next one, in `pos..=pos + period`) and whole periods from it. Two
    /// grains cover `pos`: the windows of the one centred a period before `mark` and of the one
    /// centred on it add to 1, so the output starts as plain playback. Marks on the strongest
    /// peak of each period keep the colour best.
    pub fn new(period: f64, pos: f64, mark: f64) -> Self {
        let u = pos - mark + period;
        let mut grains = [Grain::default(); GRAINS];
        grains[0] = Grain {
            x: pos,
            u: u + period,
            live: u + period < 2.0 * period,
        };
        grains[1] = Grain {
            x: pos,
            u,
            live: true,
        };
        Self {
            period,
            mark,
            phase: u / period,
            grains,
        }
    }

    /// Calls `f(position, window)` for every live grain: the output is the sum of the source
    /// read at each position times its window, times `ratio^-0.5` (`gain`).
    pub fn for_each_tap(&self, mut f: impl FnMut(f64, f32)) {
        for g in self.grains.iter().filter(|g| g.live) {
            f(g.x, (0.5 - 0.5 * (PI * g.u / self.period).cos()) as f32);
        }
    }

    /// The scale on the sum of the taps at pitch `ratio`.
    pub fn gain(ratio: f64) -> f32 {
        ratio.powf(-0.5) as f32
    }

    /// One output frame on: the source clock, at `pos`, moves `step` source frames and the pitch
    /// is `ratio` times the recording's. Reads past `lap`'s end (`(start, end)`, one frame of
    /// margin as the voices keep) wrap by its length. True when a grain started.
    pub fn advance(&mut self, pos: f64, step: f64, ratio: f64, lap: Option<(f64, f64)>) -> bool {
        let p = self.period;
        for g in self.grains.iter_mut().filter(|g| g.live) {
            g.x += step;
            g.u += step;
            g.live = g.u < 2.0 * p;
        }
        self.phase += step * ratio / p;
        let started = self.phase >= 1.0;
        if started {
            self.phase -= 1.0;
            let ahead = pos + p / ratio;
            let centre = self.mark + ((ahead - self.mark) / p).round() * p;
            let over = self.phase * p / ratio;
            if let Some(g) = self.grains.iter_mut().find(|g| !g.live) {
                *g = Grain {
                    x: centre - p + over,
                    u: over,
                    live: true,
                };
            }
        }
        if let Some((start, end)) = lap {
            for g in self.grains.iter_mut().filter(|g| g.x >= end + 1.0) {
                g.x -= end - start;
            }
        }
        started
    }

    /// Where plain playback carries on from: the newest grain's position (the others read
    /// whole periods away from it).
    pub fn position(&self) -> f64 {
        let newest = self.grains.iter().filter(|g| g.live);
        newest
            .min_by(|a, b| a.u.total_cmp(&b.u))
            .map_or(0.0, |g| g.x)
    }
}
