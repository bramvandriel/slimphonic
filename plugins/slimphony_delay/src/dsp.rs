//! Pure DSP building blocks this plugin's `process()` is built from —
//! no CLAP/FFI dependency at all, verified standalone by this module's
//! own tests before any host-facing wiring touches them, the same
//! phasing convention `crates/resampling`/`crates/biquad` themselves
//! follow.
//!
//! `DelayLine`/`Lfo` themselves now live in `crates/delay_line` — pulled
//! out of this file once `plugins/slimphony_reverb`'s own FDN engine
//! needed the exact same two primitives; re-exported here so every
//! existing call site in this plugin keeps reading `dsp::DelayLine`/
//! `dsp::Lfo` unchanged.

pub use delay_line::{DelayLine, Lfo};

/// A single Freeverb-style allpass section — transcribed from `plugins/
/// slimphony_reverb/reverb.c`'s own `Allpass`/`allpass_process` (the
/// same structure, just carried over to Rust). "Allpass" by
/// convention/heritage rather than exactly by the textbook definition:
/// unlike a canonical allpass (whose numerator/denominator coefficients
/// mirror each other for a mathematically exact flat magnitude
/// response), this structure's `-input`/`+delayed` combination doesn't
/// quite satisfy that — it's stable (`feedback < 1` bounds the impulse
/// response to converge geometrically, standard BIBO stability), and
/// smears a signal's phase over time the way a real allpass does (which
/// is what turns a single hard repeat into something softer/more
/// diffuse — the actual property [`Diffuser`] wants), just without an
/// exactly-unity magnitude response at every frequency. `feedback` is a
/// per-call parameter here (reverb.c fixes it at a constant 0.5 for its
/// own two internal stages) so [`Diffuser`] can reuse that same
/// proven-stable value without hard-coding it twice.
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

/// The fixed allpass feedback coefficient both `Diffuser` stages use —
/// the same "standard, always-stable" value `reverb.c` itself picked,
/// carried over rather than re-derived (see `Allpass`'s own doc
/// comment for why it isn't user-adjustable here either).
const DIFFUSER_ALLPASS_FEEDBACK: f32 = 0.5;

/// Two cascaded [`Allpass`] stages — this plugin's own "Diffusion"
/// control's DSP: `process` blends between the dry input (Diffusion at
/// 0%) and the fully-smeared cascade output (100%), so the knob reads
/// as a smooth amount rather than an on/off switch. Tap lengths chosen
/// (same reasoning as `reverb.c`'s own choice of its 4 comb/2 allpass
/// lengths) to be mutually prime-ish at the 44.1kHz reference rate so
/// the two stages' own periodicities don't reinforce each other into an
/// audible resonance; scaled to the real sample rate at construction so
/// the character stays the same regardless of device rate.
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

/// The highest pre-gain [`soft_clip`] ever drives its internal `tanh`
/// with (at `drive == 1.0`) — high enough to sound obviously, warmly
/// saturated at full tilt without folding back on itself the way an
/// unbounded pre-gain eventually would.
const MAX_DRIVE_PRE_GAIN: f32 = 6.0;

/// Feedback-path saturation: a `tanh` soft clip, pre-gained by `drive`
/// (`0.0..=1.0`, this plugin's own Drive param normalized), then
/// **makeup-gained back down by `1 / pre_gain`** — reported directly:
/// without this, a typical (not-yet-hot) signal level runs through the
/// *linear* part of `tanh` almost unchanged in shape but scaled up by
/// the full `pre_gain` (up to 6x/~15.6dB at `drive == 1.0`, since
/// `tanh(y) ≈ y` for small `y`), which reads as "Drive just makes
/// everything way louder," not as added harmonic warmth — the actual
/// complaint. Dividing by `pre_gain` restores unity gain for that same
/// small-signal region (`tanh(x*pre_gain)/pre_gain ≈ x` for small `x`),
/// so only genuinely loud material that actually reaches the curve's
/// bend gets audibly saturated/compressed, the way a real analog
/// saturator's drive control behaves.
///
/// This is a **different** divisor from an earlier, reverted attempt
/// at this same idea, which divided by `tanh(pre_gain)` instead and
/// broke the hard ceiling: at low-but-nonzero `pre_gain`, `1/
/// tanh(pre_gain)` itself runs well above 1.0 (e.g. ~1.31 for `pre_
/// gain` just above 1.0), so that "normalized" output could exceed
/// unity for an already-hot input — caught by this module's own tests,
/// not discovered live. Dividing by the *raw* `pre_gain` instead (never
/// `tanh(pre_gain)`, which is always `< pre_gain` for any `pre_gain >
/// 0`) can't reintroduce that: `tanh(x*pre_gain)` is bounded to exactly
/// `[-1, 1]` for every `pre_gain`, so dividing by anything `>= 1.0`
/// (which `pre_gain` always is here) can only ever *shrink* that range,
/// never grow past it — still guaranteed self-limiting for the
/// feedback loop this feeds, same as before, even before `feedback`
/// itself (always `< 1.0` — see `MAX_FEEDBACK`) does its own part.
/// Exactly `drive <= 0.0` is still a literal bypass, so a user who
/// wants zero coloring at all still gets it.
#[inline]
pub fn soft_clip(x: f32, drive: f32) -> f32 {
    if drive <= 0.0 {
        return x;
    }
    let pre_gain = 1.0 + drive.clamp(0.0, 1.0) * (MAX_DRIVE_PRE_GAIN - 1.0);
    (x * pre_gain).tanh() / pre_gain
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
        // This cascade (transcribed from `plugins/slimphony_reverb`'s
        // own Freeverb-style allpass, not a textbook-exact allpass — see
        // `Allpass`'s own doc comment) is stable (BIBO: `feedback < 1`
        // guarantees the impulse response converges geometrically) but
        // its magnitude response isn't perfectly flat at every
        // frequency, so a steady tone can genuinely settle at *some*
        // fixed gain other than exactly 1.0 — that's expected, not a
        // bug. What a bug *would* look like is that settled level
        // itself creeping up over time. With `feedback = 0.5` and tap
        // lengths of 113/191 samples, full settling takes on the order
        // of several thousand samples (each tap's own contribution
        // decays as `0.5^k`, not instantly) — so this compares two
        // equal-length windows taken *after* a long settling run,
        // rather than an "early" window that would still be mid-
        // transient and make a settled-but-elevated steady state look
        // like ongoing growth.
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
        // `drive == 0.0` is a deliberate, literal passthrough (see
        // `soft_clip_is_a_passthrough_at_zero_drive`) — genuinely
        // unbounded by design, so it's excluded here. Any *positive*
        // drive routes through `tanh(x*pre_gain) / pre_gain`, whose
        // range is `[-1/pre_gain, 1/pre_gain]` — always inside [-1, 1]
        // since `pre_gain >= 1.0` here — this is the regression test
        // for the bug caught while building the earlier version of
        // this makeup-gain idea: dividing by `tanh(pre_gain)` instead
        // of `pre_gain` itself could push output up to ~1.3x at low
        // drive, since `tanh(pre_gain) < pre_gain`.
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
        // The actual bug reported: a typical, not-yet-hot signal level
        // used to get boosted by the full pre_gain (up to 6x/~15.6dB at
        // drive=1.0, since tanh(y) ≈ y for small y) — "Drive just makes
        // everything way louder," not warmer. The makeup gain
        // (dividing by pre_gain) should keep a quiet signal's level
        // essentially unchanged regardless of drive.
        let quiet = 0.05f32;
        for drive in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let y = soft_clip(quiet, drive);
            assert!((y - quiet).abs() < 0.01, "drive={drive}: expected a quiet signal ({quiet}) to stay close to unity gain, got {y}");
        }
    }

    #[test]
    fn soft_clip_is_monotonic_increasing_in_x() {
        // A saturator that isn't monotonic would fold loud transients
        // back down past quieter ones — audibly wrong, not just
        // theoretically. Sampled across the full drive range.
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
}
