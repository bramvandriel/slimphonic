//! Shared DSP core for the Gate/Expander, Compressor and Limiter,
//! standalone from CLAP and from any one plugin's parameter set.
//! Layered bottom-up: [`GainComputer`] (the static input-dB to gain-dB
//! curve, compression or expansion by [`GainMode`]), [`LevelDetector`]
//! (Peak or RMS level), [`EnvelopeFollower`] (smooths the target gain),
//! [`ProgramDependentEnvelope`] (an optional slow follower beside it),
//! [`SidechainFilter`] (built on `biquad`), [`LevelMatchedMakeup`],
//! [`link_levels`] (continuous stereo linking), and
//! [`DynamicsProcessor`] wiring them together once.

use biquad::{flush_denormal, Biquad, BiquadCoeffs, FilterKind, FilterParams, KWeighting};
use delay_line::DelayLine;

/// Which side of the curve a [`GainComputer`] shapes — see that
/// struct's own doc comment for the two formulas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GainMode {
    /// Reduce gain *above* the threshold — a compressor or limiter.
    Compress,
    /// Reduce gain *below* the threshold — a gate/expander.
    Expand,
}

/// Where a [`GainComputer`]'s soft knee sits around the threshold.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Knee {
    /// Centred on the threshold, half below and half above (Gate,
    /// Limiter): the curve bends away before the threshold.
    #[default]
    Centred,
    /// Above the threshold only (`Compress` only; the Compressor): exactly
    /// 1:1 at and below the threshold, the slope reaching `1 / ratio`
    /// `knee_db` above it. Raising the ratio steepens the curve there
    /// rather than lowering the knee.
    Upper,
}

/// The static input-level (dB) to gain (dB) curve all three plugins are
/// built from; pure and stateless, [`EnvelopeFollower`] adds time. Both
/// centred-knee formulas are the standard soft-knee pair (Giannoulis,
/// Massberg & Reiss); `Expand` is `Compress` reflected around the
/// threshold, and both are continuous at both knee edges (tested). The
/// upper knee ([`Knee::Upper`]) reduces by `(1 - 1/ratio) * f(x - T)`,
/// `f(d)` being `0` at and below 0, `d^2 / 2W` inside the knee and
/// `d - W/2` above it.
#[derive(Clone, Copy, Debug)]
pub struct GainComputer {
    pub mode: GainMode,
    pub threshold_db: f32,
    /// `>= 1.0` in both modes: a plain strength number, with
    /// [`GainMode`] deciding the direction, rather than overloading the
    /// sign.
    pub ratio: f32,
    /// `0.0` = hard knee. Where it sits: [`Self::knee`].
    pub knee_db: f32,
    pub knee: Knee,
}

/// The Compressor's Amount (`0.0..=1.0`) as a ratio: the slope above the
/// knee is `1 - 0.95 * amount`, so 25/50/75/100 % are about 1.3, 1.9,
/// 3.5 and 20:1, and 0 is exactly 1:1.
pub fn amount_to_ratio(amount: f32) -> f32 {
    1.0 / (1.0 - AMOUNT_SLOPE_SPAN * amount.clamp(0.0, 1.0))
}

/// The inverse of [`amount_to_ratio`], clamped to `0.0..=1.0`.
pub fn ratio_to_amount(ratio: f32) -> f32 {
    ((1.0 - 1.0 / ratio.max(1.0)) / AMOUNT_SLOPE_SPAN).clamp(0.0, 1.0)
}

/// How much of the 1:1 slope a full Amount takes away (20:1 at 100 %).
const AMOUNT_SLOPE_SPAN: f32 = 0.95;

impl GainComputer {
    pub fn new(mode: GainMode, threshold_db: f32, ratio: f32, knee_db: f32) -> Self {
        Self {
            mode,
            threshold_db,
            ratio: ratio.max(1.0),
            knee_db: knee_db.max(0.0),
            knee: Knee::Centred,
        }
    }

    /// Downward compression with the knee above the threshold only
    /// ([`Knee::Upper`]).
    pub fn upper_knee(threshold_db: f32, ratio: f32, knee_db: f32) -> Self {
        Self {
            knee: Knee::Upper,
            ..Self::new(GainMode::Compress, threshold_db, ratio, knee_db)
        }
    }

    /// The gain (dB, `<= 0`) applied to a signal at `input_db`.
    pub fn gain_db(&self, input_db: f32) -> f32 {
        // Exactly 0, not `t + (x - t) - x` rounded: 1:1 is a clean pass.
        if self.ratio == 1.0 {
            return 0.0;
        }
        if self.knee == Knee::Upper && self.mode == GainMode::Compress {
            return -self.upper_knee_reduction_db(input_db);
        }
        let output_db = match self.mode {
            GainMode::Compress => self.compress_output_db(input_db),
            GainMode::Expand => self.expand_output_db(input_db),
        };
        output_db - input_db
    }

    /// [`Knee::Upper`]'s reduction (dB, `>= 0`); see this struct's doc.
    fn upper_knee_reduction_db(&self, x: f32) -> f32 {
        let d = x - self.threshold_db;
        let w = self.knee_db;
        let f = if d <= 0.0 {
            return 0.0;
        } else if d < w {
            d * d / (2.0 * w)
        } else {
            d - w / 2.0
        };
        (1.0 - 1.0 / self.ratio) * f
    }

    /// Soft-knee downward compression, above `threshold_db`. See this
    /// struct's own doc comment for the reference this formula is from.
    fn compress_output_db(&self, x: f32) -> f32 {
        let t = self.threshold_db;
        let w = self.knee_db;
        let r = self.ratio;
        if w <= 0.0 {
            if x <= t {
                x
            } else {
                t + (x - t) / r
            }
        } else if 2.0 * (x - t) < -w {
            x
        } else if 2.0 * (x - t).abs() <= w {
            x + (1.0 / r - 1.0) * (x - t + w / 2.0).powi(2) / (2.0 * w)
        } else {
            t + (x - t) / r
        }
    }

    /// Soft-knee downward expansion below `threshold_db`, the mirror of
    /// [`Self::compress_output_db`]: at `ratio == 4.0`, 1dB below
    /// threshold becomes 4dB of drop.
    fn expand_output_db(&self, x: f32) -> f32 {
        let t = self.threshold_db;
        let w = self.knee_db;
        let r = self.ratio;
        if w <= 0.0 {
            if x >= t {
                x
            } else {
                t + (x - t) * r
            }
        } else if 2.0 * (x - t) > w {
            x
        } else if 2.0 * (x - t).abs() <= w {
            x + (1.0 - r) * (x - t - w / 2.0).powi(2) / (2.0 * w)
        } else {
            t + (x - t) * r
        }
    }
}

/// Smooths a target gain (dB) toward itself: attack when the target is
/// lower, release when higher. Smoothing the gain, not the level, is
/// what makes Attack/Release mean what they do on a real compressor.
/// `Topology::FeedBack` is declared but not implemented (feedforward
/// only for now).
#[derive(Clone, Copy, Debug)]
pub struct EnvelopeFollower {
    attack_coeff: f32,
    /// The attack [`Self::process_fast_start`] uses; the plain attack
    /// until [`Self::set_fast_attack`] sets one.
    fast_attack_coeff: f32,
    release_coeff: f32,
    state_db: f32,
}

/// See [`EnvelopeFollower`]'s own doc comment for why only
/// `FeedForward` does anything yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Topology {
    #[default]
    FeedForward,
    FeedBack,
}

impl EnvelopeFollower {
    pub fn new(attack_secs: f32, release_secs: f32, sample_rate: f32) -> Self {
        let mut follower = Self {
            attack_coeff: 0.0,
            fast_attack_coeff: 0.0,
            release_coeff: 0.0,
            state_db: 0.0,
        };
        follower.set_times(attack_secs, release_secs, sample_rate);
        follower
    }

    pub fn set_times(&mut self, attack_secs: f32, release_secs: f32, sample_rate: f32) {
        self.attack_coeff = time_to_coeff(attack_secs, sample_rate);
        self.fast_attack_coeff = self.attack_coeff;
        self.release_coeff = time_to_coeff(release_secs, sample_rate);
    }

    /// The attack time [`Self::process_fast_start`] uses; set after
    /// [`Self::set_times`], which resets it to the plain attack.
    pub fn set_fast_attack(&mut self, attack_secs: f32, sample_rate: f32) {
        self.fast_attack_coeff = time_to_coeff(attack_secs, sample_rate);
    }

    /// Back to "no gain reduction" — the envelope-follower equivalent of
    /// a transport Stop, same convention as `biquad::Biquad::reset`.
    pub fn reset(&mut self) {
        self.state_db = 0.0;
    }

    /// Advances the smoothed gain one sample toward `target_gain_db`,
    /// returning the new smoothed value.
    pub fn process(&mut self, target_gain_db: f32) -> f32 {
        self.step(target_gain_db, self.attack_coeff)
    }

    /// [`Self::process`] with the fast attack ([`Self::set_fast_attack`]):
    /// the first moments of signal, when no reduction is built up yet
    /// (see [`DynamicsProcessor::set_fast_start`]).
    pub fn process_fast_start(&mut self, target_gain_db: f32) -> f32 {
        self.step(target_gain_db, self.fast_attack_coeff)
    }

    fn step(&mut self, target_gain_db: f32, attack_coeff: f32) -> f32 {
        let coeff = if target_gain_db < self.state_db {
            attack_coeff
        } else {
            self.release_coeff
        };
        self.state_db = target_gain_db + coeff * (self.state_db - target_gain_db);
        self.state_db
    }
}

/// A one-pole coefficient for `time_secs`; `0.0` (jump immediately)
/// for a non-positive time.
fn time_to_coeff(time_secs: f32, sample_rate: f32) -> f32 {
    if time_secs <= 0.0 || sample_rate <= 0.0 {
        return 0.0;
    }
    (-1.0 / (time_secs * sample_rate)).exp()
}

/// How much slower the program-dependent slow follower attacks and
/// releases than the fast one.
pub const SLOW_FOLLOWER_FACTOR: f32 = 10.0;

/// An [`EnvelopeFollower`] with, once [`Self::set_program_dependent`] is
/// on, a second follower [`SLOW_FOLLOWER_FACTOR`] times slower in both
/// attack and release beside it; the deeper reduction of the two wins.
/// A single hit hardly moves the slow one, so it recovers at the fast
/// release; sustained reduction pulls the slow one down too, and then the
/// recovery follows its slow release. Off, it is the fast follower bit for
/// bit.
#[derive(Clone, Copy, Debug)]
pub struct ProgramDependentEnvelope {
    fast: EnvelopeFollower,
    slow: Option<EnvelopeFollower>,
}

impl ProgramDependentEnvelope {
    pub fn new(attack_secs: f32, release_secs: f32, sample_rate: f32) -> Self {
        Self {
            fast: EnvelopeFollower::new(attack_secs, release_secs, sample_rate),
            slow: None,
        }
    }

    /// Turns the slow follower on (from no reduction) or off; times set
    /// by the next [`Self::set_times`].
    pub fn set_program_dependent(&mut self, on: bool) {
        if on != self.slow.is_some() {
            self.slow = on.then(|| EnvelopeFollower::new(0.0, 0.0, 1.0));
        }
    }

    pub fn set_times(&mut self, attack_secs: f32, release_secs: f32, sample_rate: f32) {
        self.fast.set_times(attack_secs, release_secs, sample_rate);
        if let Some(slow) = &mut self.slow {
            slow.set_times(
                attack_secs * SLOW_FOLLOWER_FACTOR,
                release_secs * SLOW_FOLLOWER_FACTOR,
                sample_rate,
            );
        }
    }

    /// The fast follower's fast-start attack; the slow one's is the same
    /// factor slower.
    pub fn set_fast_attack(&mut self, attack_secs: f32, sample_rate: f32) {
        self.fast.set_fast_attack(attack_secs, sample_rate);
        if let Some(slow) = &mut self.slow {
            slow.set_fast_attack(attack_secs * SLOW_FOLLOWER_FACTOR, sample_rate);
        }
    }

    pub fn reset(&mut self) {
        self.fast.reset();
        if let Some(slow) = &mut self.slow {
            slow.reset();
        }
    }

    pub fn process(&mut self, target_gain_db: f32) -> f32 {
        let fast = self.fast.process(target_gain_db);
        match &mut self.slow {
            Some(slow) => fast.min(slow.process(target_gain_db)),
            None => fast,
        }
    }

    pub fn process_fast_start(&mut self, target_gain_db: f32) -> f32 {
        let fast = self.fast.process_fast_start(target_gain_db);
        match &mut self.slow {
            Some(slow) => fast.min(slow.process_fast_start(target_gain_db)),
            None => fast,
        }
    }

    /// The slow follower's own state, `None` while it is off.
    pub fn slow_db(&self) -> Option<f32> {
        self.slow.map(|s| s.state_db)
    }
}

/// Which kind of level a [`LevelDetector`] reports.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum DetectorMode {
    /// Instantaneous `|sample|` — reacts to individual transients.
    /// Usual choice for a gate, which needs to react fast.
    Peak,
    /// A one-pole moving RMS with `window_ms` as its time constant:
    /// closer to perceived loudness, smoother for compression.
    Rms { window_ms: f32 },
}

/// Turns a per-sample signal into the linear level [`GainComputer`]
/// reads; one instance per channel, see [`link_levels`].
///
/// The RMS mode's one-pole mean square starts from 0, so for its first
/// few window lengths it reads low (a 5 ms window still reads 6 dB low
/// 1.4 ms in): a compressor starting from silence would let its first
/// moments through too loud. It divides the mean square by the weight
/// the filter has seen so far, `1 - c^n` after `n` samples, which makes
/// it an unbiased average from the first sample on. The weight is
/// floored at [`RMS_START_FLOOR_SECS`]' worth, so a single first sample
/// can't read as the whole level, and once it rounds to 1.0 the reading
/// is the plain mean square, bit for bit. `n` counts from a reset, or
/// from the end of a silence: a mean square below
/// [`SILENCE_MEAN_SQUARE`] starts the count again from 0.
#[derive(Clone, Copy, Debug)]
pub struct LevelDetector {
    mode: DetectorMode,
    rms_coeff: f32,
    rms_state: f32,
    /// `c^n`: the weight the mean square hasn't seen yet. `0.0` once
    /// `1 - c^n` rounds to `1.0`, so a settled detector skips it.
    rms_unseen: f32,
    /// The smallest weight the mean square is divided by.
    rms_weight_floor: f32,
    /// Samples since the count last started (saturating).
    signal_samples: u32,
}

/// Below this mean square (-120 dBFS RMS) the RMS detector counts as
/// silent: it drops to an exact 0 and its bias correction starts over.
pub const SILENCE_MEAN_SQUARE: f32 = 1e-12;
/// The bias correction's floor: the first millisecond reads as if a
/// millisecond of signal had been seen.
pub const RMS_START_FLOOR_SECS: f32 = 0.001;
/// Below this the unseen weight no longer changes the f32 division.
const RMS_UNSEEN_DONE: f32 = 1e-9;

impl LevelDetector {
    pub fn new(mode: DetectorMode, sample_rate: f32) -> Self {
        let (rms_coeff, rms_weight_floor) = match mode {
            DetectorMode::Rms { window_ms } => {
                let window_secs = (window_ms / 1000.0).max(0.0001);
                (
                    time_to_coeff(window_secs, sample_rate),
                    1.0 - (-RMS_START_FLOOR_SECS / window_secs).exp(),
                )
            }
            DetectorMode::Peak => (0.0, 1.0),
        };
        Self {
            mode,
            rms_coeff,
            rms_state: 0.0,
            rms_unseen: 1.0,
            rms_weight_floor,
            signal_samples: 0,
        }
    }

    pub fn set_mode(&mut self, mode: DetectorMode, sample_rate: f32) {
        *self = Self::new(mode, sample_rate);
    }

    pub fn reset(&mut self) {
        self.rms_state = 0.0;
        self.rms_unseen = 1.0;
        self.signal_samples = 0;
    }

    /// How many samples the RMS reading has been building since a reset
    /// or the end of a silence (saturating); `u32::MAX` in Peak mode,
    /// which has no history.
    pub fn signal_samples(&self) -> u32 {
        match self.mode {
            DetectorMode::Peak => u32::MAX,
            DetectorMode::Rms { .. } => self.signal_samples,
        }
    }

    /// The detected level (linear amplitude, `>= 0`) at this sample.
    pub fn process(&mut self, sample: f32) -> f32 {
        match self.mode {
            DetectorMode::Peak => sample.abs(),
            DetectorMode::Rms { .. } => {
                if self.rms_state < SILENCE_MEAN_SQUARE {
                    self.reset();
                }
                // Linear-domain recursive smoothing, the same denormal risk
                // as a biquad's state once the input goes quiet;
                // `flush_denormal` is the same fix.
                let sq = sample * sample;
                self.rms_state = flush_denormal(sq + self.rms_coeff * (self.rms_state - sq));
                self.signal_samples = self.signal_samples.saturating_add(1);
                let mut mean_square = self.rms_state;
                if self.rms_unseen > 0.0 {
                    self.rms_unseen *= self.rms_coeff;
                    if self.rms_unseen < RMS_UNSEEN_DONE {
                        self.rms_unseen = 0.0;
                    }
                    mean_square /= (1.0 - self.rms_unseen).max(self.rms_weight_floor);
                }
                mean_square.max(0.0).sqrt()
            }
        }
    }
}

/// Blends independent per-channel levels (`0.0`) with max-linked
/// detection (`1.0`, both channels see the louder), continuously.
pub fn link_levels(l: f32, r: f32, link_amount: f32) -> (f32, f32) {
    let link_amount = link_amount.clamp(0.0, 1.0);
    let linked = l.max(r);
    (
        l + (linked - l) * link_amount,
        r + (linked - r) * link_amount,
    )
}

/// Output compensation that keeps a compressor's output as loud as its
/// input: minus the gain reduction it applies (dB), averaged with the
/// K-weighted input power as the weight, so the loud moments the ear
/// judges level by count and quiet tails don't. The reading is clamped to
/// `0..=`[`MAKEUP_MAX_DB`] dB. Averaging the reduction itself rather than
/// the output's power settles as fast as the reduction does: no slow
/// output average has to wash out first.
///
/// The average forgets over [`MAKEUP_TAU_SECS`], so a drum loop's hits
/// don't move the makeup; after [`Self::follow_change`] (a knob that
/// shapes the reduction moved) it forgets over [`MAKEUP_FOLLOW_TAU_SECS`]
/// for [`MAKEUP_FOLLOW_SECS`] of signal, so the makeup arrives within a
/// second instead of several.
///
/// The average starts from 0 after a [`Self::restart`] and so carries
/// weight `1 - c^n` after `n` samples in both its sums: their ratio is
/// already the bias-corrected one, an unbiased reading from the first
/// sample on. For the first [`MAKEUP_START_SECS`] of signal the makeup is
/// that reading directly; after it, the makeup moves toward the reading
/// by at most [`MAKEUP_SLEW_DB_PER_SEC`]. Below
/// [`MAKEUP_FREEZE_MEAN_SQUARE`] of K-weighted input (over a 10 ms
/// average) nothing is measured and the makeup holds, so a fade or a
/// pause can't drive it.
#[derive(Clone, Copy)]
pub struct LevelMatchedMakeup {
    k_in: [KWeighting; 2],
    average: WeightedReduction,
    coeff: f64,
    follow_coeff: f64,
    /// Measured samples left to forget at the follow time constant.
    follow_samples_left: u32,
    follow_samples: u32,
    gate_mean_square: f32,
    gate_coeff: f32,
    start_samples: u32,
    /// Measured samples since the last restart (saturating).
    measured: u32,
    /// The largest per-sample move the slew allows (dB).
    max_step_db: f32,
    makeup_db: f32,
    makeup: f32,
}

/// A power-weighted one-pole average of the reduction (dB): the weight's
/// average and the weighted reduction's; f64, as a one-pole this slow
/// steps below f32's resolution of its own state.
#[derive(Clone, Copy, Default)]
struct WeightedReduction {
    weight: f64,
    weighted: f64,
}

impl WeightedReduction {
    fn process(&mut self, weight: f64, gain_db: f64, coeff: f64) {
        self.weight = weight + coeff * (self.weight - weight);
        let weighted = weight * gain_db;
        self.weighted = weighted + coeff * (self.weighted - weighted);
    }

    /// The makeup this average asks for (dB, unclamped).
    fn reading_db(&self) -> f64 {
        if self.weight > 0.0 {
            -self.weighted / self.weight
        } else {
            0.0
        }
    }
}

/// The averaging time of [`LevelMatchedMakeup`]'s reading: long enough
/// that a drum loop's hits don't move the makeup.
pub const MAKEUP_TAU_SECS: f32 = 1.5;
/// The averaging time after [`LevelMatchedMakeup::follow_change`]:
/// short enough to settle within a second of a knob move.
pub const MAKEUP_FOLLOW_TAU_SECS: f32 = 0.2;
/// How long the follow time constant runs after a change.
pub const MAKEUP_FOLLOW_SECS: f32 = 3.0;
/// How far [`LevelMatchedMakeup`] may lift the output.
pub const MAKEUP_MAX_DB: f32 = 18.0;
/// How fast the makeup may move once its start is over: the whole range
/// in under half a second.
pub const MAKEUP_SLEW_DB_PER_SEC: f32 = 40.0;
/// How long after a restart the makeup follows its reading unslewed.
pub const MAKEUP_START_SECS: f32 = 0.05;
/// Below this K-weighted mean square (-70 dBFS) the makeup is frozen.
pub const MAKEUP_FREEZE_MEAN_SQUARE: f32 = 1e-7;
const MAKEUP_GATE_SECS: f32 = 0.01;

impl LevelMatchedMakeup {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let coeff = |tau: f32| (-1.0 / (tau as f64 * sr as f64)).exp();
        Self {
            k_in: [KWeighting::new(sr); 2],
            average: WeightedReduction::default(),
            coeff: coeff(MAKEUP_TAU_SECS),
            follow_coeff: coeff(MAKEUP_FOLLOW_TAU_SECS),
            follow_samples_left: 0,
            follow_samples: (MAKEUP_FOLLOW_SECS * sr).round() as u32,
            gate_mean_square: 0.0,
            gate_coeff: time_to_coeff(MAKEUP_GATE_SECS, sr),
            start_samples: (MAKEUP_START_SECS * sr).round() as u32,
            measured: 0,
            max_step_db: MAKEUP_SLEW_DB_PER_SEC / sr,
            makeup_db: 0.0,
            makeup: 1.0,
        }
    }

    /// Back to the start: no makeup, nothing measured.
    pub fn restart(&mut self) {
        for k in self.k_in.iter_mut() {
            k.reset();
        }
        self.average = WeightedReduction::default();
        self.follow_samples_left = 0;
        self.gate_mean_square = 0.0;
        self.measured = 0;
        self.makeup_db = 0.0;
        self.makeup = 1.0;
    }

    /// A knob that shapes the reduction moved: forget faster for a while
    /// (see the type's notes).
    pub fn follow_change(&mut self) {
        self.follow_samples_left = self.follow_samples;
    }

    /// The makeup in dB now.
    pub fn makeup_db(&self) -> f32 {
        self.makeup_db
    }

    /// Measures one stereo input frame and the gain (dB, `<= 0` when
    /// reducing) applied to it, and returns the makeup (linear gain,
    /// `>= 1`) to apply to that frame's output.
    pub fn process(&mut self, in_l: f32, in_r: f32, gain_db: f32) -> f32 {
        let (il, ir) = (self.k_in[0].process(in_l), self.k_in[1].process(in_r));
        let in_square = 0.5 * (il * il + ir * ir);
        self.gate_mean_square =
            flush_denormal(in_square + self.gate_coeff * (self.gate_mean_square - in_square));
        if self.gate_mean_square < MAKEUP_FREEZE_MEAN_SQUARE {
            return self.makeup;
        }
        let coeff = if self.follow_samples_left > 0 {
            self.follow_samples_left -= 1;
            self.follow_coeff
        } else {
            self.coeff
        };
        self.average
            .process(in_square as f64, gain_db as f64, coeff);
        let reading = (self.average.reading_db() as f32).clamp(0.0, MAKEUP_MAX_DB);
        self.measured = self.measured.saturating_add(1);
        let makeup_db = if self.measured <= self.start_samples {
            reading
        } else {
            reading.clamp(
                self.makeup_db - self.max_step_db,
                self.makeup_db + self.max_step_db,
            )
        };
        if makeup_db != self.makeup_db {
            self.makeup_db = makeup_db;
            self.makeup = db_to_linear(makeup_db);
        }
        self.makeup
    }
}

/// Optional high-pass/low-pass shaping of the detector's input, built on
/// `crates/biquad`; applied only to what the detector measures.
#[derive(Clone)]
pub struct SidechainFilter {
    high_pass: Option<Biquad>,
    low_pass: Option<Biquad>,
}

/// Non-resonant (Butterworth): a sidechain filter shapes what the
/// detector reacts to, not the sound.
const SIDECHAIN_FILTER_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl SidechainFilter {
    pub fn new() -> Self {
        Self {
            high_pass: None,
            low_pass: None,
        }
    }

    /// `Some(freq_hz)` engages the high-pass; `None` disengages it. A
    /// new frequency for an engaged filter keeps its state, so a moving
    /// knob doesn't restart the detector's input.
    pub fn set_high_pass(&mut self, freq_hz: Option<f32>, sample_rate: f32) {
        let coeffs = |f| {
            BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::HighPass,
                    freq_hz: f,
                    gain_db: 0.0,
                    q: SIDECHAIN_FILTER_Q,
                },
                sample_rate,
            )
        };
        match (freq_hz, &mut self.high_pass) {
            (Some(f), Some(filter)) => filter.set_coeffs(coeffs(f)),
            (freq_hz, high_pass) => *high_pass = freq_hz.map(|f| Biquad::new(coeffs(f))),
        }
    }

    pub fn set_low_pass(&mut self, freq_hz: Option<f32>, sample_rate: f32) {
        self.low_pass = freq_hz.map(|f| {
            Biquad::new(BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::LowPass,
                    freq_hz: f,
                    gain_db: 0.0,
                    q: SIDECHAIN_FILTER_Q,
                },
                sample_rate,
            ))
        });
    }

    pub fn reset(&mut self) {
        if let Some(hp) = &mut self.high_pass {
            hp.reset();
        }
        if let Some(lp) = &mut self.low_pass {
            lp.reset();
        }
    }

    /// Filters one sample of detector input; a pass-through for whichever
    /// filter isn't engaged.
    pub fn process(&mut self, x: f32) -> f32 {
        let x = self.high_pass.as_mut().map_or(x, |hp| hp.process(x));
        self.low_pass.as_mut().map_or(x, |lp| lp.process(x))
    }
}

impl Default for SidechainFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// Which signal the detector measures: the main input or an external
/// sidechain. Feeding the right samples each block is the caller's job.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SidechainInput {
    pub external: bool,
}

/// The pieces wired together for one stereo sample pair: detect (with
/// sidechain filtering and linking), compute the target gain, smooth it,
/// and report the smoothed gain.
pub struct DynamicsProcessor {
    pub computer: GainComputer,
    pub stereo_link: f32,
    detector_l: LevelDetector,
    detector_r: LevelDetector,
    envelope_l: ProgramDependentEnvelope,
    envelope_r: ProgramDependentEnvelope,
    pub sidechain_filter_l: SidechainFilter,
    pub sidechain_filter_r: SidechainFilter,
    /// See [`Self::set_fast_start`]; `0` = off.
    fast_start_samples: u32,
    fast_start_divisor: f32,
    /// The attack last set, which the fast attack divides.
    attack_secs: f32,
    /// The louder channel's linked level (dB) from the last
    /// [`Self::process_stereo`], for a level meter.
    linked_level_db: f32,
}

/// One channel's result from [`DynamicsProcessor::process_stereo`]: the
/// smoothed reduction in dB (`<= 0`) and as a linear
/// multiplier, so no call site inlines `10f32.powf(db/20.0)`.
#[derive(Clone, Copy, Debug)]
pub struct ChannelGain {
    pub gain_db: f32,
    pub gain_linear: f32,
}

impl DynamicsProcessor {
    pub fn new(mode: GainMode, sample_rate: f32) -> Self {
        Self {
            computer: GainComputer::new(mode, -18.0, 2.0, 6.0),
            stereo_link: 1.0,
            detector_l: LevelDetector::new(DetectorMode::Peak, sample_rate),
            detector_r: LevelDetector::new(DetectorMode::Peak, sample_rate),
            envelope_l: ProgramDependentEnvelope::new(0.01, 0.1, sample_rate),
            envelope_r: ProgramDependentEnvelope::new(0.01, 0.1, sample_rate),
            sidechain_filter_l: SidechainFilter::new(),
            sidechain_filter_r: SidechainFilter::new(),
            fast_start_samples: 0,
            fast_start_divisor: 1.0,
            attack_secs: 0.01,
            linked_level_db: linear_to_db(0.0),
        }
    }

    /// For the first `secs` of signal after a reset or a silence (the RMS
    /// detector's [`LevelDetector::signal_samples`], the longer-running
    /// channel's), [`Self::process_stereo`] attacks `attack_divisor` times
    /// as fast: no reduction has built up yet, so a normal attack lets the
    /// first moments through loud. `secs` `0.0` turns it off (the
    /// default); a Peak detector never has it.
    pub fn set_fast_start(&mut self, secs: f32, attack_divisor: f32, sample_rate: f32) {
        self.fast_start_samples = (secs.max(0.0) * sample_rate).round() as u32;
        self.fast_start_divisor = attack_divisor.max(1.0);
        self.update_fast_attack(sample_rate);
    }

    fn update_fast_attack(&mut self, sample_rate: f32) {
        let fast_secs = self.attack_secs / self.fast_start_divisor;
        self.envelope_l.set_fast_attack(fast_secs, sample_rate);
        self.envelope_r.set_fast_attack(fast_secs, sample_rate);
    }

    /// Turns the program-dependent release on or off
    /// ([`ProgramDependentEnvelope`]); set the envelope times after it.
    pub fn set_program_dependent_release(&mut self, on: bool) {
        self.envelope_l.set_program_dependent(on);
        self.envelope_r.set_program_dependent(on);
    }

    /// How many samples the RMS detector has read since a reset or a
    /// silence, the longer-running channel's ([`LevelDetector::
    /// signal_samples`]); `1` on a reset's first sample and on every
    /// silent one.
    pub fn signal_samples(&self) -> u32 {
        self.detector_l
            .signal_samples()
            .max(self.detector_r.signal_samples())
    }

    /// Back to no reduction, the detector and filters untouched.
    pub fn reset_envelopes(&mut self) {
        self.envelope_l.reset();
        self.envelope_r.reset();
    }

    /// The left channel's slow follower ([`ProgramDependentEnvelope::
    /// slow_db`]).
    pub fn slow_envelope_db(&self) -> Option<f32> {
        self.envelope_l.slow_db()
    }

    pub fn set_detector_mode(&mut self, mode: DetectorMode, sample_rate: f32) {
        self.detector_l.set_mode(mode, sample_rate);
        self.detector_r.set_mode(mode, sample_rate);
    }

    pub fn set_envelope_times(&mut self, attack_secs: f32, release_secs: f32, sample_rate: f32) {
        self.envelope_l
            .set_times(attack_secs, release_secs, sample_rate);
        self.envelope_r
            .set_times(attack_secs, release_secs, sample_rate);
        self.attack_secs = attack_secs;
        self.update_fast_attack(sample_rate);
    }

    pub fn reset(&mut self) {
        self.detector_l.reset();
        self.detector_r.reset();
        self.envelope_l.reset();
        self.envelope_r.reset();
        self.sidechain_filter_l.reset();
        self.sidechain_filter_r.reset();
        self.linked_level_db = linear_to_db(0.0);
    }

    /// The louder channel's detected, linked level in dB (what the gain
    /// curve was read at) from the last [`Self::process_stereo`].
    pub fn linked_level_db(&self) -> f32 {
        self.linked_level_db
    }

    /// Processes one stereo pair of detector input and returns each
    /// channel's smoothed reduction. Never touches the audio itself; the
    /// caller applies `gain_linear` (and any makeup) to its own (possibly
    /// lookahead-delayed) signal.
    pub fn process_stereo(
        &mut self,
        detector_l: f32,
        detector_r: f32,
    ) -> (ChannelGain, ChannelGain) {
        let filtered_l = self.sidechain_filter_l.process(detector_l);
        let filtered_r = self.sidechain_filter_r.process(detector_r);
        let level_l = self.detector_l.process(filtered_l);
        let level_r = self.detector_r.process(filtered_r);
        let (linked_l, linked_r) = link_levels(level_l, level_r, self.stereo_link);
        let (level_l_db, level_r_db) = (linear_to_db(linked_l), linear_to_db(linked_r));
        self.linked_level_db = level_l_db.max(level_r_db);
        let target_l = self.computer.gain_db(level_l_db);
        let target_r = self.computer.gain_db(level_r_db);
        let signal_samples = self.signal_samples();
        let (smoothed_l, smoothed_r) = if signal_samples < self.fast_start_samples {
            (
                self.envelope_l.process_fast_start(target_l),
                self.envelope_r.process_fast_start(target_r),
            )
        } else {
            (
                self.envelope_l.process(target_l),
                self.envelope_r.process(target_r),
            )
        };
        (
            ChannelGain {
                gain_db: smoothed_l,
                gain_linear: db_to_linear(smoothed_l),
            },
            ChannelGain {
                gain_db: smoothed_r,
                gain_linear: db_to_linear(smoothed_r),
            },
        )
    }

    /// Sidechain filtering, detection and linking without the curve lookup
    /// and smoothing, for a caller (the Gate's hysteresis/hold state
    /// machine) that decides its own target gain and then calls
    /// [`Self::drive_envelope_stereo`].
    pub fn detect_stereo_db(&mut self, detector_l: f32, detector_r: f32) -> (f32, f32) {
        let filtered_l = self.sidechain_filter_l.process(detector_l);
        let filtered_r = self.sidechain_filter_r.process(detector_r);
        let level_l = self.detector_l.process(filtered_l);
        let level_r = self.detector_r.process(filtered_r);
        let (linked_l, linked_r) = link_levels(level_l, level_r, self.stereo_link);
        (linear_to_db(linked_l), linear_to_db(linked_r))
    }

    /// Smooths caller-supplied target gains through the envelope
    /// followers; the second half of [`Self::detect_stereo_db`].
    pub fn drive_envelope_stereo(
        &mut self,
        target_l_db: f32,
        target_r_db: f32,
    ) -> (ChannelGain, ChannelGain) {
        let smoothed_l = self.envelope_l.process(target_l_db);
        let smoothed_r = self.envelope_r.process(target_r_db);
        (
            ChannelGain {
                gain_db: smoothed_l,
                gain_linear: db_to_linear(smoothed_l),
            },
            ChannelGain {
                gain_db: smoothed_r,
                gain_linear: db_to_linear(smoothed_r),
            },
        )
    }
}

/// Delays audio by a fixed sample count so a gain decision from the
/// undelayed detector applies before the transient arrives (Gate and
/// Limiter lookahead). One per channel, built on `delay_line::DelayLine`.
pub struct LookaheadBuffer {
    line: DelayLine,
    delay_samples: u32,
}

impl LookaheadBuffer {
    pub fn new(max_delay_samples: u32) -> Self {
        Self {
            line: DelayLine::new(max_delay_samples.max(1) as usize + 4),
            delay_samples: 0,
        }
    }

    pub fn set_delay_samples(&mut self, delay_samples: u32) {
        self.delay_samples = delay_samples.min(self.line.capacity() as u32 - 2);
    }

    pub fn delay_samples(&self) -> u32 {
        self.delay_samples
    }

    pub fn reset(&mut self) {
        self.line.reset();
    }

    /// Writes `sample` and returns the one from `delay_samples` ago (`0`
    /// returns `sample` itself); call once per sample, in order.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.line.write(sample);
        self.line.read_int(self.delay_samples as usize + 1)
    }
}

/// A 4-sample sliding window implementing `PlaybackSource`, so
/// [`TruePeakDetector`] can reuse `resampling::cubic_interpolate`.
struct SampleWindow([f32; 4]);

impl resampling::PlaybackSource for SampleWindow {
    fn len(&self) -> usize {
        usize::MAX // this window never "runs out" — every index in range is always a valid, currently-held sample.
    }
    fn read(&self, i: i64, _release_anchor: Option<i64>) -> f32 {
        if (0..4).contains(&i) {
            self.0[i as usize]
        } else {
            0.0
        }
    }
}

/// True-peak (inter-sample peak) estimation, BS.1770's approach: cubic
/// interpolation reconstructs 3 points between each sample pair, a 4x
/// oversampled peak estimate cheap enough per sample. Introduces a
/// one-sample detection delay (never applied to the audio), since cubic
/// needs one sample of future context.
pub struct TruePeakDetector {
    window: [f32; 4],
}

impl TruePeakDetector {
    pub fn new() -> Self {
        Self { window: [0.0; 4] }
    }

    pub fn reset(&mut self) {
        self.window = [0.0; 4];
    }

    /// Feeds one sample and returns the true-peak estimate for the segment
    /// one sample behind.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.window = [self.window[1], self.window[2], self.window[3], sample];
        let source = SampleWindow(self.window);
        let mut peak = self.window[1].abs().max(self.window[2].abs());
        for k in 1..4 {
            let pos = 1.0 + k as f64 * 0.25;
            peak = peak.max(resampling::cubic_interpolate(&source, pos, None).abs());
        }
        peak
    }
}

impl Default for TruePeakDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// `linear <= 0` maps to a large finite negative, never
/// `NEG_INFINITY`, so a knee computation can't produce `NaN`.
pub fn linear_to_db(linear: f32) -> f32 {
    if linear <= 0.0 {
        -300.0
    } else {
        20.0 * linear.log10()
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- GainComputer: hand-calculated values ---------------------------

    #[test]
    fn compress_hard_knee_matches_hand_calculation() {
        // threshold -20dB, ratio 4:1, hard knee. 4dB over threshold ->
        // 1dB over threshold in the output -> 3dB of gain reduction.
        let c = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        assert!(
            (c.gain_db(-16.0) - -3.0).abs() < 1e-4,
            "got {}",
            c.gain_db(-16.0)
        );
        // Below threshold: untouched.
        assert!((c.gain_db(-30.0) - 0.0).abs() < 1e-4);
        // Exactly at threshold: untouched (boundary).
        assert!((c.gain_db(-20.0) - 0.0).abs() < 1e-4);
        // 20dB over threshold at ratio 4 -> output is 5dB over threshold
        // -> 15dB of gain reduction.
        assert!(
            (c.gain_db(0.0) - -15.0).abs() < 1e-4,
            "got {}",
            c.gain_db(0.0)
        );
    }

    #[test]
    fn compress_ratio_one_is_a_no_op_everywhere() {
        let c = GainComputer::new(GainMode::Compress, -20.0, 1.0, 0.0);
        for db in [-40.0, -20.0, -10.0, 0.0] {
            assert!(
                c.gain_db(db).abs() < 1e-4,
                "ratio 1:1 should never reduce gain, got {} at {db}dB",
                c.gain_db(db)
            );
        }
    }

    #[test]
    fn compress_soft_knee_is_continuous_at_both_edges() {
        // Evaluated at each boundary exactly; see the expand test.
        for ratio in [2.0_f32, 4.0, 10.0, 20.0] {
            let c = GainComputer::new(GainMode::Compress, -20.0, ratio, 10.0);
            let lower_edge = -20.0 - 10.0 / 2.0; // -25dB
            let upper_edge = -20.0 + 10.0 / 2.0; // -15dB
            assert!(
                (c.compress_output_db(lower_edge) - lower_edge).abs() < 1e-3,
                "ratio {ratio}: discontinuity at lower knee edge"
            );
            let expected_at_upper = -20.0 + (upper_edge - -20.0) / ratio;
            assert!(
                (c.compress_output_db(upper_edge) - expected_at_upper).abs() < 1e-3,
                "ratio {ratio}: discontinuity at upper knee edge"
            );
        }
    }

    #[test]
    fn compress_soft_knee_hard_knee_agree_far_from_the_knee() {
        // Far from the threshold the knee can't matter: soft and hard must
        // match.
        let hard = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        let soft = GainComputer::new(GainMode::Compress, -20.0, 4.0, 10.0);
        assert!((hard.gain_db(0.0) - soft.gain_db(0.0)).abs() < 1e-3);
        assert!((hard.gain_db(-40.0) - soft.gain_db(-40.0)).abs() < 1e-3);
    }

    #[test]
    fn expand_hard_knee_matches_hand_calculation() {
        // -30dB threshold, 4:1 expansion, hard knee: 5dB under becomes
        // 20dB under, 15dB of reduction.
        let e = GainComputer::new(GainMode::Expand, -30.0, 4.0, 0.0);
        assert!(
            (e.gain_db(-35.0) - -15.0).abs() < 1e-4,
            "got {}",
            e.gain_db(-35.0)
        );
        // Above threshold: untouched.
        assert!((e.gain_db(-10.0) - 0.0).abs() < 1e-4);
        // Exactly at threshold: untouched (boundary).
        assert!((e.gain_db(-30.0) - 0.0).abs() < 1e-4);
    }

    #[test]
    fn expand_ratio_one_is_a_no_op_everywhere() {
        let e = GainComputer::new(GainMode::Expand, -30.0, 1.0, 0.0);
        for db in [-60.0, -30.0, -10.0, 0.0] {
            assert!(
                e.gain_db(db).abs() < 1e-4,
                "ratio 1:1 should never reduce gain, got {} at {db}dB",
                e.gain_db(db)
            );
        }
    }

    #[test]
    fn expand_soft_knee_is_continuous_at_both_edges() {
        // Evaluated at each boundary exactly: the slope right there grows
        // with `ratio`, so a fixed-epsilon straddle would see a bigger
        // "jump" at higher ratios with zero real discontinuity.
        for ratio in [2.0_f32, 4.0, 10.0, 20.0] {
            let e = GainComputer::new(GainMode::Expand, -30.0, ratio, 8.0);
            let upper_edge = -30.0 + 8.0 / 2.0; // -26dB
            let lower_edge = -30.0 - 8.0 / 2.0; // -34dB
            assert!(
                (e.expand_output_db(upper_edge) - upper_edge).abs() < 1e-3,
                "ratio {ratio}: discontinuity at upper knee edge"
            );
            let expected_at_lower = -30.0 + (lower_edge - -30.0) * ratio;
            assert!(
                (e.expand_output_db(lower_edge) - expected_at_lower).abs() < 1e-3,
                "ratio {ratio}: discontinuity at lower knee edge"
            );
        }
    }

    #[test]
    fn compress_and_expand_never_increase_gain() {
        // Neither curve should ever produce a *positive* gain (boost) —
        // both are strictly downward processors.
        for mode in [GainMode::Compress, GainMode::Expand] {
            let c = GainComputer::new(mode, -20.0, 4.0, 6.0);
            for i in -60..=0 {
                let db = i as f32;
                assert!(
                    c.gain_db(db) <= 1e-4,
                    "{:?} produced positive gain {} at {db}dB",
                    mode,
                    c.gain_db(db)
                );
            }
        }
    }

    // --- EnvelopeFollower -------------------------------------------------

    #[test]
    fn envelope_follower_reaches_target_at_zero_time_constants() {
        let mut env = EnvelopeFollower::new(0.0, 0.0, 48_000.0);
        assert_eq!(
            env.process(-10.0),
            -10.0,
            "zero attack time should jump immediately"
        );
        assert_eq!(
            env.process(0.0),
            0.0,
            "zero release time should jump immediately"
        );
    }

    #[test]
    fn envelope_follower_smooths_gradually_with_a_real_time_constant() {
        let mut env = EnvelopeFollower::new(0.01, 0.01, 48_000.0);
        let first = env.process(-20.0);
        // A single sample shouldn't have reached the target yet with a
        // real (non-zero) attack time.
        assert!(
            first > -20.0 && first < 0.0,
            "expected gradual attack, got {first} after one sample"
        );
        // Many samples later it should have converged close to target.
        let mut last = first;
        for _ in 0..48_000 {
            last = env.process(-20.0);
        }
        assert!(
            (last - -20.0).abs() < 0.01,
            "expected convergence to target after 1s, got {last}"
        );
    }

    #[test]
    fn envelope_follower_uses_attack_when_gain_drops_release_when_it_recovers() {
        // Short attack, long release: the drop is almost immediate, the
        // recovery still far off after the same block.
        let mut env = EnvelopeFollower::new(0.001, 1.0, 48_000.0);
        let mut after_attack = 0.0;
        for _ in 0..480 {
            // 10ms
            after_attack = env.process(-20.0);
        }
        assert!(
            after_attack < -15.0,
            "fast attack should have nearly reached -20dB within 10ms, got {after_attack}"
        );
        let mut after_release = after_attack;
        for _ in 0..480 {
            // another 10ms, now releasing back toward 0
            after_release = env.process(0.0);
        }
        assert!(
            after_release < -15.0,
            "slow (1s) release shouldn't have moved much in 10ms, got {after_release}"
        );
    }

    // --- LevelDetector ------------------------------------------------------

    #[test]
    fn peak_detector_reports_instantaneous_absolute_value() {
        let mut d = LevelDetector::new(DetectorMode::Peak, 48_000.0);
        assert_eq!(d.process(0.5), 0.5);
        assert_eq!(d.process(-0.8), 0.8);
        assert_eq!(d.process(0.0), 0.0);
    }

    #[test]
    fn rms_detector_settles_near_the_true_rms_of_a_constant_amplitude_signal() {
        let sample_rate = 48_000.0;
        let mut d = LevelDetector::new(DetectorMode::Rms { window_ms: 10.0 }, sample_rate);
        // A 0.5-amplitude sine's RMS is 0.5/sqrt(2) ~= 0.3536.
        let freq = 1000.0;
        let mut level = 0.0;
        for i in 0..48_000 {
            let s = 0.5 * (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin();
            level = d.process(s);
        }
        assert!(
            (level - 0.3536).abs() < 0.02,
            "expected RMS detector to settle near 0.3536, got {level}"
        );
    }

    #[test]
    fn rms_detector_state_settles_to_exact_zero_on_silence() {
        // A loud sample then silence must decay `rms_state` to exact 0.0,
        // not a lingering denormal. A 1ms window reaches the floor in
        // ~1700 samples; a real 10ms+ window would take millions.
        let mut d = LevelDetector::new(DetectorMode::Rms { window_ms: 1.0 }, 48_000.0);
        d.process(1.0);
        for _ in 0..10_000 {
            d.process(0.0);
        }
        assert_eq!(d.rms_state, 0.0, "RMS detector state should have been flushed to exact zero once it decayed below the denormal floor, not left as a denormal");
    }

    // --- link_levels ----------------------------------------------------

    #[test]
    fn link_levels_at_zero_is_fully_independent() {
        assert_eq!(link_levels(0.2, 0.8, 0.0), (0.2, 0.8));
    }

    #[test]
    fn link_levels_at_one_is_fully_linked_to_the_louder_channel() {
        assert_eq!(link_levels(0.2, 0.8, 1.0), (0.8, 0.8));
        assert_eq!(link_levels(0.8, 0.2, 1.0), (0.8, 0.8));
    }

    #[test]
    fn link_levels_in_between_is_a_linear_blend() {
        let (l, r) = link_levels(0.0, 1.0, 0.5);
        assert!((l - 0.5).abs() < 1e-4, "got {l}");
        assert!((r - 1.0).abs() < 1e-4, "got {r}"); // already the louder channel
    }

    // --- SidechainFilter ----------------------------------------------------

    #[test]
    fn sidechain_filter_with_nothing_engaged_is_a_pass_through() {
        let mut f = SidechainFilter::new();
        assert_eq!(f.process(0.37), 0.37);
        assert_eq!(f.process(-0.9), -0.9);
    }

    #[test]
    fn sidechain_high_pass_attenuates_a_tone_well_below_its_corner() {
        let sample_rate = 48_000.0;
        let mut f = SidechainFilter::new();
        f.set_high_pass(Some(1000.0), sample_rate);
        let freq = 50.0; // well below the 1kHz corner
        let mut peak_in = 0.0f32;
        let mut peak_out = 0.0f32;
        for i in 0..48_000 {
            let s = (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin();
            let out = f.process(s);
            // Skip the filter's own settling transient.
            if i > 4_000 {
                peak_in = peak_in.max(s.abs());
                peak_out = peak_out.max(out.abs());
            }
        }
        assert!(peak_out < peak_in * 0.2, "expected a 50Hz tone through a 1kHz high-pass to be substantially attenuated, in={peak_in} out={peak_out}");
    }

    // --- linear_to_db / db_to_linear round-trip -----------------------------

    #[test]
    fn db_linear_round_trips() {
        for db in [-40.0_f32, -12.0, -6.0, 0.0, 6.0] {
            let round_tripped = linear_to_db(db_to_linear(db));
            assert!(
                (round_tripped - db).abs() < 1e-3,
                "got {round_tripped} for {db}dB"
            );
        }
        assert_eq!(db_to_linear(0.0), 1.0);
    }

    // --- LookaheadBuffer --------------------------------------------------

    #[test]
    fn lookahead_buffer_at_zero_delay_is_a_pass_through() {
        let mut b = LookaheadBuffer::new(100);
        assert_eq!(b.process(0.5), 0.5);
        assert_eq!(b.process(-0.25), -0.25);
    }

    #[test]
    fn lookahead_buffer_delays_by_the_exact_sample_count() {
        let mut b = LookaheadBuffer::new(100);
        b.set_delay_samples(4);
        let input = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
        let mut output = Vec::new();
        for &s in &input {
            output.push(b.process(s));
        }
        // The first 4 outputs are the zero pre-fill; from sample 4 the
        // input shifted right by 4.
        assert!((output[4] - input[0]).abs() < 1e-4, "got {:?}", output);
        assert!((output[5] - input[1]).abs() < 1e-4);
        assert!((output[6] - input[2]).abs() < 1e-4);
    }

    // --- TruePeakDetector ---------------------------------------------------

    #[test]
    fn true_peak_of_a_silent_signal_is_zero() {
        let mut d = TruePeakDetector::new();
        for _ in 0..10 {
            assert_eq!(d.process(0.0), 0.0);
        }
    }

    #[test]
    fn true_peak_never_underestimates_the_sample_peak() {
        let mut d = TruePeakDetector::new();
        let mut max_sample_peak = 0.0f32;
        let mut max_true_peak = 0.0f32;
        for i in 0..1000 {
            let s = 0.7 * (2.0 * std::f32::consts::PI * 3000.0 * i as f32 / 48_000.0).sin();
            max_sample_peak = max_sample_peak.max(s.abs());
            max_true_peak = max_true_peak.max(d.process(s));
        }
        assert!(max_true_peak >= max_sample_peak - 1e-4, "true peak ({max_true_peak}) should never read lower than the plain sample peak ({max_sample_peak})");
    }

    #[test]
    fn true_peak_catches_an_inter_sample_overshoot_a_plain_peak_read_misses() {
        // Two samples straddling a peak that lands between them.
        let mut d = TruePeakDetector::new();
        let samples = [0.0_f32, 0.5, 0.5, 0.0];
        let mut sample_peak = 0.0f32;
        let mut true_peak = 0.0f32;
        for &s in &samples {
            sample_peak = sample_peak.max(s.abs());
            true_peak = true_peak.max(d.process(s));
        }
        assert!((sample_peak - 0.5).abs() < 1e-4);
        assert!(true_peak > sample_peak, "expected the inter-sample estimate to exceed the plain sample peak for a plateau shape, got true_peak={true_peak} sample_peak={sample_peak}");
    }

    // --- DynamicsProcessor: the composed unit ----------------------------

    #[test]
    fn dynamics_processor_compresses_a_loud_stereo_signal() {
        let sample_rate = 48_000.0;
        let mut p = DynamicsProcessor::new(GainMode::Compress, sample_rate);
        p.computer = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        p.set_envelope_times(0.0, 0.0, sample_rate); // instant, so one call already reflects the target
        let (gl, gr) = p.process_stereo(1.0, 1.0); // 0dBFS on both channels
        assert!(
            gl.gain_db < -1.0,
            "expected real gain reduction at 0dBFS into a -20dB threshold, got {}",
            gl.gain_db
        );
        assert!(
            (gl.gain_db - gr.gain_db).abs() < 1e-3,
            "identical input on both channels should reduce identically"
        );
        assert!((gl.gain_linear - db_to_linear(gl.gain_db)).abs() < 1e-5);
    }

    #[test]
    fn dynamics_processor_leaves_a_quiet_signal_untouched() {
        let sample_rate = 48_000.0;
        let mut p = DynamicsProcessor::new(GainMode::Compress, sample_rate);
        p.computer = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        p.set_envelope_times(0.0, 0.0, sample_rate);
        let (gl, gr) = p.process_stereo(0.001, 0.001); // well under -20dB
        assert!(gl.gain_db.abs() < 1e-3, "got {}", gl.gain_db);
        assert!(gr.gain_db.abs() < 1e-3, "got {}", gr.gain_db);
    }

    #[test]
    fn dynamics_processor_reports_the_louder_linked_level_it_read_the_curve_at() {
        let sample_rate = 48_000.0;
        let mut p = DynamicsProcessor::new(GainMode::Compress, sample_rate);
        p.stereo_link = 0.0;
        p.process_stereo(0.1, 0.5);
        assert!((p.linked_level_db() - linear_to_db(0.5)).abs() < 1e-3);
        p.reset();
        assert_eq!(p.linked_level_db(), linear_to_db(0.0));
    }

    // --- The RMS detector's bias-corrected start ------------------------

    const SR: f32 = 48_000.0;

    fn rms5() -> LevelDetector {
        LevelDetector::new(DetectorMode::Rms { window_ms: 5.0 }, SR)
    }

    /// A 4 kHz sine (12 samples a period, so the one-pole's ripple on the
    /// mean square stays near 0.03 dB) and a constant, each from silence,
    /// with the true RMS and the error allowed from 1 ms and from 2 ms. A
    /// sine's own mean square over a few periods isn't yet its RMS (a
    /// part period is left over), so it gets 0.2 dB until 2 ms; the
    /// constant shows the correction alone.
    fn starts() -> [(Vec<f32>, f32, f32, f32); 2] {
        let sine = (0..4800)
            .map(|i| 0.5 * (std::f32::consts::TAU * 4000.0 * i as f32 / SR).sin())
            .collect();
        [
            (sine, 0.5 / 2f32.sqrt(), 0.2, 0.1),
            (vec![-0.3; 4800], 0.3, 0.01, 0.01),
        ]
    }

    #[test]
    fn the_rms_reading_matches_the_true_rms_from_1_ms_on() {
        for (x, true_rms, from_1_ms, from_2_ms) in starts() {
            let mut d = rms5();
            for (i, &s) in x.iter().enumerate() {
                let level = d.process(s);
                let allowed = if i >= 96 { from_2_ms } else { from_1_ms };
                if i >= 48 {
                    let error = linear_to_db(level) - linear_to_db(true_rms);
                    assert!(error.abs() < allowed, "{error} dB at sample {i}");
                }
            }
        }
    }

    /// The same after a silence long enough to read as one: the start is
    /// corrected again.
    #[test]
    fn after_a_silence_the_rms_reading_starts_corrected_again() {
        let mut d = rms5();
        for s in std::iter::repeat_n(1.0, 4800).chain(std::iter::repeat_n(0.0, 48_000)) {
            d.process(s);
        }
        assert_eq!(d.process(0.0), 0.0);
        for i in 0..480 {
            let level = d.process(0.3);
            if i >= 48 {
                assert!((linear_to_db(level) - linear_to_db(0.3)).abs() < 0.1);
            }
        }
    }

    #[test]
    fn the_rms_reading_is_exactly_0_on_silence() {
        let mut d = rms5();
        assert!((0..4800).all(|_| d.process(0.0) == 0.0));
    }

    /// The first sample reads at most as if 1 ms of it had been seen, not
    /// as the whole level.
    #[test]
    fn the_correction_is_floored_at_1_ms() {
        let mut d = rms5();
        let first = d.process(1.0);
        let floor = 1.0 - (-RMS_START_FLOOR_SECS / 0.005f32).exp();
        let expected = ((1.0 - d.rms_coeff) / floor).sqrt();
        assert!((first - expected).abs() < 1e-6, "{first} vs {expected}");
        assert!(first < 0.2);
    }

    /// Once settled the reading is the plain one-pole mean square, bit
    /// for bit.
    #[test]
    fn a_settled_rms_reading_is_the_plain_mean_square_bit_for_bit() {
        let mut d = rms5();
        let mut state = 0.0f32;
        let c = d.rms_coeff;
        for i in 0..48_000 {
            let s = 0.4 * (std::f32::consts::TAU * 997.0 * i as f32 / SR).sin() + 0.05;
            let level = d.process(s);
            let sq = s * s;
            state = flush_denormal(sq + c * (state - sq));
            if i >= 9600 {
                assert_eq!(level, state.sqrt(), "at sample {i}");
            }
        }
    }

    #[test]
    fn signal_samples_counts_from_a_reset_or_a_silence_and_peak_has_none() {
        let mut d = rms5();
        for _ in 0..100 {
            d.process(0.5);
        }
        assert_eq!(d.signal_samples(), 100);
        d.reset();
        assert_eq!(d.signal_samples(), 0);
        let peak = LevelDetector::new(DetectorMode::Peak, SR);
        assert_eq!(peak.signal_samples(), u32::MAX);
    }

    // --- The fast start -------------------------------------------------

    #[test]
    fn the_fast_attack_is_the_attack_at_its_own_time() {
        let mut fast = EnvelopeFollower::new(0.010, 0.1, SR);
        fast.set_fast_attack(0.0025, SR);
        let mut quarter = EnvelopeFollower::new(0.0025, 0.1, SR);
        for _ in 0..100 {
            assert_eq!(fast.process_fast_start(-12.0), quarter.process(-12.0));
        }
        // Release is untouched.
        assert_eq!(fast.process_fast_start(0.0), quarter.process(0.0));
    }

    fn compressor(fast_start_secs: f32) -> DynamicsProcessor {
        let mut p = DynamicsProcessor::new(GainMode::Compress, SR);
        p.computer = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        p.set_detector_mode(DetectorMode::Rms { window_ms: 5.0 }, SR);
        p.set_envelope_times(0.010, 0.150, SR);
        p.set_fast_start(fast_start_secs, 4.0, SR);
        p
    }

    /// Off (the default) changes nothing; on, it attacks faster only for
    /// its window, then runs exactly like the plain envelope would from
    /// the state it reached.
    #[test]
    fn the_fast_start_runs_for_its_window_only() {
        let (mut plain, mut off, mut on) = (compressor(0.0), compressor(0.0), compressor(0.015));
        off.set_fast_start(0.0, 4.0, SR);
        let window = (0.015 * SR) as usize;
        for i in 0..4800 {
            let (a, _) = plain.process_stereo(0.8, 0.8);
            let (b, _) = off.process_stereo(0.8, 0.8);
            let (c, _) = on.process_stereo(0.8, 0.8);
            assert_eq!(a.gain_db, b.gain_db);
            if i < window {
                assert!(c.gain_db <= a.gain_db, "at {i}");
            }
        }
        let mut manual = compressor(0.0);
        let mut fresh = compressor(0.015);
        for _ in 0..window {
            fresh.process_stereo(0.8, 0.8);
            manual.detector_l.process(0.8);
            manual.detector_r.process(0.8);
        }
        manual.envelope_l = fresh.envelope_l;
        manual.envelope_r = fresh.envelope_r;
        for _ in 0..480 {
            let (a, _) = fresh.process_stereo(0.8, 0.8);
            let (b, _) = manual.process_stereo(0.8, 0.8);
            assert_eq!(a.gain_db, b.gain_db);
        }
    }

    #[test]
    fn a_reset_starts_the_fast_start_again() {
        let mut p = compressor(0.015);
        for _ in 0..4800 {
            p.process_stereo(0.8, 0.8);
        }
        p.reset();
        let mut fresh = compressor(0.015);
        for _ in 0..1000 {
            assert_eq!(
                p.process_stereo(0.8, 0.8).0.gain_db,
                fresh.process_stereo(0.8, 0.8).0.gain_db
            );
        }
    }

    /// A new frequency for an engaged high-pass changes its coefficients
    /// but keeps its state: the next output is not a fresh filter's.
    #[test]
    fn moving_the_high_pass_keeps_its_state() {
        let mut moved = SidechainFilter::new();
        moved.set_high_pass(Some(40.0), SR);
        for i in 0..480 {
            moved.process((i as f32 * 0.05).sin());
        }
        moved.set_high_pass(Some(200.0), SR);
        let mut fresh = SidechainFilter::new();
        fresh.set_high_pass(Some(200.0), SR);
        let x = (480.0f32 * 0.05).sin();
        assert_ne!(moved.process(x), fresh.process(x));
        moved.set_high_pass(None, SR);
        assert_eq!(moved.process(0.25), 0.25, "disengaged passes");
    }

    // --- Upper knee ---------------------------------------------------------

    fn upper(threshold: f32, amount: f32, knee: f32) -> GainComputer {
        GainComputer::upper_knee(threshold, amount_to_ratio(amount), knee)
    }

    /// The plan's table: threshold -20 dB, a 12 dB knee (Smooth).
    #[test]
    fn the_upper_knee_matches_the_curve_table_to_a_hundredth_of_a_db() {
        let inputs = [-30.0, -20.0, -17.0, -14.0, -8.0, -4.0, 0.0];
        let table: [(f32, [f32; 7]); 4] = [
            (0.25, [-30.0, -20.0, -17.09, -14.36, -9.43, -6.38, -3.32]),
            (0.50, [-30.0, -20.0, -17.18, -14.71, -10.85, -8.75, -6.65]),
            (0.75, [-30.0, -20.0, -17.27, -15.07, -12.27, -11.12, -9.97]),
            (1.00, [-30.0, -20.0, -17.36, -15.43, -13.70, -13.50, -13.30]),
        ];
        for (amount, outputs) in table {
            let c = upper(-20.0, amount, 12.0);
            for (x, want) in inputs.iter().zip(outputs) {
                let got = x + c.gain_db(*x);
                assert!(
                    (got - want).abs() <= 0.005 + 1e-4,
                    "{amount} at {x}: {got} vs {want}"
                );
            }
        }
    }

    #[test]
    fn the_upper_knee_never_reduces_at_or_below_the_threshold() {
        for amount in [0.0, 0.01, 0.5, 1.0] {
            for knee in [0.0, 3.0, 12.0] {
                let c = upper(-20.0, amount, knee);
                for x in [-300.0, -60.0, -20.5, -20.0] {
                    assert_eq!(c.gain_db(x), 0.0, "{amount} {knee} {x}");
                }
            }
        }
    }

    #[test]
    fn amount_0_is_exactly_1_to_1_everywhere() {
        assert_eq!(amount_to_ratio(0.0), 1.0);
        for knee in [3.0, 12.0] {
            let c = upper(-20.0, 0.0, knee);
            for x in [-60.0, -19.0, -10.0, 0.0, 12.0] {
                assert_eq!(c.gain_db(x), 0.0);
            }
        }
    }

    #[test]
    fn more_amount_never_reduces_less() {
        for x in [-19.0, -15.0, -8.0, 0.0] {
            let mut last = 0.0f32;
            for step in 0..=100 {
                let g = upper(-20.0, step as f32 / 100.0, 12.0).gain_db(x);
                assert!(g <= last, "{x} at {step} %");
                last = g;
            }
        }
    }

    /// The slope (output dB per input dB) is 1 at the threshold and
    /// `1/ratio` at the knee's top, approached from both sides.
    #[test]
    fn the_upper_knees_slope_is_continuous_at_both_edges() {
        let h = 1e-2;
        for (amount, knee) in [(0.5, 12.0), (1.0, 12.0), (0.75, 3.0)] {
            let c = upper(-20.0, amount, knee);
            let out = |x: f32| x + c.gain_db(x);
            let slope = |a: f32, b: f32| (out(b) - out(a)) / (b - a);
            let s = 1.0 / amount_to_ratio(amount);
            for (edge, want) in [(-20.0, 1.0), (-20.0 + knee, s)] {
                let below = slope(edge - h, edge);
                let above = slope(edge, edge + h);
                assert!(
                    (below - want).abs() < 0.05,
                    "{amount} {knee} below {edge}: {below}"
                );
                assert!(
                    (above - want).abs() < 0.05,
                    "{amount} {knee} above {edge}: {above}"
                );
            }
        }
    }

    #[test]
    fn amount_and_ratio_round_trip() {
        for a in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert!((ratio_to_amount(amount_to_ratio(a)) - a).abs() < 1e-5);
        }
        assert!((amount_to_ratio(1.0) - 20.0).abs() < 1e-3);
    }

    // --- ProgramDependentEnvelope ---------------------------------------------

    /// Samples from the end of a reduction until half of it has recovered.
    fn recovery_samples(held_secs: f32) -> usize {
        let mut e = ProgramDependentEnvelope::new(0.0, 0.0, SR);
        e.set_program_dependent(true);
        e.set_times(0.001, 0.150, SR);
        let mut deepest = 0.0f32;
        for _ in 0..(held_secs * SR) as usize {
            deepest = deepest.min(e.process(-12.0));
        }
        (1..).find(|_| e.process(0.0) > deepest / 2.0).unwrap()
    }

    /// A 5 ms burst recovers at the knob's release: half of it back well
    /// within twice the Release (a one-pole needs 0.69 of its time).
    #[test]
    fn after_a_short_burst_the_release_is_the_fast_one() {
        let n = recovery_samples(0.005);
        assert!(n < (2.0 * 0.150 * SR) as usize, "{n}");
        assert!(n > (0.5 * 0.150 * SR) as usize, "{n}");
    }

    /// After 2 s of reduction the slow follower is down too, and the
    /// recovery follows it.
    #[test]
    fn after_sustained_reduction_the_release_follows_the_slow_follower() {
        let mut e = ProgramDependentEnvelope::new(0.0, 0.0, SR);
        e.set_program_dependent(true);
        e.set_times(0.001, 0.150, SR);
        for _ in 0..(2.0 * SR) as usize {
            e.process(-12.0);
        }
        for i in 0..(SR as usize) {
            let applied = e.process(0.0);
            if i > (0.5 * SR) as usize {
                assert_eq!(Some(applied), e.slow_db(), "at {i}");
            }
        }
        assert!(recovery_samples(2.0) > (5.0 * 0.150 * SR) as usize);
    }

    #[test]
    fn with_the_slow_follower_off_the_envelope_is_the_plain_follower() {
        let mut plain = EnvelopeFollower::new(0.01, 0.1, SR);
        let mut e = ProgramDependentEnvelope::new(0.01, 0.1, SR);
        for i in 0..4800 {
            let target = if i % 1000 < 300 { -10.0 } else { 0.0 };
            assert_eq!(plain.process(target), e.process(target));
        }
    }

    #[test]
    fn a_reset_clears_both_followers() {
        let mut e = ProgramDependentEnvelope::new(0.01, 0.1, SR);
        e.set_program_dependent(true);
        e.set_times(0.01, 0.1, SR);
        for _ in 0..48_000 {
            e.process(-10.0);
        }
        e.reset();
        assert_eq!(e.slow_db(), Some(0.0));
        assert_eq!(e.process(0.0), 0.0);
    }

    // --- LevelMatchedMakeup ---------------------------------------------------

    /// One frame of `x` reduced by `gain_db` through `m`; the makeup in
    /// dB after it.
    fn makeup_step(m: &mut LevelMatchedMakeup, x: f32, gain_db: f32) -> f32 {
        m.process(x, x, gain_db);
        m.makeup_db()
    }

    fn tone(i: usize) -> f32 {
        0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / SR).sin()
    }

    #[test]
    fn the_makeup_reads_the_reduction_back() {
        let mut m = LevelMatchedMakeup::new(SR);
        let mut db = 0.0;
        for i in 0..(SR as usize) {
            db = makeup_step(&mut m, tone(i), -6.0);
        }
        assert!((db - 6.0).abs() < 0.01, "{db}");
    }

    #[test]
    fn no_reduction_makes_exactly_0_db() {
        let mut m = LevelMatchedMakeup::new(SR);
        for i in 0..48_000 {
            assert_eq!(m.process(tone(i), -tone(i), 0.0), 1.0);
        }
    }

    #[test]
    fn the_makeup_is_clamped_to_0_and_18_db() {
        let mut m = LevelMatchedMakeup::new(SR);
        let mut db = 0.0;
        for i in 0..48_000 {
            db = makeup_step(&mut m, tone(i), -40.0);
        }
        assert!((db - MAKEUP_MAX_DB).abs() < 1e-4, "{db}");
        let mut m = LevelMatchedMakeup::new(SR);
        for i in 0..48_000 {
            db = makeup_step(&mut m, tone(i), 6.0);
        }
        assert_eq!(db, 0.0);
    }

    /// The loud moments decide: a quiet stretch (30 dB down, well above
    /// the freeze) with no reduction barely pulls the makeup from the
    /// loud stretch's 10 dB.
    #[test]
    fn the_reduction_is_weighted_by_the_input_power() {
        let mut m = LevelMatchedMakeup::new(SR);
        let mut db = 0.0;
        for i in 0..48_000 {
            let (x, gain_db) = if (i / 4800) % 2 == 0 {
                (tone(i), -10.0)
            } else {
                (0.03 * tone(i), 0.0)
            };
            db = makeup_step(&mut m, x, gain_db);
        }
        assert!(db > 9.9 && db <= 10.0, "{db}");
    }

    /// Unslewed at the start (right from the first 50 ms), then at most
    /// 40 dB/s (from 60 ms, when the gate has opened and 50 ms of signal
    /// are measured).
    #[test]
    fn the_makeup_starts_on_its_reading_then_moves_at_40_db_per_second() {
        let mut m = LevelMatchedMakeup::new(SR);
        let mut db = 0.0;
        for i in 0..(0.05 * SR) as usize {
            db = makeup_step(&mut m, tone(i), -6.0);
        }
        assert!((db - 6.0).abs() < 0.05, "{db}");
        for i in (0.05 * SR) as usize..(0.06 * SR) as usize {
            db = makeup_step(&mut m, tone(i), -6.0);
        }
        m.follow_change();
        let start = (0.06 * SR) as usize;
        for i in start..start + (0.1 * SR) as usize {
            let before = db;
            db = makeup_step(&mut m, tone(i), -18.0);
            assert!(db - before <= MAKEUP_SLEW_DB_PER_SEC / SR + 1e-5);
        }
        assert!(db < 6.0 + 4.0 + 0.01, "{db}");
    }

    /// A 12 dB step in the reduction after three steady seconds: with
    /// `follow_change` the makeup is within 1 dB a second later; without
    /// it, still several dB short.
    #[test]
    fn after_follow_change_the_makeup_arrives_within_a_second() {
        let short_after_1_s = |follow: bool| {
            let mut m = LevelMatchedMakeup::new(SR);
            let steady = 3 * SR as usize;
            for i in 0..steady {
                m.process(tone(i), tone(i), -3.0);
            }
            if follow {
                m.follow_change();
            }
            let mut db = 0.0;
            for i in steady..steady + SR as usize {
                db = makeup_step(&mut m, tone(i), -15.0);
            }
            15.0 - db
        };
        let followed = short_after_1_s(true);
        assert!((0.0..1.0).contains(&followed), "{followed}");
        let steady = short_after_1_s(false);
        assert!(steady > 3.0, "{steady}");
    }

    #[test]
    fn below_minus_70_db_the_makeup_holds() {
        let mut m = LevelMatchedMakeup::new(SR);
        for i in 0..48_000 {
            m.process(tone(i), tone(i), -6.0);
        }
        // The 10 ms gate average takes a moment to fall.
        let quiet = |i: usize| 1e-5 * tone(i);
        for i in 0..4800 {
            m.process(quiet(i), quiet(i), 0.0);
        }
        let held = m.makeup_db();
        assert!((held - 6.0).abs() < 0.01, "{held}");
        for i in 0..48_000 {
            assert_eq!(makeup_step(&mut m, quiet(i), 0.0), held);
        }
    }

    #[test]
    fn a_restart_equals_a_fresh_estimator() {
        let mut used = LevelMatchedMakeup::new(SR);
        for i in 0..48_000 {
            used.process(tone(i), tone(i), -6.0);
        }
        used.follow_change();
        used.restart();
        let mut fresh = LevelMatchedMakeup::new(SR);
        for i in 0..96_000 {
            let a = tone(i);
            assert_eq!(used.process(a, a, -3.0), fresh.process(a, a, -3.0));
        }
    }
}
