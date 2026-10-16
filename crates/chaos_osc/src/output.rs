//! The stage every generator ends in: DC block, a slow stereo-linked AGC
//! and a soft clip, so all of them leave at about the same loudness
//! whatever their regime.

use std::f64::consts::TAU;

/// The RMS per channel the AGC steers toward (a sine at 0.42 peak).
pub const TARGET_RMS: f64 = 0.3;
const DC_HZ: f64 = 5.0;
/// The AGC's level follower: slow enough to leave the waveform alone.
const AGC_SECONDS: f64 = 0.15;
const MIN_GAIN: f64 = 0.25;
const MAX_GAIN: f64 = 4.0;

#[derive(Clone, Copy, Debug)]
pub struct OutputStage {
    dc_r: f64,
    x1: [f64; 2],
    y1: [f64; 2],
    agc_a: f64,
    mean_square: f64,
}

impl OutputStage {
    pub fn new(fs: f64) -> Self {
        Self {
            dc_r: 1.0 - TAU * DC_HZ / fs,
            x1: [0.0; 2],
            y1: [0.0; 2],
            agc_a: 1.0 - (-1.0 / (AGC_SECONDS * fs)).exp(),
            mean_square: TARGET_RMS * TARGET_RMS,
        }
    }

    pub fn reset(&mut self) {
        self.x1 = [0.0; 2];
        self.y1 = [0.0; 2];
        self.mean_square = TARGET_RMS * TARGET_RMS;
    }

    /// `l`/`r` already normalized to about [`TARGET_RMS`].
    #[inline]
    pub fn process(&mut self, l: f64, r: f64) -> (f32, f32) {
        let mut out = [l, r];
        for (c, v) in out.iter_mut().enumerate() {
            let y = *v - self.x1[c] + self.dc_r * self.y1[c];
            self.x1[c] = *v;
            self.y1[c] = y;
            *v = y;
        }
        let ms = 0.5 * (out[0] * out[0] + out[1] * out[1]);
        self.mean_square += self.agc_a * (ms - self.mean_square);
        let gain = (TARGET_RMS / (self.mean_square.sqrt() + 1e-9)).clamp(MIN_GAIN, MAX_GAIN);
        (
            soft_clip(out[0] * gain) as f32,
            soft_clip(out[1] * gain) as f32,
        )
    }
}

/// A rational tanh: linear near 0, exactly ±1 from ±3 on.
#[inline]
pub fn soft_clip(x: f64) -> f64 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

/// Running mean and spread of a stereo signal, for normalization.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub mean: [f64; 2],
    pub std: [f64; 2],
}

#[derive(Default)]
pub struct StatsAcc {
    n: f64,
    s: [f64; 2],
    s2: [f64; 2],
}

impl StatsAcc {
    pub fn add(&mut self, l: f64, r: f64) {
        self.n += 1.0;
        for (c, v) in [l, r].into_iter().enumerate() {
            self.s[c] += v;
            self.s2[c] += v * v;
        }
    }

    pub fn finish(&self) -> Stats {
        let mut st = Stats::default();
        for c in 0..2 {
            let m = self.s[c] / self.n;
            st.mean[c] = m;
            st.std[c] = (self.s2[c] / self.n - m * m).max(1e-12).sqrt();
        }
        st
    }
}

impl Stats {
    /// `v` shifted and scaled to [`TARGET_RMS`].
    #[inline]
    pub fn norm(&self, l: f64, r: f64) -> (f64, f64) {
        (
            (l - self.mean[0]) / self.std[0] * TARGET_RMS,
            (r - self.mean[1]) / self.std[1] * TARGET_RMS,
        )
    }
}
