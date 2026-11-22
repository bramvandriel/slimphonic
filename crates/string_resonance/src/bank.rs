//! The resonators: every string is four coupled-form slots held as `[f32; 4]` columns in
//! structure-of-arrays form, so one string's update is one SSE-width vector step and the
//! compiler vectorises it without intrinsics (one path for x86-64 and ARM).
//!
//! A slot is `z' = r e^(jw) z + g u`, `z = x + jy`, kept as `x' = a x - b y + g u`,
//! `y' = b x + a y` with `a = r cos w`, `b = r sin w`. Driven by a real tone at its own
//! frequency, `x` settles at `g / (2 (1 - r))`, so the input gain `g = 2 (1 - r_undamped)`
//! (the undamped bandwidth) gives an undamped string unit gain at its partials whatever its
//! T60, and a damper lowers `r` only: the gain stays, the ring falls by the T60 ratio.

use crate::tuning::{self, KEYS, LANES};

/// Frames between the bank's housekeeping (damper slew, retirement). Counted across calls so
/// the output never depends on how the host splits its blocks.
const CHUNK: usize = 32;
/// Time a damper takes to move from free to damped or back; the slew has no step, so a lifting
/// or falling damper never clicks.
const SLEW_SECS: f32 = 0.03;
/// Below -90 dBFS (amplitude 10^-4.5) a string stops ringing audibly: an input smaller than
/// this wakes nothing and a string whose state falls below it retires to exact zero.
const WAKE_LEVEL: f32 = 3.162_277_7e-5;
const RETIRE_ENERGY: f32 = WAKE_LEVEL * WAKE_LEVEL;
/// A target damped amount at or above this is a closed damper: the string is not fed, so a
/// bank with every damper down never wakes.
const CLOSED: f32 = 0.98;
const LN_1000: f64 = 6.907_755_278_982_137;

type Quad = [f32; LANES];

#[inline(always)]
fn mul(a: Quad, b: Quad) -> Quad {
    std::array::from_fn(|k| a[k] * b[k])
}

#[inline(always)]
fn add(a: Quad, b: Quad) -> Quad {
    std::array::from_fn(|k| a[k] + b[k])
}

#[inline(always)]
fn sub(a: Quad, b: Quad) -> Quad {
    std::array::from_fn(|k| a[k] - b[k])
}

#[inline(always)]
fn scale(a: Quad, s: f32) -> Quad {
    std::array::from_fn(|k| a[k] * s)
}

pub(crate) struct Strings {
    sample_rate: f32,
    // Fixed per string.
    cos: [Quad; KEYS],
    sin: [Quad; KEYS],
    weight: [Quad; KEYS],
    /// Natural log of each slot's undamped T60 in seconds, scale 1.
    ln_t60: [[f64; LANES]; KEYS],
    // Coefficients, rebuilt by `refresh`.
    a: [Quad; KEYS],
    b: [Quad; KEYS],
    g: [Quad; KEYS],
    // Signal state.
    x: [Quad; KEYS],
    y: [Quad; KEYS],
    // Damping and gating.
    damp: [f32; KEYS],
    target: [f32; KEYS],
    skip: [bool; KEYS],
    stale: [bool; KEYS],
    t60_scale: f32,
    // Output panning, equal power.
    pan_l: [f32; KEYS],
    pan_r: [f32; KEYS],
    // The active list: strings that may be ringing.
    list: [u8; KEYS],
    n_active: usize,
    is_active: [bool; KEYS],
    /// True while every eligible string is on the list, so a loud input scans nothing.
    all_awake: bool,
    chunk_pos: usize,
    #[cfg(test)]
    pub(crate) ticks: u64,
}

impl Strings {
    pub(crate) fn new(sample_rate: f32, tuning: &[f32; KEYS]) -> Box<Self> {
        assert!(sample_rate > 0.0, "sample rate must be positive");
        let mut s = Box::new(Strings {
            sample_rate,
            cos: [[0.0; LANES]; KEYS],
            sin: [[0.0; LANES]; KEYS],
            weight: [[0.0; LANES]; KEYS],
            ln_t60: [[0.0; LANES]; KEYS],
            a: [[0.0; LANES]; KEYS],
            b: [[0.0; LANES]; KEYS],
            g: [[0.0; LANES]; KEYS],
            x: [[0.0; LANES]; KEYS],
            y: [[0.0; LANES]; KEYS],
            damp: [1.0; KEYS],
            target: [1.0; KEYS],
            skip: [false; KEYS],
            stale: [true; KEYS],
            t60_scale: 1.0,
            pan_l: [0.0; KEYS],
            pan_r: [0.0; KEYS],
            list: [0; KEYS],
            n_active: 0,
            is_active: [false; KEYS],
            all_awake: false,
            chunk_pos: 0,
            #[cfg(test)]
            ticks: 0,
        });
        assert!(
            tuning.iter().all(|&hz| hz > 0.0 && hz.is_finite()),
            "every tuning must be a positive frequency"
        );
        s.set_tuning(tuning);
        s.set_width(1.0);
        s
    }

    /// Retunes every string to `tuning` (Hz): the ring a string has keeps its state and goes on
    /// at the new pitch, so nothing clicks. Allocation-free; a non-positive entry is a caller's
    /// bug (checked in `new`, debug-asserted here).
    pub(crate) fn set_tuning(&mut self, tuning: &[f32; KEYS]) {
        let nyquist = self.sample_rate as f64 * 0.5;
        for (key, &hz) in tuning.iter().enumerate() {
            debug_assert!(hz > 0.0 && hz.is_finite(), "tuning[{key}] must be positive");
            let t60 = tuning::undamped_t60(key);
            for (k, lane) in tuning::string_lanes(key, hz as f64).iter().enumerate() {
                if lane.weight == 0.0 {
                    continue;
                }
                let w =
                    std::f64::consts::TAU * lane.hz.min(nyquist * 0.9) / self.sample_rate as f64;
                self.cos[key][k] = w.cos() as f32;
                self.sin[key][k] = w.sin() as f32;
                self.weight[key][k] = lane.weight as f32;
                self.ln_t60[key][k] = (t60 * lane.t60_mult).ln();
            }
            if self.is_active[key] {
                self.refresh(key);
            } else {
                self.stale[key] = true;
            }
        }
    }

    pub(crate) fn set_width(&mut self, width: f32) {
        for key in 0..KEYS {
            let pos = tuning::pan_position(key, width.clamp(0.0, 1.0) as f64);
            let angle = pos * std::f64::consts::FRAC_PI_2;
            self.pan_l[key] = angle.cos() as f32;
            self.pan_r[key] = angle.sin() as f32;
        }
    }

    pub(crate) fn set_damped(&mut self, key: usize, amount: f32) {
        let amount = if amount.is_finite() {
            amount.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if self.target[key] != amount {
            self.target[key] = amount;
            self.all_awake = false;
            if self.is_active[key] {
                self.refresh(key);
            }
        }
        if !self.is_active[key] {
            self.damp[key] = amount;
            self.stale[key] = true;
        }
    }

    pub(crate) fn set_skip(&mut self, key: usize, skip: bool) {
        if self.skip[key] != skip {
            self.skip[key] = skip;
            self.all_awake = false;
            if self.is_active[key] {
                self.refresh(key);
            } else {
                self.stale[key] = true;
            }
        }
    }

    pub(crate) fn set_t60_scale(&mut self, scale: f32) {
        self.t60_scale = if scale.is_finite() {
            scale.clamp(0.5, 1.5)
        } else {
            1.0
        };
        for key in 0..KEYS {
            if self.is_active[key] {
                self.refresh(key);
            } else {
                self.stale[key] = true;
            }
        }
    }

    pub(crate) fn is_asleep(&self) -> bool {
        self.n_active == 0
    }

    /// Signal state to zero and the dampers' smoothing to its targets; settings stay.
    pub(crate) fn reset(&mut self) {
        self.x = [[0.0; LANES]; KEYS];
        self.y = [[0.0; LANES]; KEYS];
        self.is_active = [false; KEYS];
        self.n_active = 0;
        self.all_awake = false;
        self.chunk_pos = 0;
        for key in 0..KEYS {
            self.damp[key] = self.target[key];
            self.stale[key] = true;
        }
        #[cfg(test)]
        {
            self.ticks = 0;
        }
    }

    /// Coefficients of `key` from its current damping, the T60 scale and its gate.
    fn refresh(&mut self, key: usize) {
        let ln_scale = (self.t60_scale as f64).ln();
        let d = self.damp[key] as f64;
        let ln_damped = tuning::DAMPED_T60.ln();
        let fed = !self.skip[key] && self.target[key] < CLOSED;
        let rate = LN_1000 / self.sample_rate as f64;
        for k in 0..LANES {
            let weight = self.weight[key][k];
            if weight == 0.0 {
                continue;
            }
            let ln_free = self.ln_t60[key][k] + ln_scale;
            let t60 = ((1.0 - d) * ln_free + d * ln_damped).exp();
            let r = (-rate / t60).exp() as f32;
            self.a[key][k] = r * self.cos[key][k];
            self.b[key][k] = r * self.sin[key][k];
            // 1 - r_free without cancellation: the gain is a small difference of near-ones.
            let bandwidth = -(-rate / ln_free.exp()).exp_m1() as f32;
            self.g[key][k] = if fed { 2.0 * weight * bandwidth } else { 0.0 };
        }
        self.stale[key] = false;
    }

    fn activate(&mut self, key: usize) {
        if self.is_active[key] {
            return;
        }
        if self.stale[key] || self.damp[key] != self.target[key] {
            self.damp[key] = self.target[key];
            self.refresh(key);
        }
        self.is_active[key] = true;
        self.list[self.n_active] = key as u8;
        self.n_active += 1;
    }

    fn wake(&mut self) {
        for key in 0..KEYS {
            if !self.skip[key] && self.target[key] < CLOSED {
                self.activate(key);
            }
        }
        self.all_awake = true;
    }

    /// Damper slew and retirement, once per `CHUNK` frames.
    fn housekeeping(&mut self) {
        let step = CHUNK as f32 / (SLEW_SECS * self.sample_rate);
        let mut i = 0;
        while i < self.n_active {
            let key = self.list[i] as usize;
            if self.damp[key] != self.target[key] {
                let delta = (self.target[key] - self.damp[key]).clamp(-step, step);
                self.damp[key] += delta;
                self.refresh(key);
            }
            let energy: f32 = (0..LANES)
                .map(|k| self.x[key][k] * self.x[key][k] + self.y[key][k] * self.y[key][k])
                .sum();
            if energy < RETIRE_ENERGY {
                self.x[key] = [0.0; LANES];
                self.y[key] = [0.0; LANES];
                self.is_active[key] = false;
                self.all_awake = false;
                self.n_active -= 1;
                self.list[i] = self.list[self.n_active];
            } else {
                i += 1;
            }
        }
    }

    pub(crate) fn process(&mut self, input: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        debug_assert!(
            out_l.len() == input.len() && out_r.len() == input.len(),
            "buffers differ"
        );
        let n = input.len().min(out_l.len()).min(out_r.len());
        let mut pos = 0;
        while pos < n {
            if self.chunk_pos == 0 {
                self.housekeeping();
            }
            let len = (CHUNK - self.chunk_pos).min(n - pos);
            self.run(
                &input[pos..pos + len],
                &mut out_l[pos..pos + len],
                &mut out_r[pos..pos + len],
            );
            pos += len;
            self.chunk_pos = (self.chunk_pos + len) % CHUNK;
        }
    }

    fn run(&mut self, input: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let mut t = 0;
        while t < input.len() {
            if self.n_active == 0 {
                // Asleep: skip to the next frame loud enough to matter.
                match input[t..].iter().position(|u| u.abs() >= WAKE_LEVEL) {
                    Some(k) => t += k,
                    None => return,
                }
            }
            let u = input[t];
            if u.abs() >= WAKE_LEVEL && !self.all_awake {
                self.wake();
            }
            if self.n_active > 0 {
                let (l, r) = self.tick(u);
                out_l[t] += l;
                out_r[t] += r;
            }
            t += 1;
        }
    }

    /// One frame of every active string; returns the left and right sums.
    #[inline]
    fn tick(&mut self, u: f32) -> (f32, f32) {
        #[cfg(test)]
        {
            self.ticks += self.n_active as u64;
        }
        let (mut acc_l, mut acc_r) = (0.0f32, 0.0f32);
        for &key in &self.list[..self.n_active] {
            let key = key as usize;
            let (a, b, g) = (self.a[key], self.b[key], self.g[key]);
            let (x, y) = (self.x[key], self.y[key]);
            let (pl, pr) = (self.pan_l[key], self.pan_r[key]);
            // Whole-quad steps, each a plain 4-wide loop, so the vectoriser keeps every
            // lane group together.
            let nx = add(sub(mul(a, x), mul(b, y)), scale(g, u));
            let ny = add(mul(b, x), mul(a, y));
            let sum = (nx[0] + nx[2]) + (nx[1] + nx[3]);
            acc_l += sum * pl;
            acc_r += sum * pr;
            self.x[key] = nx;
            self.y[key] = ny;
        }
        (acc_l, acc_r)
    }

    /// Test access: puts `amount` into one slot's real state and wakes its string, as a
    /// stand-in for an input loud enough to measure a bare resonator.
    #[cfg(test)]
    pub(crate) fn excite(&mut self, key: usize, lane: usize, amount: f32) {
        self.activate(key);
        self.x[key][lane] = amount;
    }

    #[cfg(test)]
    pub(crate) fn slot(&self, key: usize, lane: usize) -> (f32, f32) {
        (self.x[key][lane], self.y[key][lane])
    }

    #[cfg(test)]
    pub(crate) fn energy(&self, key: usize) -> f32 {
        (0..LANES)
            .map(|k| self.x[key][k].powi(2) + self.y[key][k].powi(2))
            .sum()
    }
}
