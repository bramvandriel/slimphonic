//! The bundled Gate/Expander, a CLAP effect built on
//! `crates/dynamics_core` plus one Gate-specific piece,
//! [`HysteresisGate`]. Implements `clap.state` (params only) and
//! `com.slimphonic.dynamics.meter`, which drives `ui/gate_ui.rs`. The
//! external-sidechain port is declared and handled honestly when
//! unconnected (falls back to the main input).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap gate
//!
//! Every parameter is a plain atomic read fresh each block; nothing
//! allocates on the audio thread. Main-thread callbacks (`state_load`,
//! `params.*`, `latency.get`) touch only atomics (see `Shared`).

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, write_c_string, Instance, ParamSpec, PluginInfo, PluginParams,
};
use dynamics_core::{
    DetectorMode, DynamicsProcessor, GainComputer, GainMode, LookaheadBuffer, GATE_HYSTERESIS_DB,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// The Gate-specific hysteresis/hold state machine

/// Decides per sample whether this channel is open (target gain 0dB) or
/// closed (the expansion curve, clamped to `-range_db`), feeding that to
/// the envelope follower. A continuous curve alone chatters at the
/// threshold: a signal hovering there produces a rapidly oscillating
/// target. Hysteresis keeps it open until the level drops
/// `GATE_HYSTERESIS_DB` further; hold extends "open" a fixed time after
/// that, so a decaying tail doesn't chatter either.
struct HysteresisGate {
    open: bool,
    hold_remaining_samples: u32,
}

impl HysteresisGate {
    fn new() -> Self {
        Self {
            open: true,
            hold_remaining_samples: 0,
        }
    }

    fn reset(&mut self) {
        self.open = true;
        self.hold_remaining_samples = 0;
    }

    /// The target gain (dB) to feed the envelope follower this sample.
    fn target_gain_db(
        &mut self,
        level_db: f32,
        threshold_db: f32,
        hold_samples: u32,
        range_db: f32,
        curve: &GainComputer,
    ) -> f32 {
        if level_db > threshold_db {
            self.open = true;
            self.hold_remaining_samples = hold_samples;
        } else if level_db < threshold_db - GATE_HYSTERESIS_DB {
            self.open = false;
        }
        if self.hold_remaining_samples > 0 {
            self.hold_remaining_samples -= 1;
            return 0.0;
        }
        if self.open {
            0.0
        } else {
            curve.gain_db(level_db).max(-range_db)
        }
    }
}

// Parameters

const PARAM_THRESHOLD: u32 = 0;
const PARAM_RANGE: u32 = 1;
const PARAM_ATTACK: u32 = 2;
const PARAM_HOLD: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_RATIO: u32 = 5;
const PARAM_KNEE: u32 = 6;
const PARAM_SIDECHAIN_HP: u32 = 7;
const PARAM_SIDECHAIN_LP: u32 = 8;
const PARAM_SIDECHAIN: u32 = 9;
const PARAM_MIX: u32 = 10;
const PARAM_COUNT: u32 = 11;

/// The external-sidechain switch's name; hidden and not automatable, the
/// host sets it from its sidechain-source choice
/// (`effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`), as for the Compressor.
const SIDECHAIN_NAME: &str = "Sidechain";

/// The fixed lookahead (Bram, 2026-10-31: no knob): the audio waits this
/// long, so the gate is most of the way open when a hit arrives (at the
/// default 2 ms Attack, from fully closed, about -7 dB).
const LOOKAHEAD_SECS: f32 = 0.005;
/// The detector's fall: long enough to ride through a 50 Hz cycle's zero
/// crossings, short against any Hold or Release.
const DETECTOR_RELEASE_MS: f32 = 10.0;
const DETECTOR: DetectorMode = DetectorMode::PeakDecay {
    release_ms: DETECTOR_RELEASE_MS,
};

/// Mix glides so a move or automation step doesn't click.
const MIX_SMOOTH_MS: f32 = 10.0;

/// One entry per parameter in id order, the single table every
/// `params_*` function reads.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Threshold", -80.0, 0.0, -40.0),
    ParamSpec::new("Range", 0.0, 80.0, 80.0),
    ParamSpec::new("Attack", 0.1, 100.0, 2.0),
    ParamSpec::new("Hold", 0.0, 2000.0, 20.0),
    ParamSpec::new("Release", 1.0, 2000.0, 150.0),
    ParamSpec::new("Ratio", 1.0, 20.0, 4.0),
    ParamSpec::new("Knee", 0.0, 24.0, 3.0),
    ParamSpec::new("Sidechain HP", 20.0, 2000.0, 20.0),
    ParamSpec::new("Sidechain LP", 200.0, 20_000.0, 20_000.0),
    ParamSpec::new(SIDECHAIN_NAME, 0.0, 1.0, 0.0)
        .with_flags(CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_HIDDEN),
    ParamSpec::new("Mix", 0.0, 100.0, 100.0),
];

/// Upper bound on frames-per-block this plugin ever expects — matches
/// `effects::MAX_BLOCK_FRAMES` on the host side.
const MAX_BLOCK_FRAMES: usize = 8192;
/// `Lookahead`'s own max (10ms) at a generously high sample rate —
/// sizes `LookaheadBuffer`'s fixed capacity once, up front.
const MAX_LOOKAHEAD_SAMPLES: u32 = (LOOKAHEAD_SECS * 192_000.0) as u32;

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The average (L/R) smoothed reduction on the last sample, for the
    /// meter (main thread).
    last_gain_reduction_db: AtomicF32,
    /// The block's highest detector level (dB), for the graph's dot.
    last_input_level_db: AtomicF32,
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: AtomicU32,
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
            PARAM_THRESHOLD | PARAM_RANGE | PARAM_KNEE => format!("{value:.1} dB"),
            PARAM_ATTACK | PARAM_HOLD | PARAM_RELEASE => format!("{value:.1} ms"),
            PARAM_RATIO => format!("1:{value:.1}"),
            PARAM_SIDECHAIN_HP | PARAM_SIDECHAIN_LP => format!("{value:.0} Hz"),
            PARAM_MIX => format!("{value:.0} %"),
            PARAM_SIDECHAIN => {
                if value >= 0.5 {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    processor: DynamicsProcessor,
    gate_l: HysteresisGate,
    gate_r: HysteresisGate,
    lookahead_l: LookaheadBuffer,
    lookahead_r: LookaheadBuffer,
    sidechain_hp_applied_hz: f32,
    sidechain_lp_applied_hz: f32,
    mix: OnePoleSmoother,
    /// This block's own `(time, param_id, value)` events, bucketed once
    /// up front -- persisted and `clear()`-ed (never reallocated) each
    /// `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    /// Recomputes every derived value (curve, envelope times, sidechain
    /// corners, lookahead) from the atomics, once per event sub-block.
    fn apply_derived_state(&mut self, shared: &Shared) {
        let threshold_db = shared.params[PARAM_THRESHOLD as usize].get();
        let ratio = shared.params[PARAM_RATIO as usize].get();
        let knee_db = shared.params[PARAM_KNEE as usize].get();
        self.processor.computer = GainComputer::new(GainMode::Expand, threshold_db, ratio, knee_db);

        // The follower's "attack" moves the gain down, its "release" up: for a
        // gate that is closing and opening, so the knobs go the other way round
        // (Attack opens, Release closes).
        let open_secs = shared.params[PARAM_ATTACK as usize].get() / 1000.0;
        let close_secs = shared.params[PARAM_RELEASE as usize].get() / 1000.0;
        self.processor
            .set_envelope_times(close_secs, open_secs, self.sample_rate);

        let hp_hz = shared.params[PARAM_SIDECHAIN_HP as usize].get();
        if (hp_hz - self.sidechain_hp_applied_hz).abs() > f32::EPSILON {
            self.sidechain_hp_applied_hz = hp_hz;
            // At its floor (20Hz), treat as "off" — nothing meaningful
            // is being high-passed out below the audible range anyway.
            let engaged = hp_hz > PARAM_SPECS[PARAM_SIDECHAIN_HP as usize].min as f32 + 0.01;
            self.processor
                .sidechain_filter_l
                .set_high_pass(engaged.then_some(hp_hz), self.sample_rate);
            self.processor
                .sidechain_filter_r
                .set_high_pass(engaged.then_some(hp_hz), self.sample_rate);
        }
        let lp_hz = shared.params[PARAM_SIDECHAIN_LP as usize].get();
        if (lp_hz - self.sidechain_lp_applied_hz).abs() > f32::EPSILON {
            self.sidechain_lp_applied_hz = lp_hz;
            let engaged = lp_hz < PARAM_SPECS[PARAM_SIDECHAIN_LP as usize].max as f32 - 0.01;
            self.processor
                .sidechain_filter_l
                .set_low_pass(engaged.then_some(lp_hz), self.sample_rate);
            self.processor
                .sidechain_filter_r
                .set_low_pass(engaged.then_some(lp_hz), self.sample_rate);
        }
    }

    /// The fixed lookahead at this rate; set at activation, never in `process`.
    fn set_lookahead(&mut self) {
        let samples = (LOOKAHEAD_SECS * self.sample_rate)
            .round()
            .clamp(0.0, MAX_LOOKAHEAD_SAMPLES as f32) as u32;
        self.lookahead_l.set_delay_samples(samples);
        self.lookahead_r.set_delay_samples(samples);
    }

    fn current_latency_samples(&self) -> u32 {
        self.lookahead_l.delay_samples()
    }
}

/// The instance behind `plugin_data`. The main-thread callbacks that may
/// run alongside `process` (`params.*`, `state.*`, `latency.get`,
/// `dynamics_meter.get`) read and write only `Shared`.
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
    let mut processor = DynamicsProcessor::new(GainMode::Expand, sample_rate);
    processor.set_detector_mode(DETECTOR, sample_rate);
    Instance::new(
        host,
        Shared {
            params,
            last_gain_reduction_db: AtomicF32::new(0.0),
            last_input_level_db: AtomicF32::new(f32::NEG_INFINITY),
            latency: AtomicU32::new(0),
        },
        AudioState {
            sample_rate,
            processor,
            gate_l: HysteresisGate::new(),
            gate_r: HysteresisGate::new(),
            lookahead_l: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            lookahead_r: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            sidechain_hp_applied_hz: PARAM_SPECS[PARAM_SIDECHAIN_HP as usize].default as f32,
            sidechain_lp_applied_hz: PARAM_SPECS[PARAM_SIDECHAIN_LP as usize].default as f32,
            mix: OnePoleSmoother::new(1.0, MIX_SMOOTH_MS, sample_rate),
            events: clap_plugin_support::ParamEvents::new(),
        },
    )
}

// clap_plugin

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: does_nothing,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: does_nothing,
    }
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0) as f32;
        inst.processor = DynamicsProcessor::new(GainMode::Expand, inst.sample_rate);
        inst.processor.set_detector_mode(DETECTOR, inst.sample_rate);
        inst.set_lookahead();
        inst.sidechain_hp_applied_hz = f32::NAN; // force apply_derived_state to re-engage the filters at the new rate
        inst.sidechain_lp_applied_hz = f32::NAN;
        inst.apply_derived_state(shared);
        inst.mix = OnePoleSmoother::new(1.0, MIX_SMOOTH_MS, inst.sample_rate);
        inst.mix.rearm();
        shared
            .latency
            .store(inst.current_latency_samples(), Ordering::Relaxed);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        inst.mix.rearm();
        inst.processor.reset();
        inst.gate_l.reset();
        inst.gate_r.reset();
        inst.lookahead_l.reset();
        inst.lookahead_r.reset();
    })
}

/// How close to its rest the gain must be before `process` lets the host
/// sleep the plugin (`CLAP_PROCESS_CONTINUE_IF_NOT_QUIET`). Not tighter: a
/// long Release's one-pole in dB stops moving short of -Range in f32 (at
/// 2 s, 80 dB down, about 0.4 dB short), and that far down it is silence.
const GAIN_AT_REST_DB: f32 = 0.5;

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        #[cfg(test)]
        if panic_tests::PANIC_IN_PROCESS.with(|p| p.get()) {
            panic!("test-triggered panic in process");
        }
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        // Param events bucketed by sample offset, processed in segments.
        inst.events.clear();
        if !proc.in_events.is_null() {
            let ev_list = &*proc.in_events;
            let n = (ev_list.size)(proc.in_events);
            for i in 0..n {
                let header = (ev_list.get)(proc.in_events, i);
                if header.is_null()
                    || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
                    || (*header).event_type != CLAP_EVENT_PARAM_VALUE
                {
                    continue;
                }
                let ev = &*(header as *const ClapEventParamValue);
                shared.set_value(ev.param_id, ev.value);
                inst.events.push(((*header).time, ev.param_id, ev.value));
            }
            inst.events.sort();
        }

        // Re-derived every block: param changes from `state_load`/`flush`
        // (main thread) only write the atomics.
        inst.apply_derived_state(shared);

        if proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        if output.channel_count < 2 || output.data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        // Main input — required for there to be anything to gate at all.
        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return CLAP_PROCESS_CONTINUE;
        }
        let main_in = &*proc.audio_inputs;
        let main_l = std::slice::from_raw_parts(*main_in.data32, frame_count);
        let main_r = if main_in.channel_count >= 2 {
            std::slice::from_raw_parts(*main_in.data32.add(1), frame_count)
        } else {
            main_l
        };

        // The external sidechain: only when the param is on and a host actually
        // connected it; otherwise the main input's level.
        let external_wanted = shared.params[PARAM_SIDECHAIN as usize].get() >= 0.5;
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
        let (detector_l, detector_r) = pick_detector(external_wanted, sidechain, (main_l, main_r));

        let mut event_idx = 0;
        let mut segment_start = 0usize;
        let mut input_level_db = f32::NEG_INFINITY;
        loop {
            // Apply every event landing exactly at `segment_start` before
            // rendering the segment that begins here.
            let mut any_applied = false;
            while event_idx < inst.events.len()
                && inst.events[event_idx].0 as usize <= segment_start
            {
                event_idx += 1;
                any_applied = true;
            }
            if any_applied {
                inst.apply_derived_state(shared);
            }
            let segment_end = inst
                .events
                .get(event_idx)
                .map(|&(t, _, _)| (t as usize).min(frame_count))
                .unwrap_or(frame_count);
            let threshold_db = inst.processor.computer.threshold_db;
            let range_db = shared.params[PARAM_RANGE as usize].get();
            let hold_samples = ((shared.params[PARAM_HOLD as usize].get() / 1000.0)
                * inst.sample_rate)
                .round()
                .max(0.0) as u32;
            let mix = shared.params[PARAM_MIX as usize].get() / 100.0;
            inst.mix.follow(mix);
            for i in segment_start..segment_end {
                let dl = inst.lookahead_l.process(main_l[i]);
                let dr = inst.lookahead_r.process(main_r[i]);
                let (level_l_db, level_r_db) = inst
                    .processor
                    .detect_stereo_db(detector_l[i], detector_r[i]);
                input_level_db = input_level_db.max(level_l_db.max(level_r_db));
                let target_l = inst.gate_l.target_gain_db(
                    level_l_db,
                    threshold_db,
                    hold_samples,
                    range_db,
                    &inst.processor.computer,
                );
                let target_r = inst.gate_r.target_gain_db(
                    level_r_db,
                    threshold_db,
                    hold_samples,
                    range_db,
                    &inst.processor.computer,
                );
                let (gain_l, gain_r) = inst.processor.drive_envelope_stereo(target_l, target_r);
                shared
                    .last_gain_reduction_db
                    .set((gain_l.gain_db + gain_r.gain_db) * 0.5);
                // Dry and wet both come out of the lookahead, so Mix blends in phase.
                let mix = inst.mix.tick();
                out_l[i] = dl * (1.0 - mix) + dl * gain_l.gain_linear * mix;
                out_r[i] = dr * (1.0 - mix) + dr * gain_r.gain_linear * mix;
            }
            segment_start = segment_end;
            if segment_start >= frame_count {
                break;
            }
        }

        shared.last_input_level_db.set(input_level_db);

        // Once closed (silence's rest: Range down, the hold over), quiet in
        // and out is all the host needs to stop calling; asleep while still
        // open or closing, it would wake in a state silence had moved on from.
        let range_db = shared.params[PARAM_RANGE as usize].get();
        if (shared.last_gain_reduction_db.get() + range_db.abs()).abs() <= GAIN_AT_REST_DB {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

/// The signal the detector listens to: the sidechain only while the hidden
/// "Sidechain" param asks for it and the host connected it, else the main input.
fn pick_detector<'a>(
    wanted: bool,
    sidechain: Option<(&'a [f32], &'a [f32])>,
    main: (&'a [f32], &'a [f32]),
) -> (&'a [f32], &'a [f32]) {
    sidechain.filter(|_| wanted).unwrap_or(main)
}

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        Plugin::shared_of(plugin).latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.state: every param in id order, magic-prefixed and versioned;
// for a third-party host that doesn't track params itself

const STATE_MAGIC: u32 = 0x4741_5445; // "GATE"
const STATE_VERSION: u32 = 3;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// com.slimphonic.dynamics.meter: reports `last_gain_reduction_db`

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        let shared = Plugin::shared_of(plugin);
        (*out).gain_reduction_db = shared.last_gain_reduction_db.get();
        (*out).input_level_db = shared.last_input_level_db.get();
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
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        if id == CLAP_EXT_AUDIO_PORTS {
            &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
        } else if id == CLAP_EXT_PARAMS {
            &PARAMS_EXT as *const ClapPluginParams as *const c_void
        } else if id == CLAP_EXT_LATENCY {
            &LATENCY_EXT as *const ClapPluginLatency as *const c_void
        } else if id == CLAP_EXT_DYNAMICS_METER {
            &DYNAMICS_METER_EXT as *const ClapPluginDynamicsMeter as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else {
            std::ptr::null()
        }
    })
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
            info.in_place_pair = 0;
            return true;
        }
        match index {
            0 => {
                info.id = 0;
                write_c_string(&mut info.name, "Input");
                info.flags = CLAP_AUDIO_PORT_IS_MAIN;
                info.channel_count = 2;
                info.port_type = c"stereo".as_ptr();
                info.in_place_pair = 0;
                true
            }
            1 => {
                info.id = 1;
                write_c_string(&mut info.name, "Sidechain");
                info.flags = 0; // not the main port — optional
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

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.gate";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Gate",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A gate/downward expander with hold and a short lookahead",
    features: &[c"audio-effect", c"gate"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with every
    /// param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, false);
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

/// Plan step 5.5: a panic inside `process` is contained by
/// `clap_abi::guarded_process` instead of aborting the host.
#[cfg(test)]
mod panic_tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Makes `process` panic, on this thread only (other tests keep
        /// processing normally).
        pub(super) static PANIC_IN_PROCESS: Cell<bool> = const { Cell::new(false) };
    }

    #[test]
    fn a_panic_in_process_returns_error_silences_and_poisons_the_instance() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let input = vec![0.5f32; 256];
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let ok = plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
        assert_eq!(ok, CLAP_PROCESS_CONTINUE);

        PANIC_IN_PROCESS.with(|p| p.set(true));
        l.fill(1.0);
        r.fill(1.0);
        let status = plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
        PANIC_IN_PROCESS.with(|p| p.set(false));
        assert_eq!(
            status, CLAP_PROCESS_ERROR,
            "the panic became an error, not an abort"
        );
        assert!(l.iter().chain(&r).all(|&s| s == 0.0), "outputs silenced");

        // Poisoned: silence and an error from now on, without running DSP.
        l.fill(1.0);
        let status = plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
        assert_eq!(status, CLAP_PROCESS_ERROR);
        assert!(l.iter().all(|&s| s == 0.0));
    }
}

/// What the knobs do to the sound (Bram, 2026-10-31: Attack and Release were
/// swapped, the detector chopped at zero crossings, and nothing tested it).
#[cfg(test)]
mod sound_tests {
    use super::*;
    use clap_test_host::{param_event, TestPlugin};

    const SR: usize = 48_000;
    const BLOCK: usize = 512;

    fn sine(amp: f32, hz: f32, secs: f32) -> Vec<f32> {
        (0..(secs * SR as f32) as usize)
            .map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / SR as f32).sin())
            .collect()
    }

    /// The left output of `x` through a fresh Gate at `params`.
    fn render(params: &[(u32, f64)], x: &[f32]) -> Vec<f32> {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let events: Vec<_> = params
            .iter()
            .map(|&(id, v)| param_event(0, id, v))
            .collect();
        let mut out = Vec::with_capacity(x.len());
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        for (n, chunk) in x.chunks(BLOCK).enumerate() {
            let (l, r) = (&mut l[..chunk.len()], &mut r[..chunk.len()]);
            let ev: &[_] = if n == 0 { &events } else { &[] };
            plugin.process_params(Some((chunk, chunk)), l, r, ev);
            out.extend_from_slice(l);
        }
        out
    }

    fn lookahead() -> usize {
        (LOOKAHEAD_SECS * SR as f32).round() as usize
    }

    fn rms_db(x: &[f32]) -> f32 {
        let ms = x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32;
        10.0 * ms.max(1e-30).log10()
    }

    /// Silence, then a tone well over the threshold from `at` on.
    fn burst(at: f32, secs: f32) -> Vec<f32> {
        let mut x = vec![0.0; (at * SR as f32) as usize];
        x.extend(sine(0.3, 1000.0, secs));
        x
    }

    #[test]
    fn the_lookahead_is_fixed_and_reported() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert_eq!(plugin.latency(), Some(lookahead() as u32));
    }

    /// Attack is how fast the gate opens: a short one lets a tone's start
    /// through almost whole, a long one fades it in.
    #[test]
    fn attack_sets_how_fast_the_gate_opens() {
        let x = burst(0.2, 0.3);
        let onset = (0.2 * SR as f32) as usize + lookahead();
        let first_10ms = |attack: f64| {
            let out = render(&[(PARAM_ATTACK, attack)], &x);
            rms_db(&out[onset..onset + SR / 100]) - rms_db(&x[onset - lookahead()..][..SR / 100])
        };
        let (fast, slow) = (first_10ms(0.5), first_10ms(50.0));
        assert!(fast > -1.0, "a 0.5 ms attack: {fast:.1} dB");
        assert!(
            slow < fast - 10.0,
            "a 50 ms attack fades in: {slow:.1} vs {fast:.1} dB"
        );
    }

    /// Release is how fast it closes after the hold: a short one silences
    /// the noise after the tone soon, a long one lets it fade.
    #[test]
    fn release_sets_how_fast_the_gate_closes() {
        let mut x = burst(0.0, 0.3);
        let noise_at = x.len();
        x.extend(sine(0.003, 3000.0, 1.0)); // -53 dBFS, under the -40 dB threshold
        let noise_db = rms_db(&x[noise_at..noise_at + SR / 10]);
        let after = |release: f64, from_ms: usize| {
            let out = render(
                &[
                    (PARAM_RELEASE, release),
                    (PARAM_HOLD, 0.0),
                    (PARAM_RANGE, 40.0),
                ],
                &x,
            );
            let at = noise_at + lookahead() + from_ms * SR / 1000;
            rms_db(&out[at..at + SR / 50]) - noise_db
        };
        let (fast, slow) = (after(5.0, 100), after(500.0, 100));
        assert!(fast < -30.0, "a 5 ms release: {fast:.1} dB");
        assert!(slow > -15.0, "a 500 ms release: {slow:.1} dB");
    }

    /// Closed, the curve's gain is floored at Range: a steep Ratio takes a
    /// noise floor to exactly -Range.
    #[test]
    fn a_closed_gate_lowers_a_noise_floor_by_range() {
        let x = sine(0.003, 3000.0, 1.5);
        for range in [20.0, 60.0] {
            let out = render(&[(PARAM_RATIO, 20.0), (PARAM_RANGE, range)], &x);
            let change = rms_db(&out[SR..]) - rms_db(&x[SR - lookahead()..x.len() - lookahead()]);
            assert!(
                (change + range as f32).abs() < 0.5,
                "Range {range}: {change:.1} dB"
            );
        }
    }

    /// A level that dips a little under the threshold once the gate is open
    /// keeps it open (the hysteresis); one well under closes it.
    #[test]
    fn a_level_just_under_the_threshold_keeps_the_gate_open() {
        let threshold_amp = 10f32.powf(-40.0 / 20.0);
        let mut x = sine(threshold_amp * 2.0, 1000.0, 0.3); // +6 dB: opens
        let dip_at = x.len();
        x.extend(sine(threshold_amp * 0.8, 1000.0, 0.5)); // -2 dB: stays open
        let low_at = x.len();
        x.extend(sine(threshold_amp * 0.4, 1000.0, 0.5)); // -8 dB: closes
        let params = [
            (PARAM_HOLD, 0.0),
            (PARAM_RELEASE, 20.0),
            (PARAM_RANGE, 40.0),
        ];
        let out = render(&params, &x);
        let change = |from: usize| {
            let at = from + SR * 3 / 10;
            rms_db(&out[at + lookahead()..][..SR / 10]) - rms_db(&x[at..][..SR / 10])
        };
        assert!(change(dip_at).abs() < 0.5, "{:.1} dB", change(dip_at));
        assert!(change(low_at) < -10.0, "{:.1} dB", change(low_at));
    }

    /// A closed gate on a steady level: the output is that level times (1 - Mix),
    /// so its steps are the Mix trajectory. A jump would show as one big step.
    #[test]
    fn a_mix_step_moves_the_output_by_no_more_than_a_small_amount_per_sample() {
        let level = 0.0005;
        let x = vec![level; SR];
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let step_block = SR / 2 / BLOCK;
        let settle = [(PARAM_HOLD, 0.0), (PARAM_RELEASE, 5.0), (PARAM_MIX, 100.0)]
            .map(|(id, v)| param_event(0, id, v));
        let step = [param_event(0, PARAM_MIX, 0.0)];
        let mut out = Vec::new();
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        for (n, chunk) in x.chunks(BLOCK).enumerate() {
            let (l, r) = (&mut l[..chunk.len()], &mut r[..chunk.len()]);
            let ev: &[_] = match n {
                0 => &settle,
                n if n == step_block => &step,
                _ => &[],
            };
            plugin.process_params(Some((chunk, chunk)), l, r, ev);
            out.extend_from_slice(l);
        }
        let from = step_block * BLOCK;
        let gain: Vec<f32> = out[from..].iter().map(|s| s / level).collect();
        let largest_step = gain
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        // The gate is shut at 100 %, wide open to the dry signal at 0 %.
        assert!(gain[0] < 0.1 && *gain.last().unwrap() > 0.99, "{gain:?}");
        // One-pole at 10 ms: the first step is 1/480 of the jump.
        assert!(largest_step < 0.005, "largest step {largest_step}");
    }

    /// With no Hold a low note over the threshold stays whole: the detector
    /// rides through its zero crossings instead of closing at each one.
    #[test]
    fn a_bass_note_passes_whole_without_hold() {
        let x = sine(0.3, 50.0, 1.0);
        let out = render(&[(PARAM_HOLD, 0.0), (PARAM_RELEASE, 5.0)], &x);
        let tail = SR / 2..SR - lookahead();
        let delayed = tail.start + lookahead()..tail.end + lookahead();
        let change = rms_db(&out[delayed]) - rms_db(&x[tail]);
        assert!(change.abs() < 0.3, "{change:.2} dB");
    }

    /// Mix blends the lookahead-delayed dry signal with the gated one: 0 % is
    /// the dry signal untouched, 100 % the gate alone, 50 % their average.
    #[test]
    fn mix_blends_the_delayed_dry_signal_with_the_gated_one() {
        let x = burst(0.2, 0.3);
        let closed = [(PARAM_HOLD, 0.0), (PARAM_RELEASE, 5.0)];
        let at = |mix: f64| {
            let mut params = closed.to_vec();
            params.push((PARAM_MIX, mix));
            render(&params, &x)
        };
        let (dry, half, wet) = (at(0.0), at(50.0), at(100.0));
        let delayed = |i: usize| {
            if i >= lookahead() {
                x[i - lookahead()]
            } else {
                0.0
            }
        };
        let mut gated_somewhere = false;
        for i in 0..x.len() {
            assert!((dry[i] - delayed(i)).abs() < 1e-6, "dry at {i}");
            assert!(
                (half[i] - (dry[i] + wet[i]) * 0.5).abs() < 1e-6,
                "half at {i}"
            );
            gated_somewhere |= (wet[i] - dry[i]).abs() > 1e-3;
        }
        assert!(gated_somewhere, "the gate must have shut at some point");
        assert_eq!(wet, render(&closed, &x), "the default Mix is 100 %");
    }

    /// The detector hears the sidechain only while the hidden param is on.
    #[test]
    fn the_detector_uses_the_sidechain_only_while_the_hidden_param_is_on() {
        let (ml, mr, sl, sr) = ([1.0f32], [2.0f32], [3.0f32], [4.0f32]);
        let side = Some((&sl[..], &sr[..]));
        let main = (&ml[..], &mr[..]);
        assert_eq!(pick_detector(true, side, main), (&sl[..], &sr[..]));
        assert_eq!(pick_detector(false, side, main), main);
        assert_eq!(pick_detector(true, None, main), main, "unconnected: main");
        let spec = &PARAM_SPECS[PARAM_SIDECHAIN as usize];
        assert_eq!(spec.name, SIDECHAIN_NAME);
        assert!(spec.flags & CLAP_PARAM_IS_HIDDEN != 0);
        assert!(spec.flags & CLAP_PARAM_IS_AUTOMATABLE == 0);
    }
}
