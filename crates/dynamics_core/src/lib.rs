//! Shared DSP core for the three Dynamics plugins (Gate/Expander,
//! Compressor, Limiter — `plans/O.Dynamics.md`). Phase 1 of that plan:
//! standalone from CLAP and the GUI, and standalone from any one of the
//! three plugins' own specific parameter set — every plugin-specific
//! choice (which controls exist, their ranges/defaults, Range/Depth
//! clamping, true-peak oversampling, dither) is built on top of this in
//! a later phase, not in here.
//!
//! Layered bottom-up, same "each piece is a plain, independently
//! testable unit" shape `crates/biquad`/`crates/resampling` already
//! establish:
//! - [`GainComputer`] — the static input-dB -> gain-dB curve (soft-knee
//!   compression *or* soft-knee expansion, same shared formula family,
//!   selected by [`GainMode`]). Pure, stateless, sample-rate-independent
//!   — the piece the standalone test harness below checks against
//!   hand-calculated values.
//! - [`LevelDetector`] — turns a raw audio signal into the level (Peak
//!   or windowed RMS) [`GainComputer`] reads.
//! - [`EnvelopeFollower`] — smooths a *target gain* (not the raw level)
//!   toward itself at an attack- or release-derived rate, whichever
//!   direction it's currently moving — see its own doc comment for why
//!   smoothing the gain, not the level, is the standard design.
//! - [`SidechainFilter`] — optional high-pass/low-pass shaping of the
//!   detector's own input, built on `biquad` rather than a second
//!   hand-rolled filter.
//! - [`MakeupGain`] — manual or auto-computed output compensation.
//! - [`link_levels`] — blends independent per-channel detection with
//!   fully-linked stereo detection, continuously (0..100%).
//! - [`DynamicsProcessor`] — the above, wired together into the one
//!   mono-or-linked-stereo processing unit an actual plugin's
//!   `process()` calls per sample; not itself part of the "Current
//!   task" scope's explicit list, but composing the pieces exactly the
//!   way every future plugin needs to, once, here, rather than three
//!   times over in `plugins/slimphony_gate`/`_compressor`/`_limiter`.

use biquad::{flush_denormal, Biquad, BiquadCoeffs, FilterKind, FilterParams};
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

/// The static input-level (dB) -> gain (dB) curve every one of the
/// three plugins is built from — a compressor, a limiter, and a gate/
/// expander are all this same curve, just with different [`GainMode`],
/// parameter ranges, and (for the limiter) a near-instant attack plus
/// lookahead layered on top. Pure and stateless: the same `(input_db,
/// threshold_db, ratio, knee_db)` always produces the same `gain_db`,
/// with no memory of previous calls — [`EnvelopeFollower`] is what adds
/// the time dimension on top.
///
/// Both formulas are the standard soft-knee compressor/expander pair
/// (Giannoulis, Massberg & Reiss, "Digital Dynamic Range Compressor
/// Design — A Tutorial") — `Expand`'s is the `Compress` formula
/// reflected around the threshold rather than a different derivation,
/// which is what keeps a single struct/curve family honest for both
/// directions instead of two unrelated implementations that could
/// silently disagree at the knee boundaries. Both are continuous
/// (checked by this crate's own tests) at both knee edges for any
/// `ratio`/`knee_db`.
#[derive(Clone, Copy, Debug)]
pub struct GainComputer {
    pub mode: GainMode,
    pub threshold_db: f32,
    /// `>= 1.0` in both modes — this deliberately doesn't follow the
    /// "<1.0 means expansion" convention some sketches use: a single
    /// non-negative "how strong is the effect" number, with [`GainMode`]
    /// alone deciding which side of the threshold it acts on, reads far
    /// less ambiguously than overloading the same field's *sign* to
    /// also mean "which direction" — and matches how real gate/expander
    /// UIs (this project's own `plans/O.Dynamics.md` section 3
    /// included) already present their own "Ratio" control: a plain
    /// positive strength knob, same as a compressor's.
    pub ratio: f32,
    /// `0.0` = hard knee. Symmetric around `threshold_db` either way.
    pub knee_db: f32,
}

impl GainComputer {
    pub fn new(mode: GainMode, threshold_db: f32, ratio: f32, knee_db: f32) -> Self {
        Self {
            mode,
            threshold_db,
            ratio: ratio.max(1.0),
            knee_db: knee_db.max(0.0),
        }
    }

    /// The gain (dB, always `<= 0`) this curve applies to a signal
    /// currently at `input_db`. Add this to `input_db` to get the
    /// curve's own target output level.
    pub fn gain_db(&self, input_db: f32) -> f32 {
        let output_db = match self.mode {
            GainMode::Compress => self.compress_output_db(input_db),
            GainMode::Expand => self.expand_output_db(input_db),
        };
        output_db - input_db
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

    /// Soft-knee downward expansion, below `threshold_db` — the mirror
    /// image of [`Self::compress_output_db`] around the threshold (see
    /// this struct's own doc comment). `ratio` here is the expansion
    /// strength: at `ratio == 1.0`, `x` below threshold drops the same
    /// 1dB it would above (no expansion at all); at `ratio == 4.0`, 1dB
    /// below threshold becomes 4dB of output drop.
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

/// Smooths a *target gain* (dB, from [`GainComputer`]) toward itself
/// over time — attack when the target is *lower* (more reduction
/// needed, a signal just crossed the curve), release when it's
/// *higher* (recovering back toward no reduction). Deliberately
/// smooths the gain, not the raw detected level: the alternative design
/// (smooth the level, then look the smoothed level up in the curve)
/// makes Attack/Release actually control how fast the *level tracking*
/// responds rather than how fast the *gain change* itself happens,
/// which is not what "Attack"/"Release" mean on a real compressor's own
/// front panel — this is the standard topology real hardware/software
/// dynamics processors use.
///
/// `Topology::FeedBack` (the detector reading the *processed* output
/// instead of the input) is declared but not implemented — phase 1 of
/// `plans/O.Dynamics.md` scopes feedforward only; a later phase can add
/// a feedback variant without this struct's own shape changing (the
/// difference is entirely in what a caller feeds `process`, not in how
/// the smoothing itself works).
#[derive(Clone, Copy, Debug)]
pub struct EnvelopeFollower {
    attack_coeff: f32,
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
        Self {
            attack_coeff: time_to_coeff(attack_secs, sample_rate),
            release_coeff: time_to_coeff(release_secs, sample_rate),
            state_db: 0.0,
        }
    }

    pub fn set_times(&mut self, attack_secs: f32, release_secs: f32, sample_rate: f32) {
        self.attack_coeff = time_to_coeff(attack_secs, sample_rate);
        self.release_coeff = time_to_coeff(release_secs, sample_rate);
    }

    /// Back to "no gain reduction" — the envelope-follower equivalent of
    /// a transport Stop, same convention as `biquad::Biquad::reset`.
    pub fn reset(&mut self) {
        self.state_db = 0.0;
    }

    /// Advances the smoothed gain one sample toward `target_gain_db`,
    /// returning the new smoothed value.
    pub fn process(&mut self, target_gain_db: f32) -> f32 {
        let coeff = if target_gain_db < self.state_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.state_db = target_gain_db + coeff * (self.state_db - target_gain_db);
        self.state_db
    }
}

/// A one-pole smoothing coefficient for a given time constant — `0.0`
/// (no smoothing, jump immediately) for a non-positive time, otherwise
/// the standard `exp(-1 / (time_secs * sample_rate))`.
fn time_to_coeff(time_secs: f32, sample_rate: f32) -> f32 {
    if time_secs <= 0.0 || sample_rate <= 0.0 {
        return 0.0;
    }
    (-1.0 / (time_secs * sample_rate)).exp()
}

/// Which kind of level a [`LevelDetector`] reports.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum DetectorMode {
    /// Instantaneous `|sample|` — reacts to individual transients.
    /// Usual choice for a gate, which needs to react fast.
    Peak,
    /// A one-pole exponential moving RMS (`window_ms` sets its own time
    /// constant) — tracks perceived loudness more closely, smoother/
    /// more "musical" for compression than reacting to every peak.
    Rms { window_ms: f32 },
}

/// Turns a raw per-sample signal into the level (linear, `>= 0`)
/// [`GainComputer`] reads (after converting to dB) — see
/// [`DetectorMode`] for the two modes. One instance per channel; see
/// [`link_levels`] for blending two channels' own detected levels
/// together for stereo linking.
#[derive(Clone, Copy, Debug)]
pub struct LevelDetector {
    mode: DetectorMode,
    rms_coeff: f32,
    rms_state: f32,
}

impl LevelDetector {
    pub fn new(mode: DetectorMode, sample_rate: f32) -> Self {
        let rms_coeff = match mode {
            DetectorMode::Rms { window_ms } => {
                time_to_coeff((window_ms / 1000.0).max(0.0001), sample_rate)
            }
            DetectorMode::Peak => 0.0,
        };
        Self {
            mode,
            rms_coeff,
            rms_state: 0.0,
        }
    }

    pub fn set_mode(&mut self, mode: DetectorMode, sample_rate: f32) {
        *self = Self::new(mode, sample_rate);
    }

    pub fn reset(&mut self) {
        self.rms_state = 0.0;
    }

    /// The detected level (linear amplitude, `>= 0`) at this sample.
    pub fn process(&mut self, sample: f32) -> f32 {
        match self.mode {
            DetectorMode::Peak => sample.abs(),
            DetectorMode::Rms { .. } => {
                // Linear-domain (not dB) recursive smoothing, same
                // shape as a biquad filter's own IIR state — and so,
                // same denormal-CPU-spike risk once a sustained-quiet
                // or silent input decays `rms_state` toward zero (a
                // note release, a gated section, the transport left
                // running on silence). `flush_denormal` — reused
                // directly from `biquad` (already a real dependency
                // here, for `SidechainFilter`) — is the same fix
                // already applied to `Biquad::process`'s own `z1`/
                // `z2`; see `plans/U.ThreadingAudioFindings.md`
                // finding 2.
                let sq = sample * sample;
                self.rms_state = flush_denormal(sq + self.rms_coeff * (self.rms_state - sq));
                self.rms_state.max(0.0).sqrt()
            }
        }
    }
}

/// Blends independently-detected per-channel levels (`link_amount ==
/// 0.0`) with fully max-linked detection (`link_amount == 1.0`, both
/// channels see the louder of the two — the usual choice, since it's
/// what keeps a loud transient on one channel from pulling the other
/// down unnoticed) — continuously variable in between, per `plans/
/// O.Dynamics.md`'s own "several researched plugins treat it as a
/// percentage" finding, not a binary switch.
pub fn link_levels(l: f32, r: f32, link_amount: f32) -> (f32, f32) {
    let link_amount = link_amount.clamp(0.0, 1.0);
    let linked = l.max(r);
    (
        l + (linked - l) * link_amount,
        r + (linked - r) * link_amount,
    )
}

/// Manual or auto-computed output compensation, so a compressor doesn't
/// get quieter as gain reduction increases.
#[derive(Clone, Copy, Debug)]
pub struct MakeupGain {
    pub manual_db: f32,
    pub auto: bool,
}

impl MakeupGain {
    /// The makeup gain (dB) to apply right now — `manual_db` verbatim
    /// unless `auto` is set, in which case it's derived from `computer`
    /// instead (and `manual_db` is ignored while `auto` is on).
    ///
    /// The auto heuristic: half the gain reduction `computer` would
    /// apply to a signal sitting at 0dBFS (a "hot" reference level) —
    /// simple, well-known (variants of this exact heuristic appear in
    /// several real compressors' own "auto makeup" modes), and
    /// deliberately not a precise physical inverse, since there is no
    /// single correct compensation independent of the actual program
    /// material's own dynamics.
    pub fn resolve_db(&self, computer: &GainComputer) -> f32 {
        if !self.auto {
            return self.manual_db;
        }
        if computer.mode != GainMode::Compress {
            // Auto makeup is a compressor/limiter convention — halving
            // a gate/expander's own reduction at 0dBFS (which, for a
            // downward expander, is usually near/above threshold and
            // barely reduced at all) wouldn't mean anything useful.
            return 0.0;
        }
        -computer.gain_db(0.0) * 0.5
    }
}

/// Optional high-pass/low-pass shaping of the detector's own input
/// signal — built on `crates/biquad` (the same RBJ-cookbook core the
/// Parametric EQ uses) rather than a second, hand-rolled filter. Applied
/// only to the signal the detector *measures*, never to the audio being
/// processed — see this crate's own module doc comment.
#[derive(Clone)]
pub struct SidechainFilter {
    high_pass: Option<Biquad>,
    low_pass: Option<Biquad>,
}

/// Non-resonant (maximally flat, Butterworth `Q`) — a sidechain filter
/// is meant to shape which frequencies the *detector* reacts to, not to
/// color the sound the way a resonant EQ band might; nothing here
/// exposes a `Q` control to a user.
const SIDECHAIN_FILTER_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl SidechainFilter {
    pub fn new() -> Self {
        Self {
            high_pass: None,
            low_pass: None,
        }
    }

    /// `Some(freq_hz)` engages the high-pass at that corner; `None`
    /// disengages it (the detector sees the unfiltered signal on that
    /// path again).
    pub fn set_high_pass(&mut self, freq_hz: Option<f32>, sample_rate: f32) {
        self.high_pass = freq_hz.map(|f| {
            Biquad::new(BiquadCoeffs::from_params(
                &FilterParams {
                    kind: FilterKind::HighPass,
                    freq_hz: f,
                    gain_db: 0.0,
                    q: SIDECHAIN_FILTER_Q,
                },
                sample_rate,
            ))
        });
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

    /// Filters one sample of the detector's own input — a no-op (passes
    /// `x` straight through) for whichever of high-pass/low-pass isn't
    /// currently engaged.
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

/// Which signal a [`DynamicsProcessor`]'s detector actually measures —
/// the plugin's own main input (`external: false`) or a second,
/// independent audio source (`external: true`, e.g. a CLAP host's own
/// optional sidechain `audio-ports` input) — see `plans/O.Dynamics.md`
/// section 1's own "External sidechain input" note. This struct only
/// carries *which* the caller intends; feeding the right samples in
/// (main input vs. the sidechain port) each block is the caller's own
/// job, same as everywhere else in this crate that takes plain sample
/// values rather than owning any audio-routing concept itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SidechainInput {
    pub external: bool,
}

/// The shared core's pieces, wired together into the one processing
/// unit an actual plugin's `process()` calls per stereo sample pair —
/// detect (with optional sidechain filtering and stereo linking) ->
/// compute the target gain -> smooth it -> report both the smoothed
/// gain (for a plugin to apply to its own audio, and to drive a gain-
/// reduction meter/transfer-curve graph with) and the makeup gain to
/// add on top.
pub struct DynamicsProcessor {
    pub computer: GainComputer,
    pub makeup: MakeupGain,
    pub stereo_link: f32,
    detector_l: LevelDetector,
    detector_r: LevelDetector,
    envelope_l: EnvelopeFollower,
    envelope_r: EnvelopeFollower,
    pub sidechain_filter_l: SidechainFilter,
    pub sidechain_filter_r: SidechainFilter,
}

/// One channel's own result from [`DynamicsProcessor::process_stereo`]:
/// the smoothed gain reduction this channel should apply (dB, `<= 0`,
/// *not* including makeup gain — read `DynamicsProcessor::makeup`
/// separately, since it's the same value for both channels and a
/// caller driving a shared meter/graph only needs it once) and that
/// same value converted to a linear multiplier, since every real
/// caller wants to multiply a sample by *something* and
/// `10f32.powf(db/20.0)` is easy to get subtly wrong (sign, `20` vs
/// `10`) to leave inlined at every call site.
#[derive(Clone, Copy, Debug)]
pub struct ChannelGain {
    pub gain_db: f32,
    pub gain_linear: f32,
}

impl DynamicsProcessor {
    pub fn new(mode: GainMode, sample_rate: f32) -> Self {
        Self {
            computer: GainComputer::new(mode, -18.0, 2.0, 6.0),
            makeup: MakeupGain {
                manual_db: 0.0,
                auto: false,
            },
            stereo_link: 1.0,
            detector_l: LevelDetector::new(DetectorMode::Peak, sample_rate),
            detector_r: LevelDetector::new(DetectorMode::Peak, sample_rate),
            envelope_l: EnvelopeFollower::new(0.01, 0.1, sample_rate),
            envelope_r: EnvelopeFollower::new(0.01, 0.1, sample_rate),
            sidechain_filter_l: SidechainFilter::new(),
            sidechain_filter_r: SidechainFilter::new(),
        }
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
    }

    pub fn reset(&mut self) {
        self.detector_l.reset();
        self.detector_r.reset();
        self.envelope_l.reset();
        self.envelope_r.reset();
        self.sidechain_filter_l.reset();
        self.sidechain_filter_r.reset();
    }

    /// Processes one stereo sample pair of *detector* input (the main
    /// signal, or an external sidechain's — whichever `SidechainInput`
    /// says to use, resolved by the caller before this call) and
    /// returns each channel's own smoothed gain reduction. Doesn't
    /// touch the actual audio being processed at all — a caller applies
    /// `ChannelGain::gain_linear * (10f32.powf(makeup_db/20.0))` to its
    /// own (possibly *different*, e.g. lookahead-delayed) audio signal
    /// itself.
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
        let target_l = self.computer.gain_db(linear_to_db(linked_l));
        let target_r = self.computer.gain_db(linear_to_db(linked_r));
        let smoothed_l = self.envelope_l.process(target_l);
        let smoothed_r = self.envelope_r.process(target_r);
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

    /// Sidechain filtering, per-channel detection, and stereo linking —
    /// everything `process_stereo` does *except* the final gain-computer
    /// lookup and envelope smoothing — exposed separately for a caller
    /// (the Gate's own hysteresis/hold state machine,
    /// `plugins/slimphony_gate`) that needs to decide its own target
    /// gain from the detected level before driving the envelope
    /// follower itself via [`Self::drive_envelope_stereo`], rather than
    /// always trusting `self.computer`'s own curve directly the way
    /// `process_stereo` does.
    pub fn detect_stereo_db(&mut self, detector_l: f32, detector_r: f32) -> (f32, f32) {
        let filtered_l = self.sidechain_filter_l.process(detector_l);
        let filtered_r = self.sidechain_filter_r.process(detector_r);
        let level_l = self.detector_l.process(filtered_l);
        let level_r = self.detector_r.process(filtered_r);
        let (linked_l, linked_r) = link_levels(level_l, level_r, self.stereo_link);
        (linear_to_db(linked_l), linear_to_db(linked_r))
    }

    /// Smooths caller-supplied target gains (dB) through this
    /// processor's own envelope followers — the second half of
    /// [`Self::detect_stereo_db`]'s split of `process_stereo`, for a
    /// caller with its own, non-default way of turning a detected level
    /// into a target gain.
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

/// Delays audio by a fixed integer sample count so a gain decision made
/// from the *undelayed* detector signal can be applied before the
/// corresponding audio actually arrives at the output — `plans/
/// O.Dynamics.md` sections 3 and 5's own "Lookahead" notes (the Gate
/// and the Limiter both need this, hence living here rather than in
/// either plugin). One instance per channel: a caller feeds the
/// detector from the *undelayed* signal and reads the actual output
/// audio through this buffer's own `process`, so the gain reduction and
/// the transient it reacts to land on the same output sample once
/// `delay_samples` of lookahead has elapsed. Built on `delay_line::
/// DelayLine` (shared with `plugins/slimphony_delay`/`_reverb`) rather
/// than a second hand-rolled circular buffer.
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

    /// Writes `sample` into the line and returns the sample from
    /// `delay_samples` ago (`0` returns `sample` itself, this call's own
    /// write, not a stale slot — `DelayLine::read`'s own write-then-
    /// read convention needs a `+1` offset to land there, folded in
    /// here so this type's own `delay_samples` means exactly what it
    /// says) — call exactly once per sample, in order.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.line.write(sample);
        self.line.read(self.delay_samples as f32 + 1.0)
    }
}

/// A 4-sample sliding window, implementing `resampling::PlaybackSource`
/// purely so [`TruePeakDetector`] can hand it to `resampling::
/// cubic_interpolate` — the small, self-contained plumbing needed to
/// reuse that kernel for a purpose (estimating a signal's value
/// *between* sample points) it wasn't originally written for (pitched
/// sample playback), rather than a second, hand-derived interpolator.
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

/// True Peak / Inter-Sample Peak (ISP) estimation — `plans/
/// O.Dynamics.md` section 5's own "a signal that looks safely under
/// 0dBFS at the sample points can still overshoot between them" finding
/// (ITU-R BS.1770's own standard measurement approach). Reuses
/// `resampling::cubic_interpolate` (the same kernel the Sampler plugin
/// uses for pitched playback) to reconstruct 3 evenly-spaced points
/// between each pair of real samples — a 4x oversampled peak estimate,
/// cheap enough to run on every sample rather than needing a real
/// polyphase oversampling filter bank.
///
/// Introduces a fixed one-sample *detection* delay (never applied to
/// the actual audio, only to how far behind `process`'s own peak
/// estimate trails the newest sample fed in) — cubic interpolation
/// needs one sample of "future" context past the segment being
/// estimated, and delaying the detector by one sample is what supplies
/// it causally.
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

    /// Feeds one new sample in, returns the estimated true-peak
    /// magnitude (`>= 0`) covering the segment one sample behind the
    /// newest input — see this struct's own doc comment for why.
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

/// `-inf` (represented as a large-but-finite negative, never actual
/// `f32::NEG_INFINITY`, so downstream arithmetic — e.g. a knee
/// computation squaring a distance from threshold — never produces
/// `NaN` from `inf - inf` or `inf * 0`) for `linear <= 0`.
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
        // Evaluated *at* each boundary exactly — see the analogous
        // `expand_soft_knee_is_continuous_at_both_edges` test's own
        // comment for why a finite-difference straddle isn't robust
        // across a wide `ratio` range.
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
        // Far enough from threshold that the knee region (±5dB) can't
        // matter, soft-knee and hard-knee curves must produce the exact
        // same gain reduction for the same input.
        let hard = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        let soft = GainComputer::new(GainMode::Compress, -20.0, 4.0, 10.0);
        assert!((hard.gain_db(0.0) - soft.gain_db(0.0)).abs() < 1e-3);
        assert!((hard.gain_db(-40.0) - soft.gain_db(-40.0)).abs() < 1e-3);
    }

    #[test]
    fn expand_hard_knee_matches_hand_calculation() {
        // threshold -30dB, expansion ratio 4:1, hard knee. 5dB under
        // threshold -> 20dB under threshold in the output -> 15dB of
        // gain reduction (a real gate-strength expansion).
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
        // Evaluated *at* each boundary exactly (not a finite-difference
        // straddle) — the curve's own slope right at the boundary grows
        // with `ratio` on the full-expansion side, which would make a
        // fixed-epsilon finite-difference check see an apparently
        // bigger "jump" at higher ratios even with zero actual
        // discontinuity; evaluating both branches' formulas at the same
        // exact `x` sidesteps that entirely.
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
        // A short attack, long release: dropping to -20dB should get
        // most of the way there almost immediately; recovering back to
        // 0dB should still be far from it after the same block size.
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
        // Same regression shape as `biquad`'s own `denormal_filter_
        // state_settles_to_exact_zero_on_silence` — a single loud
        // sample, then silence, should decay `rms_state` to exact
        // `0.0` rather than leaving it as a lingering denormal (see
        // `plans/U.ThreadingAudioFindings.md` finding 2). A short
        // (1ms) window rather than a real plugin's own typical 10ms+:
        // its coefficient decays close enough to 1.0 per-sample that
        // reaching the denormal floor (1e-15) from a real plugin's
        // window would take several *million* silent samples —
        // correct, but far too slow to actually exercise in a unit
        // test. 1ms's own coefficient (~0.979/sample) reaches it in
        // ~1700 samples; 10,000 leaves ample headroom.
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

    // --- MakeupGain -------------------------------------------------------

    #[test]
    fn makeup_gain_manual_mode_returns_the_manual_value_verbatim() {
        let m = MakeupGain {
            manual_db: 6.0,
            auto: false,
        };
        let c = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        assert_eq!(m.resolve_db(&c), 6.0);
    }

    #[test]
    fn makeup_gain_auto_mode_is_half_the_reduction_at_0dbfs() {
        let m = MakeupGain {
            manual_db: 0.0,
            auto: true,
        };
        let c = GainComputer::new(GainMode::Compress, -20.0, 4.0, 0.0);
        // gain_db(0.0) for this curve is -15.0 (see the hard-knee test
        // above) -> auto makeup should be +7.5dB.
        assert!(
            (m.resolve_db(&c) - 7.5).abs() < 1e-4,
            "got {}",
            m.resolve_db(&c)
        );
    }

    #[test]
    fn makeup_gain_auto_mode_is_zero_for_expand() {
        let m = MakeupGain {
            manual_db: 0.0,
            auto: true,
        };
        let e = GainComputer::new(GainMode::Expand, -30.0, 4.0, 0.0);
        assert_eq!(m.resolve_db(&e), 0.0);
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
        // First 4 outputs are the (zero-initialized) buffer's own
        // pre-fill; sample 4 onward should be `input` shifted right by
        // exactly 4.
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
        // Two samples straddling a peak that lands *between* them: at
        // exactly the sample points the signal reads 0.5 and 0.5, but a
        // smooth curve connecting them (with reasonable neighbors either
        // side) bulges well above that in between.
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
}
