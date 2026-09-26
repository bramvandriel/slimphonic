//! The Triadic Synth's per-sample building blocks: oscillators, the
//! filter, the pan law, the amplitude envelope and the cutoff fade.
//!
//! Every function keeps a fixed operation order and the same `f64`/`f32`
//! split throughout, so a render is reproducible bit for bit across
//! builds (`plugin_tests::render_is_deterministic`).

use resampling::envelope_curve;
use std::f64::consts::PI;

pub const WAVE_SINE: i32 = 1;
pub const WAVE_PYRAMID: i32 = 2;
pub const WAVE_BLOCK: i32 = 3;
pub const WAVE_SAW_BLOCK: i32 = 4;
pub const WAVE_NOISE: i32 = 5;

pub const FILTER_OFF: i32 = 0;
pub const FILTER_HP: i32 = 2;
pub const FILTER_BP: i32 = 3;

/// `2^x`. The base goes through `black_box` because LLVM rewrites a
/// literal `pow(2.0, x)` into `exp2(x)`, which is not always the same to
/// the last bit; `pow` is what every render so far was made with.
#[inline(always)]
pub fn pow2(x: f64) -> f64 {
    std::hint::black_box(2.0f64).powf(x)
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

/// Equal-power pan law: `pan` -1 (left) .. +1 (right), both gains
/// 1/sqrt(2) at centre, so loudness doesn't bump as a sound pans through.
pub fn pan_gains(pan: f64) -> (f64, f64) {
    let angle = (pan * 0.5 + 0.5) * (PI / 2.0);
    (angle.cos(), angle.sin())
}

/// One channel's 2-pole state-variable filter state (the trapezoidal
/// "TPT" SVF, Andrew Simper / cytomic.com), which yields LP, HP and BP
/// from one core.
#[derive(Clone, Copy, Default)]
pub struct Svf {
    ic1eq: f64,
    ic2eq: f64,
}

impl Svf {
    /// Filters one sample. Coefficients are computed per sample, so an
    /// envelope- or LFO-swept cutoff has no block-rate steps.
    pub fn process(
        &mut self,
        filter_type: i32,
        input: f32,
        cutoff_hz: f64,
        q: f64,
        sample_rate: f64,
    ) -> f32 {
        if filter_type == FILTER_OFF {
            return input;
        }
        let g = (PI * cutoff_hz / sample_rate).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v0 = input as f64;
        let v1 = a1 * self.ic1eq + a2 * (v0 - self.ic2eq);
        let v2 = self.ic2eq + a2 * self.ic1eq + a3 * (v0 - self.ic2eq);
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        match filter_type {
            FILTER_HP => (v0 - k * v1 - v2) as f32,
            FILTER_BP => v1 as f32,
            _ => v2 as f32,
        }
    }
}

/// The amplitude envelope's settings, read live every block, so a knob
/// moved during a held note is heard at once.
pub struct AdsrValues {
    pub attack_ms: f64,
    pub attack_tension: f64,
    pub hold_ms: f64,
    pub decay_ms: f64,
    pub decay_tension: f64,
    pub sustain: f64,
    pub release_ms: f64,
    pub release_tension: f64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Stage {
    #[default]
    Idle,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

/// AHDSR with per-stage tension ([`envelope_curve`], the curve the host's
/// envelope widgets draw). Unlike `resampling::AdsrEnvelope`, whose
/// settings are fixed at note-on, this one takes them on every advance,
/// and a retrigger keeps the old level until the first advance.
#[derive(Clone, Copy, Default)]
pub struct Envelope {
    pub stage: Stage,
    elapsed: f32,
    level: f32,
    release_start_level: f32,
}

impl Envelope {
    pub fn trigger(&mut self) {
        self.stage = Stage::Attack;
        self.elapsed = 0.0;
    }

    /// Enters Release from the current level, so a note-off mid-stage has
    /// no jump.
    pub fn release(&mut self) {
        if self.stage != Stage::Idle {
            self.release_start_level = self.level;
            self.stage = Stage::Release;
            self.elapsed = 0.0;
        }
    }

    /// Advances by `dt` seconds and returns the new level (0..1).
    pub fn advance(&mut self, dt: f32, a: &AdsrValues) -> f32 {
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Attack => {
                let attack_s = min_stage_secs((a.attack_ms / 1000.0) as f32);
                self.elapsed += dt;
                let t = at_most_one(self.elapsed / attack_s);
                self.level = envelope_curve(t, a.attack_tension as f32);
                if self.elapsed >= attack_s {
                    self.stage = Stage::Hold;
                    self.elapsed = 0.0;
                }
            }
            Stage::Hold => {
                // Zero by default, which passes in well under a sample.
                let hold_s = (a.hold_ms / 1000.0) as f32;
                self.level = 1.0;
                self.elapsed += dt;
                if self.elapsed >= hold_s {
                    self.stage = Stage::Decay;
                    self.elapsed = 0.0;
                }
            }
            Stage::Decay => {
                let decay_s = min_stage_secs((a.decay_ms / 1000.0) as f32);
                let sustain = clamp_unit(a.sustain as f32);
                self.elapsed += dt;
                let t = at_most_one(self.elapsed / decay_s);
                let shaped = envelope_curve(t, a.decay_tension as f32);
                self.level = 1.0 - shaped * (1.0 - sustain);
                if self.elapsed >= decay_s {
                    self.stage = Stage::Sustain;
                    self.elapsed = 0.0;
                }
            }
            Stage::Sustain => self.level = clamp_unit(a.sustain as f32),
            Stage::Release => {
                let release_s = min_stage_secs((a.release_ms / 1000.0) as f32);
                self.elapsed += dt;
                let t = at_most_one(self.elapsed / release_s);
                let shaped = envelope_curve(t, a.release_tension as f32);
                self.level = self.release_start_level * (1.0 - shaped);
                if self.elapsed >= release_s {
                    self.stage = Stage::Idle;
                    self.level = 0.0;
                }
            }
        }
        self.level
    }
}

/// A stage lasts at least 1 ms, so a zero time can't divide by zero.
fn min_stage_secs(s: f32) -> f32 {
    if s < 0.001 {
        0.001
    } else {
        s
    }
}

/// `t` capped at 1 (a NaN stays NaN, unlike `f32::min`).
fn at_most_one(t: f32) -> f32 {
    if t > 1.0 {
        1.0
    } else {
        t
    }
}

fn clamp_unit(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// The far ends a Fade In/Out Amount reaches: the filter's own 20 Hz
/// floor (a geometric sweep can't start at 0 Hz) and the top of hearing.
const FADE_RANGE_BOTTOM_HZ: f64 = 20.0;
const FADE_RANGE_TOP_HZ: f64 = 22_000.0;

/// Where a fade `amount` (-1..+1) points from `cutoff`: that fraction of
/// the room left below (negative) or above (positive), so ±100 % is
/// always the range's end and 0 is the cutoff itself.
pub fn fade_target_hz(cutoff: f64, amount: f64) -> f64 {
    let hz = if amount < 0.0 {
        cutoff + amount * cutoff
    } else {
        cutoff + amount * (FADE_RANGE_TOP_HZ - cutoff)
    };
    hz.clamp(FADE_RANGE_BOTTOM_HZ, FADE_RANGE_TOP_HZ)
}

/// The filter settings a voice's cutoff fade follows, read live.
pub struct FadeSettings {
    pub cutoff: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
    pub fade_out_amount: f64,
}

/// A voice's cutoff fade: on note-on from the Fade In start to the set
/// cutoff, on note-off from wherever it is to the Fade Out target. The
/// end point is live, so a Cutoff knob moved during a held note is
/// followed once the fade has landed. Progress is linear in time and the
/// sweep geometric in Hz (equal octaves per second, how a sweep is
/// heard; a linear-Hz sweep down from 22 kHz would spend most of its time
/// inaudibly high).
#[derive(Clone, Copy, Default)]
pub struct CutoffFade {
    from_hz: f64,
    elapsed: f32,
    releasing: bool,
}

impl CutoffFade {
    pub fn start(&mut self, from_hz: f64) {
        self.from_hz = from_hz;
        self.elapsed = 0.0;
        self.releasing = false;
    }

    /// Switches to the fade-out, from the cutoff as it is now, unless it
    /// already runs.
    pub fn release(&mut self, s: &FadeSettings) {
        if !self.releasing {
            self.from_hz = self.current_hz(s);
            self.elapsed = 0.0;
            self.releasing = true;
        }
    }

    pub fn reset(&mut self) {
        self.elapsed = 0.0;
        self.releasing = false;
    }

    pub fn current_hz(&self, s: &FadeSettings) -> f64 {
        let (to, ms) = if self.releasing {
            (fade_target_hz(s.cutoff, s.fade_out_amount), s.fade_out_ms)
        } else {
            (s.cutoff, s.fade_in_ms)
        };
        let mut progress = if ms > 0.0 {
            self.elapsed as f64 * 1000.0 / ms
        } else {
            1.0
        };
        if progress > 1.0 {
            progress = 1.0;
        }
        self.from_hz * (to / self.from_hz).powf(progress)
    }

    /// [`Self::current_hz`], then advances by `dt` seconds.
    pub fn next_hz(&mut self, s: &FadeSettings, dt: f32) -> f64 {
        let hz = self.current_hz(s);
        self.elapsed += dt;
        hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saw_pyramid_and_sine_start_silent() {
        for wave in [0, WAVE_SINE, WAVE_PYRAMID, WAVE_SAW_BLOCK] {
            let v = waveform_sample(wave, 0.0, 0.001);
            assert!(v.abs() < 0.01, "wave {wave} starts at {v}");
        }
    }

    #[test]
    fn noise_is_bounded_and_varies_with_phase() {
        let a = waveform_sample(WAVE_NOISE, 0.1, 0.01);
        let b = waveform_sample(WAVE_NOISE, 0.11, 0.01);
        assert!((-1.0..1.0).contains(&a) && (-1.0..1.0).contains(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn pan_is_equal_power() {
        let (l, r) = pan_gains(0.0);
        assert!((l - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!((l * l + r * r - 1.0).abs() < 1e-12);
        let (l, r) = pan_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-12 && r.abs() < 1e-12);
    }

    #[test]
    fn fade_targets_reach_the_range_ends() {
        assert_eq!(fade_target_hz(1000.0, 0.0), 1000.0);
        assert_eq!(fade_target_hz(1000.0, 1.0), FADE_RANGE_TOP_HZ);
        assert_eq!(fade_target_hz(1000.0, -1.0), FADE_RANGE_BOTTOM_HZ);
    }

    #[test]
    fn envelope_runs_attack_to_sustain_then_releases_to_idle() {
        let a = AdsrValues {
            attack_ms: 1.0,
            attack_tension: 0.0,
            hold_ms: 0.0,
            decay_ms: 1.0,
            decay_tension: 0.0,
            sustain: 0.5,
            release_ms: 1.0,
            release_tension: 0.0,
        };
        let mut env = Envelope::default();
        env.trigger();
        let dt = 1.0 / 48_000.0;
        for _ in 0..500 {
            env.advance(dt, &a);
        }
        assert_eq!(env.stage, Stage::Sustain);
        assert_eq!(env.advance(dt, &a), 0.5);
        env.release();
        for _ in 0..500 {
            env.advance(dt, &a);
        }
        assert_eq!(env.stage, Stage::Idle);
    }
}
