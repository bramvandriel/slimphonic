//! The bundled Compressor, a CLAP effect built directly on
//! `dynamics_core::DynamicsProcessor::process_stereo`: detect, curve,
//! smooth, calculated makeup, mix, output gain. Implements `clap.state`,
//! `clap.latency`, `com.slimphonic.dynamics.meter` and
//! `clap.mini-curve-display/3` (its transfer curve, `mini_curve.rs`). The
//! external-sidechain port is declared and handled honestly.
//!
//! Made to just work: Amount steepens the curve's straight part, a line
//! pivoting on the Threshold, and Knee rounds the corner there, Knee dB
//! wide and centred on it, so the line above the knee (and the output at
//! 0 dB in) depends only on Threshold and Amount. Release is
//! program-dependent (a slow follower beside the knob's one,
//! `ProgramDependentEnvelope`). The makeup is always on and calculated from
//! the Threshold, Amount and Knee alone (`makeup_db`: the curve's
//! reduction at `MAKEUP_REFERENCE_DB`, off with the Sidechain, so ducking
//! gets quieter), so the same settings give the same loudness whatever
//! the material; the Output knob trims the whole result. Stereo is fully linked and the RMS detector's window fixed.
//!
//! The hidden "Sidechain" param is not the user's: the host sets it to
//! follow its sidechain-source dropdown (Slimphonic's
//! `effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`), since the host fills the
//! sidechain port with silence when no source is chosen and the plugin
//! could not tell the two apart.
//!
//! The audio, dry and wet alike, always runs `LOOKAHEAD_SECS` behind,
//! reported through a constant `clap.latency`. For the first moments of
//! signal after a reset or a silence the detector reads the input that
//! full 10 ms ahead and the attack runs fast (`fast_start_for`, set
//! through `DynamicsProcessor::set_fast_start`): with the RMS detector's
//! bias-corrected start, the reduction is in place when the first
//! transient reaches the output instead of building up over it. Then the
//! detector's own delay grows, one sample every `DETECTOR_DELAY_STEP`
//! samples, until it reads only `SETTLED_DETECTOR_LOOKAHEAD_SECS` ahead,
//! so a slow attack lets a transient through again. A silence (the RMS
//! detector's) restarts the gain and the detector's lookahead. A reset
//! (Stop, a fresh Play) restarts those too, so every Play sounds the
//! same.
//!
//! Rebuild after editing: `scripts/ritual.sh rebuild-clap compressor`.
//!
//! Every parameter is a plain atomic read fresh each block; main-thread
//! callbacks (`state_load`, `params.*`) touch only atomics (see `Shared`).

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, parse_leading_number, returns_true,
    write_c_string, Instance, LatencyCell, ParamSpec, PluginInfo, PluginLatency, PluginParams,
    SegmentWalker,
};
use dynamics_core::{
    amount_to_ratio, level_db, ChannelGain, DetectorMode, DynamicsProcessor, GainComputer,
    GainMode, LookaheadBuffer,
};
use std::ffi::{c_char, c_void, CStr};

mod mini_curve;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters

const PARAM_THRESHOLD: u32 = 0;
const PARAM_AMOUNT: u32 = 1;
const PARAM_KNEE: u32 = 2;
const PARAM_ATTACK: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_MIX: u32 = 5;
const PARAM_IGNORE_BASS: u32 = 6;
const PARAM_BASS_FREQ: u32 = 7;
const PARAM_SIDECHAIN: u32 = 8;
const PARAM_OUTPUT: u32 = 9;
const PARAM_COUNT: u32 = 10;

/// The external-sidechain switch's name; hidden and not automatable, the
/// host sets it from its sidechain-source choice (see the module doc).
const SIDECHAIN_NAME: &str = "Sidechain";
/// The sidechain high-pass switch's name.
const IGNORE_BASS_NAME: &str = "Ignore Bass";

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Threshold", -60.0, 0.0, -20.0),
    ParamSpec::new("Amount", 0.0, 100.0, 50.0),
    ParamSpec::new("Knee", 0.0, 24.0, 12.0),
    ParamSpec::new("Attack", 0.1, 100.0, 10.0),
    ParamSpec::new("Release", 20.0, 2000.0, 150.0),
    ParamSpec::new("Mix", 0.0, 100.0, 100.0),
    ParamSpec::new(IGNORE_BASS_NAME, 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Bass Freq", 40.0, 400.0, 120.0),
    ParamSpec::new(SIDECHAIN_NAME, 0.0, 1.0, 0.0)
        .with_flags(CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_HIDDEN),
    ParamSpec::new("Output", -24.0, 24.0, 0.0),
];

/// How far the audio always runs behind the input: as long as the default
/// Attack, so a first transient's reduction is in place when it arrives.
const LOOKAHEAD_SECS: f32 = 0.010;
/// The longest lookahead in samples, at 384 kHz.
const MAX_LOOKAHEAD_SAMPLES: u32 = 3840;
/// How far ahead of the audio the detector reads once the fast start is
/// over: enough to catch a sample's worth of overshoot, short enough that
/// a slow attack keeps the punch.
const SETTLED_DETECTOR_LOOKAHEAD_SECS: f32 = 0.001;
/// The detector's delay grows by one sample every this many samples:
/// its input slows to half speed for the move rather than standing still.
const DETECTOR_DELAY_STEP: u32 = 2;
/// The RMS detector's window.
const RMS_WINDOW_MS: f32 = 5.0;

/// How long the fast start runs (seconds of signal after a reset or a
/// silence): the detector reads the full lookahead ahead meanwhile.
const FAST_START_SECS: f32 = 0.010;
/// The slowest attack the fast start runs at.
const FAST_START_MAX_ATTACK_SECS: f32 = 0.003;

/// The fast start for `attack_secs`, as (seconds, attack divisor): for
/// the first `FAST_START_SECS` the attack is at most
/// `FAST_START_MAX_ATTACK_SECS` (a faster knob is left alone). The
/// gentlest law that keeps a 0 dBFS 1 kHz sine and the drum loops at most
/// +1 dB over settled in every 10 ms of their first 50 ms, across the
/// Attack range at Amount 50 and 100 % (`start_tests::fast_start_sweep`).
/// The makeup is constant, so nothing softens the start: the reduction must
/// already be in place, which takes this harder law.
fn fast_start_for(attack_secs: f32) -> (f32, f32) {
    #[cfg(test)]
    if let Some(forced) = test_util::FAST_START_OVERRIDE.with(|c| c.get()) {
        return forced;
    }
    (
        FAST_START_SECS,
        (attack_secs / FAST_START_MAX_ATTACK_SECS).max(1.0),
    )
}

/// The one tunable of the makeup: the input level (dBFS, RMS) at which
/// the makeup cancels the curve's reduction, i.e. where the output stands
/// as loud as the input. A typical mixed program sits around here, so
/// the settings keep a typical program's loudness; a quieter signal comes
/// out a little louder than it went in, a louder one quieter.
const MAKEUP_REFERENCE_DB: f32 = -12.0;
/// The most the makeup may lift the output.
const MAKEUP_MAX_DB: f32 = 18.0;
/// How long a changed makeup or Output gain takes to arrive: short
/// enough to feel immediate, long enough not to zipper.
const GAIN_RAMP_SECS: f32 = 0.010;
/// Mix glides so a move or automation step doesn't click.
const MIX_SMOOTH_MS: f32 = 10.0;

/// The makeup (dB) the Threshold, Amount and Knee give: the larger of the
/// static curve's reduction at [`MAKEUP_REFERENCE_DB`] and half its
/// reduction at full scale, within `0..=MAKEUP_MAX_DB`. The first keeps a
/// typical program's level; the second follows the loud parts, which a
/// high Amount caps hardest: with the Threshold at or above the reference
/// level the first is 0 whatever the Amount, and the program still lost
/// its peaks (Bram, 2026-10-30). A pure function of the three, so the
/// same settings always lift the same.
fn makeup_db(threshold_db: f32, amount_percent: f32, knee_db: f32) -> f32 {
    let curve = transfer_curve(threshold_db, amount_percent, knee_db);
    let at_reference = -curve.gain_db(MAKEUP_REFERENCE_DB);
    let at_full_scale = -curve.gain_db(0.0) / 2.0;
    at_reference.max(at_full_scale).clamp(0.0, MAKEUP_MAX_DB)
}

/// A linear gain that walks to its target in `GAIN_RAMP_SECS`, one equal
/// step a sample, and sits exactly on it after (a gain of 1 is a
/// bit-exact pass). Before the first sample after a reset a new target is
/// taken at once: a state loaded into a fresh instance starts at its
/// settings instead of ramping up to them.
#[derive(Clone, Copy)]
struct GainRamp {
    current: f32,
    target: f32,
    step: f32,
    steps_left: u32,
    ramp_samples: u32,
    started: bool,
}

impl GainRamp {
    fn new(sample_rate: f32) -> Self {
        Self {
            current: 1.0,
            target: 1.0,
            step: 0.0,
            steps_left: 0,
            ramp_samples: ((GAIN_RAMP_SECS * sample_rate).round() as u32).max(1),
            started: false,
        }
    }

    fn set_target(&mut self, target: f32) {
        if target == self.target {
            return;
        }
        self.target = target;
        if self.started {
            self.steps_left = self.ramp_samples;
            self.step = (target - self.current) / self.ramp_samples as f32;
        } else {
            self.current = target;
        }
    }

    /// Back to before the first sample: sits on the target.
    fn reset(&mut self) {
        self.current = self.target;
        self.steps_left = 0;
        self.started = false;
    }

    fn next(&mut self) -> f32 {
        self.started = true;
        if self.steps_left > 0 {
            self.steps_left -= 1;
            self.current = if self.steps_left == 0 {
                self.target
            } else {
                self.current + self.step
            };
        }
        self.current
    }
}

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The average (L/R) reduction the previous block settled at, read by
    /// the meter (main thread) and the sleep decision.
    last_gain_reduction_db: AtomicF32,
    /// The previous block's highest linked detector level (dB) and its
    /// last makeup (dB), for the panel's level dot and makeup readout.
    last_input_level_db: AtomicF32,
    last_makeup_db: AtomicF32,
    /// The latency, published by `activate` for `latency.get` (main
    /// thread); constant per sample rate.
    latency: LatencyCell,
    /// The mini curve's host bookkeeping (`mini_curve.rs`).
    curve: clap_plugin_support::MiniCurveHost,
}

fn is_on(value: f64) -> bool {
    value >= 0.5
}

/// The centred-knee curve the Threshold, Amount and Knee values make, as
/// `process` and the mini curve both use it.
fn transfer_curve(threshold_db: f32, amount_percent: f32, knee_db: f32) -> GainComputer {
    GainComputer::new(
        GainMode::Compress,
        threshold_db,
        amount_to_ratio(amount_percent / 100.0),
        knee_db,
    )
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_THRESHOLD => format!("{value:+.1} dB"),
            PARAM_AMOUNT => {
                let ratio = amount_to_ratio(value as f32 / 100.0);
                format!("{value:.0} % ~{ratio:.1}:1")
            }
            PARAM_KNEE => format!("{value:.1} dB"),
            PARAM_ATTACK | PARAM_RELEASE => format!("{value:.1} ms"),
            PARAM_MIX => format!("{value:.0}%"),
            PARAM_OUTPUT => format!("{value:+.1} dB"),
            PARAM_BASS_FREQ => format!("{value:.0} Hz"),
            PARAM_SIDECHAIN | PARAM_IGNORE_BASS => {
                if is_on(value) { "On" } else { "Off" }.to_string()
            }
            _ => return None,
        })
    }

    /// The switches also take their names back (any case); everything
    /// else reads its leading number.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        let text = text.trim();
        let named = |names: &[&str]| {
            names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(text))
                .map(|i| i as f64)
        };
        match id {
            PARAM_SIDECHAIN | PARAM_IGNORE_BASS => named(&["Off", "On"]),
            _ => None,
        }
        .or_else(|| parse_leading_number(text))
    }
}

/// One output frame from [`AudioState::frame`].
struct Frame {
    out: (f32, f32),
    /// The L/R average reduction (dB, `<= 0`).
    gain_reduction_db: f32,
    /// The makeup applied (linear gain).
    makeup: f32,
    /// The louder channel's linked detector level (dB) this frame.
    input_level_db: f32,
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    processor: DynamicsProcessor,
    makeup: GainRamp,
    output: GainRamp,
    mix: OnePoleSmoother,
    /// The audio's fixed delay, dry and wet alike.
    audio_l: LookaheadBuffer,
    audio_r: LookaheadBuffer,
    /// The detector input's own delay, 0 during the fast start, then
    /// growing to `settled_detector_delay`.
    detector_l: LookaheadBuffer,
    detector_r: LookaheadBuffer,
    detector_delay: u32,
    settled_detector_delay: u32,
    /// Counts samples between the detector delay's steps.
    detector_step_phase: u32,
    fast_start_samples: u32,
    /// The detector high-pass's frequency (`None`: Ignore Bass off), so
    /// a change sets it only once.
    applied_high_pass: Option<Option<f32>>,
    /// This block's own `(time, param_id, value)` events, bucketed once
    /// up front -- persisted and `clear()`-ed (never reallocated) each
    /// `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    fn new(sample_rate: f32) -> Self {
        let mut processor = DynamicsProcessor::new(GainMode::Compress, sample_rate);
        processor.set_detector_mode(
            DetectorMode::Rms {
                window_ms: RMS_WINDOW_MS,
            },
            sample_rate,
        );
        processor.stereo_link = 1.0;
        processor.set_program_dependent_release(true);
        let audio_delay =
            ((LOOKAHEAD_SECS * sample_rate).round() as u32).min(MAX_LOOKAHEAD_SAMPLES);
        let settled_lookahead = (SETTLED_DETECTOR_LOOKAHEAD_SECS * sample_rate).round() as u32;
        let mut audio_l = LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES);
        audio_l.set_delay_samples(audio_delay);
        let mut audio_r = LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES);
        audio_r.set_delay_samples(audio_delay);
        Self {
            sample_rate,
            processor,
            makeup: GainRamp::new(sample_rate),
            output: GainRamp::new(sample_rate),
            mix: OnePoleSmoother::new(1.0, MIX_SMOOTH_MS, sample_rate),
            audio_l,
            audio_r,
            detector_l: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            detector_r: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            detector_delay: 0,
            settled_detector_delay: audio_delay.saturating_sub(settled_lookahead),
            detector_step_phase: 0,
            fast_start_samples: 0,
            applied_high_pass: Some(None),
            events: clap_plugin_support::ParamEvents::new(),
        }
    }

    /// Applies `params` (indices into this block's events) to the atomics,
    /// then re-derives. Returns whether one of them moved the curve.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) -> bool {
        let mut curve_moved = false;
        for &(_, id, value) in &self.events[params] {
            shared.set_value(id, value);
            curve_moved |= mini_curve::moves_curve(id);
        }
        self.apply_derived_state(shared);
        curve_moved
    }

    /// Recomputes every derived value from the atomics.
    fn apply_derived_state(&mut self, shared: &Shared) {
        let param = |id: u32| shared.params[id as usize].get();
        let sr = self.sample_rate;
        self.processor.computer = transfer_curve(
            param(PARAM_THRESHOLD),
            param(PARAM_AMOUNT),
            param(PARAM_KNEE),
        );
        // No makeup with the external sidechain: ducking must get quieter.
        let makeup = if is_on(param(PARAM_SIDECHAIN) as f64) {
            0.0
        } else {
            makeup_db(
                param(PARAM_THRESHOLD),
                param(PARAM_AMOUNT),
                param(PARAM_KNEE),
            )
        };
        self.makeup.set_target(decibel::db_to_gain(makeup));
        self.output
            .set_target(decibel::db_to_gain(param(PARAM_OUTPUT)));
        let mix = param(PARAM_MIX) / 100.0;
        self.mix.follow(mix);

        let attack_secs = param(PARAM_ATTACK) / 1000.0;
        self.processor
            .set_envelope_times(attack_secs, param(PARAM_RELEASE) / 1000.0, sr);
        let (fast_secs, divisor) = fast_start_for(attack_secs);
        self.processor.set_fast_start(fast_secs, divisor, sr);
        self.fast_start_samples = (fast_secs.max(0.0) * sr).round() as u32;

        // Whichever signal drives the detector, main or sidechain.
        let high_pass = is_on(param(PARAM_IGNORE_BASS) as f64).then(|| param(PARAM_BASS_FREQ));
        if self.applied_high_pass != Some(high_pass) {
            self.applied_high_pass = Some(high_pass);
            self.processor
                .sidechain_filter_l
                .set_high_pass(high_pass, sr);
            self.processor
                .sidechain_filter_r
                .set_high_pass(high_pass, sr);
        }
    }

    fn latency_samples(&self) -> u32 {
        self.audio_l.delay_samples()
    }

    fn set_detector_delay(&mut self, samples: u32) {
        self.detector_delay = samples;
        self.detector_l.set_delay_samples(samples);
        self.detector_r.set_delay_samples(samples);
    }

    /// One frame: the gains for this frame's detector input, then the
    /// detector's lookahead moved on. A silence (the detector starting
    /// over) is a reset for the gain and the lookahead.
    fn detect(&mut self, detector_l: f32, detector_r: f32) -> (ChannelGain, ChannelGain) {
        let in_l = self.detector_l.process(detector_l);
        let in_r = self.detector_r.process(detector_r);
        let (gain_l, gain_r) = self.processor.process_stereo(in_l, in_r);
        let signal_samples = self.processor.signal_samples();
        if signal_samples <= 1 {
            self.processor.reset_envelopes();
            self.detector_step_phase = 0;
            if self.detector_delay != 0 {
                self.set_detector_delay(0);
            }
        } else if signal_samples >= self.fast_start_samples
            && self.detector_delay < self.settled_detector_delay
        {
            self.detector_step_phase += 1;
            if self.detector_step_phase >= DETECTOR_DELAY_STEP {
                self.detector_step_phase = 0;
                self.set_detector_delay(self.detector_delay + 1);
            }
        }
        (gain_l, gain_r)
    }

    /// One frame of audio: `main` in (delayed for the output), `detector`
    /// (the main input or the sidechain) into the detector.
    fn frame(&mut self, main: (f32, f32), detector: (f32, f32)) -> Frame {
        let (gain_l, gain_r) = self.detect(detector.0, detector.1);
        // Dry and wet both delayed, so Mix blends them in phase.
        let dry_l = self.audio_l.process(main.0);
        let dry_r = self.audio_r.process(main.1);
        let wet_l = dry_l * gain_l.gain_linear;
        let wet_r = dry_r * gain_r.gain_linear;
        let gain_reduction_db = (gain_l.gain_db + gain_r.gain_db) * 0.5;
        let makeup = self.makeup.next();
        let output = self.output.next();
        let mix = self.mix.tick();
        Frame {
            out: (
                (dry_l * (1.0 - mix) + wet_l * makeup * mix) * output,
                (dry_r * (1.0 - mix) + wet_r * makeup * mix) * output,
            ),
            gain_reduction_db,
            makeup,
            input_level_db: self.processor.linked_level_db(),
        }
    }

    fn reset(&mut self) {
        self.processor.reset();
        self.makeup.reset();
        self.output.reset();
        self.mix.rearm();
        self.audio_l.reset();
        self.audio_r.reset();
        self.detector_l.reset();
        self.detector_r.reset();
        self.detector_step_phase = 0;
        self.set_detector_delay(0);
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
    Instance::new(
        host,
        Shared {
            params,
            last_gain_reduction_db: AtomicF32::new(0.0),
            last_input_level_db: AtomicF32::new(f32::NEG_INFINITY),
            last_makeup_db: AtomicF32::new(0.0),
            latency: LatencyCell::new(0),
            curve: clap_plugin_support::MiniCurveHost::new(),
        },
        AudioState::new(48_000.0),
    )
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let events = std::mem::take(&mut inst.events);
        *inst = AudioState::new(sample_rate.max(1.0) as f32);
        inst.events = events;
        inst.applied_high_pass = None;
        inst.apply_derived_state(shared);
        inst.reset();
        shared.latency.set(inst.latency_samples());
        true
    })
}
unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).reset();
    })
}

/// How close to its rest the gain must be before `process` lets the host
/// sleep the plugin (`CLAP_PROCESS_CONTINUE_IF_NOT_QUIET`).
const GAIN_AT_REST_DB: f32 = 0.01;

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.clear();
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        let silent = proc.audio_outputs_count == 0
            || frame_count == 0
            || (*proc.audio_outputs).channel_count < 2
            || (*proc.audio_outputs).data32.is_null();
        if silent {
            // No audio to render: every event still lands in the atomics, and the
            // state is re-derived (`state_load`/`flush` only write the atomics).
            let moved = inst.apply_params(shared, 0..inst.events.len());
            if moved {
                mini_curve::note_changed(plugin);
            }
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            out_l.fill(0.0);
            out_r.fill(0.0);
            if inst.apply_params(shared, 0..inst.events.len()) {
                mini_curve::note_changed(plugin);
            }
            return CLAP_PROCESS_CONTINUE;
        }
        let main_in = &*proc.audio_inputs;
        let main_l = std::slice::from_raw_parts(*main_in.data32, frame_count);
        let main_r = if main_in.channel_count >= 2 {
            std::slice::from_raw_parts(*main_in.data32.add(1), frame_count)
        } else {
            main_l
        };

        let sidechain: Option<(&[f32], &[f32])> = if proc.audio_inputs_count >= 2 {
            let sc_in = &*proc.audio_inputs.add(1);
            if sc_in.data32.is_null() {
                None
            } else {
                let sc_l = std::slice::from_raw_parts(*sc_in.data32, frame_count);
                let sc_r = if sc_in.channel_count >= 2 {
                    std::slice::from_raw_parts(*sc_in.data32.add(1), frame_count)
                } else {
                    sc_l
                };
                Some((sc_l, sc_r))
            }
        } else {
            None
        };

        let mut walk = SegmentWalker::new(frame_count);
        let mut curve_moved = false;
        let mut gain_reduction_db = 0.0;
        let mut input_level_db = f32::NEG_INFINITY;
        let mut makeup = 1.0;
        while let Some(segment) = walk.next(&inst.events) {
            curve_moved |= inst.apply_params(shared, segment.params);
            // The Sidechain param can change mid-block like any other.
            let (detector_l, detector_r) =
                if is_on(shared.params[PARAM_SIDECHAIN as usize].get() as f64) {
                    sidechain.unwrap_or((main_l, main_r))
                } else {
                    (main_l, main_r)
                };
            for i in segment.frames {
                let frame = inst.frame((main_l[i], main_r[i]), (detector_l[i], detector_r[i]));
                (out_l[i], out_r[i]) = frame.out;
                gain_reduction_db = frame.gain_reduction_db;
                input_level_db = input_level_db.max(frame.input_level_db);
                makeup = frame.makeup;
            }
        }
        if curve_moved {
            mini_curve::note_changed(plugin);
        }
        shared.last_gain_reduction_db.set(gain_reduction_db);
        shared.last_input_level_db.set(input_level_db);
        shared.last_makeup_db.set(level_db(makeup));

        // Once the gain is back at rest (no reduction), quiet in and out is
        // all the host needs to stop calling; asleep mid-release, it would
        // wake to a stale gain reduction.
        if gain_reduction_db.abs() <= GAIN_AT_REST_DB {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x434d_5052; // "CMPR"
const STATE_VERSION: u32 = 5;

/// The generic f64 state, with `load` also marking the curve (a state
/// loaded into a bypassed slot).
static STATE_EXT: ClapPluginState = ClapPluginState {
    load: state_load,
    ..Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>()
};

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let loaded = (Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>().load)(plugin, stream);
    if loaded {
        clap_abi::ffi_guard((), || mini_curve::note_changed(plugin));
    }
    loaded
}

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// com.slimphonic.dynamics.meter: reports `last_gain_reduction_db`,
// `last_input_level_db` and `last_makeup_db`

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        *out = ClapDynamicsMeter {
            gain_reduction_db: shared.last_gain_reduction_db.get(),
            input_level_db: shared.last_input_level_db.get(),
            makeup_db: shared.last_makeup_db.get(),
        };
        true
    })
}

static DYNAMICS_METER_EXT: ClapPluginDynamicsMeter = ClapPluginDynamicsMeter {
    get: dynamics_meter_get,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_DYNAMICS_METER, ext(&DYNAMICS_METER_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (
                CLAP_EXT_MINI_CURVE_DISPLAY,
                ext(clap_plugin_support::mini_curve_ext::<mini_curve::Curve>()),
            ),
        ],
    )
}

// clap.audio-ports: one main stereo pair plus an optional sidechain

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || if is_input { 2 } else { 1 })
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        if !is_input {
            if index != 0 {
                return false;
            }
            info.id = 0;
            write_c_string(&mut info.name, "Output");
            info.flags = CLAP_AUDIO_PORT_IS_MAIN;
            info.channel_count = 2;
            info.port_type = c"stereo".as_ptr();
            info.in_place_pair = u32::MAX;
            return true;
        }
        match index {
            0 => {
                info.id = 0;
                write_c_string(&mut info.name, "Input");
                info.flags = CLAP_AUDIO_PORT_IS_MAIN;
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = u32::MAX;
                true
            }
            1 => {
                info.id = 1;
                write_c_string(&mut info.name, "Sidechain");
                info.flags = 0;
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = u32::MAX;
                true
            }
            _ => false,
        }
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

/// The generic `clap.params`, with `flush` also marking the curve: a
/// bypassed slot gets its param changes through `flush` alone.
static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    flush: params_flush,
    ..Plugin::params_ext()
};

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
) {
    (Plugin::params_ext().flush)(plugin, in_events, out_events);
    clap_abi::ffi_guard((), || {
        let moved = param_values(in_events).any(|(_, id, _)| mini_curve::moves_curve(id));
        if moved {
            mini_curve::note_changed(plugin);
        }
    })
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.compressor";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Compressor",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description:
        c"A feedforward compressor with a soft knee, program-dependent release, calculated makeup, parallel mix and an output gain",
    features: &[c"audio-effect", c"compressor"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        mini_curve::init(plugin);
        true
    })
}

unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || mini_curve::on_main_thread(plugin))
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with every
    /// param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, false);
    }

    /// A param step at frame N takes effect at frame N, not at frame 0.
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        let input: Vec<f32> = (0..1024u32)
            .map(|i| (((i * 7919) % 211) as f32 / 211.0 - 0.5) * 0.8)
            .collect();
        clap_test_host::assert_param_step_lands_on_its_frame(
            || clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID),
            super::PARAM_OUTPUT,
            12.0,
            &input,
        );
    }

    /// A block of 5000 param events (past `PARAM_EVENT_CAPACITY`) allocates nothing:
    /// the list was built with its capacity and the rest is dropped.
    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            5000,
        );
    }
}

#[cfg(test)]
mod thread_safety_tests {
    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }
}

#[cfg(test)]
mod test_util;

#[cfg(test)]
mod start_tests;

#[cfg(test)]
mod level_tests;

#[cfg(test)]
mod meter_tests;

#[cfg(test)]
mod makeup_tests;
