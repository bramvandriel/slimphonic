//! The Triadic Synth's six basic waveforms ([`BasicWave`]) and the
//! freedom control's meaning for them: a skew, and for Noise a spectral
//! slope. Their names and order are [`crate::waveform`]'s.
//!
//! [`waveform_sample`] is the Triadic Synth's oscillator (PolyBLEP/BLAMP
//! band-limited); its phase wraps avoid `%` (an `fmod` call) but give the
//! same bits (`tests::the_wraps_match_fmod_bit_for_bit`). The skew is a
//! phase-distortion warp, Casio-CZ style: the half-cycle point
//! moves from 0.5 toward 1 − [`MAX_SPLIT`] as m rises (linearly), so the
//! first half of every waveform compresses and the second stretches: the
//! peak comes early with a long tail to the right (skewed right). Sine
//! becomes a CZ-like ramp, Triangle leans toward a saw, Block becomes a
//! pulse (its DC removed), Saw and Saw-Block get two slopes. At m = 0 the
//! warp is skipped and the sample is the unskewed one, bit for bit.
//!
//! Noise has no cycle to skew: for it freedom is the spectral slope,
//! 1/f^(2m) in power ([`NoiseSlope`]: white at 0, pink at 0.5, brown at 1),
//! which needs filter state, so it lives in [`Shape`] (an oscillator's
//! block settings) with a [`NoiseState`] per noise stream; the stateless
//! [`skewed_sample`] leaves noise white. The plugin and the panel both
//! play noise through [`Shape`].

use std::f64::consts::{PI, TAU};

/// A waveform [`waveform_sample`] plays, PolyBLEP/BLAMP band-limited (but
/// Noise).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasicWave {
    Sine,
    Triangle,
    Block,
    Saw,
    SawBlock,
    Noise,
}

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
/// slope) rather than a step; used for Triangle's two corners.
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
/// Triangle and Saw-Block are shifted so a rising zero crossing sits at
/// phase 0: a fresh voice starts silent instead of jumping to the
/// waveform's extreme, which would click on a zero attack. Block has no
/// neutral point, so it is only band-limited.
#[inline(always)]
pub fn waveform_sample(waveform: BasicWave, phase: f64, dt: f64) -> f32 {
    // `p` is in [0, 1], so every `wrap_once` below gets a value in [0, 2).
    let p = wrap_phase(phase);
    match waveform {
        BasicWave::Sine => (p * 2.0 * PI).sin() as f32,
        BasicWave::Triangle => {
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
        BasicWave::Block => {
            let mut v = if p < 0.5 { 1.0 } else { -1.0 };
            v += poly_blep(p, dt);
            v -= poly_blep(wrap_once(p + 0.5), dt);
            v as f32
        }
        BasicWave::SawBlock => {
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
        BasicWave::Noise => {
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
        BasicWave::Saw => {
            let q = wrap_once(p + 0.5);
            let mut v = 2.0 * q - 1.0;
            v -= poly_blep(q, dt);
            v as f32
        }
    }
}

/// [`waveform_sample`] skewed by `m` (0..1). Noise passes through
/// unchanged here; [`Shape`] gives it its slope.
#[inline]
pub fn skewed_sample(waveform: BasicWave, phase: f64, dt: f64, m: f64) -> f32 {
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
    pub fn sample(&self, waveform: BasicWave, phase: f64, dt: f64) -> f32 {
        if self.m <= 0.0 || waveform == BasicWave::Noise {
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
        if waveform == BasicWave::Block {
            // Block becomes a pulse of duty `split`: take its DC
            // (2·split − 1) back out.
            v - (2.0 * split - 1.0) as f32
        } else {
            v
        }
    }
}

/// The noise slope filter's most sections: poles [`SLOPE_SPACING`] apart
/// from [`SLOPE_LOWEST_HZ`] up, as many as sit below the sample rate (six
/// at 44.1 and 48 kHz, seven at 96 and 192 kHz; one above it would be all
/// but a no-op).
const SLOPE_SECTIONS: usize = 7;
/// Below the lowest pole even brown noise stays flat, so its level is not
/// all sub-bass.
const SLOPE_LOWEST_HZ: f64 = 20.0;
/// Two octaves between poles: from 100 Hz to 10 kHz at 48 kHz the slope
/// ripples under 0.2 dB at pink and 0.4 dB at brown, most of it the
/// matched-z sections' bend toward Nyquist (one octave apart is no better).
const SLOPE_SPACING: f64 = 4.0;
/// The DC block in front of the sections: the brown end's integrator would
/// otherwise turn any DC into a wandering offset.
const NOISE_DC_HZ: f64 = 5.0;
/// Log-spaced points the loudness normalization integrates the response
/// over: within 0.05 dB of a dense integral.
const GAIN_POINTS: usize = 32;

/// Noise's spectral slope for one oscillator's block: 1/f^(2m) in power,
/// white at m = 0, pink (−3 dB/octave) at 0.5, brown (−6 dB/octave) at 1,
/// continuous in between, as loud as the white noise throughout: at its
/// K-weighted level ([`crate::loudness`], ITU-R BS.1770's weighting, why
/// there), not its RMS. At one RMS the slope moved the energy into the
/// bass, where the ear hears less of it, so brown sounded quieter than
/// white; matched by loudness, pink's RMS sits about 2.6 dB above
/// white's and brown's about 9 dB (at 48 kHz).
///
/// Why this filter: a fixed pink filter (Paul Kellet's, Voss-McCartney)
/// has one slope, and blending white, pink and brown signals gives a
/// spectrum that bends rather than a slope. A cascade of first-order
/// shelves whose poles sit a fixed ratio R apart, each zero at its pole
/// times R^m, falls by 20·log10(R^m) dB per factor R: an average slope of
/// exactly −6.02·m dB/octave, for any m. At m = 0 every zero sits on its
/// pole (white); at m = 1 each on the next pole up, which leaves one leaky
/// integrator (brown). Per sample: a DC block and six or seven sections,
/// each in transposed direct form II (one add on the sample's path, the
/// state update beside it). At m = 0 nothing runs and the white sample
/// passes as it is; a move off 0 starts the filter from rest, as a note
/// does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseSlope {
    m: f64,
    fs: f64,
    /// How many of `pole`/`zero` are in use (the poles below `fs`).
    sections: usize,
    pole: [f64; SLOPE_SECTIONS],
    zero: [f64; SLOPE_SECTIONS],
    dc: f64,
    /// Brings the output to the white input's K-weighted level.
    gain: f64,
}

/// One noise stream's slope-filter states (the DC block's first, then one
/// per section). The default is a fresh start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoiseState {
    s: [f64; SLOPE_SECTIONS + 1],
}

/// Freedom as the slope uses it: 0..1, NaN taken as 0.
fn slope_freedom(m: f64) -> f64 {
    if m > 0.0 {
        m.min(1.0)
    } else {
        0.0
    }
}

impl NoiseSlope {
    /// The slope for freedom `m` at sample rate `fs`. It integrates the
    /// response for the gain (a few microseconds): make it when `m` or `fs`
    /// changes (see [`Self::update`]), not per sample.
    pub fn new(m: f64, fs: f64) -> Self {
        let m = slope_freedom(m);
        let mut pole = [0.0; SLOPE_SECTIONS];
        let mut zero = [0.0; SLOPE_SECTIONS];
        let zero_ratio = SLOPE_SPACING.powf(m);
        let mut sections = 0;
        let mut hz = SLOPE_LOWEST_HZ;
        while sections < SLOPE_SECTIONS && hz < fs {
            pole[sections] = (-TAU * hz / fs).exp();
            zero[sections] = (-TAU * hz * zero_ratio / fs).exp();
            sections += 1;
            hz *= SLOPE_SPACING;
        }
        let mut slope = Self {
            m,
            fs,
            sections,
            pole,
            zero,
            dc: (-TAU * NOISE_DC_HZ / fs).exp(),
            gain: 1.0,
        };
        if m > 0.0 {
            slope.gain = slope.loudness_gain();
        }
        slope
    }

    /// True when [`Self::process`] runs the filter, so a stream's
    /// [`NoiseState`] changes with every sample; at m = 0 it passes the
    /// white sample through and leaves the state alone.
    #[inline]
    pub fn keeps_state(&self) -> bool {
        self.m > 0.0
    }

    /// Remade only if `m` or `fs` changed.
    pub fn update(&mut self, m: f64, fs: f64) {
        if slope_freedom(m) != self.m || fs != self.fs {
            *self = Self::new(m, fs);
        }
    }

    /// |H|² at `hz`, without the gain.
    fn response_power(&self, hz: f64) -> f64 {
        let c = (TAU * hz / self.fs).cos();
        let section = |zero: f64, pole: f64| {
            (1.0 - 2.0 * zero * c + zero * zero) / (1.0 - 2.0 * pole * c + pole * pole)
        };
        let mut h = section(1.0, self.dc);
        for i in 0..self.sections {
            h *= section(self.zero[i], self.pole[i]);
        }
        h
    }

    /// The gain that gives the output a white input's K-weighted power:
    /// √(∫|K|² df / ∫|H|²·|K|² df) from 0 to Nyquist, both by the trapezoid
    /// rule over the same log-spaced points from 1 Hz (below that the DC
    /// block and K's high-pass leave next to nothing).
    fn loudness_gain(&self) -> f64 {
        let k = crate::loudness::KWeighting::new(self.fs);
        let (lo, hi) = (1.0f64, 0.5 * self.fs);
        let step = (hi / lo).ln() / (GAIN_POINTS - 1) as f64;
        // ∫ g df = ∫ g·f d(ln f); the trapezoid's end halves and the step
        // cancel in the ratio.
        let (mut white, mut sloped) = (0.0, 0.0);
        for i in 0..GAIN_POINTS {
            let f = lo * (step * i as f64).exp();
            let end = if i == 0 || i == GAIN_POINTS - 1 {
                0.5
            } else {
                1.0
            };
            let weighted = k.power_at(f) * f * end;
            white += weighted;
            sloped += weighted * self.response_power(f);
        }
        (white / sloped).sqrt()
    }

    /// One white sample through the slope; at m = 0 the sample itself, bit
    /// for bit, with the states left alone.
    #[inline]
    pub fn process(&self, state: &mut NoiseState, white: f32) -> f32 {
        if self.m <= 0.0 {
            return white;
        }
        // Each stage is (1 − z·q)/(1 − p·q), q the unit delay: y = v + s,
        // then s = p·y − z·v. The DC block is the stage with z = 1.
        let s = &mut state.s;
        let v = white as f64;
        let mut y = v + s[0];
        s[0] = self.dc * y - v;
        for i in 0..self.sections {
            let v = y;
            y = v + s[i + 1];
            s[i + 1] = self.pole[i] * y - self.zero[i] * v;
        }
        (y * self.gain) as f32
    }
}

/// One basic oscillator's settings for a block, from its freedom: the
/// skew, and Noise's slope. [`Self::sample`] is [`Skew::sample`] for every
/// waveform but Noise, which also goes through the slope.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub skew: Skew,
    pub slope: NoiseSlope,
}

impl Shape {
    pub fn new(m: f64, fs: f64) -> Self {
        Self {
            skew: Skew::new(m),
            slope: NoiseSlope::new(m, fs),
        }
    }

    /// True when [`Self::sample`] of `waveform` changes its `noise` state:
    /// Noise with a slope (white Noise and the rest are pure functions of
    /// the phase).
    #[inline]
    pub fn keeps_state(&self, waveform: BasicWave) -> bool {
        waveform == BasicWave::Noise && self.slope.keeps_state()
    }

    /// `noise` is this stream's slope state, touched only by Noise.
    #[inline]
    pub fn sample(&self, waveform: BasicWave, phase: f64, dt: f64, noise: &mut NoiseState) -> f32 {
        let v = self.skew.sample(waveform, phase, dt);
        if waveform == BasicWave::Noise {
            self.slope.process(noise, v)
        } else {
            v
        }
    }
}

/// A free-running basic oscillator at one freedom, as the synth plays it
/// for a single voice: for the panel's display, demos and tests.
pub struct SkewOsc {
    pub waveform: BasicWave,
    shape: Shape,
    phase: f64,
    noise: NoiseState,
}

impl SkewOsc {
    pub fn new(waveform: BasicWave, m: f64, fs: f64) -> Self {
        Self {
            waveform,
            shape: Shape::new(m, fs),
            phase: 0.0,
            noise: NoiseState::default(),
        }
    }

    #[inline]
    pub fn next(&mut self, dt: f64) -> f32 {
        let v = self
            .shape
            .sample(self.waveform, self.phase, dt, &mut self.noise);
        self.phase += dt;
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xorshift::XorShift64Star;

    /// `waveform_sample` as it was written with `%`: the reference the
    /// wraps must match bit for bit.
    fn fmod_waveform_sample(waveform: BasicWave, phase: f64, dt: f64) -> f32 {
        let mut p = phase % 1.0;
        if p < 0.0 {
            p += 1.0;
        }
        match waveform {
            BasicWave::Sine => (p * 2.0 * PI).sin() as f32,
            BasicWave::Triangle => {
                let q = (p + 0.25) % 1.0;
                let mut v = if q < 0.5 {
                    4.0 * q - 1.0
                } else {
                    3.0 - 4.0 * q
                };
                v += 4.0 * dt * (poly_blamp(q, dt) - poly_blamp((q + 0.5) % 1.0, dt));
                v as f32
            }
            BasicWave::Block => {
                let mut v = if p < 0.5 { 1.0 } else { -1.0 };
                v += poly_blep(p, dt);
                v -= poly_blep((p + 0.5) % 1.0, dt);
                v as f32
            }
            BasicWave::SawBlock => {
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
            BasicWave::Noise => waveform_sample(waveform, phase, dt),
            BasicWave::Saw => {
                let q = (p + 0.5) % 1.0;
                let mut v = 2.0 * q - 1.0;
                v -= poly_blep(q, dt);
                v as f32
            }
        }
    }

    /// `skewed_sample` as it was written with `rem_euclid`.
    fn fmod_skewed_sample(waveform: BasicWave, phase: f64, dt: f64, m: f64) -> f32 {
        if m <= 0.0 || waveform == BasicWave::Noise {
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
        if waveform == BasicWave::Block {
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
            for w in crate::waveform::basic_waves() {
                for &x in &phases {
                    let new = skewed_sample(w, x, dt, m);
                    let old = fmod_skewed_sample(w, x, dt, m);
                    assert!(
                        same(new as f64, old as f64),
                        "wave {w:?} at {x:e}, dt {dt}, m {m}: {new} vs {old}"
                    );
                }
            }
        }
    }

    /// `n` samples of Noise at freedom `m` and rate `fs`, as one voice of
    /// the synth plays it, after a second's warm-up.
    fn noise(m: f64, fs: f64, n: usize) -> Vec<f32> {
        let mut osc = SkewOsc::new(BasicWave::Noise, m, fs);
        let dt = 220.0 / fs;
        (0..fs as usize).for_each(|_| {
            osc.next(dt);
        });
        (0..n).map(|_| osc.next(dt)).collect()
    }

    fn rms_db(x: &[f32]) -> f64 {
        let ms = x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len() as f64;
        10.0 * ms.log10()
    }

    /// The power spectral density's slope over 100 Hz-10 kHz, dB/octave:
    /// Welch-averaged Hann spectra summed into third-octave bands, each
    /// band's power per Hz, a least-squares line through them over log2 f.
    fn slope_db_per_octave(x: &[f32], fs: f64) -> f64 {
        const N: usize = 8192;
        let twiddles = fft::precompute_twiddles(N);
        let window = fft::hann_window(N);
        let mut psd = vec![0.0f64; N / 2 + 1];
        for seg in x.windows(N).step_by(N / 2) {
            let p = fft::power_spectrum_with_twiddles(seg, &window, &twiddles);
            for (a, b) in psd.iter_mut().zip(p) {
                *a += b as f64;
            }
        }
        let bin_hz = fs / N as f64;
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        let mut centre = 100.0f64;
        while centre <= 10_000.0 * 1.001 {
            let (lo, hi) = (
                centre * 2f64.powf(-1.0 / 6.0),
                centre * 2f64.powf(1.0 / 6.0),
            );
            let (a, b) = (
                (lo / bin_hz).ceil() as usize,
                (hi / bin_hz).floor() as usize,
            );
            let density = psd[a..=b].iter().sum::<f64>() / (b + 1 - a) as f64;
            xs.push(centre.log2());
            ys.push(10.0 * density.log10());
            centre *= 2f64.powf(1.0 / 3.0);
        }
        let n = xs.len() as f64;
        let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
        let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
        let sxx: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
        sxy / sxx
    }

    /// Freedom sweeps Noise from white through pink to brown: the measured
    /// slope within 0.5 dB/octave of −6·m (0, −3, −6 at 0, 0.5, 1), as loud
    /// as the white noise (its K-weighted level, measured by filtering the
    /// output, within 1 dB), with no DC, at three rates.
    #[test]
    fn noise_freedom_slopes_white_to_pink_to_brown_at_one_loudness() {
        let mut report = String::new();
        let mut failed = false;
        for fs in [44_100.0, 48_000.0, 96_000.0] {
            let n = 1 << 19;
            let k = crate::loudness::KWeighting::new(fs);
            let white = noise(0.0, fs, n);
            let (white_k, white_rms) = (k.level_db(&white), rms_db(&white));
            for m in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let x = noise(m, fs, n);
                let slope = slope_db_per_octave(&x, fs);
                let loudness = k.level_db(&x) - white_k;
                let rms = rms_db(&x) - white_rms;
                let mean = x.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
                let rms_linear = 10f64.powf(rms_db(&x) / 20.0);
                report += &format!(
                    "{fs} Hz, m {m}: {slope:+.2} dB/oct, K-weighted {loudness:+.2} dB, \
                     RMS {rms:+.2} dB, mean {:.4} of rms\n",
                    mean / rms_linear
                );
                failed |= (slope + 6.0 * m).abs() > 0.5;
                failed |= loudness.abs() > 1.0;
                failed |= (mean / rms_linear).abs() > 0.02;
            }
        }
        println!("{report}");
        assert!(!failed, "{report}");
    }

    /// At freedom 0 (and below, and NaN) Noise is the white noise it always
    /// was, bit for bit, through `Shape` as through `waveform_sample`.
    #[test]
    fn noise_at_freedom_zero_is_white_bit_for_bit() {
        for m in [0.0, -0.4, f64::NAN] {
            let mut osc = SkewOsc::new(BasicWave::Noise, m, 48_000.0);
            let dt = 0.004_7;
            let mut phase = 0.0;
            for i in 0..20_000 {
                let want = waveform_sample(BasicWave::Noise, phase, dt);
                phase += dt;
                assert_eq!(osc.next(dt).to_bits(), want.to_bits(), "m {m}, sample {i}");
            }
        }
    }

    /// A slope's coefficients are remade only when freedom or the rate
    /// changes, and the same inputs give the same output (no hidden state
    /// outside `NoiseState`).
    #[test]
    fn noise_slope_updates_only_on_change_and_is_deterministic() {
        let mut slope = NoiseSlope::new(0.3, 48_000.0);
        let before = slope;
        slope.update(0.3, 48_000.0);
        assert_eq!(slope, before);
        slope.update(0.6, 48_000.0);
        assert_eq!(slope, NoiseSlope::new(0.6, 48_000.0));
        slope.update(1.7, 48_000.0);
        assert_eq!(slope, NoiseSlope::new(1.0, 48_000.0));
        assert_eq!(noise(0.6, 48_000.0, 4096), noise(0.6, 48_000.0, 4096));
    }
}
