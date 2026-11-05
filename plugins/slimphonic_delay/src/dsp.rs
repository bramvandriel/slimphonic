//! Pure DSP building blocks for the delay, no CLAP dependency.
//! `DelayLine`/`Lfo` live in `crates/delay_line` and are re-exported.

pub use delay_line::{DelayLine, Lfo};

/// A Schroeder all-pass section, `y[n] = -g x[n] + x[n-D] + g y[n-D]`:
/// exactly flat in magnitude at every frequency (for `|g| < 1`), so it
/// smears a repeat's transient without boosting or ringing any band.
/// Stored in the one-buffer form `w[n] = x[n] + g w[n-D]`,
/// `y[n] = -g w[n] + w[n-D]`.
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

    fn process(&mut self, input: f32, g: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let w = input + g * delayed;
        self.buffer[self.index] = w;
        self.index = (self.index + 1) % self.buffer.len();
        delayed - g * w
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
    }
}

/// The all-pass coefficient at Diffusion 100 %: past ~0.7 a section's
/// impulse response rings longer than it smears.
pub const DIFFUSER_MAX_G: f32 = 0.7;
/// The two sections' lengths at 44.1 kHz, scaled to the real rate; mutually
/// prime-ish so they don't reinforce into a resonance.
pub const DIFFUSER_SECTION_SAMPLES_44K: [f32; 2] = [53.0, 89.0];

/// Two cascaded Schroeder [`Allpass`] sections, the Diffusion control:
/// the knob sets the coefficient g from 0 (each section a plain delay of
/// its length) to `DIFFUSER_MAX_G`. The magnitude is flat at every
/// amount; the cascade always delays by [`Diffuser::latency_samples`],
/// which the caller reads the line earlier by.
pub struct Diffuser {
    stage1: Allpass,
    stage2: Allpass,
}

impl Diffuser {
    pub fn new(sample_rate: f32) -> Self {
        let lens = Self::section_lengths(sample_rate);
        Self {
            stage1: Allpass::new(lens[0]),
            stage2: Allpass::new(lens[1]),
        }
    }

    fn section_lengths(sample_rate: f32) -> [usize; 2] {
        let scale = sample_rate / 44_100.0;
        DIFFUSER_SECTION_SAMPLES_44K.map(|n| ((n * scale) as usize).max(1))
    }

    /// The constant delay the cascade adds at any amount (the sum of the
    /// section lengths); the all-pass tail after it is the smear.
    pub fn latency_samples(sample_rate: f32) -> usize {
        Self::section_lengths(sample_rate).iter().sum()
    }

    pub fn process(&mut self, input: f32, amount: f32) -> f32 {
        let g = amount.clamp(0.0, 1.0) * DIFFUSER_MAX_G;
        self.stage2.process(self.stage1.process(input, g), g)
    }

    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
    }
}

/// The highest pre-gain [`soft_clip`] drives `tanh` with at full drive.
pub const MAX_DRIVE_PRE_GAIN: f32 = 3.0;

/// Feedback-path saturation: a `tanh` soft clip pre-gained by `drive`,
/// then makeup-gained back down by `1 / pre_gain`. Without the makeup a
/// quiet signal runs through tanh's linear region scaled up by the full
/// pre-gain (up to ~9.5 dB at x3), which read as "Drive just makes everything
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
    fn diffuser_at_zero_amount_is_a_pure_delay_of_its_latency() {
        let mut d = Diffuser::new(44_100.0);
        let latency = Diffuser::latency_samples(44_100.0);
        assert_eq!(latency, 53 + 89);
        let input: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.037).sin()).collect();
        for (i, &x) in input.iter().enumerate() {
            let y = d.process(x, 0.0);
            let expected = if i >= latency {
                input[i - latency]
            } else {
                0.0
            };
            assert!((y - expected).abs() < 1e-6, "sample {i}: {y} vs {expected}");
        }
    }

    /// The cascade's impulse response, `len` samples.
    fn impulse_response(amount: f32, len: usize) -> Vec<f32> {
        let mut d = Diffuser::new(44_100.0);
        (0..len)
            .map(|i| d.process(if i == 0 { 1.0 } else { 0.0 }, amount))
            .collect()
    }

    /// White noise through the diffuser alone keeps its level, and the
    /// magnitude response (the DFT of the impulse response) stays at 0 dB
    /// in every band: nothing peaks, so nothing boosts or rings in the loop.
    #[test]
    fn the_diffuser_is_level_neutral_at_every_amount() {
        let noise: Vec<f32> = {
            let mut x = 12345u32;
            (0..200_000)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
                })
                .collect()
        };
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        for amount in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let mut d = Diffuser::new(44_100.0);
            let out: Vec<f32> = noise.iter().map(|&x| d.process(x, amount)).collect();
            let ratio_db = 20.0 * (rms(&out[10_000..]) / rms(&noise[10_000..])).log10();
            assert!(ratio_db.abs() < 0.3, "amount {amount}: {ratio_db} dB");

            // 0.7^(len / 89) is far below -120 dB at this length.
            let ir = impulse_response(amount, 24_000);
            for k in 1..200 {
                let w = std::f64::consts::PI * k as f64 / 200.0;
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (n, &h) in ir.iter().enumerate() {
                    re += h as f64 * (w * n as f64).cos();
                    im -= h as f64 * (w * n as f64).sin();
                }
                let db = 10.0 * (re * re + im * im).log10();
                assert!(db.abs() < 0.05, "amount {amount}, bin {k}: {db} dB");
            }
        }
    }

    /// An all-pass of order D has a mean group delay of exactly D over the
    /// band, so the energy-weighted centre of the impulse response sits at
    /// the summed section lengths whatever g is: reading the line that much
    /// earlier puts the repeat's centre of mass on its time.
    #[test]
    fn the_diffused_energy_is_centred_on_the_latency_at_every_amount() {
        let latency = Diffuser::latency_samples(44_100.0) as f64;
        for amount in [0.0f32, 0.3, 0.6, 1.0] {
            let ir = impulse_response(amount, 30_000);
            let energy: f64 = ir.iter().map(|&v| (v as f64).powi(2)).sum();
            assert!((energy - 1.0).abs() < 1e-3, "{energy}");
            let centre: f64 = ir
                .iter()
                .enumerate()
                .map(|(n, &v)| n as f64 * (v as f64).powi(2))
                .sum::<f64>()
                / energy;
            assert!(
                (centre - latency).abs() < 0.02 * latency,
                "amount {amount}: centre {centre} vs {latency}"
            );
        }
        // And it does smear: at full amount the energy spreads wide.
        let ir = impulse_response(1.0, 30_000);
        let late: f32 = ir[Diffuser::latency_samples(44_100.0) + 100..]
            .iter()
            .map(|v| v * v)
            .sum();
        assert!(late > 0.05, "{late}");
    }

    #[test]
    fn drive_tops_out_at_three_times_pre_gain() {
        assert_eq!(MAX_DRIVE_PRE_GAIN, 3.0);
        assert_eq!(pre_gain(1.0), 3.0);
        assert_eq!(pre_gain(0.0), 1.0);
        // A small signal at full drive is lifted into tanh by exactly the
        // pre-gain and divided back: unity, with the 3x only in the curve.
        assert!((soft_clip(0.01, 1.0) - 0.01).abs() < 1e-4);
        // A large one clips at 1/3 instead of 1/6.
        assert!((soft_clip(10.0, 1.0) - 1.0 / 3.0).abs() < 1e-3);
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
