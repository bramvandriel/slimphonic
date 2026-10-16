//! The stage every generator ends in: DC block, a slow stereo-linked AGC
//! and a soft clip, so all of them leave at about the same loudness
//! whatever their regime; plus the short crossfade an escape guard's
//! reseed plays through.

use std::f64::consts::TAU;

/// The RMS per channel the AGC steers toward (a sine at 0.42 peak).
pub const TARGET_RMS: f64 = 0.3;
const DC_HZ: f64 = 5.0;
/// The AGC's level follower: slow enough to leave the waveform alone.
const AGC_SECONDS: f64 = 0.15;
const MIN_GAIN: f64 = 0.25;
const MAX_GAIN: f64 = 4.0;
/// Samples between two AGC gain updates (the level is still followed every
/// sample). Its time constant is 7200 samples at 48 kHz, so the gain moves
/// under 0.02 dB in 16: a step nobody hears, for a `sqrt` and a division
/// saved on 15 samples of 16.
const AGC_EVERY: u32 = 16;
/// The crossfade from the last sample before a reseed into the reseeded
/// generator ([`OutputStage::crossfade_from_last`]): long enough that the
/// jump is no click, short enough to read as the same note.
const RESEED_FADE_SECONDS: f64 = 0.002;

#[derive(Clone, Copy, Debug)]
pub struct OutputStage {
    dc_r: f64,
    x1: [f64; 2],
    y1: [f64; 2],
    agc_a: f64,
    mean_square: f64,
    gain: f64,
    /// Samples until the next gain update.
    agc_countdown: u32,
    /// The last sample handed out.
    last: [f32; 2],
    /// What a reseed fades from, and how many samples of the fade remain.
    fade_from: [f32; 2],
    fade_left: u32,
    fade_len: u32,
}

impl OutputStage {
    pub fn new(fs: f64) -> Self {
        Self {
            dc_r: 1.0 - TAU * DC_HZ / fs,
            x1: [0.0; 2],
            y1: [0.0; 2],
            agc_a: 1.0 - (-1.0 / (AGC_SECONDS * fs)).exp(),
            mean_square: TARGET_RMS * TARGET_RMS,
            gain: 1.0,
            agc_countdown: 0,
            last: [0.0; 2],
            fade_from: [0.0; 2],
            fade_left: 0,
            fade_len: ((RESEED_FADE_SECONDS * fs) as u32).max(1),
        }
    }

    pub fn reset(&mut self) {
        self.x1 = [0.0; 2];
        self.y1 = [0.0; 2];
        self.mean_square = TARGET_RMS * TARGET_RMS;
        self.agc_countdown = 0;
        self.last = [0.0; 2];
        self.fade_left = 0;
    }

    /// The generator jumped (an escape guard reseeded it): the next
    /// samples fade linearly from the last one handed out into the new
    /// signal, so the output never jumps.
    pub fn crossfade_from_last(&mut self) {
        self.fade_from = self.last;
        self.fade_left = self.fade_len;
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
        if self.agc_countdown == 0 {
            self.agc_countdown = AGC_EVERY;
            self.gain = (TARGET_RMS / (self.mean_square.sqrt() + 1e-9)).clamp(MIN_GAIN, MAX_GAIN);
        }
        self.agc_countdown -= 1;
        let mut sample = [
            soft_clip(out[0] * self.gain) as f32,
            soft_clip(out[1] * self.gain) as f32,
        ];
        if self.fade_left > 0 {
            let t = 1.0 - self.fade_left as f32 / (self.fade_len + 1) as f32;
            for (s, from) in sample.iter_mut().zip(self.fade_from) {
                *s = from + (*s - from) * t;
            }
            self.fade_left -= 1;
        }
        self.last = sample;
        (sample[0], sample[1])
    }
}

/// A rational tanh: linear near 0, exactly ±1 from ±3 on.
#[inline]
pub fn soft_clip(x: f64) -> f64 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

/// The mean and spread of a stereo signal, for normalization.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub mean: [f64; 2],
    pub std: [f64; 2],
    /// [`TARGET_RMS`] / `std`, so [`Stats::norm`] multiplies.
    scale: [f64; 2],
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
            st.scale[c] = TARGET_RMS / st.std[c];
        }
        st
    }
}

impl Stats {
    /// `v` shifted and scaled to [`TARGET_RMS`].
    #[inline]
    pub fn norm(&self, l: f64, r: f64) -> (f64, f64) {
        (
            (l - self.mean[0]) * self.scale[0],
            (r - self.mean[1]) * self.scale[1],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reseed's crossfade starts at the last sample handed out and lands
    /// on the new signal, every step on the straight line between.
    #[test]
    fn a_reseed_fades_from_the_last_sample_into_the_new_signal() {
        let mut stage = OutputStage::new(48_000.0);
        for i in 0..4_800 {
            stage.process((i as f64 * 0.05).sin() * 0.3, 0.0);
        }
        let last = stage.last;
        stage.crossfade_from_last();
        let mut previous = last[0];
        for _ in 0..stage.fade_len {
            let (l, _) = stage.process(-0.3, 0.0);
            assert!((l - previous).abs() < 0.02, "{previous} -> {l}");
            previous = l;
        }
        assert_eq!(stage.fade_left, 0);
    }
}
