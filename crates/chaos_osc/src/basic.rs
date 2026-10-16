//! The Triadic Synth's six basic waveforms and the freedom control's
//! meaning for them: a skew.
//!
//! [`waveform_sample`] and its PolyBLEP/BLAMP helpers moved here unchanged
//! from the Triadic Synth's `dsp.rs`, which now calls them from here. The
//! skew is a phase-distortion warp, Casio-CZ style: the half-cycle point
//! moves from 0.5 toward 1 − [`MAX_SPLIT`] as m rises (linearly), so the
//! first half of every waveform compresses and the second stretches: the
//! peak comes early with a long tail to the right (skewed right). Sine
//! becomes a CZ-like ramp, Pyramid leans toward a saw, Block becomes a
//! pulse (its DC removed), Saw and Saw-Block get two slopes. At m = 0 the
//! warp is skipped and the sample is the unskewed one, bit for bit. Noise
//! has no cycle to skew: [`skewed_sample`] leaves it white and [`SkewOsc`]
//! tilts it darker.

use std::f64::consts::{PI, TAU};

pub const WAVE_SAW: i32 = 0;
pub const WAVE_SINE: i32 = 1;
pub const WAVE_PYRAMID: i32 = 2;
pub const WAVE_BLOCK: i32 = 3;
pub const WAVE_SAW_BLOCK: i32 = 4;
pub const WAVE_NOISE: i32 = 5;

/// How far the half-cycle point moves at m = 1: to 1 − MAX_SPLIT. Not all
/// the way: that would turn one part into a step the BLEP corrections know
/// nothing about.
pub const MAX_SPLIT: f64 = 0.95;

/// PolyBLEP: the standard band-limited correction for a unit-height step
/// (Saw's wrap, Block's two edges). `t` is the phase distance from the
/// step (wrapped to [0,1)), `dt` the phase increment per sample, which
/// sizes the correction window. Valimaki & Huovilainen, "Antialiasing
/// Oscillators in Subtractive Synthesis" (2007).
fn poly_blep(t: f64, dt: f64) -> f64 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// PolyBLAMP: [`poly_blep`]'s integral, correcting a corner (a jump in
/// slope) rather than a step; used for Pyramid's two corners.
fn poly_blamp(t: f64, dt: f64) -> f64 {
    if t < dt {
        let t = t / dt - 1.0;
        -1.0 / 3.0 * t * t * t
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt + 1.0;
        1.0 / 3.0 * t * t * t
    } else {
        0.0
    }
}

/// One oscillator sample at `phase` (cycles, unwrapped). `dt` is the
/// phase increment per sample, for the PolyBLEP/BLAMP corrections. Saw,
/// Pyramid and Saw-Block are shifted so a rising zero crossing sits at
/// phase 0: a fresh voice starts silent instead of jumping to the
/// waveform's extreme, which would click on a zero attack. Block has no
/// neutral point, so it is only band-limited.
#[inline(always)]
pub fn waveform_sample(waveform: i32, phase: f64, dt: f64) -> f32 {
    let mut p = phase % 1.0;
    if p < 0.0 {
        p += 1.0;
    }
    match waveform {
        WAVE_SINE => (p * 2.0 * PI).sin() as f32,
        WAVE_PYRAMID => {
            // Corners of the naive triangle sit at q = 0 (a valley) and
            // q = 0.5 (a peak) in this shifted coordinate.
            let q = (p + 0.25) % 1.0;
            let mut v = if q < 0.5 {
                4.0 * q - 1.0
            } else {
                3.0 - 4.0 * q
            };
            v += 4.0 * dt * (poly_blamp(q, dt) - poly_blamp((q + 0.5) % 1.0, dt));
            v as f32
        }
        WAVE_BLOCK => {
            let mut v = if p < 0.5 { 1.0 } else { -1.0 };
            v += poly_blep(p, dt);
            v -= poly_blep((p + 0.5) % 1.0, dt);
            v as f32
        }
        WAVE_SAW_BLOCK => {
            // A ramp up to a short flat top, then a drop to a flat bottom.
            // Only the drop is a real step; the rise-to-plateau corner is
            // a gentle slope change and left uncorrected.
            const RISE_END: f64 = 0.4;
            const PLATEAU_END: f64 = 0.5;
            const ZERO_CROSS: f64 = RISE_END * 0.5;
            let q = (p + ZERO_CROSS) % 1.0;
            let mut v = if q < RISE_END {
                -1.0 + 2.0 * (q / RISE_END)
            } else if q < PLATEAU_END {
                1.0
            } else {
                -1.0
            };
            v -= poly_blep((q - PLATEAU_END + 1.0) % 1.0, dt);
            v as f32
        }
        WAVE_NOISE => {
            // White noise hashed from the phase accumulator's bits
            // (splitmix64's finalizer): no RNG state, and every detuned
            // unison voice decorrelates on its own.
            let mut bits = phase.to_bits();
            bits ^= bits >> 33;
            bits = bits.wrapping_mul(0xff51_afd7_ed55_8ccd);
            bits ^= bits >> 33;
            bits = bits.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
            bits ^= bits >> 33;
            let unit = (bits >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0); // [0, 1)
            (unit * 2.0 - 1.0) as f32
        }
        // Saw, and any out-of-range value.
        _ => {
            let q = (p + 0.5) % 1.0;
            let mut v = 2.0 * q - 1.0;
            v -= poly_blep(q, dt);
            v as f32
        }
    }
}

/// [`waveform_sample`] skewed by `m` (0..1). Noise passes through
/// unchanged here; [`SkewOsc`] tilts it.
#[inline]
pub fn skewed_sample(waveform: i32, phase: f64, dt: f64, m: f64) -> f32 {
    if m <= 0.0 || waveform == WAVE_NOISE {
        return waveform_sample(waveform, phase, dt);
    }
    // Never closer to an end than two samples' worth, so neither part is
    // shorter than the BLEP windows.
    let edge = (1.0 - MAX_SPLIT).max(2.0 * dt).min(0.5);
    let split = (0.5 - (MAX_SPLIT - 0.5) * m.min(1.0)).clamp(edge, 1.0 - edge);
    let p = phase.rem_euclid(1.0);
    // The warped phase moves 0.5/split per cycle in the first part and
    // 0.5/(1 − split) in the second: the BLEP windows follow that speed.
    let (warped, speed) = if p < split {
        (0.5 * p / split, 0.5 / split)
    } else {
        (0.5 + 0.5 * (p - split) / (1.0 - split), 0.5 / (1.0 - split))
    };
    let v = waveform_sample(waveform, warped, (dt * speed).min(0.5));
    if waveform == WAVE_BLOCK {
        // Block becomes a pulse of duty `split`: take its DC (2·split − 1)
        // back out.
        v - (2.0 * split - 1.0) as f32
    } else {
        v
    }
}

/// A free-running basic oscillator with the skew, for demos and tests.
pub struct SkewOsc {
    pub waveform: i32,
    pub m: f64,
    phase: f64,
    /// Noise tilt: a one-pole low-pass the dark side blends toward.
    lp: f64,
    lp_a: f64,
}

/// The noise tilt's corner.
const TILT_HZ: f64 = 800.0;

impl SkewOsc {
    pub fn new(waveform: i32, m: f64, fs: f64) -> Self {
        Self {
            waveform,
            m,
            phase: 0.0,
            lp: 0.0,
            lp_a: 1.0 - (-TAU * TILT_HZ / fs).exp(),
        }
    }

    #[inline]
    pub fn next(&mut self, dt: f64) -> f32 {
        let v = skewed_sample(self.waveform, self.phase, dt, self.m);
        self.phase += dt;
        if self.waveform != WAVE_NOISE || self.m <= 0.0 {
            return v;
        }
        self.lp += self.lp_a * (v as f64 - self.lp);
        // A one-pole low-pass leaves white noise a/(2 − a) of its variance;
        // rescaled, the tilted noise stays at the white level.
        let dark = self.lp / (self.lp_a / (2.0 - self.lp_a)).sqrt();
        (v as f64 + self.m * (dark - v as f64)) as f32
    }
}
