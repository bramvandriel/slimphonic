//! Pure DSP building blocks for the reverb, no CLAP dependency.
//! Signal order: predelay, a per-side 4-channel Hadamard input diffuser
//! (`Diffuser`: 4 steps of integer delays, its length set by Size and
//! Diffusion), an 8-channel feedback delay network (`Tank`:
//! Householder-mixed, each line damped by HF+LF shelves sized to its own length so every
//! line rings alike, and lightly modulated), width-blended to stereo together with the diffuser's own
//! early tap (the early sound, balanced by Distance) and an optional shimmer
//! return (a pitch-shifted tail fed back into the tank).

use delay_line::{DelayLine, Lfo};

/// Channels per side in the input diffuser, and the steps each signal passes.
const DIFF_CHANNELS: usize = 4;
const DIFF_STEPS: usize = 4;

/// The four step lengths are the diffuser's length times 1, 2, 4 and 8 over 15.
/// The diffuser's length as a share of the tank's first arrival, at Diffusion 0 and the
/// span Diffusion 100 % adds.
const DIFF_SHARE_MIN: f32 = 0.5;
const DIFF_SHARE_SPAN: f32 = 1.5;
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

/// What the diffuser's output is scaled by, so the tail level at the default patch (Mix balance
/// of existing songs) holds: the damping law lengthens the low and high bands' decay, which
/// would otherwise make the tail about 2.4 dB louder (`tail_energy_matches_todays_level`).
const DIFF_OUTPUT_GAIN: f32 = 1.45;

/// How much of each step's early tap reaches the output. The first steps are sparse, so a high
/// weight there stands out as a hard echo; the last step is quiet so the early sound hands over
/// to the tank's onset without a bump. Tuned against `room_tests` (hard echoes, energy gaps).
const EARLY_STEP_GAIN: [f32; DIFF_STEPS] = [0.4, 0.55, 0.6, 0.3];

/// The early tap's scale, set so that at Distance 20 %, Size 1, Diffusion 65 % its energy on
/// white noise equals what the six fixed taps it replaced gave
/// (`early_energy_matches_todays_level`).
const EARLY_OUTPUT_GAIN: f32 = 1.5;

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
/// passing the tank's first arrival from about 33 %: the diffuser's last arrivals are sparse, so
/// at the default Diffusion the early sound must reach past the tank's start to leave no gap.
pub fn diffuser_length_samples(size: f32, diffusion: f32, sample_rate: f32) -> f32 {
    let first_tank_arrival = BASE_DELAY_MS[0] * 0.001 * sample_rate * tank_scale(size);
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

    /// One sample through the diffuser of total length `length_samples`: the four outputs go
    /// to the tank, and the early tap (the weighted sum, over the steps, of `c0 + c1 + c2 - c3`
    /// of the delayed channels before the shuffle and mix, halved: the odd-parity signs keep
    /// every arrival of the step, where a plain sum after a Hadamard reads one row and
    /// collapses to a single spike) is the early sound. The input enters every channel at
    /// unity (energy 4x^2) and the outputs leave scaled by `DIFF_OUTPUT_GAIN`.
    pub fn process(&mut self, input: f32, length_samples: f32) -> ([f32; DIFF_CHANNELS], f32) {
        let mut v = [input; DIFF_CHANNELS];
        let mut early = 0.0;
        for step in 0..DIFF_STEPS {
            let step_len = length_samples * DIFF_STEP_WEIGHT[step];
            let mut delayed = [0.0f32; DIFF_CHANNELS];
            for c in 0..DIFF_CHANNELS {
                let line = &mut self.lines[step][c];
                line.write(v[c]);
                let d = (DIFF_DELAY_FRAC[self.side][step][c] * step_len).round() as usize;
                delayed[c] = line.read_int(d + 1);
            }
            early +=
                EARLY_STEP_GAIN[step] * 0.5 * (delayed[0] + delayed[1] + delayed[2] - delayed[3]);
            let [a, b, c, d] = DIFF_SHUFFLE[step].map(|(src, sign)| delayed[src] * sign);
            v = [
                0.5 * (a + b + c + d),
                0.5 * (a - b + c - d),
                0.5 * (a + b - c - d),
                0.5 * (a - b - c + d),
            ];
        }
        (v.map(|x| x * DIFF_OUTPUT_GAIN), early * EARLY_OUTPUT_GAIN)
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

/// Base delay lengths in ms (scaled by [`tank_scale`]): a ~3x spread so no two lines sit
/// close (which reads as metallic ringing), in non-integer ms because whole-ms lengths are
/// all multiples of 48 samples at 48 kHz. Found once by a seeded search (Python
/// `random.seed(20261102)`, first line 22.37 ms; each next line drawn at
/// `22.37 * 3^(i/7) * uniform(0.97, 1.03)`, 3 decimals, at least 2.5 ms after the previous,
/// kept when its rounded sample count at the floor scale is prime at both 44.1 and 48 kHz and
/// coprime with the earlier lines'): at the floor scale the counts are pairwise coprime and
/// over 1 ms apart (`effective_tank_lengths_are_mutually_prime_and_1ms_apart`). Left alone.
const BASE_DELAY_MS: [f32; NUM_CHANNELS] =
    [22.37, 26.63, 30.805, 36.149, 41.034, 48.137, 57.388, 66.908];

/// The shortest the tank's shortest line gets, in ms: below this a loop is short enough to
/// sound as a comb (a 7 ms loop is a 143 Hz buzz).
const TANK_FLOOR_MS: f32 = 15.0;

/// The one scale every tank line is multiplied by at `size`: Size, but never below the floor
/// for the shortest line. One common scale keeps the ratios between lines (a per-line clamp
/// would stack lines on one length, one strong comb). Below the floor Size shapes only the
/// early part's reach through the diffuser.
pub fn tank_scale(size: f32) -> f32 {
    size.max(TANK_FLOOR_MS / BASE_DELAY_MS[0])
}

/// Per-line modulation-rate multipliers, all different so the LFOs never
/// lock into a shared period.
const MOD_RATE_MULT: [f32; NUM_CHANNELS] = [1.00, 1.13, 0.91, 1.27, 0.79, 1.41, 0.87, 1.19];

/// The most read-delay wobble modulation adds at 100% Depth, small enough
/// to read as lush rather than vibrato; a short line gets `MOD_DEPTH_SHARE` of its length
/// instead (a fixed 2.2 ms is a vibrato on a 15 ms loop).
const MAX_MOD_DEPTH_MS: f32 = 2.2;
const MOD_DEPTH_SHARE: f32 = 0.04;

/// Fixed shelf corners for both damping filters (only the amount is a
/// knob), away from the midrange so 100% reads as darker, not muffled.
const HF_DAMPING_FREQ_HZ: f32 = 4_500.0;
const LF_DAMPING_FREQ_HZ: f32 = 180.0;

/// The high band's decay time as a share of the Decay time at Damping 100 % (at 0 % it is 1);
/// the low band's likewise. Jot's law: a Decay time per band, whatever the line length.
const HF_RT60_RATIO_AT_FULL: f32 = 0.1;
const LF_RT60_RATIO_AT_FULL: f32 = 0.5;

/// The shelf's deepest plateau gain in dB: a line cannot lose more than this per round trip.
const MIN_SHELF_DB: f32 = -60.0;

/// The `0.0..=1.0` HF Damping as the high band's share of the Decay time.
fn hf_rt60_ratio(amount: f32) -> f32 {
    1.0 - (1.0 - HF_RT60_RATIO_AT_FULL) * amount.clamp(0.0, 1.0)
}

/// The `0.0..=1.0` LF Damping as the low band's share of the Decay time.
fn lf_rt60_ratio(amount: f32) -> f32 {
    1.0 - (1.0 - LF_RT60_RATIO_AT_FULL) * amount.clamp(0.0, 1.0)
}

/// The shelf plateau gain, in dB (`<= 0`), that makes a line of `delay_seconds` decay in
/// `rt60_seconds * ratio` above (or below) the corner, on top of [`per_line_gain`]: the extra
/// loss per round trip is `60 * delay * (1/(rt60*ratio) - 1/rt60)` dB. Shared by
/// `decay_time_at_freq` and the running filters so they can't drift.
fn shelf_plateau_db(delay_seconds: f32, rt60_seconds: f32, ratio: f32) -> f32 {
    let rt60 = rt60_seconds.max(0.01);
    (-60.0 * delay_seconds * (1.0 / (rt60 * ratio) - 1.0 / rt60)).clamp(MIN_SHELF_DB, 0.0)
}

/// The high- and low-shelf coefficients damping a line of `delay_seconds`.
fn damping_coeffs(
    delay_seconds: f32,
    rt60_seconds: f32,
    hf_damping: f32,
    lf_damping: f32,
    sample_rate: f32,
) -> (biquad::BiquadCoeffs, biquad::BiquadCoeffs) {
    let shelf = |kind, freq_hz, ratio| {
        biquad::BiquadCoeffs::from_params(
            &biquad::FilterParams {
                kind,
                freq_hz,
                gain_db: shelf_plateau_db(delay_seconds, rt60_seconds, ratio),
                q: std::f32::consts::FRAC_1_SQRT_2,
            },
            sample_rate,
        )
    };
    (
        shelf(
            biquad::FilterKind::HighShelf,
            HF_DAMPING_FREQ_HZ,
            hf_rt60_ratio(hf_damping),
        ),
        shelf(
            biquad::FilterKind::LowShelf,
            LF_DAMPING_FREQ_HZ,
            lf_rt60_ratio(lf_damping),
        ),
    )
}

/// The one-pole low-pass on each side's input, before the diffuser: it takes the top octave
/// (where the sparse early arrivals sound harshest) off what the reverb hears.
pub fn input_cut_coeffs(sample_rate: f32) -> biquad::BiquadCoeffs {
    biquad::BiquadCoeffs::first_order(false, INPUT_CUT_HZ, sample_rate)
}
const INPUT_CUT_HZ: f32 = 12_000.0;

/// One tank line: its [`DelayLine`], [`Lfo`] and HF+LF damping pair.
struct TankLine {
    delay: DelayLine,
    lfo: Lfo,
    hf_damp: biquad::Biquad,
    lf_damp: biquad::Biquad,
    base_delay_samples: f32,
    /// This line's entry from [`MOD_RATE_MULT`].
    mod_rate_mult: f32,
    /// Interpolates the read's fraction; an allpass passes every frequency at full level,
    /// where linear interpolation would darken the tank at fractional lengths.
    /// The allpass's last output; its input history is the buffer itself.
    last_fraction_out: f32,
}

impl TankLine {
    fn new(sample_rate: f32, base_delay_ms: f32, lfo_phase: f32, mod_rate_mult: f32) -> Self {
        let base_delay_samples = base_delay_ms * 0.001 * sample_rate;
        // Headroom for the largest possible scale (`MAX_SIZE`) plus
        // the modulation cap plus interpolation lookahead.
        let capacity =
            (base_delay_samples * MAX_SIZE + MAX_MOD_DEPTH_MS * 0.001 * sample_rate + 9.0) as usize;
        Self {
            delay: DelayLine::new(capacity),
            lfo: Lfo::new(lfo_phase),
            hf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            lf_damp: biquad::Biquad::new(biquad::BiquadCoeffs::default()),
            base_delay_samples,
            mod_rate_mult,
            last_fraction_out: 0.0,
        }
    }

    fn set_damping(
        &mut self,
        (hf_coeffs, lf_coeffs): (biquad::BiquadCoeffs, biquad::BiquadCoeffs),
    ) {
        self.hf_damp.set_coeffs(hf_coeffs);
        self.lf_damp.set_coeffs(lf_coeffs);
    }

    /// Reads this round trip's output; must be followed by [`Self::feed`]. The wobble's depth
    /// is `MOD_DEPTH_SHARE` of this line's length, capped at `MAX_MOD_DEPTH_MS`.
    fn read(&mut self, scale: f32, mod_rate_hz: f32, mod_depth: f32, sample_rate: f32) -> f32 {
        let line_samples = self.base_delay_samples * scale;
        let max_depth_samples =
            (MOD_DEPTH_SHARE * line_samples).min(MAX_MOD_DEPTH_MS * 0.001 * sample_rate);
        let mod_samples = self.lfo.tick(mod_rate_hz * self.mod_rate_mult, sample_rate)
            * mod_depth.clamp(0.0, 1.0)
            * max_depth_samples;
        // Whole part from the buffer, fraction in [0.5, 1.5) from the allpass so its pole
        // stays away from -1 (`a` in (-0.2, 0.33]).
        let total = (line_samples + mod_samples).max(2.0);
        let whole = (total - 0.5).floor();
        let frac = total - whole;
        let a = (1.0 - frac) / (1.0 + frac);
        // y[n] = a x[n] + x[n-1] - a y[n-1], with both inputs read from the buffer rather than
        // held in a state that a changing `a` would leave stale: a read that crosses a whole
        // sample then steps by no more than the filter's own error.
        let newer = self.delay.read_int(whole as usize);
        let older = self.delay.read_int(whole as usize + 1);
        let y = a * (newer - self.last_fraction_out) + older;
        self.last_fraction_out = if y.abs() < 1e-20 { 0.0 } else { y };
        y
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
        self.last_fraction_out = 0.0;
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
    /// What the running damping coefficients were computed from: tank scale, Decay and the two
    /// Damping amounts. `None` until the first block.
    damping_inputs: Option<[f32; 4]>,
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
        Self {
            lines,
            sample_rate,
            damping_inputs: None,
        }
    }

    /// Each line's damping for its own length, so every line loses the same dB per second
    /// above the corner. Recomputed (up to 16 `from_params`) only when `scale`, Decay or a
    /// Damping amount differs from the last call.
    pub fn update_damping(
        &mut self,
        scale: f32,
        rt60_seconds: f32,
        hf_damping: f32,
        lf_damping: f32,
    ) {
        let inputs = [scale, rt60_seconds, hf_damping, lf_damping];
        if self.damping_inputs == Some(inputs) {
            return;
        }
        self.damping_inputs = Some(inputs);
        for line in &mut self.lines {
            let delay_seconds = line.base_delay_samples * scale / self.sample_rate;
            line.set_damping(damping_coeffs(
                delay_seconds,
                rt60_seconds,
                hf_damping,
                lf_damping,
                self.sample_rate,
            ));
        }
    }

    /// Each line's round-trip gain at tank `scale`, for [`Self::process`]: a `powf`
    /// per line, so the caller computes it per block, not per sample.
    pub fn line_gains(&self, scale: f32, rt60_seconds: f32) -> [f32; NUM_CHANNELS] {
        std::array::from_fn(|i| {
            let delay_seconds = self.lines[i].base_delay_samples * scale / self.sample_rate;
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
        scale: f32,
        gains: &[f32; NUM_CHANNELS],
        mod_rate_hz: f32,
        mod_depth: f32,
    ) -> [f32; NUM_CHANNELS] {
        let mut outputs = [0.0f32; NUM_CHANNELS];
        for (i, line) in self.lines.iter_mut().enumerate() {
            outputs[i] = line.read(scale, mod_rate_hz, mod_depth, self.sample_rate);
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

/// The effective decay time (seconds to -60dB) at `freq_hz` given the base `rt60_seconds`,
/// the damping amounts and the tank `scale`; pure and analytical from
/// `BiquadCoeffs::magnitude_response_db`, for the average line. The shelves' plateau gains
/// give every line `rt60 * ratio` above the corner whatever its length, so this is the target
/// the running tank is measured against (the panel draws no curve).
#[cfg_attr(not(test), allow(dead_code))] // only this module's and the decay tests call it
pub fn decay_time_at_freq(
    freq_hz: f32,
    rt60_seconds: f32,
    hf_damping: f32,
    lf_damping: f32,
    scale: f32,
    sample_rate: f32,
) -> f32 {
    let avg_delay_seconds =
        BASE_DELAY_MS.iter().sum::<f32>() / NUM_CHANNELS as f32 / 1000.0 * scale;
    let (hf_coeffs, lf_coeffs) = damping_coeffs(
        avg_delay_seconds,
        rt60_seconds,
        hf_damping,
        lf_damping,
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

    const TEST_RATE: f32 = 48_000.0;

    /// Feeds a sine into a fresh line and returns what `read` gives at `scale`, `mod_depth`.
    fn line_through(
        freq_hz: f32,
        scale: f32,
        mod_rate_hz: f32,
        mod_depth: f32,
        samples: usize,
    ) -> Vec<f32> {
        let mut line = TankLine::new(TEST_RATE, 30.0, 0.0, 1.0);
        (0..samples)
            .map(|n| {
                let y = line.read(scale, mod_rate_hz, mod_depth, TEST_RATE);
                let x = (std::f32::consts::TAU * freq_hz * n as f32 / TEST_RATE).sin();
                line.delay.write(x);
                y
            })
            .collect()
    }

    #[test]
    fn the_allpass_read_has_a_flat_level() {
        let base = 30.0 * 0.001 * TEST_RATE;
        for step in 0..=10 {
            let frac = 0.5 + step as f32 * 0.1;
            let scale = (100.0 + frac) / base;
            for freq in [
                20.0, 100.0, 1_000.0, 5_000.0, 8_000.0, 12_000.0, 16_000.0, 20_000.0,
            ] {
                let y = line_through(freq, scale, 0.0, 0.0, 60_000);
                let tail = &y[12_000..60_000];
                let rms = (tail.iter().map(|&v| (v as f64).powi(2)).sum::<f64>()
                    / tail.len() as f64)
                    .sqrt();
                let db = 20.0 * (rms * std::f64::consts::SQRT_2).log10();
                assert!(
                    db.abs() < 0.05,
                    "fraction {frac}, {freq} Hz: level {db:.3} dB"
                );
            }
        }
    }

    #[test]
    fn modulation_crossing_a_whole_sample_does_not_click() {
        // Full depth sweeps the delay across many whole samples; the output may step no more
        // than twice what the input sine itself steps (the sweep's Doppler adds a little).
        let freq = 1_000.0;
        let input_step = std::f32::consts::TAU * freq / TEST_RATE;
        let y = line_through(freq, 1.0, 3.0, 1.0, 96_000);
        let worst = y[2_000..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        eprintln!("worst step {worst:.4} vs input {input_step:.4}");
        assert!(
            worst < 2.0 * input_step,
            "step {worst} vs input {input_step}"
        );
    }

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
        tank.update_damping(1.0, 1.5, 0.3, 0.1);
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
        // can show before the shortest delay (~22ms); 200ms is past several
        // round trips of the longest (67ms).
        let mut tank = Tank::new(48_000.0);
        let gains = tank.line_gains(1.0, 3.0);
        tank.update_damping(1.0, 3.0, 0.0, 0.0);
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
        let low = decay_time_at_freq(200.0, rt60, 0.8, 0.0, 1.0, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.8, 0.0, 1.0, 48_000.0);
        assert!(high < low, "with HF damping applied, 8kHz should decay faster (shorter RT60) than 200Hz: high={high} low={low}");
    }

    #[test]
    fn lf_damping_makes_low_frequencies_decay_faster_than_high() {
        let rt60 = 2.0;
        let low = decay_time_at_freq(80.0, rt60, 0.0, 0.8, 1.0, 48_000.0);
        let high = decay_time_at_freq(8_000.0, rt60, 0.0, 0.8, 1.0, 48_000.0);
        assert!(low < high, "with LF damping applied, 80Hz should decay faster (shorter RT60) than 8kHz: low={low} high={high}");
    }

    #[test]
    fn zero_damping_matches_the_base_rt60_everywhere() {
        let rt60 = 3.3;
        for freq in [60.0, 500.0, 2_000.0, 10_000.0] {
            let d = decay_time_at_freq(freq, rt60, 0.0, 0.0, 1.0, 48_000.0);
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
            let (out, _) = d.process(if i == 0 { 1.0 } else { 0.0 }, length);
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
    fn effective_tank_lengths_are_mutually_prime_and_1ms_apart() {
        fn gcd(a: usize, b: usize) -> usize {
            if b == 0 {
                a
            } else {
                gcd(b, a % b)
            }
        }
        let scale = tank_scale(MIN_SIZE);
        assert_eq!(
            scale,
            TANK_FLOOR_MS / BASE_DELAY_MS[0],
            "the floor binds at Size 0.3"
        );
        for sr in [44_100.0f32, 48_000.0] {
            let n: Vec<usize> = BASE_DELAY_MS
                .iter()
                .map(|ms| (ms * 0.001 * sr * scale).round() as usize)
                .collect();
            for i in 0..NUM_CHANNELS {
                for j in i + 1..NUM_CHANNELS {
                    assert_eq!(
                        gcd(n[i], n[j]),
                        1,
                        "{sr} Hz: {} and {} share a factor",
                        n[i],
                        n[j]
                    );
                    let apart_ms = (n[j] as f32 - n[i] as f32).abs() / sr * 1000.0;
                    assert!(
                        apart_ms >= 1.0,
                        "{sr} Hz: lines {i} and {j} are {apart_ms} ms apart"
                    );
                }
            }
        }
    }

    #[test]
    fn the_tank_never_shrinks_below_the_floor_and_follows_size_above_it() {
        assert_eq!(tank_scale(0.3), TANK_FLOOR_MS / BASE_DELAY_MS[0]);
        assert_eq!(tank_scale(1.0), 1.0);
        assert_eq!(tank_scale(MAX_SIZE), MAX_SIZE);
    }

    #[test]
    fn diffusion_spans_the_diffuser_from_a_third_to_well_past_the_first_tank_arrival() {
        for size in [MIN_SIZE, 1.0, MAX_SIZE] {
            let first = BASE_DELAY_MS[0] * 48.0 * tank_scale(size);
            let short = diffuser_length_samples(size, 0.0, 48_000.0);
            let default = diffuser_length_samples(size, 0.65, 48_000.0);
            let full = diffuser_length_samples(size, 1.0, 48_000.0);
            assert!((short / first - DIFF_SHARE_MIN).abs() < 1e-4);
            assert!(
                default > first && full > default,
                "{default} {full} vs {first}"
            );
        }
    }
}
