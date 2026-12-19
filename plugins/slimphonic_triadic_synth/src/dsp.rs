//! The Triadic Synth's per-sample building blocks: oscillators, the
//! filter, the pan law and the cutoff fade (the amplitude envelope is
//! the shared `envelope` crate).
//!
//! Every function keeps a fixed operation order and the same `f64`/`f32`
//! split throughout, so a render is reproducible bit for bit across
//! builds (`plugin_tests::render_is_deterministic`).

use std::f64::consts::PI;

// The six basic waveforms live in `crates/chaos_osc` (with their skew and
// Noise's slope).
#[cfg(test)]
pub use chaos_osc::basic::{waveform_sample, BasicWave};
pub use chaos_osc::basic::{NoiseSlope, NoiseState, Shape};

pub const FILTER_OFF: i32 = 0;
pub const FILTER_LP: i32 = 1;
pub const FILTER_HP: i32 = 2;
pub const FILTER_BP: i32 = 3;

/// `2^x`. The base goes through `black_box` because LLVM rewrites a
/// literal `pow(2.0, x)` into `exp2(x)`, which is not always the same to
/// the last bit; `pow` is what every render so far was made with.
#[inline(always)]
pub fn pow2(x: f64) -> f64 {
    std::hint::black_box(2.0f64).powf(x)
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

/// The Mixer's pan law (`stereo::constant_power`): `pan` -1 (left) .. +1 (right), both gains
/// 1/sqrt(2) at centre, so loudness doesn't bump as a sound pans through.
pub fn pan_gains(pan: f64) -> (f64, f64) {
    let (l, r) = stereo::constant_power((pan * 0.5 + 0.5) as f32);
    (f64::from(l), f64::from(r))
}

/// One channel's 2-pole state-variable filter state (the trapezoidal
/// "TPT" SVF, Andrew Simper / cytomic.com), which yields LP, HP and BP
/// from one core.
#[derive(Clone, Copy, Default)]
pub struct Svf {
    ic1eq: f64,
    ic2eq: f64,
}

/// One sample's [`Svf`] coefficients, shared by both channels. Computed
/// per sample, so an envelope- or LFO-swept cutoff has no block-rate
/// steps.
#[derive(Clone, Copy)]
pub struct SvfCoefs {
    g: f64,
    k: f64,
    a1: f64,
    a2: f64,
    a3: f64,
}

impl SvfCoefs {
    pub fn new(cutoff_hz: f64, q: f64, sample_rate: f64) -> Self {
        Self::with_damping(cutoff_hz, 1.0 / q, sample_rate)
    }

    /// From the damping k = 1/q itself, which Filter Chaos may take to
    /// zero and below (`filter_chaos::FilterChaos::k`).
    pub fn with_damping(cutoff_hz: f64, k: f64, sample_rate: f64) -> Self {
        Self::from_g((PI * cutoff_hz / sample_rate).tan(), k)
    }

    fn from_g(g: f64, k: f64) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        Self { g, k, a1, a2, a3 }
    }

    /// The second stage of a "twice" filter: the same cutoff (the `tan` is
    /// shared), a fixed Q of 1/sqrt(2) whatever Resonance and Filter Chaos
    /// do to the first.
    pub fn second_stage(&self) -> Self {
        Self::from_g(self.g, std::f64::consts::SQRT_2)
    }
}

impl Svf {
    /// [`Self::process`] with the band-pass state through Filter Chaos's
    /// soft clip after each step (`filter_chaos.rs`).
    pub fn process_clipped(
        &mut self,
        filter_type: i32,
        input: f32,
        c: &SvfCoefs,
        chaos: &crate::filter_chaos::FilterChaos,
    ) -> f32 {
        let out = self.process(filter_type, input, c);
        self.ic1eq = chaos.clip(self.ic1eq);
        out
    }

    /// [`Self::process`] with `c` from [`SvfCoefs::second_stage`]; the band-pass,
    /// which peaks at Q there, is scaled back to unity at the centre.
    pub fn process_second(&mut self, filter_type: i32, input: f32, c: &SvfCoefs) -> f32 {
        let out = self.process(filter_type, input, c);
        if filter_type == FILTER_BP {
            out * c.k as f32
        } else {
            out
        }
    }

    /// Filters one sample.
    pub fn process(&mut self, filter_type: i32, input: f32, c: &SvfCoefs) -> f32 {
        if filter_type == FILTER_OFF {
            return input;
        }
        let SvfCoefs { k, a1, a2, a3, .. } = *c;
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

/// How many octaves a fade `semitones` points away from `cutoff`, kept
/// inside the filter's own range ([`fade_target_hz`]). Exactly 0 at 0
/// semitones.
pub fn fade_octaves(cutoff: f64, semitones: f64) -> f64 {
    if semitones == 0.0 {
        return 0.0;
    }
    (fade_target_hz(cutoff, semitones) / cutoff).log2()
}

/// The filter settings a voice's cutoff fade follows, read live.
pub struct FadeSettings {
    pub cutoff: f64,
    pub fade_in_ms: f64,
    pub fade_out_ms: f64,
    pub fade_out_semitones: f64,
}

/// A voice's cutoff fade: an offset in octaves from the live cutoff. On
/// note-on it starts at Fade In's and goes to 0 (the cutoff itself) over
/// Fade In's time; on note-off, if Fade Out's semitones aren't 0, it goes
/// from wherever it is to Fade Out's over Fade Out's time (at 0 an
/// unfinished Fade In just carries on). Relative to the cutoff, so a
/// Cutoff moved during a note is followed at once, and an offset of 0 is
/// the plain cutoff bit for bit: a fade of 0 semitones does nothing,
/// whatever its time. Progress is linear in time and the sweep geometric
/// in Hz (equal octaves per second, how a sweep is heard; a linear-Hz
/// sweep down from 22 kHz would spend most of its time inaudibly high).
#[derive(Clone, Copy, Default)]
pub struct CutoffFade {
    from_oct: f64,
    /// The same start, unclamped: Fade In's semitones as octaves. The comb
    /// sweeps its own tuning by this (`next_ratio`), which has nothing to
    /// do with the filter's 20 Hz..22 kHz cutoff range; clamped against a
    /// 20 kHz cutoff a +12 semitone fade would barely move the comb.
    from_raw_oct: f64,
    elapsed: f32,
    releasing: bool,
}

impl CutoffFade {
    /// On note-on, from `from_oct` octaves off the cutoff
    /// ([`fade_octaves`] of Fade In's semitones).
    pub fn start(&mut self, from_oct: f64, from_raw_oct: f64) {
        self.from_oct = from_oct;
        self.from_raw_oct = from_raw_oct;
        self.elapsed = 0.0;
        self.releasing = false;
    }

    /// Switches to the fade-out, from the offset as it is now, unless it
    /// already runs or Fade Out's semitones are 0.
    pub fn release(&mut self, s: &FadeSettings) {
        if !self.releasing && s.fade_out_semitones != 0.0 {
            self.from_oct = self.offset_oct(s);
            self.from_raw_oct = self.offset_raw_oct(s);
            self.elapsed = 0.0;
            self.releasing = true;
        }
    }

    pub fn current_hz(&self, s: &FadeSettings) -> f64 {
        let oct = self.offset_oct(s);
        if oct == 0.0 {
            return s.cutoff;
        }
        (s.cutoff * oct.exp2()).clamp(FADE_RANGE_BOTTOM_HZ, FADE_RANGE_TOP_HZ)
    }

    /// The offset from the cutoff now, in octaves.
    fn offset_oct(&self, s: &FadeSettings) -> f64 {
        let (to, progress) = self.target_and_progress(s);
        if progress == 1.0 {
            return to;
        }
        self.from_oct + (to - self.from_oct) * progress
    }

    /// Where the fade heads (octaves off the cutoff), and how far along it
    /// is (0..1).
    fn target_and_progress(&self, s: &FadeSettings) -> (f64, f64) {
        let to = if self.releasing {
            fade_octaves(s.cutoff, s.fade_out_semitones)
        } else {
            0.0
        };
        (to, self.progress(s))
    }

    /// How far along the fade is (0..1); needs no cutoff.
    fn progress(&self, s: &FadeSettings) -> f64 {
        let ms = if self.releasing {
            s.fade_out_ms
        } else {
            s.fade_in_ms
        };
        let mut progress = if ms > 0.0 {
            self.elapsed as f64 * 1000.0 / ms
        } else {
            1.0
        };
        if progress > 1.0 {
            progress = 1.0;
        }
        progress
    }

    /// [`Self::current_hz`], then advances by `dt` seconds.
    pub fn next_hz(&mut self, s: &FadeSettings, dt: f32) -> f64 {
        let hz = self.current_hz(s);
        self.elapsed += dt;
        hz
    }

    /// The fade's offset as a frequency ratio (2^octaves, 1 when landed on
    /// the cutoff), then advances by `dt`. A comb applies it to its tuning
    /// the way an SVF applies [`Self::next_hz`] to its cutoff.
    pub fn next_ratio(&mut self, s: &FadeSettings, dt: f32) -> f64 {
        let ratio = self.ratio(s);
        self.elapsed += dt;
        ratio
    }

    fn ratio(&self, s: &FadeSettings) -> f64 {
        let oct = self.offset_raw_oct(s);
        if oct == 0.0 {
            1.0
        } else {
            oct.exp2()
        }
    }

    /// [`Self::landed_hz`] for [`Self::next_ratio`]: the ratio every call
    /// returns once the fade has landed (the pitch fade is evaluated once
    /// a block then, and a caller just [`Self::advance`]s).
    pub fn landed_ratio(&self, s: &FadeSettings) -> Option<f64> {
        (self.progress(s) == 1.0).then(|| self.ratio(s))
    }

    /// The offset now in octaves, unclamped: the comb's own sweep (see
    /// `from_raw_oct`); Fade Out's target is its semitones as octaves.
    fn offset_raw_oct(&self, s: &FadeSettings) -> f64 {
        let progress = self.progress(s);
        let to = if self.releasing {
            s.fade_out_semitones / 12.0
        } else {
            0.0
        };
        if progress == 1.0 {
            return to;
        }
        self.from_raw_oct + (to - self.from_raw_oct) * progress
    }

    /// While `s` holds and the fade only advances, the Hz every
    /// [`Self::next_hz`] returns, if the fade has landed: progress only
    /// grows, so it stays at 1 and the offset is its target each time. A
    /// caller then just [`Self::advance`]s.
    pub fn landed_hz(&self, s: &FadeSettings) -> Option<f64> {
        let (_, progress) = self.target_and_progress(s);
        (progress == 1.0).then(|| self.current_hz(s))
    }

    /// [`Self::next_hz`] without its return value.
    pub fn advance(&mut self, dt: f32) {
        self.elapsed += dt;
    }
}

#[cfg(test)]
mod comb_ratio_tests {
    use super::*;

    /// The comb's ratio is the fade's semitones as octaves whatever the
    /// cutoff: at a 20 kHz cutoff (the default) a +12 Fade In still starts
    /// the comb an octave up and lands on its tuning.
    #[test]
    fn the_comb_ratio_ignores_the_cutoffs_own_range() {
        let s = FadeSettings {
            cutoff: 20_000.0,
            fade_in_ms: 100.0,
            fade_out_ms: 0.0,
            fade_out_semitones: 0.0,
        };
        let mut fade = CutoffFade::default();
        fade.start(fade_octaves(s.cutoff, 12.0), 1.0);
        let first = fade.next_ratio(&s, 0.001);
        assert!((first - 2.0).abs() < 1e-9, "{first}");
        for _ in 0..200 {
            fade.next_ratio(&s, 0.001);
        }
        assert_eq!(fade.next_ratio(&s, 0.001), 1.0);
        // The SVF's own clamped path is untouched: it cannot start above
        // the range's top.
        let mut svf = CutoffFade::default();
        svf.start(fade_octaves(s.cutoff, 12.0), 1.0);
        assert!(svf.next_hz(&s, 0.001) <= FADE_RANGE_TOP_HZ);
    }
}

/// An S-curve over 0..1 (3t² − 2t³): a crossfade along it has no corner at
/// either end, which a straight line has, and a corner in a fast fade is
/// heard as a tick.
pub fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// How long a comb's wet share takes to reach Filter Mix after a note
/// starts: the comb's lines are cold, and a step to the full wet share on
/// the first sample would click.
pub const COMB_ONSET_SECS: f32 = 0.005;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saw_triangle_and_sine_start_silent() {
        use BasicWave::*;
        for wave in [Saw, Sine, Triangle, SawBlock] {
            let v = waveform_sample(wave, 0.0, 0.001);
            assert!(v.abs() < 0.01, "wave {wave:?} starts at {v}");
        }
    }

    #[test]
    fn noise_is_bounded_and_varies_with_phase() {
        let a = waveform_sample(BasicWave::Noise, 0.1, 0.01);
        let b = waveform_sample(BasicWave::Noise, 0.11, 0.01);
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
        assert!((l - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!((l * l + r * r - 1.0).abs() < 1e-6);
        let (l, r) = pan_gains(-1.0);
        assert_eq!((l, r), (1.0, 0.0));
    }

    #[test]
    fn fade_targets_are_semitones_from_the_cutoff_inside_the_range() {
        assert_eq!(fade_target_hz(1000.0, 0.0), 1000.0);
        assert!((fade_target_hz(1000.0, 12.0) - 2000.0).abs() < 1e-9);
        assert!((fade_target_hz(1000.0, -12.0) - 500.0).abs() < 1e-9);
        assert_eq!(fade_target_hz(10_000.0, 48.0), FADE_RANGE_TOP_HZ);
        assert_eq!(fade_target_hz(100.0, -48.0), FADE_RANGE_BOTTOM_HZ);
    }

    /// At 0 semitones the cutoff fade is the live cutoff itself, bit for
    /// bit, through note-on, a moved cutoff, release and any time.
    #[test]
    fn a_zero_semitone_cutoff_fade_is_the_cutoff_exactly() {
        let mut fade = CutoffFade::default();
        fade.start(fade_octaves(1234.5, 0.0), 0.0);
        let mut cutoff = 1234.5;
        for step in 0..2000 {
            if step == 300 {
                cutoff = 87.3;
            }
            if step == 900 {
                cutoff = 15_678.9;
            }
            let s = FadeSettings {
                cutoff,
                fade_in_ms: 700.0,
                fade_out_ms: 1300.0,
                fade_out_semitones: 0.0,
            };
            if step == 600 {
                fade.release(&s);
            }
            assert_eq!(fade.next_hz(&s, 0.001).to_bits(), cutoff.to_bits());
            if let Some(hz) = fade.landed_hz(&s) {
                assert_eq!(hz.to_bits(), cutoff.to_bits());
            }
        }
    }

    /// The cutoff fade is relative to the live cutoff: moving the Cutoff
    /// mid-fade moves the whole fade with it.
    #[test]
    fn a_cutoff_fade_follows_the_cutoff() {
        let s = |cutoff: f64| FadeSettings {
            cutoff,
            fade_in_ms: 100.0,
            fade_out_ms: 100.0,
            fade_out_semitones: -12.0,
        };
        let mut fade = CutoffFade::default();
        fade.start(fade_octaves(1000.0, 24.0), 2.0);
        assert!((fade.current_hz(&s(1000.0)) - 4000.0).abs() < 1e-9);
        for _ in 0..50 {
            fade.next_hz(&s(1000.0), 0.001);
        }
        // Halfway: one octave up, from whichever cutoff.
        assert!((fade.current_hz(&s(1000.0)) / 2000.0 - 1.0).abs() < 1e-5);
        assert!((fade.current_hz(&s(500.0)) / 1000.0 - 1.0).abs() < 1e-5);
        fade.release(&s(500.0));
        for _ in 0..100 {
            fade.next_hz(&s(500.0), 0.001);
        }
        assert_eq!(fade.landed_hz(&s(500.0)), Some(250.0));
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
