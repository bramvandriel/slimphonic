//! The Triadic Synth's per-sample building blocks: oscillators, the
//! filter, the pan law and the cutoff fade (the amplitude envelope is
//! the shared `envelope` crate).
//!
//! Every function keeps a fixed operation order and the same `f64`/`f32`
//! split throughout, so a render is reproducible bit for bit across
//! builds (`plugin_tests::render_is_deterministic`).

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

/// How tightly the inner unison voices bunch toward the centre: voice
/// pair `t` (0..1, innermost to outermost) sits at `(e^(c t) - 1) /
/// (e^c - 1)` of the Detune. Vital's default Detune Power; for 7 voices it
/// gives 0.19 / 0.49 / 1, close to the JP-8000 supersaw's measured 0.18 /
/// 0.57 / 1 (Szabo 2010). Uneven spacing also keeps the voices' beats
/// from repeating as one periodic sweep, which even spacing does.
const UNISON_DETUNE_CURVE: f64 = 1.5;

/// Unison voice `k` of `n`: its detune as a fraction of the Detune
/// (-1..1, sharp positive) and its side (-1 left, +1 right, 0 centre).
/// An odd count's voice 0 is the centre voice; the rest come in pairs
/// that share one detune, one voice of each pair on each side, the sharp
/// one on alternating sides from pair to pair, so each channel holds both
/// sharp and flat voices (Vital's layout). One voice is (0, 0).
pub fn unison_voice(n: usize, k: usize) -> (f64, f64) {
    if n < 2 || (n % 2 == 1 && k == 0) {
        return (0.0, 0.0);
    }
    let (pair, member) = if n % 2 == 1 {
        ((k - 1) / 2, (k - 1) % 2)
    } else {
        (k / 2, k % 2)
    };
    let t = if n % 2 == 1 {
        (pair + 1) as f64 / (n / 2) as f64
    } else {
        (2 * pair + 1) as f64 / (n - 1) as f64
    };
    let position = ((UNISON_DETUNE_CURVE * t).exp() - 1.0) / (UNISON_DETUNE_CURVE.exp() - 1.0);
    let left = member == 0;
    let sharp = left == (pair % 2 == 0);
    (
        if sharp { position } else { -position },
        if left { -1.0 } else { 1.0 },
    )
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

/// The far ends a Fade In/Out Semitones reaches: the filter's own 20 Hz
/// floor (a geometric sweep can't start at 0 Hz) and the top of hearing.
const FADE_RANGE_BOTTOM_HZ: f64 = 20.0;
const FADE_RANGE_TOP_HZ: f64 = 22_000.0;

/// Where a fade `semitones` (-48..+48) points from `cutoff`: that many
/// semitones away, kept inside the filter's own range. 0 is the cutoff
/// itself (no fade).
pub fn fade_target_hz(cutoff: f64, semitones: f64) -> f64 {
    (cutoff * (semitones / 12.0).exp2()).clamp(FADE_RANGE_BOTTOM_HZ, FADE_RANGE_TOP_HZ)
}

/// The filter settings a voice's cutoff fade follows, read live.
pub struct FadeSettings {
    pub cutoff: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
    pub fade_out_semitones: f64,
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

    pub fn current_hz(&self, s: &FadeSettings) -> f64 {
        let (to, ms) = if self.releasing {
            (
                fade_target_hz(s.cutoff, s.fade_out_semitones),
                s.fade_out_ms,
            )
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
    fn unison_voices_are_symmetric_and_balanced_per_side() {
        assert_eq!(unison_voice(1, 0), (0.0, 0.0));
        for n in 2..=7 {
            let voices: Vec<(f64, f64)> = (0..n).map(|k| unison_voice(n, k)).collect();
            let detune_sum: f64 = voices.iter().map(|v| v.0).sum();
            assert!(detune_sum.abs() < 1e-12, "{n} voices: detunes cancel");
            let outer = voices.iter().map(|v| v.0.abs()).fold(0.0, f64::max);
            assert!(
                (outer - 1.0).abs() < 1e-12,
                "{n} voices: the outer pair is the Detune"
            );
            for side in [-1.0, 1.0] {
                let count = voices.iter().filter(|v| v.1 == side).count();
                assert_eq!(count, n / 2, "{n} voices: as many left as right");
            }
            assert_eq!(voices.iter().filter(|v| v.1 == 0.0).count(), n % 2);
            if n >= 4 {
                for side in [-1.0, 1.0] {
                    let sharp = voices.iter().filter(|v| v.1 == side && v.0 > 0.0).count();
                    assert!(
                        sharp > 0 && sharp < n / 2,
                        "{n} voices: both sharp and flat on {side}"
                    );
                }
            }
        }
    }

    #[test]
    fn unison_detune_bunches_toward_the_centre() {
        let positions: Vec<f64> = (1..7)
            .step_by(2)
            .map(|k| unison_voice(7, k).0.abs())
            .collect();
        assert!((positions[0] - 0.186).abs() < 0.001, "{positions:?}");
        assert!((positions[1] - 0.494).abs() < 0.001, "{positions:?}");
        assert_eq!(positions[2], 1.0);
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
    fn fade_targets_are_semitones_from_the_cutoff_inside_the_range() {
        assert_eq!(fade_target_hz(1000.0, 0.0), 1000.0);
        assert!((fade_target_hz(1000.0, 12.0) - 2000.0).abs() < 1e-9);
        assert!((fade_target_hz(1000.0, -12.0) - 500.0).abs() < 1e-9);
        assert_eq!(fade_target_hz(10_000.0, 48.0), FADE_RANGE_TOP_HZ);
        assert_eq!(fade_target_hz(100.0, -48.0), FADE_RANGE_BOTTOM_HZ);
    }

    /// Today's (amount-based) target, kept as the reference for "no fade".
    fn old_fade_target_hz(cutoff: f64, amount: f64) -> f64 {
        let hz = if amount < 0.0 {
            cutoff + amount * cutoff
        } else {
            cutoff + amount * (FADE_RANGE_TOP_HZ - cutoff)
        };
        hz.clamp(FADE_RANGE_BOTTOM_HZ, FADE_RANGE_TOP_HZ)
    }

    #[test]
    fn zero_semitones_is_bit_identical_to_the_old_zero_amount() {
        let mut cutoff = 20.0;
        while cutoff <= 20_000.0 {
            assert_eq!(
                fade_target_hz(cutoff, 0.0).to_bits(),
                old_fade_target_hz(cutoff, 0.0).to_bits()
            );
            cutoff *= 1.01;
        }
    }
}
