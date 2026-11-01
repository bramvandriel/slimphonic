//! Pure DSP building blocks for the reverb, no CLAP dependency.
//! Signal order: predelay, a per-side 4-channel Hadamard input diffuser
//! (`Diffuser`: 4 steps of integer delays, its length set by Size and
//! Diffusion), an 8-channel feedback delay network (`Tank`:
//! Householder-mixed, each line damped by HF+LF shelves and lightly
//! modulated), width-blended to stereo with a fixed early-reflection
//! cluster (balanced by Distance) and an optional shimmer return (a
//! pitch-shifted tail fed back into the tank).

use delay_line::{DelayLine, Lfo};

/// Channels per side in the input diffuser, and the steps each signal passes.
const DIFF_CHANNELS: usize = 4;
const DIFF_STEPS: usize = 4;

/// The diffuser's full length (ms) at Size 1, Diffusion 100 %: the four step lengths are this
/// times 1, 2, 4 and 8 over 15.
/// The diffuser's length as a share of the tank's first arrival, at Diffusion 0 and the
/// span Diffusion 100 % adds.
const DIFF_SHARE_MIN: f32 = 0.35;
const DIFF_SHARE_SPAN: f32 = 0.9;
const DIFF_STEP_WEIGHT: [f32; DIFF_STEPS] = [1.0 / 15.0, 2.0 / 15.0, 4.0 / 15.0, 8.0 / 15.0];

/// Where in its step each channel reads, as a fraction of the step length: channel `c` lies in
/// `[c/4, (c+1)/4)` so the four never coincide. Indexed `[side][step][channel]`; left and right
/// differ. Drawn once from Python's `random.Random(20261101)` as
/// `(c + uniform(0.08, 0.92)) / 4`, rounded to four places, and committed: never a runtime RNG.
const DIFF_DELAY_FRAC: [[[f32; DIFF_CHANNELS]; DIFF_STEPS]; 2] = [
    [
        [0.1746, 0.2943, 0.6028, 0.916],
        [0.0306, 0.316, 0.5892, 0.7998],
        [0.2225, 0.4449, 0.6958, 0.7891],
        [0.211, 0.2703, 0.5255, 0.8515],
    ],
    [
        [0.1242, 0.4646, 0.6636, 0.9543],
        [0.0429, 0.3393, 0.7, 0.8084],
        [0.0884, 0.2761, 0.6805, 0.8567],
        [0.0916, 0.3665, 0.7017, 0.8783],
    ],
];

/// What the diffuser's output is scaled by: the allpass pair it replaced was not energy
/// preserving (its `-x + delayed` form boosts a white-noise input by about 5.6 dB at the
/// default Diffusion), and the tail level, so the Mix balance of existing songs, is held to it.
const DIFF_OUTPUT_GAIN: f32 = 1.9;

/// After each step's delays, output `i` is `sign * delayed[source]` for `(source, sign)`
/// here, before the Hadamard mix: a different shuffle and polarity per step, so the steps do
/// not repeat each other's pattern.
const DIFF_SHUFFLE: [[(usize, f32); DIFF_CHANNELS]; DIFF_STEPS] = [
    [(1, 1.0), (3, -1.0), (0, -1.0), (2, 1.0)],
    [(2, -1.0), (0, 1.0), (3, 1.0), (1, -1.0)],
    [(3, 1.0), (2, 1.0), (1, -1.0), (0, -1.0)],
    [(1, -1.0), (0, -1.0), (2, 1.0), (3, 1.0)],
];

/// The diffuser's total length in samples, a share of the tank's first arrival (so it follows
/// Size with the room): Diffusion runs it from `DIFF_SHARE_MIN` (never zero: a zero-length
/// diffuser is a static matrix with a 1-4 sample comb) to `DIFF_SHARE_MIN + DIFF_SHARE_SPAN`,
/// reaching the tank's first arrival, with no gap before the tail, from about 70 %.
pub fn diffuser_length_samples(size: f32, diffusion: f32, sample_rate: f32) -> f32 {
    let first_tank_arrival = BASE_DELAY_MS[0] * 0.001 * sample_rate * size;
    first_tank_arrival * (DIFF_SHARE_MIN + DIFF_SHARE_SPAN * diffusion.clamp(0.0, 1.0))
}

/// The longest the diffuser holds a sample, in seconds: its length at the largest Size.
pub fn diffuser_max_seconds() -> f64 {
    diffuser_length_samples(MAX_SIZE, 1.0, 1000.0) as f64 / 1000.0
}

/// One side's input diffuser: 4 channels through 4 steps of integer delay, shuffle with
/// polarity flips, and an orthonormal Hadamard-4. 256 arrivals per input sample with no
/// feedback and no direct path, so a small room gets a dense start instead of discrete echoes.
pub struct Diffuser {
    side: usize,
    /// `[step][channel]`.
    lines: [[DelayLine; DIFF_CHANNELS]; DIFF_STEPS],
}

impl Diffuser {
    /// Lines big enough for the longest length (`MAX_SIZE`, Diffusion 100 %).
    pub fn new(side: usize, sample_rate: f32) -> Self {
        let longest = diffuser_length_samples(MAX_SIZE, 1.0, sample_rate);
        let lines = std::array::from_fn(|step| {
            let capacity = (longest * DIFF_STEP_WEIGHT[step]).ceil() as usize + 4;
            std::array::from_fn(|_| DelayLine::new(capacity))
        });
        Self { side, lines }
    }

    pub fn reset(&mut self) {
        for line in self.lines.iter_mut().flatten() {
            line.reset();
        }
    }

    /// One sample through the diffuser of total length `length_samples`; the four outputs go
    /// to the tank. The input enters every channel at unity (energy 4x^2) and leaves scaled by
    /// `DIFF_OUTPUT_GAIN`.
    pub fn process(&mut self, input: f32, length_samples: f32) -> [f32; DIFF_CHANNELS] {
        let mut v = [input; DIFF_CHANNELS];
        for step in 0..DIFF_STEPS {
            let step_len = length_samples * DIFF_STEP_WEIGHT[step];
            let mut delayed = [0.0f32; DIFF_CHANNELS];
            for c in 0..DIFF_CHANNELS {
                let line = &mut self.lines[step][c];
                line.write(v[c]);
                let d = (DIFF_DELAY_FRAC[self.side][step][c] * step_len).round() as usize;
                delayed[c] = line.read_int(d + 1);
            }
            let [a, b, c, d] = DIFF_SHUFFLE[step].map(|(src, sign)| delayed[src] * sign);
            v = [
                0.5 * (a + b + c + d),
                0.5 * (a - b + c - d),
                0.5 * (a + b - c - d),
                0.5 * (a - b - c + d),
            ];
        }
        v.map(|x| x * DIFF_OUTPUT_GAIN)
    }
}

/// The 8 tank injections from the two diffusers' outputs (left feeds lines 0, 2, 4, 6, right
/// lines 1, 3, 5, 7) plus the shimmer return. The odd lines keep their inverted sign, which
/// leaves the shimmer return alternating across lines as it always did.
pub fn tank_injection(
    left: &[f32; DIFF_CHANNELS],
    right: &[f32; DIFF_CHANNELS],
    shimmer: f32,
) -> [f32; NUM_CHANNELS] {
    std::array::from_fn(|i| {
        if i % 2 == 0 {
            left[i / 2] + shimmer
        } else {
            -(right[i / 2] + shimmer)
        }
    })
}

/// Parallel delay lines in the tank; 8 is the FDN literature's sweet
/// spot, and the tap tables are built around it. The Householder mix is
/// O(N) regardless.
pub const NUM_CHANNELS: usize = 8;

/// Base delay lengths in ms (scaled by Size): eight distinct primes
/// across a ~2.3x range, so no two lines share a factor or sit close
/// (which reads as metallic ringing). Picked once and left alone.
const BASE_DELAY_MS: [f32; NUM_CHANNELS] = [23.0, 29.0, 31.0, 37.0, 41.0, 43.0, 47.0, 53.0];

/// Per-line modulation-rate multipliers, all different so the LFOs never
/// lock into a shared period.
const MOD_RATE_MULT: [f32; NUM_CHANNELS] = [1.00, 1.13, 0.91, 1.27, 0.79, 1.41, 0.87, 1.19];

/// The most read-delay wobble modulation adds at 100% Depth, small enough
/// to read as lush rather than vibrato.
const MAX_MOD_DEPTH_MS: f32 = 2.2;

/// Fixed shelf corners for both damping filters (only the amount is a
/// knob), away from the midrange so 100% reads as darker, not muffled.
const HF_DAMPING_FREQ_HZ: f32 = 4_500.0;
const LF_DAMPING_FREQ_HZ: f32 = 180.0;

/// The shelf gain, in dB, at Damping = 100%. Always a *cut* (damping
/// only ever removes energy, never adds it back) — see `damping_gain_db`.
const MAX_DAMPING_CUT_DB: f32 = -22.0;

/// A `0.0..=1.0` Damping amount to the shelf gain in dB (`<= 0`); shared
/// by `decay_time_at_freq` and the running filters so they can't drift.
pub fn damping_gain_db(amount: f32) -> f32 {
    amount.clamp(0.0, 1.0) * MAX_DAMPING_CUT_DB
}

/// One tank line: its [`DelayLine`], [`Lfo`] and HF+LF damping pair.
struct TankLine {
    delay: DelayLine,
    lfo: Lfo,
    hf_damp: biquad::Biquad,
    lf_damp: biquad::Biquad,
    base_delay_samples: f32,
    /// This line's entry from [`MOD_RATE_MULT`].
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

    fn set_damping(
        &mut self,
        (hf_coeffs, lf_coeffs): (biquad::BiquadCoeffs, biquad::BiquadCoeffs),
    ) {
        self.hf_damp.set_coeffs(hf_coeffs);
        self.lf_damp.set_coeffs(lf_coeffs);
    }

    /// Reads this round trip's output; must be followed by [`Self::feed`].
    fn read(&mut self, size: f32, mod_rate_hz: f32, mod_depth: f32, sample_rate: f32) -> f32 {
        let mod_samples = self.lfo.tick(mod_rate_hz * self.mod_rate_mult, sample_rate)
            * mod_depth.clamp(0.0, 1.0)
            * MAX_MOD_DEPTH_MS
            * 0.001
            * sample_rate;
        let delay_samples = (self.base_delay_samples * size + mod_samples).max(1.0);
        self.delay.read(delay_samples)
    }

    /// Writes the mixed feedback plus fresh input back in, damped first:
    /// damping lives on the write side, once per round trip.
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

/// One round trip's retained energy for a line of `delay_seconds`, so
/// the whole tank reaches -60dB at `rt60_seconds`: `g = 10^(-3*T/RT60)`.
/// Per-line gains keep the combined decay one smooth exponential.
fn per_line_gain(delay_seconds: f32, rt60_seconds: f32) -> f32 {
    if rt60_seconds <= 0.0 {
        return 0.0;
    }
    10f32.powf(-3.0 * delay_seconds / rt60_seconds)
}

/// The 8-channel feedback delay network.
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

    /// One coefficient pair for every line: today every line damps alike.
    pub fn set_damping(&mut self, hf_damping: f32, lf_damping: f32) {
        let hf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::HighShelf,
                freq_hz: HF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(hf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            self.sample_rate,
        );
        let lf_coeffs = biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind: biquad::FilterKind::LowShelf,
                freq_hz: LF_DAMPING_FREQ_HZ,
                gain_db: damping_gain_db(lf_damping),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            self.sample_rate,
        );
        for line in &mut self.lines {
            line.set_damping((hf_coeffs, lf_coeffs));
        }
    }

    /// Each line's round-trip gain at `size`, for [`Self::process`]: a `powf`
    /// per line, so the caller computes it per block, not per sample.
    pub fn line_gains(&self, size: f32, rt60_seconds: f32) -> [f32; NUM_CHANNELS] {
        std::array::from_fn(|i| {
            let delay_seconds = self.lines[i].base_delay_samples * size / self.sample_rate;
            per_line_gain(delay_seconds, rt60_seconds)
        })
    }

    pub fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
    }

    /// Moves every line's modulation on by `frames`, as `process` would
    /// have: the time the host let the reverb sleep.
    pub fn advance_modulation(&mut self, frames: u64, mod_rate_hz: f32) {
        for line in &mut self.lines {
            line.lfo
                .advance(frames, mod_rate_hz * line.mod_rate_mult, self.sample_rate);
        }
    }

    /// One sample tick: inject `injection` (one value per line, from
    /// [`tank_injection`]), read every line, Householder-mix, apply each line's RT60 gain
    /// (`gains`, from [`Self::line_gains`]),
    /// write back damped, and return the 8 raw line outputs for the
    /// caller's Width blend.
    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &mut self,
        injection: &[f32; NUM_CHANNELS],
        size: f32,
        gains: &[f32; NUM_CHANNELS],
        mod_rate_hz: f32,
        mod_depth: f32,
    ) -> [f32; NUM_CHANNELS] {
        let mut outputs = [0.0f32; NUM_CHANNELS];
        for (i, line) in self.lines.iter_mut().enumerate() {
            outputs[i] = line.read(size, mod_rate_hz, mod_depth, self.sample_rate);
        }

        // Householder reflection: mixed[i] = raw[i] - (2/N) * sum(raw), an
        // energy-preserving O(N) mix.
        let sum: f32 = outputs.iter().sum();
        let mut mixed = outputs;
        for m in &mut mixed {
            *m -= (2.0 / NUM_CHANNELS as f32) * sum;
        }

        for (i, line) in self.lines.iter_mut().enumerate() {
            line.feed(mixed[i] + injection[i], gains[i]);
        }

        outputs
    }
}

/// A small fixed early-reflection tap cluster; `Distance` scales its
/// level and `size` stretches its spacing.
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

/// The fixed shimmer pitch ratio, one octave up (the Eno/Lanois
/// interval); not user-adjustable in v1.
const SHIMMER_PITCH_RATIO: f32 = 2.0;

/// Each grain's length in ms: short enough to react promptly, long enough
/// to avoid a granular texture.
const SHIMMER_WINDOW_MS: f32 = 45.0;

/// A real-time-safe delay-line pitch shifter: two overlapping grains
/// (dual read heads ramping their delay down linearly, crossfaded by a
/// `sin^2`/`cos^2` pair), not a phase vocoder. Reading a delay line at a
/// changing delay `d(n)` advances the read position at `1 - d'(n)`, so
/// an octave up shrinks the delay by one sample per sample and wraps
/// every `W` samples; the two grains, half a period apart, sum to a
/// constant `1.0` and each envelope is `0` when its grain wraps, which
/// hides the click.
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
        // `env_b` is `cos^2`, spelled that way so the constant-sum property
        // is visible in the code.
        let env_a = angle_a.sin().powi(2);
        let env_b = angle_a.cos().powi(2);
        let out = self.line.read(delay_a) * env_a + self.line.read(delay_b) * env_b;
        self.phase = (self.phase + 1.0) % self.period_samples;
        out
    }

    /// What [`Self::process`] does to the state, without the reads: at
    /// Shimmer 0 the output is unused, but the line stays filled and the
    /// grains move on, so turning Shimmer up sounds as it always did.
    pub fn write_only(&mut self, input: f32) {
        self.line.write(input);
        self.phase = (self.phase + 1.0) % self.period_samples;
    }

    pub fn reset(&mut self) {
        self.line.reset();
        self.phase = 0.0;
    }

    /// Moves the grains on by `frames`, as `process` would have.
    pub fn advance(&mut self, frames: u64) {
        let period = self.period_samples as f64;
        self.phase = ((self.phase as f64 + frames as f64) % period) as f32;
    }
}

/// How long the ducking detector holds a peak before it starts to fall:
/// longer than half a 30 Hz period, so a bass waveform's own peaks don't
/// ripple the level between them.
const DUCK_DETECTOR_HOLD_MS: f32 = 15.0;
/// The detector's fall time constant once the hold runs out (~870 dB/s):
/// fast, so the user's Release alone sets how the reverb comes back.
const DUCK_DETECTOR_RELEASE_MS: f32 = 10.0;
/// The input level (peak dBFS) below which the wet is not ducked at all:
/// a room-noise / reverb-tail floor, "near silence".
const DUCK_FLOOR_DB: f32 = -50.0;
/// The input level from which the full Amount applies: around where a
/// normally gain-staged vocal or hi-hat peaks (-20..-6 dBFS), the
/// threshold the usual sidechain-compressor recipe sets for the same job.
const DUCK_FULL_DB: f32 = -20.0;
/// The gain is computed every this many samples (0.33 ms at 48 kHz) and
/// interpolated linearly between, so the log/exp run at control rate.
const DUCK_CONTROL_INTERVAL: u32 = 16;

/// How much of the Amount a detector level (dBFS) asks for: 0 at
/// `DUCK_FLOOR_DB`, 1 from `DUCK_FULL_DB`, a smoothstep in between, so the
/// duck deepens with the input level instead of switching at a threshold.
pub fn duck_depth_fraction(level_db: f32) -> f32 {
    let x = ((level_db - DUCK_FLOOR_DB) / (DUCK_FULL_DB - DUCK_FLOOR_DB)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The automatic ducker on the wet signal: a stereo-linked peak detector
/// on the dry input (instant attack, `DUCK_DETECTOR_HOLD_MS` hold, fast
/// fall) maps the input level to a target depth (`duck_depth_fraction`
/// of Amount), and the wet gain moves toward it linearly in dB: down at
/// Amount per Attack, back up at Amount per Release. So with a sudden
/// loud input the wet is fully down after Attack, and after the input
/// stops it is back at 100 % after Release (plus the detector's ~50 ms
/// fall). Peak, not RMS: an RMS window lags a hi-hat's 1 ms transient.
pub struct Ducker {
    hold_samples: u32,
    detector_fall: f32,
    level: f32,
    hold_left: u32,
    /// The current gain in dB, `<= 0`; exactly `0` when not ducking.
    gain_db: f32,
    /// The deepest `-gain_db` since the gain last stood at 0 dB.
    depth_reached: f32,
    /// Linear gain this sample, stepping by `step` toward `gain_end`.
    gain: f32,
    gain_end: f32,
    step: f32,
    countdown: u32,
}

/// One block's ducking settings, from the params.
#[derive(Clone, Copy)]
pub struct DuckSettings {
    /// How deep a loud input ducks the wet, in dB (`>= 0`; 0 is off).
    pub amount_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Ducker {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            hold_samples: (DUCK_DETECTOR_HOLD_MS * 0.001 * sample_rate) as u32,
            detector_fall: (-1.0 / (DUCK_DETECTOR_RELEASE_MS * 0.001 * sample_rate)).exp(),
            level: 0.0,
            hold_left: 0,
            gain_db: 0.0,
            depth_reached: 0.0,
            gain: 1.0,
            gain_end: 1.0,
            step: 0.0,
            countdown: 0,
        }
    }

    pub fn reset(&mut self) {
        self.level = 0.0;
        self.hold_left = 0;
        self.gain_db = 0.0;
        self.depth_reached = 0.0;
        self.gain = 1.0;
        self.gain_end = 1.0;
        self.step = 0.0;
        self.countdown = 0;
    }

    /// Feeds one dry input frame and returns this frame's wet gain:
    /// exactly `1.0` while nothing is ducked, so Amount 0 leaves the
    /// output bit-identical. `ms_to_ticks` converts a time in ms into
    /// control ticks at the running sample rate.
    pub fn next_gain(&mut self, in_l: f32, in_r: f32, s: DuckSettings, ms_to_ticks: f32) -> f32 {
        let peak = in_l.abs().max(in_r.abs());
        if peak >= self.level {
            self.level = peak;
            self.hold_left = self.hold_samples;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.level *= self.detector_fall;
        }

        if self.countdown == 0 {
            self.countdown = DUCK_CONTROL_INTERVAL;
            self.control_tick(s, ms_to_ticks);
        }
        self.countdown -= 1;
        self.gain += self.step;
        self.gain
    }

    fn control_tick(&mut self, s: DuckSettings, ms_to_ticks: f32) {
        // Start this stretch exactly where the last one aimed, so the
        // per-sample steps never accumulate drift.
        self.gain = self.gain_end;
        let amount = s.amount_db.max(0.0);
        let target = if amount > 0.0 {
            let level_db = 20.0 * self.level.max(1e-9).log10();
            -amount * duck_depth_fraction(level_db)
        } else {
            0.0
        };
        // Amount per Attack/Release, or the depth this duck reached if
        // Amount has been lowered since: back to 100 % within Release.
        let span = amount.max(self.depth_reached).max(1.0);
        if target < self.gain_db {
            let per_tick = span / (s.attack_ms * ms_to_ticks).max(1.0);
            self.gain_db = (self.gain_db - per_tick).max(target);
        } else if target > self.gain_db {
            let per_tick = span / (s.release_ms * ms_to_ticks).max(1.0);
            self.gain_db = (self.gain_db + per_tick).min(target);
        }
        self.depth_reached = if self.gain_db == 0.0 {
            0.0
        } else {
            self.depth_reached.max(-self.gain_db)
        };
        self.gain_end = if self.gain_db == 0.0 {
            1.0
        } else {
            10f32.powf(self.gain_db / 20.0)
        };
        self.step = (self.gain_end - self.gain) / DUCK_CONTROL_INTERVAL as f32;
    }

    /// Converts ms to control ticks at `sample_rate`.
    pub fn ms_to_ticks(sample_rate: f32) -> f32 {
        0.001 * sample_rate / DUCK_CONTROL_INTERVAL as f32
    }
}

/// The effective decay time (seconds to -60dB) at `freq_hz` given the
/// base `rt60_seconds` and the damping amounts; pure and analytical from
/// `BiquadCoeffs::magnitude_response_db`. The base tank loses
/// `60 / rt60` dB per second; each round trip (about `avg_delay_ms`)
/// additionally loses the shelf cut at `freq_hz`; adding the rates and
/// solving gives the frequency-dependent RT60. `ui/reverb_ui.rs` keeps a
/// verbatim copy (a cdylib can't be imported); change both together.
#[cfg_attr(not(test), allow(dead_code))] // only this module's tests call it; the UI keeps its own copy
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
        let gains = tank.line_gains(1.0, 1.5);
        tank.set_damping(0.3, 0.1);
        let mut peak = 0.0f32;
        for i in 0..96_000 {
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(
                &tank_injection(&[input; 4], &[input; 4], 0.0),
                1.0,
                &gains,
                0.3,
                0.4,
            );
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
            for o in tank.process(&[0.0; NUM_CHANNELS], 1.0, &gains, 0.3, 0.4) {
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
        // The point of an 8-line Householder tank: within one round trip of
        // the longest line an impulse is spread across every line. Nothing
        // can show before the shortest delay (~23ms); 200ms is past several
        // round trips of the longest (53ms).
        let mut tank = Tank::new(48_000.0);
        let gains = tank.line_gains(1.0, 3.0);
        tank.set_damping(0.0, 0.0);
        let mut touched = [false; NUM_CHANNELS];
        for i in 0..9_600 {
            // 200ms @ 48kHz
            let input = if i == 0 { 1.0 } else { 0.0 };
            let outputs = tank.process(
                &tank_injection(&[input; 4], &[input; 4], 0.0),
                1.0,
                &gains,
                0.0,
                0.0,
            );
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
        // A black-box check: an octave up roughly doubles the zero-crossing
        // count of a steady tone over a long window.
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
    fn diffuser_spreads_an_impulse_over_many_arrivals_and_keeps_its_energy() {
        // 4 unit copies in (energy 4), a lossless network out: the energy leaves intact, times the output gain squared.
        let mut d = Diffuser::new(0, 48_000.0);
        let length = diffuser_length_samples(1.0, 1.0, 48_000.0);
        let (mut energy, mut arrivals) = (0.0f32, 0);
        for i in 0..4800 {
            let out = d.process(if i == 0 { 1.0 } else { 0.0 }, length);
            for o in out {
                energy += o * o;
                arrivals += (o.abs() > 1e-6) as usize;
            }
        }
        let expected = 4.0 * DIFF_OUTPUT_GAIN * DIFF_OUTPUT_GAIN;
        assert!((energy - expected).abs() < 1e-2, "energy {energy}");
        assert!(arrivals > 100, "arrivals {arrivals}");
    }

    #[test]
    fn diffusion_spans_the_diffuser_from_a_third_to_past_the_first_tank_arrival() {
        for size in [MIN_SIZE, 1.0, MAX_SIZE] {
            let first = BASE_DELAY_MS[0] * 48.0 * size;
            let short = diffuser_length_samples(size, 0.0, 48_000.0);
            let default = diffuser_length_samples(size, 0.65, 48_000.0);
            let full = diffuser_length_samples(size, 1.0, 48_000.0);
            assert!((short / first - DIFF_SHARE_MIN).abs() < 1e-4);
            assert!(
                default < first && full > first,
                "{default} {full} vs {first}"
            );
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
