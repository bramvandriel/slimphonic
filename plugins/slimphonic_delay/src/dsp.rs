//! Pure DSP building blocks for the delay, no CLAP dependency.
//! `DelayLine`/`Lfo` live in `crates/delay_line` and are re-exported.

pub use delay_line::{DelayLine, Lfo};

/// A Freeverb-style allpass section, "allpass" by heritage rather than
/// the textbook definition: stable (`feedback < 1`) and phase-smearing,
/// just without an exactly flat magnitude response. `feedback` is a
/// per-call parameter so [`Diffuser`] can reuse one value.
struct Allpass {
    buffer: Vec<f32>,
    index: usize,
}

impl Allpass {
    fn new(length_samples: usize) -> Self {
        Self {
            buffer: vec![0.0; length_samples.max(1)],
            index: 0,
        }
    }

    fn process(&mut self, input: f32, feedback: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let output = -input + delayed;
        self.buffer[self.index] = input + delayed * feedback;
        self.index = (self.index + 1) % self.buffer.len();
        output
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
    }
}

/// The fixed allpass feedback both `Diffuser` stages use.
const DIFFUSER_ALLPASS_FEEDBACK: f32 = 0.5;

/// Two cascaded [`Allpass`] stages, the Diffusion control: `process`
/// blends between dry and the fully smeared cascade. Tap lengths are
/// mutually prime-ish so the stages don't reinforce into a resonance,
/// scaled to the real sample rate.
pub struct Diffuser {
    stage1: Allpass,
    stage2: Allpass,
}

impl Diffuser {
    pub fn new(sample_rate: f32) -> Self {
        let scale = sample_rate / 44_100.0;
        Self {
            stage1: Allpass::new(((113.0 * scale) as usize).max(1)),
            stage2: Allpass::new(((191.0 * scale) as usize).max(1)),
        }
    }

    pub fn process(&mut self, input: f32, amount: f32) -> f32 {
        let diffused = self.stage2.process(
            self.stage1.process(input, DIFFUSER_ALLPASS_FEEDBACK),
            DIFFUSER_ALLPASS_FEEDBACK,
        );
        let amount = amount.clamp(0.0, 1.0);
        input * (1.0 - amount) + diffused * amount
    }

    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
    }
}

/// The highest pre-gain [`soft_clip`] drives `tanh` with at full drive.
const MAX_DRIVE_PRE_GAIN: f32 = 6.0;

/// Feedback-path saturation: a `tanh` soft clip pre-gained by `drive`,
/// then makeup-gained back down by `1 / pre_gain`. Without the makeup a
/// quiet signal runs through tanh's linear region scaled up by the full
/// pre-gain (up to ~15.6dB), which read as "Drive just makes everything
/// louder". Dividing by the raw `pre_gain` (not `tanh(pre_gain)`, an
/// earlier attempt that let the output exceed unity at low drive) keeps
/// the range inside `[-1, 1]`, so the loop stays self-limiting.
/// `drive <= 0.0` is a literal bypass.
#[inline]
pub fn soft_clip(x: f32, drive: f32) -> f32 {
    if drive <= 0.0 {
        return x;
    }
    let pre_gain = pre_gain(drive);
    (x * pre_gain).tanh() / pre_gain
}

#[inline]
fn pre_gain(drive: f32) -> f32 {
    1.0 + drive.clamp(0.0, 1.0) * (MAX_DRIVE_PRE_GAIN - 1.0)
}

/// `ln(cosh(u))` without overflow for large `|u|`.
#[inline]
fn ln_cosh(u: f32) -> f32 {
    let a = u.abs();
    a + (-2.0 * a).exp().ln_1p() - std::f32::consts::LN_2
}

/// Below this `|pre_gain * delta|` the ADAA difference quotient is noise;
/// the curve at the midpoint is the limit.
const ADAA_MIN_DELTA: f32 = 1e-4;

/// [`soft_clip`] with first-order antiderivative antialiasing (the curve's
/// antiderivative is `ln(cosh(g x)) / g^2`), one per feedback path. The
/// gain is the current drive's for both samples of a difference, so a
/// moving Drive stays continuous.
///
/// First-order ADAA delays what it clips by about half a sample, so with
/// Drive on each repeat lands a fraction of a sample later than the last
/// (about 0.45 sample per pass in playback, 0.2 at Export's 2x).
/// Inaudible, and accepted as is (Bram, 2026-10-18): compensating it would
/// make the read position depend on the drive.
#[derive(Default)]
pub struct FeedbackClip {
    x_prev: f32,
    primed: bool,
}

impl FeedbackClip {
    pub fn process(&mut self, x: f32, drive: f32) -> f32 {
        if drive <= 0.0 {
            // An exact bypass; the next clipped sample must not difference
            // against a stale one.
            self.primed = false;
            return x;
        }
        let g = pre_gain(drive);
        let y = if self.primed && (g * (x - self.x_prev)).abs() > ADAA_MIN_DELTA {
            (ln_cosh(g * x) - ln_cosh(g * self.x_prev)) / (g * g * (x - self.x_prev))
        } else {
            soft_clip(
                if self.primed {
                    0.5 * (x + self.x_prev)
                } else {
                    x
                },
                drive,
            )
        };
        self.x_prev = x;
        self.primed = true;
        y
    }

    pub fn reset(&mut self) {
        self.primed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffuser_at_zero_amount_is_a_clean_passthrough() {
        let mut d = Diffuser::new(44_100.0);
        for i in 0..500 {
            let x = (i as f32 * 0.037).sin();
            assert!(
                (d.process(x, 0.0) - x).abs() < 1e-5,
                "0% diffusion should pass the input through unchanged, sample {i}"
            );
        }
    }

    #[test]
    fn diffuser_at_full_amount_settles_and_does_not_diverge() {
        // The cascade's magnitude response isn't flat, so a steady tone can
        // settle at some gain other than 1.0; a bug would be that level
        // creeping up. Settling takes thousands of samples, so compare two
        // equal windows after a long run.
        let mut d = Diffuser::new(44_100.0);
        let tone = |i: i32| (i as f32 * 0.037).sin();
        for i in 0..20_000 {
            d.process(tone(i), 1.0);
        }
        let mut window_peak = |range: std::ops::Range<i32>| {
            range
                .map(|i| d.process(tone(i), 1.0).abs())
                .fold(0.0f32, f32::max)
        };
        let settled_peak_a = window_peak(20_000..25_000);
        let settled_peak_b = window_peak(25_000..30_000);
        assert!(
            settled_peak_a.is_finite() && settled_peak_b.is_finite(),
            "diffuser output should never become non-finite"
        );
        assert!(
            (settled_peak_b - settled_peak_a).abs() <= 0.05,
            "two equal-length windows well after settling should read the same steady-state peak if this is actually stable, not still growing: {settled_peak_a} vs {settled_peak_b}"
        );
    }

    #[test]
    fn soft_clip_is_a_passthrough_at_zero_drive() {
        for x in [-1.0f32, -0.3, 0.0, 0.3, 1.0] {
            assert_eq!(soft_clip(x, 0.0), x);
        }
    }

    #[test]
    fn soft_clip_stays_bounded_at_exactly_unity_once_drive_is_actually_applied() {
        // `drive == 0.0` is a deliberate passthrough (unbounded); any
        // positive drive stays inside [-1, 1]. Dividing by `tanh(pre_gain)`
        // used to push output to ~1.3x at low drive.
        for drive in [0.001f32, 0.25, 0.5, 0.75, 1.0] {
            for x in [-4.0f32, -1.0, 1.0, 4.0, 100.0] {
                let y = soft_clip(x, drive);
                assert!(
                    y.abs() <= 1.0,
                    "drive={drive} x={x} produced {y}, expected a hard [-1,1] ceiling"
                );
            }
        }
    }

    #[test]
    fn soft_clip_keeps_a_quiet_signal_near_unity_gain_even_at_max_drive() {
        // A quiet signal used to be boosted by the full pre-gain; the makeup
        // keeps its level essentially unchanged.
        let quiet = 0.05f32;
        for drive in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let y = soft_clip(quiet, drive);
            assert!((y - quiet).abs() < 0.01, "drive={drive}: expected a quiet signal ({quiet}) to stay close to unity gain, got {y}");
        }
    }

    #[test]
    fn soft_clip_is_monotonic_increasing_in_x() {
        // A non-monotonic saturator would fold loud transients below
        // quieter ones.
        for drive in [0.0f32, 0.5, 1.0] {
            let mut last = f32::NEG_INFINITY;
            let mut x = -2.0f32;
            while x <= 2.0 {
                let y = soft_clip(x, drive);
                assert!(y >= last, "soft_clip(x={x}, drive={drive}) = {y} is less than the previous sample's {last}");
                last = y;
                x += 0.05;
            }
        }
    }

    const N: usize = 2048;

    /// Energy, in dB, of the harmonics (of a sine on DFT bin `k0`) that sit above Nyquist
    /// and so fold back into the band: pure aliasing. Coherent sampling, no window.
    fn alias_energy_db(signal: &[f32], k0: usize) -> f64 {
        let mut total = 0.0;
        for h in 1..=60usize {
            if h * k0 <= N / 2 {
                continue;
            }
            let m = (h * k0) % N;
            let k = if m > N / 2 { N - m } else { m };
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in signal.iter().enumerate() {
                let a = -2.0 * std::f64::consts::PI * ((k * i) % N) as f64 / N as f64;
                re += v as f64 * a.cos();
                im += v as f64 * a.sin();
            }
            total += re * re + im * im;
        }
        10.0 * (total + 1e-30).log10()
    }

    #[test]
    fn feedback_clip_aliases_clearly_less_than_the_raw_tanh() {
        // First-order ADAA on a near-hard clip: 7 to 16 dB here, least at the lowest tone.
        // Bins 227, 331, 479 and 613 of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
        for k0 in [227usize, 331, 479, 613] {
            let x: Vec<f32> = (0..N)
                .map(|i| {
                    (2.0 * std::f64::consts::PI * ((k0 * i) % N) as f64 / N as f64).sin() as f32
                })
                .collect();
            let raw: Vec<f32> = x.iter().map(|&v| soft_clip(v, 1.0)).collect();
            let mut clip = FeedbackClip::default();
            let adaa: Vec<f32> = x.iter().map(|&v| clip.process(v, 1.0)).collect();
            let (r, a) = (alias_energy_db(&raw, k0), alias_energy_db(&adaa, k0));
            println!(
                "delay clip alias bin {k0}: raw {r:.1} dB, adaa {a:.1} dB, gain {:.1} dB",
                r - a
            );
            assert!(r - a >= 6.0, "bin {k0}: raw {r} dB vs adaa {a} dB");
        }
    }

    #[test]
    fn feedback_clip_at_zero_drive_is_a_bit_exact_passthrough() {
        let mut clip = FeedbackClip::default();
        for i in 0..200 {
            let x = (i as f32 * 0.13).sin() * 3.0;
            assert_eq!(clip.process(x, 0.0).to_bits(), x.to_bits());
        }
    }

    #[test]
    fn feedback_clip_stays_finite_for_large_input() {
        let mut clip = FeedbackClip::default();
        for (i, x) in [100.0f32, -100.0, 100.0, 100.0, -1e6, 1e6, 0.0]
            .iter()
            .enumerate()
        {
            let y = clip.process(*x, 1.0);
            assert!(y.is_finite() && y.abs() <= 1.0, "sample {i}: {y}");
        }
    }

    #[test]
    fn feedback_clip_is_continuous_across_a_drive_change() {
        let mut clip = FeedbackClip::default();
        let mut last = 0.0f32;
        for i in 0..2000 {
            let x = (i as f32 * 0.01).sin() * 0.6;
            // A drive ramp 0.2 -> 0.9 over 1000 samples, then held.
            let drive = 0.2 + 0.7 * (i.min(1000) as f32 / 1000.0);
            let y = clip.process(x, drive);
            assert!((y - last).abs() < 0.05, "sample {i}: {last} -> {y}");
            last = y;
        }
    }
}
