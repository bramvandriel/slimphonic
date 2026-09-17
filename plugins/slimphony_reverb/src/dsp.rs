//! Pure DSP building blocks this plugin's `process()` is built from —
//! no CLAP/FFI dependency at all, verified standalone by this module's
//! own tests, matching `plugins/slimphony_delay/src/dsp.rs`'s own
//! phasing convention.
//!
//! # Architecture (see `plans/K.Reverb.md` for the research this is
//! built from)
//!
//! Signal order: predelay -> a small per-channel allpass pre-diffuser
//! (smears a single transient into several taps before it reaches the
//! tank, same proven `Allpass` shape `slimphony_delay`'s own `Diffuser`
//! uses) -> an 8-channel feedback delay network (the actual "tank":
//! `NUM_CHANNELS` delay lines, mixed every round trip through a
//! Householder reflection, each line damped by an HF+LF shelf pair and
//! lightly delay-modulated) -> width-blended down to stereo, combined
//! with a small fixed early-reflection tap cluster (balanced against
//! the tank by "Distance"), with an optional shimmer tap (a pitch-
//! shifted return path feeding back into the tank's own input) layered
//! in.
//!
//! One deliberate v1 scope cut, noted here rather than left silent: a
//! best-in-class FDN's *input* diffuser is usually itself a multi-
//! channel, multi-step Hadamard-mixed network (see `plans/K.Reverb.md`
//! section 4) — this build uses a much simpler 2-stage per-channel
//! allpass cascade instead, the same primitive already proven in
//! `slimphony_delay`. The 8-line tank's own Householder mixing still
//! does the heavy lifting for echo density (the single biggest lever
//! against a "thin" sound, per that research doc's section 1) — this
//! cut trades a *marginal* density improvement for a much smaller,
//! easier-to-verify implementation, not the core quality driver itself.

use delay_line::{DelayLine, Lfo};

/// A single Freeverb-style allpass section — same structure (and same
/// non-textbook caveat) as `slimphony_delay::dsp::Allpass`; not shared
/// via `crates/delay_line` because unlike `DelayLine`/`Lfo` this one's
/// `-input`/`+delayed` combination is Delay's own particular diffusion
/// choice, not a fully general primitive every delay-based effect would
/// reach for as-is.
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
}

const DIFFUSER_ALLPASS_FEEDBACK: f32 = 0.5;

/// Two cascaded [`Allpass`] stages, one independent instance per
/// channel — see this module's own doc comment for why this (not a
/// full multi-channel Hadamard diffuser) is this plugin's v1 input
/// diffusion stage. `amount` (this plugin's own Diffusion param,
/// `0.0..=1.0`) blends between a clean passthrough and the fully
/// smeared cascade, same shape as `slimphony_delay::dsp::Diffuser`.
pub struct InputDiffuser {
    stage1: Allpass,
    stage2: Allpass,
}

impl InputDiffuser {
    pub fn new(sample_rate: f32, tap1_ms: f32, tap2_ms: f32) -> Self {
        let ms_to_samples = |ms: f32| ((ms * 0.001 * sample_rate) as usize).max(1);
        Self {
            stage1: Allpass::new(ms_to_samples(tap1_ms)),
            stage2: Allpass::new(ms_to_samples(tap2_ms)),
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
}

/// How many parallel delay lines the feedback tank is built from.
/// 8 is the commonly-cited sweet spot in FDN literature (see `plans/
/// K.Reverb.md`): enough channels to reach a dense, smooth tail
/// quickly without needing an expensive full Hadamard matrix multiply
/// every round trip (the cheap Householder-reflection shortcut this
/// tank actually uses is O(N), not O(N^2), regardless of N — but 8
/// channels is still the well-trodden reference point most published
/// designs and this plugin's own tap-length tables are built around).
pub const NUM_CHANNELS: usize = 8;

/// Base (unscaled by the Size param) delay-line lengths, milliseconds —
/// eight distinct prime values, spread across roughly a 2.3x range
/// (23ms to 53ms) so no two lines share a common factor and none sit
/// suspiciously close to another, both of which would otherwise show up
/// as an audible shared resonance ("metallic ringing" — see `plans/
/// K.Reverb.md` section 1). Not derived from any acoustic model; picked
/// once and then simply left alone, per Signalsmith Audio's own "random
/// delay times still produce good results due to the inherent
/// structure" observation (this module's own diffusion research).
const BASE_DELAY_MS: [f32; NUM_CHANNELS] = [23.0, 29.0, 31.0, 37.0, 41.0, 43.0, 47.0, 53.0];

/// Per-line modulation-rate multipliers (relative to the plugin's own
/// Modulation Rate knob) — deliberately all different, so the 8 lines'
/// own LFOs never lock into a shared period with each other (which
/// would itself become a new, slower audible wobble instead of a
/// smooth, formless one).
const MOD_RATE_MULT: [f32; NUM_CHANNELS] = [1.00, 1.13, 0.91, 1.27, 0.79, 1.41, 0.87, 1.19];

/// The largest amount of read-delay wobble modulation ever adds, in
/// milliseconds, at Modulation Depth = 100%. Small enough that the
/// pitch wobble this introduces reads as "lush"/"alive" rather than an
/// audible vibrato — the same "keep it modest, let the mixing matrix
/// spread it before it can ring" principle `plans/K.Reverb.md` section
/// 4 describes.
const MAX_MOD_DEPTH_MS: f32 = 2.2;

/// Fixed shelf corner frequencies both damping filters use — not
/// exposed as separate knobs in this v1 (per `plans/K.Reverb.md`'s
/// "HF + LF Damping knobs" scope tier: only the *amount* is a user
/// control, the corners are fixed, sensible defaults), chosen to sit
/// comfortably away from the middle of the spectrum so a 100% damping
/// setting reads as "darker"/"tighter" rather than "muffled"/"boomy".
const HF_DAMPING_FREQ_HZ: f32 = 4_500.0;
const LF_DAMPING_FREQ_HZ: f32 = 180.0;

/// The shelf gain, in dB, at Damping = 100%. Always a *cut* (damping
/// only ever removes energy, never adds it back) — see `damping_gain_db`.
const MAX_DAMPING_CUT_DB: f32 = -22.0;

/// Converts a `0.0..=1.0` Damping-knob amount into the shelf gain (dB,
/// always `<= 0`) both `decay_time_at_freq` (the GUI's own decay-curve
/// graph) and the running tank filters derive their coefficients from —
/// pulled out as its own function specifically so those two call sites
/// can never drift apart from each other.
pub fn damping_gain_db(amount: f32) -> f32 {
    amount.clamp(0.0, 1.0) * MAX_DAMPING_CUT_DB
}

/// One feedback-tank delay line: the [`DelayLine`] itself, its own
/// [`Lfo`] for read-time modulation, and the HF+LF damping filter pair
/// applied to whatever is fed back into it.
struct TankLine {
    delay: DelayLine,
    lfo: Lfo,
    hf_damp: biquad::Biquad,
    lf_damp: biquad::Biquad,
    base_delay_samples: f32,
    /// This line's own entry from [`MOD_RATE_MULT`] — see that
    /// constant's own doc comment for why every line needs a distinct
    /// multiplier, not just a distinct starting phase.
    mod_rate_mult: f32,
}

impl TankLine {
    fn new(sample_rate: f32, base_delay_ms: f32, lfo_phase: f32, mod_rate_mult: f32) -> Self {
        let base_delay_samples = base_delay_ms * 0.001 * sample_rate;
        // Headroom for the largest possible size scale (`MAX_SIZE`) plus
        // modulation depth plus interpolation lookahead.
        let capacity =
            (base_delay_samples * MAX_SIZE + MAX_MOD_DEPTH_MS * 0.001 * sample_rate + 8.0) as usize;
        Self {
            delay: DelayLine::new(capacity),
            lfo: Lfo::new(lfo_phase),
            hf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            lf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            base_delay_samples,
            mod_rate_mult,
        }
    }

    fn set_damping(&mut self, hf_damping: f32, lf_damping: f32, sample_rate: f32) {
        let hf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::HighShelf,
                freq_hz: HF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(hf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            sample_rate,
        );
        let lf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::LowShelf,
                freq_hz: LF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(lf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            sample_rate,
        );
        self.hf_damp.set_coeffs(hf_coeffs);
        self.lf_damp.set_coeffs(lf_coeffs);
    }

    /// Reads this round trip's output (post-modulation), then must be
    /// followed by a matching [`Self::feed`] once the caller has mixed
    /// this value together with every other line's own read.
    fn read(&mut self, size: f32, mod_rate_hz: f32, mod_depth: f32, sample_rate: f32) -> f32 {
        let mod_samples = self.lfo.tick(mod_rate_hz * self.mod_rate_mult, sample_rate)
            * mod_depth.clamp(0.0, 1.0)
            * MAX_MOD_DEPTH_MS
            * 0.001
            * sample_rate;
        let delay_samples = (self.base_delay_samples * size + mod_samples).max(1.0);
        self.delay.read(delay_samples)
    }

    /// Writes `mixed_input` (this line's own share of the Householder-
    /// mixed feedback, plus any fresh input) back in, damped first —
    /// damping lives on the *write* side so it's applied exactly once
    /// per round trip, matching the "shelf filter in the feedback loop"
    /// design `plans/K.Reverb.md` section 4 describes.
    fn feed(&mut self, mixed_input: f32, per_line_gain: f32) {
        let damped = self
            .lf_damp
            .process(self.hf_damp.process(mixed_input * per_line_gain));
        self.delay.write(damped);
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.hf_damp.reset();
        self.lf_damp.reset();
    }
}

/// The largest value the Size param can scale delay-line lengths by —
/// used to size each [`TankLine`]'s own buffer capacity up front.
pub const MAX_SIZE: f32 = 3.0;
pub const MIN_SIZE: f32 = 0.3;

/// One round trip's worth of "energy that stays in the loop" for a line
/// of length `delay_seconds`, tuned so the *whole tank* decays to -60dB
/// (i.e. reaches `rt60_seconds`) at roughly the rate `rt60_seconds`
/// itself specifies — the standard `g = 10^(-3*T/RT60)` result (after
/// `RT60/T` round trips, `g^(RT60/T) = 10^-3`, i.e. -60dB). Each line
/// gets its own gain from its own (different) length, which is what
/// keeps the *combined* tank decaying as one smooth, exponential curve
/// rather than several independently-timed layers.
fn per_line_gain(delay_seconds: f32, rt60_seconds: f32) -> f32 {
    if rt60_seconds <= 0.0 {
        return 0.0;
    }
    10f32.powf(-3.0 * delay_seconds / rt60_seconds)
}

/// The 8-channel feedback delay network tank — everything from
/// injection through the Householder mix to the damped, modulated
/// write-back.
pub struct Tank {
    lines: [TankLine; NUM_CHANNELS],
    sample_rate: f32,
}

impl Tank {
    pub fn new(sample_rate: f32) -> Self {
        let lines = std::array::from_fn(|i| {
            TankLine::new(
                sample_rate,
                BASE_DELAY_MS[i],
                i as f32 * std::f32::consts::TAU / NUM_CHANNELS as f32,
                MOD_RATE_MULT[i],
            )
        });
        Self { lines, sample_rate }
    }

    pub fn set_damping(&mut self, hf_damping: f32, lf_damping: f32) {
        for line in &mut self.lines {
            line.set_damping(hf_damping, lf_damping, self.sample_rate);
        }
    }

    pub fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
    }

    /// One sample tick: injects `input_l`/`input_r` (alternating
    /// channels, alternating sign — see this function's own body) into
    /// the tank, reads every line, mixes through the Householder
    /// reflection, applies each line's own RT60-derived gain, and
    /// writes the damped result back — then returns the 8 raw
    /// (pre-mix) line outputs so the caller can blend them down to
    /// stereo with its own Width weighting.
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &mut self,
        input_l: f32,
        input_r: f32,
        size: f32,
        rt60_seconds: f32,
        mod_rate_hz: f32,
        mod_depth: f32,
    ) -> [f32; NUM_CHANNELS] {
        let mut outputs = [0.0f32; NUM_CHANNELS];
        for (i, line) in self.lines.iter_mut().enumerate() {
            outputs[i] = line.read(size, mod_rate_hz, mod_depth, self.sample_rate);
        }

        // Householder reflection: mixed[i] = raw[i] - (2/N) * sum(raw) —
        // an energy-preserving O(N) mix (see `plans/K.Reverb.md` section
        // 4) rather than a full O(N^2) Hadamard multiply.
        let sum: f32 = outputs.iter().sum();
        let mut mixed = outputs;
        for m in &mut mixed {
            *m -= (2.0 / NUM_CHANNELS as f32) * sum;
        }

        // Inject fresh input into every line — alternating L/R so both
        // channels feed the tank from the start, alternating sign so
        // the injection itself doesn't just add a second, correlated
        // copy of the input across every line.
        for (i, line) in self.lines.iter_mut().enumerate() {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let injected = if i % 2 == 0 { input_l } else { input_r } * sign;
            let delay_seconds = line.base_delay_samples * size / self.sample_rate;
            line.feed(
                mixed[i] + injected,
                per_line_gain(delay_seconds, rt60_seconds),
            );
        }

        outputs
    }
}

/// A small fixed early-reflection tap cluster — see this module's own
/// doc comment. Not user-configurable beyond `Distance` (which scales
/// the whole cluster's own level relative to the tank) and `size`
/// (which stretches the tap spacing, keeping the cluster in proportion
/// to the tank's own delay lengths).
const EARLY_TAP_MS: [f32; 6] = [7.0, 13.0, 21.0, 29.0, 41.0, 57.0];
const EARLY_TAP_GAIN: [f32; 6] = [1.0, 0.82, 0.67, 0.55, 0.40, 0.28];

pub struct EarlyReflections {
    line: DelayLine,
    sample_rate: f32,
}

impl EarlyReflections {
    pub fn new(sample_rate: f32) -> Self {
        let capacity = ((EARLY_TAP_MS[5] * MAX_SIZE * 0.001 * sample_rate) as usize) + 8;
        Self {
            line: DelayLine::new(capacity),
            sample_rate,
        }
    }

    pub fn process(&mut self, input: f32, size: f32) -> f32 {
        self.line.write(input);
        EARLY_TAP_MS
            .iter()
            .zip(EARLY_TAP_GAIN)
            .map(|(ms, gain)| self.line.read(ms * size * 0.001 * self.sample_rate) * gain)
            .sum()
    }

    pub fn reset(&mut self) {
        self.line.reset();
    }
}

/// The fixed pitch ratio a [`PitchShifterUp`] shifts by — `2.0` is
/// exactly +12 semitones (one octave up), the classic Eno/Lanois
/// shimmer interval (`plans/K.Reverb.md` section 3). Not user-
/// adjustable in this v1 — Shimmer is a single Amount knob blending a
/// fixed +1-octave shifted return path in, not a full pitch-ratio
/// picker.
const SHIMMER_PITCH_RATIO: f32 = 2.0;

/// How long, in milliseconds, each of [`PitchShifterUp`]'s two
/// overlapping grains lasts. Short enough to keep the shimmer texture
/// reacting promptly, long enough to avoid an audibly "grainy"/
/// granular-synth texture — 45ms sits in the range several published
/// delay-line pitch shifters use for this exact "smooth shimmer" job.
const SHIMMER_WINDOW_MS: f32 = 45.0;

/// A real-time-safe pitch-shifter built from a single delay line read
/// by two overlapping "grains" (dual read-heads, each ramping its own
/// read-delay down linearly and crossfaded by a `sin^2`/`cos^2`
/// envelope pair) — the classic Doppler/granular delay-line pitch
/// shifter, not a phase vocoder (no FFT, no added latency beyond the
/// window itself, fits this project's own hand-rolled/no-heavy-
/// dependency approach).
///
/// # The math
///
/// To produce an audible pitch ratio `r` by reading a delay line at a
/// *changing* delay `d(n)` (n = output sample index), the read
/// position `p(n) = n - d(n)` must advance at rate `r` relative to
/// real time: `dp/dn = 1 - d'(n) = r`, so `d'(n) = 1 - r`. For `r =
/// 2.0` (octave up), the delay must shrink by exactly 1 sample every
/// output sample — so a `W`-sample window shrinks from `W` to `0` in
/// exactly `W` samples and must then jump back to `W`, which is
/// audible as a click unless masked. Two grains, their phases offset
/// by exactly half a period and windowed by `sin^2`/`cos^2`
/// respectively, sum to a *constant* `1.0` at every instant
/// (`sin^2(x) + cos^2(x) = 1`) — so crossfading them needs no separate
/// normalization step, and each grain's own envelope is already `0` at
/// the instant it wraps, which is what hides the click.
pub struct PitchShifterUp {
    line: DelayLine,
    window_samples: f32,
    period_samples: f32,
    phase: f32,
}

impl PitchShifterUp {
    pub fn new(sample_rate: f32) -> Self {
        let window_samples = SHIMMER_WINDOW_MS * 0.001 * sample_rate;
        let step = SHIMMER_PITCH_RATIO - 1.0;
        let period_samples = window_samples / step;
        Self {
            line: DelayLine::new(window_samples as usize + 8),
            window_samples,
            period_samples,
            phase: 0.0,
        }
    }

    pub fn process(&mut self, input: f32) -> f32 {
        self.line.write(input);
        let step = SHIMMER_PITCH_RATIO - 1.0;
        let phase_a = self.phase;
        let phase_b = (self.phase + self.period_samples * 0.5) % self.period_samples;
        let delay_a = (self.window_samples - phase_a * step).max(0.0);
        let delay_b = (self.window_samples - phase_b * step).max(0.0);
        let angle_a = std::f32::consts::PI * phase_a / self.period_samples;
        // `env_b` is `cos^2`, not a second `sin^2` call at `phase_b` —
        // algebraically identical (`phase_b = phase_a + period/2` maps
        // `sin^2` to `cos^2` exactly), but spelled this way so the
        // `sin^2 + cos^2 = 1` constant-sum property this module's doc
        // comment claims is visible directly in the code, not just true
        // by a phase-shift identity a reader would need to verify by
        // hand.
        let env_a = angle_a.sin().powi(2);
        let env_b = angle_a.cos().powi(2);
        let out = self.line.read(delay_a) * env_a + self.line.read(delay_b) * env_b;
        self.phase = (self.phase + 1.0) % self.period_samples;
        out
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.phase = 0.0;
    }
}

/// The effective decay time (seconds, to -60dB) at `freq_hz`, given the
/// tank's own base `rt60_seconds` and the two damping shelves' current
/// amounts — a pure, DSP-state-free function, verified by this module's
/// own tests below. Derived analytically from [`biquad::BiquadCoeffs::
/// magnitude_response_db`] rather than measured by actually running
/// audio through a filter, the same "drawing the analytical curve
/// directly from coefficients" approach that function's own doc comment
/// describes the Parametric EQ using.
///
/// The reasoning: the base tank loses `60dB` over `rt60_seconds`, i.e.
/// `60 / rt60_seconds` dB per second. Each round trip through the tank
/// (roughly `avg_delay_ms` long) *additionally* loses whatever the
/// shelf filters cut at `freq_hz` — spread over time, that's
/// `-shelf_db(freq_hz) / (avg_delay_ms / 1000)` extra dB per second
/// (positive, since a cut is negative dB). Adding the two rates and
/// solving back for a decay time gives the frequency-dependent RT60.
///
/// `ui/reverb_ui.rs`'s own decay-curve graph needs this exact formula
/// too, but — since a CLAP plugin builds as a `cdylib`, not an `rlib` —
/// can't literally depend on this crate to call it; it keeps its own
/// verbatim copy instead, the same "mirrors, but deliberately doesn't
/// import" convention `delay_ui.rs`'s own `DIVISION_LABELS` already
/// established for the identical reason. Never change this formula
/// without changing that copy too.
#[allow(dead_code)] // only this module's own tests call it directly; the real "second consumer" is ui/reverb_ui.rs's own mirrored copy, which can't literally import a cdylib
pub fn decay_time_at_freq(
    freq_hz: f32,
    rt60_seconds: f32,
    hf_damping: f32,
    lf_damping: f32,
    sample_rate: f32,
) -> f32 {
    let avg_delay_seconds = BASE_DELAY_MS.iter().sum::<f32>() / NUM_CHANNELS as f32 / 1000.0;
    let hf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::HighShelf,
            freq_hz: HF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(hf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let lf_coeffs = biquad::BiquadCoeffs::from_params(
        &biquad::FilterParams {
            kind: biquad::FilterKind::LowShelf,
            freq_hz: LF_DAMPING_FREQ_HZ,
            gain_db: damping_gain_db(lf_damping),
            q: std::f32::consts::FRAC_1_SQRT_2,
        },
        sample_rate,
    );
    let shelf_db = hf_coeffs.magnitude_response_db(freq_hz, sample_rate)
        + lf_coeffs.magnitude_response_db(freq_hz, sample_rate);
    let base_db_per_sec = 60.0 / rt60_seconds.max(0.01);
    let extra_db_per_sec = (-shelf_db).max(0.0) / avg_delay_seconds;
    60.0 / (base_db_per_sec + extra_db_per_sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_line_gain_reaches_minus_60db_after_rt60() {
        let t_seconds = 0.03;
        let rt60 = 2.0;
        let g = per_line_gain(t_seconds, rt60);
        let round_trips = rt60 / t_seconds;
        let total_db = 20.0 * g.log10() * round_trips;
        assert!(
            (total_db - (-60.0)).abs() < 0.5,
            "expected -60dB after RT60, got {total_db}dB"
        );
    }

    #[test]
    fn tank_settles_to_silence_from_an_impulse_and_never_blows_up() {
        let mut tank = Tank::new(48_000.0);
        tank.set_damping(0.3, 0.1);
        let mut peak = 0.0f32;
        for i in 0..96_000 {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(input, input, 1.0, 1.5, 0.3, 0.4);
            for o in outputs {
                assert!(o.is_finite(), "tank output went non-finite at sample {i}");
                peak = peak.max(o.abs());
            }
        }
        assert!(peak < 4.0, "tank should stay bounded, peak was {peak}");
        // After many RT60s the tail should have died down close to
        // silence, not be sustaining forever.
        let mut tail_peak = 0.0f32;
        for _ in 0..4800 {
            for o in tank.process(0.0, 0.0, 1.0, 1.5, 0.3, 0.4) {
                tail_peak = tail_peak.max(o.abs());
            }
        }
        assert!(
            tail_peak < 0.01,
            "tank tail should have decayed well below audibility after ~10 RT60s, got {tail_peak}"
        );
    }

    #[test]
    fn tank_builds_dense_echoes_quickly_from_a_single_impulse() {
        // The whole point of an 8-line Householder-mixed tank over a
        // 2-line design: well within one "round trip" of the *longest*
        // line, an impulse should already be spread across every line,
        // not still sitting as one isolated tap. The floor here isn't
        // 0ms — every line's own `read` happens *before* this sample's
        // `feed` writes into it (see `Tank::process`'s own body), so a
        // freshly-injected impulse can only be read back once its own
        // line's full delay has elapsed; the *shortest* base delay is
        // ~23ms (`BASE_DELAY_MS`), so nothing can show up before that
        // regardless of mixing. 200ms is comfortably past several
        // round trips of even the *longest* (53ms) line, which is where
        // this test's actual claim (fanned out to every line, not just
        // its own) becomes meaningful to check.
        let mut tank = Tank::new(48_000.0);
        tank.set_damping(0.0, 0.0);
        let mut touched = [false; NUM_CHANNELS];
        for i in 0..9_600 {
            // 200ms @ 48kHz
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(input, input, 1.0, 3.0, 0.0, 0.0);
            for (t, o) in touched.iter_mut().zip(outputs) {
                if o.abs() > 1e-6 {
                    *t = true;
                }
            }
        }
        assert!(touched.iter().all(|&t| t), "all 8 tank lines should have produced output within 200ms of a single impulse, got {touched:?}");
    }

    #[test]
    fn hf_damping_makes_high_frequencies_decay_faster_than_low() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(200.0, rt60, 0.8, 0.0, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.8, 0.0, 48_000.0);
        assert!(high < low, "with HF damping applied, 8kHz should decay faster (shorter RT60) than 200Hz: high={high} low={low}");
    }

    #[test]
    fn lf_damping_makes_low_frequencies_decay_faster_than_high() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(80.0, rt60, 0.0, 0.8, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.0, 0.8, 48_000.0);
        assert!(low < high, "with LF damping applied, 80Hz should decay faster (shorter RT60) than 8kHz: low={low} high={high}");
    }

    #[test]
    fn zero_damping_matches_the_base_rt60_everywhere() {
        let rt60 = 3.3;
        for freq in [60.0, 500.0, 2_000.0, 10_000.0] {
            let d = decay_time_at_freq(freq, rt60, 0.0, 0.0, 48_000.0);
            assert!((d - rt60).abs() < 0.05, "with no damping, decay time at {freq}Hz should equal the base RT60 ({rt60}s), got {d}s");
        }
    }

    #[test]
    fn pitch_shifter_produces_roughly_double_the_zero_crossing_rate() {
        // A rough, black-box correctness check for the delay-line pitch
        // shifter: feed it a steady tone and count zero crossings in
        // vs out over a long enough window that the two overlapping
        // grains' own transients wash out. An octave up should
        // roughly double the crossing count.
        let sample_rate = 48_000.0;
        let freq = 220.0;
        let mut shifter = PitchShifterUp::new(sample_rate);
        let n = 48_000usize; // 1 second
        let mut input = vec![0.0f32; n];
        for (i, s) in input.iter_mut().enumerate() {
            *s = (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin();
        }
        let mut output = vec![0.0f32; n];
        for i in 0..n {
            output[i] = shifter.process(input[i]);
        }
        let count_crossings =
            |buf: &[f32]| buf.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        // Skip the first window's worth of samples so the pitch
        // shifter's own fill-up transient doesn't skew the count.
        let settle = (SHIMMER_WINDOW_MS * 0.001 * sample_rate) as usize * 2;
        let in_crossings = count_crossings(&input[settle..]);
        let out_crossings = count_crossings(&output[settle..]);
        let ratio = out_crossings as f32 / in_crossings as f32;
        assert!((ratio - 2.0).abs() < 0.15, "expected roughly double the zero-crossing rate for a +12 semitone shift, got ratio {ratio} ({in_crossings} in, {out_crossings} out)");
    }

    #[test]
    fn pitch_shifter_stays_bounded() {
        let mut shifter = PitchShifterUp::new(44_100.0);
        for i in 0..44_100 {
            let x = (i as f32 * 0.01).sin();
            let y = shifter.process(x);
            assert!(
                y.is_finite() && y.abs() <= 1.5,
                "pitch shifter output should stay bounded, got {y} at sample {i}"
            );
        }
    }

    #[test]
    fn input_diffuser_at_zero_amount_is_a_clean_passthrough() {
        let mut d = InputDiffuser::new(44_100.0, 71.0, 113.0);
        for i in 0..500 {
            let x = (i as f32 * 0.041).sin();
            assert!((d.process(x, 0.0) - x).abs() < 1e-5);
        }
    }

    #[test]
    fn early_reflections_stay_bounded_and_produce_output() {
        let mut er = EarlyReflections::new(48_000.0);
        let mut saw_output = false;
        for i in 0..4800 {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let out = er.process(input, 1.0);
            assert!(out.is_finite());
            if out.abs() > 1e-4 {
                saw_output = true;
            }
        }
        assert!(
            saw_output,
            "early reflections should produce audible taps from an impulse"
        );
    }
}
