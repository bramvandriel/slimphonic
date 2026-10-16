//! The Triadic Synth's six basic waveforms and the freedom control's
//! meaning for them: a skew.
//!
//! [`waveform_sample`] is the Triadic Synth's oscillator (PolyBLEP/BLAMP
//! band-limited); its phase wraps avoid `%` (an `fmod` call) but give the
//! same bits (`tests::the_wraps_match_fmod_bit_for_bit`). The skew is a phase-distortion warp, Casio-CZ style: the half-cycle point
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

/// `x.floor()` without the libm call baseline x86-64 makes for it (SSE2
/// has no rounding instruction): a truncating conversion, one less for a
/// negative non-integer. Equal to `floor` for every input: from 2^52 up
/// every `f64` is a whole number, and that range (with NaN and the
/// infinities) goes to `floor` itself.
#[inline(always)]
fn floor(x: f64) -> f64 {
    const EXACT: f64 = 4_503_599_627_370_496.0; // 2^52
    if x.abs() < EXACT {
        let t = x as i64 as f64;
        if t > x {
            t - 1.0
        } else {
            // The sign only matters for -0.0, which converts to 0.0.
            t.copysign(x)
        }
    } else {
        x.floor()
    }
}

/// `x` wrapped into [0, 1] bit for bit as `x % 1.0`, plus 1 when
/// negative, wraps it (that sum can round up to 1.0, and a negative whole
/// number gives -0.0), without `%`'s `fmod` call, which costs more the
/// larger the unwrapped phase grows. For a negative non-integer both
/// compute x + n + 1 exactly before one rounding, so they round alike.
#[inline(always)]
fn wrap_phase(x: f64) -> f64 {
    if (0.0..1.0).contains(&x) {
        return x;
    }
    let p = x - floor(x);
    if p == 0.0 {
        0.0f64.copysign(x)
    } else {
        p
    }
}

/// `v % 1.0` for `v` in [0, 2): exact either way.
#[inline(always)]
fn wrap_once(v: f64) -> f64 {
    if v >= 1.0 {
        v - 1.0
    } else {
        v
    }
}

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
    // `p` is in [0, 1], so every `wrap_once` below gets a value in [0, 2).
    let p = wrap_phase(phase);
    match waveform {
        WAVE_SINE => (p * 2.0 * PI).sin() as f32,
        WAVE_PYRAMID => {
            // Corners of the naive triangle sit at q = 0 (a valley) and
            // q = 0.5 (a peak) in this shifted coordinate.
            let q = wrap_once(p + 0.25);
            let mut v = if q < 0.5 {
                4.0 * q - 1.0
            } else {
                3.0 - 4.0 * q
            };
            v += 4.0 * dt * (poly_blamp(q, dt) - poly_blamp(wrap_once(q + 0.5), dt));
            v as f32
        }
        WAVE_BLOCK => {
            let mut v = if p < 0.5 { 1.0 } else { -1.0 };
            v += poly_blep(p, dt);
            v -= poly_blep(wrap_once(p + 0.5), dt);
            v as f32
        }
        WAVE_SAW_BLOCK => {
            // A ramp up to a short flat top, then a drop to a flat bottom.
            // Only the drop is a real step; the rise-to-plateau corner is
            // a gentle slope change and left uncorrected.
            const RISE_END: f64 = 0.4;
            const PLATEAU_END: f64 = 0.5;
            const ZERO_CROSS: f64 = RISE_END * 0.5;
            let q = wrap_once(p + ZERO_CROSS);
            let mut v = if q < RISE_END {
                -1.0 + 2.0 * (q / RISE_END)
            } else if q < PLATEAU_END {
                1.0
            } else {
                -1.0
            };
            v -= poly_blep(wrap_once(q - PLATEAU_END + 1.0), dt);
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
            let q = wrap_once(p + 0.5);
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
    Skew::new(m).sample(waveform, phase, dt)
}

/// A skew `m` with the part of the warp only `m` sets worked out once,
/// for an oscillator drawing many samples at one `m`: [`Self::sample`] is
/// [`skewed_sample`] bit for bit.
#[derive(Clone, Copy, Debug)]
pub struct Skew {
    m: f64,
    /// The half-cycle point before the per-sample clamp to the edges
    /// (which follow `dt`).
    split: f64,
}

impl Skew {
    #[inline]
    pub fn new(m: f64) -> Self {
        Self {
            m,
            split: 0.5 - (MAX_SPLIT - 0.5) * m.min(1.0),
        }
    }

    #[inline]
    pub fn sample(&self, waveform: i32, phase: f64, dt: f64) -> f32 {
        if self.m <= 0.0 || waveform == WAVE_NOISE {
            return waveform_sample(waveform, phase, dt);
        }
        // Never closer to an end than two samples' worth, so neither part
        // is shorter than the BLEP windows.
        let edge = (1.0 - MAX_SPLIT).max(2.0 * dt).min(0.5);
        let split = self.split.clamp(edge, 1.0 - edge);
        let p = wrap_phase(phase);
        // The warped phase moves 0.5/split per cycle in the first part and
        // 0.5/(1 − split) in the second: the BLEP windows follow that speed.
        let (warped, speed) = if p < split {
            (0.5 * p / split, 0.5 / split)
        } else {
            (0.5 + 0.5 * (p - split) / (1.0 - split), 0.5 / (1.0 - split))
        };
        let v = waveform_sample(waveform, warped, (dt * speed).min(0.5));
        if waveform == WAVE_BLOCK {
            // Block becomes a pulse of duty `split`: take its DC
            // (2·split − 1) back out.
            v - (2.0 * split - 1.0) as f32
        } else {
            v
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use xorshift::XorShift64Star;

    /// `waveform_sample` as it was written with `%`: the reference the
    /// wraps must match bit for bit.
    fn fmod_waveform_sample(waveform: i32, phase: f64, dt: f64) -> f32 {
        let mut p = phase % 1.0;
        if p < 0.0 {
            p += 1.0;
        }
        match waveform {
            WAVE_SINE => (p * 2.0 * PI).sin() as f32,
            WAVE_PYRAMID => {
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
                let q = (p + 0.2) % 1.0;
                let mut v = if q < 0.4 {
                    -1.0 + 2.0 * (q / 0.4)
                } else if q < 0.5 {
                    1.0
                } else {
                    -1.0
                };
                v -= poly_blep((q - 0.5 + 1.0) % 1.0, dt);
                v as f32
            }
            WAVE_NOISE => waveform_sample(waveform, phase, dt),
            _ => {
                let q = (p + 0.5) % 1.0;
                let mut v = 2.0 * q - 1.0;
                v -= poly_blep(q, dt);
                v as f32
            }
        }
    }

    /// `skewed_sample` as it was written with `rem_euclid`.
    fn fmod_skewed_sample(waveform: i32, phase: f64, dt: f64, m: f64) -> f32 {
        if m <= 0.0 || waveform == WAVE_NOISE {
            return fmod_waveform_sample(waveform, phase, dt);
        }
        let edge = (1.0 - MAX_SPLIT).max(2.0 * dt).min(0.5);
        let split = (0.5 - (MAX_SPLIT - 0.5) * m.min(1.0)).clamp(edge, 1.0 - edge);
        let p = phase.rem_euclid(1.0);
        let (warped, speed) = if p < split {
            (0.5 * p / split, 0.5 / split)
        } else {
            (0.5 + 0.5 * (p - split) / (1.0 - split), 0.5 / (1.0 - split))
        };
        let v = fmod_waveform_sample(waveform, warped, (dt * speed).min(0.5));
        if waveform == WAVE_BLOCK {
            v - (2.0 * split - 1.0) as f32
        } else {
            v
        }
    }

    fn same(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
    }

    /// Phases where a wrap could differ: whole and quarter numbers of both
    /// signs and the zeros, one ulp either side of them, tiny negatives
    /// (whose wrap rounds up to 1.0), huge magnitudes, the non-finite ones,
    /// plus random phases at every scale from 1e-6 to 1e9 cycles, both
    /// signs.
    fn phases() -> Vec<f64> {
        let mut out = vec![
            0.0,
            -0.0,
            1e-300,
            -1e-300,
            -1e-17,
            -5e-324,
            f64::MIN_POSITIVE,
            4_503_599_627_370_496.0,
            -4_503_599_627_370_496.0,
            4_503_599_627_370_495.5,
            -4_503_599_627_370_495.5,
            9.3e18,
            -9.3e18,
            1e300,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        for n in -40..=40 {
            let x = n as f64 * 0.25;
            out.extend([x, x.next_up(), x.next_down()]);
        }
        let mut rng = XorShift64Star::new(0x5EED_0FF0_0D15);
        for _ in 0..400_000 {
            let unit = (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64;
            let scale = 10f64.powi(rng.next_below(16) as i32 - 6);
            let sign = if rng.next_below(2) == 0 { 1.0 } else { -1.0 };
            out.push(sign * unit * scale);
        }
        out
    }

    #[test]
    fn the_wraps_match_fmod_bit_for_bit() {
        let phases = phases();
        for &x in &phases {
            assert!(same(floor(x), x.floor()), "floor({x:e})");
            let mut old = x % 1.0;
            if old < 0.0 {
                old += 1.0;
            }
            assert!(same(wrap_phase(x), old), "wrap_phase({x:e})");
            assert!(same(wrap_phase(x), x.rem_euclid(1.0)), "rem_euclid({x:e})");
            let v = x.abs() % 2.0;
            assert!(same(wrap_once(v), v % 1.0), "wrap_once({v:e})");
        }
        for (dt, m) in [
            (0.0001, 0.0),
            (0.004, 0.3),
            (0.02, 0.9),
            (0.3, 1.0),
            (0.6, 1.4),
            (0.01, -0.2),
            (0.01, f64::NAN),
        ] {
            for w in 0..=WAVE_NOISE + 1 {
                for &x in &phases {
                    let new = skewed_sample(w, x, dt, m);
                    let old = fmod_skewed_sample(w, x, dt, m);
                    assert!(
                        same(new as f64, old as f64),
                        "wave {w} at {x:e}, dt {dt}, m {m}: {new} vs {old}"
                    );
                }
            }
        }
    }
}
