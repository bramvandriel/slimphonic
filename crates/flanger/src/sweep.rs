//! The sweep: the delay of each channel, read once per [`CELL`] frames and moving in a straight
//! line between readings, with every glide that shapes it counted in cells (so a block cut
//! anywhere gives the same bits).

use crate::{
    pre_delay_samples, FlangerSettings, Style, BUCKET_FLOOR_MS, BYPASS_HZ, DEPTH_GLIDE_MS,
    ENV_SLOPE_SAMPLES, MAX_MS, MIN_MS, SLOPE_SAMPLES,
};
use biquad::BiquadCoeffs;
use smoothing::OnePoleSmoother;
use sweep_clock::{Cell, LogSweep, CELL};

/// The shortest delay the sweep may reach, in ms, for a style.
fn floor_ms(style: Style) -> f32 {
    match style {
        Style::Clean => MIN_MS,
        Style::Bucket => BUCKET_FLOOR_MS,
    }
}

/// The Low cut's glide target in log2 Hz; Off aims at [`BYPASS_HZ`].
fn cutoff_log2(low_cut_hz: Option<f32>) -> f32 {
    low_cut_hz.unwrap_or(BYPASS_HZ).log2()
}

pub(crate) struct Sweep {
    sample_rate: f32,
    settings: FlangerSettings,
    /// The phase, Depth, Width and scale, read ahead of the delay by two cells.
    pub(crate) log: LogSweep,
    /// Glides at one tick per cell, in log2 of ms (the delay) and of Hz (the Low cut).
    manual: OnePoleSmoother,
    /// Env's own offset of the delay, in log2 (negative: shorter), added after Manual's limiter.
    env_oct: f32,
    cutoff: OnePoleSmoother,
    /// The shortest delay in ms, gliding between the styles' floors at one tick per cell.
    floor: OnePoleSmoother,
    /// The cutoff the filter's coefficients were last made for.
    cutoff_applied: f32,
    /// Delays in samples at the start of the cell and of the next, and the step per frame.
    from: [f32; 2],
    to: [f32; 2],
    step: [f32; 2],
    /// Tape's offset from D0, in samples, laid out as the delays.
    tape_from: [f32; 2],
    tape_to: [f32; 2],
    tape_step: [f32; 2],
    /// D0 in samples: the reach of Tape's offset is what is left of it above 2 samples.
    d0: f32,
}

impl Sweep {
    pub(crate) fn new(sample_rate: f32, s: FlangerSettings) -> Self {
        let cells_per_s = sample_rate / CELL as f32;
        let glide = |v: f32| OnePoleSmoother::new(v, DEPTH_GLIDE_MS, cells_per_s);
        Self {
            sample_rate,
            settings: s,
            log: LogSweep::new(
                sample_rate,
                DEPTH_GLIDE_MS,
                (s.depth, s.width, s.rate_hz),
                (s.env, s.env_release_ms),
            ),
            manual: glide(s.manual_ms.log2()),
            env_oct: 0.0,
            cutoff: glide(cutoff_log2(s.low_cut_hz)),
            floor: glide(floor_ms(s.style)),
            cutoff_applied: f32::NAN,
            from: [0.0; 2],
            to: [0.0; 2],
            step: [0.0; 2],
            tape_from: [0.0; 2],
            tape_to: [0.0; 2],
            tape_step: [0.0; 2],
            d0: pre_delay_samples(sample_rate) as f32,
        }
    }

    pub(crate) fn settings(&self) -> FlangerSettings {
        self.settings
    }

    /// The high-pass is in the path: the Low cut is on, or Off but still gliding down to
    /// [`BYPASS_HZ`], where it is left out bit for bit.
    pub(crate) fn cut_active(&self) -> bool {
        self.settings.low_cut_hz.is_some() || self.cutoff.value() != self.cutoff.target()
    }

    /// Before the first cell is read a change just sets the value; later it glides. A Low cut
    /// that was bypassed starts from [`BYPASS_HZ`] and glides up; Off glides back down to it.
    pub(crate) fn set(&mut self, s: FlangerSettings) {
        let was_bypassed = !self.cut_active();
        self.settings = s;
        let glide = self.log.started();
        let aim = |sm: &mut OnePoleSmoother, v: f32| {
            if glide {
                sm.set_target(v)
            } else {
                sm.snap(v)
            }
        };
        aim(&mut self.manual, s.manual_ms.log2());
        self.log
            .set((s.depth, s.width, s.rate_hz), (s.env, s.env_release_ms));
        if was_bypassed && glide {
            self.cutoff.snap(BYPASS_HZ.log2());
        }
        aim(&mut self.cutoff, cutoff_log2(s.low_cut_hz));
        aim(&mut self.floor, floor_ms(s.style));
    }

    /// The Low cut's section for the cutoff the glide stands at.
    pub(crate) fn cut_coeffs(&mut self) -> BiquadCoeffs {
        self.cutoff_applied = self.cutoff.value();
        BiquadCoeffs::first_order(true, self.cutoff_applied.exp2(), self.sample_rate)
    }

    /// The delays of this frame in samples (the position read: 1 is the sample just written).
    pub(crate) fn delays(&self) -> [f32; 2] {
        let p = self.log.pos() as f32;
        [0, 1].map(|c| self.from[c] + self.step[c] * p)
    }

    /// Tape's offsets of this frame in samples (negative: the wet ahead of the dry).
    pub(crate) fn tape_offsets(&self) -> [f32; 2] {
        let p = self.log.pos() as f32;
        [0, 1].map(|c| self.tape_from[c] + self.tape_step[c] * p)
    }

    pub(crate) fn ensure_primed(&mut self) {
        if let Some(cells) = self.log.ensure_primed() {
            cells.iter().for_each(|c| self.read_cell(c));
        }
    }

    /// Moves one frame on; the new Low cut section when a cell was read and it changed.
    pub(crate) fn tick(&mut self) -> Option<BiquadCoeffs> {
        let cell = self.log.tick()?;
        self.read_cell(&cell);
        let moved = self.cut_active() && self.cutoff.value() != self.cutoff_applied;
        moved.then(|| self.cut_coeffs())
    }

    /// Moves `frames` on without reading the delays: a short stretch ticks through, a long one
    /// moves the phase in one step and lets every glide in flight stand on its target.
    pub(crate) fn skip(&mut self, frames: u64) {
        if self.log.primed() && frames < 4 * CELL as u64 {
            (0..frames).for_each(|_| {
                self.tick();
            });
            return;
        }
        self.log.jump(frames);
        for sm in [&mut self.manual, &mut self.cutoff, &mut self.floor] {
            sm.snap(sm.target());
        }
        // The follower is back at its floor: Env's reading is 0.
        self.env_oct = 0.0;
    }

    /// Manual's `m` (log2 ms) moved by Env's own offset, which chases `wanted` (log2, relative to
    /// `m`) at no more than [`ENV_SLOPE_SAMPLES`] per sample in the delay itself, and stays
    /// inside `lo`..MAX_MS (log2). Env 0 leaves `m` as it is.
    fn with_env(&mut self, m: f32, wanted: f32, lo: f32) -> f32 {
        if self.env_oct == 0.0 && wanted == 0.0 {
            return m;
        }
        let hi = MAX_MS.log2();
        let max_ms = ENV_SLOPE_SAMPLES * CELL as f32 * 1000.0 / self.sample_rate;
        let aim = (m + wanted).clamp(lo, hi);
        let now = (m + self.env_oct).exp2();
        let gap = aim.exp2() - now;
        // Within one step it arrives exactly, so Env 0 ends at an offset of exactly 0.
        self.env_oct = if gap.abs() <= max_ms {
            aim - m
        } else {
            (now + max_ms.copysign(gap)).log2() - m
        };
        (m + self.env_oct).clamp(lo, hi)
    }

    fn read_cell(&mut self, cell: &Cell) {
        let sr = self.sample_rate;
        let (depth, scale) = (cell.depth, cell.scale);
        let samples = self.manual.value().exp2() * sr * 0.001;
        // The delay may move 0.03 samples per sample at most: a pitch within 50 cents. Env's
        // offset scales the real delay by 2^env_oct, so Manual's step is counted at that size.
        let slope =
            SLOPE_SAMPLES * CELL as f32 / (samples * self.env_oct.exp2() * std::f32::consts::LN_2);
        let m = self.manual.tick_rate_limited(slope);
        self.cutoff.tick_arriving();
        let floor = self.floor.tick_arriving();
        let lo = floor.log2();
        // Under the floor (Bucket's, gliding) the centre sits on it, before Env moves it.
        let bucket = floor > MIN_MS;
        let m = if bucket { m.max(lo) } else { m };
        let m = self.with_env(m, -cell.offset_oct, lo);
        // k keeps the swing symmetric in log delay and inside MAX_MS; Clean and Tape also keep
        // it above the floor, Bucket instead sweeps up from the floor when the swing reaches it.
        let ms = m.exp2();
        let k = (1.0 + 3.0 * depth).min(MAX_MS / ms);
        let k = if bucket { k } else { k.min(ms / floor) };
        let swing = k.log2() * scale;
        let from_floor = bucket && m - swing < lo;
        let next = cell.tri.map(|t| {
            let o = if from_floor {
                lo + (m + swing - lo) * (t + 1.0) * 0.5
            } else {
                m + swing * t
            };
            o.exp2() * sr * 0.001
        });
        // Tape: a straight triangle in samples, Manual's reach capped so the wet stays 2 samples
        // behind the present; it eases above 2 Hz with the same scale.
        let e = depth * (samples.min(self.d0 - 2.0)).max(0.0) * scale;
        let tape = cell.tri.map(|t| e * t);
        self.from = self.to;
        self.to = next;
        self.step = [0, 1].map(|c| (self.to[c] - self.from[c]) / CELL as f32);
        self.tape_from = self.tape_to;
        self.tape_to = tape;
        self.tape_step = [0, 1].map(|c| (tape[c] - self.tape_from[c]) / CELL as f32);
    }
}
