//! The bundled Limiter, a CLAP effect: an internally fixed near-instant
//! attack and extreme ratio (no user-facing Attack or Ratio) with True
//! Peak detection, lookahead, a delta-monitor mode and dither on top of
//! `crates/dynamics_core`. Implements `clap.state` and
//! `com.slimphonic.dynamics.meter`; `ui/limiter_ui.rs` computes LUFS
//! host-side from the tapped output. No sidechain port.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_limiter.so limiter.clap.tmp && mv limiter.clap.tmp limiter.clap
//!
//! Every parameter is a plain atomic read fresh each block; the dither
//! PRNG state is per instance, audio thread only. Main-thread callbacks
//! (`state_load`, `params.*`, `latency.get`) touch only atomics (see
//! `PluginInstance`).

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, write_c_string, Instance, ParamSpec, PluginInfo, PluginParams,
};
use dither::TpdfDither;
use dynamics_core::{
    db_to_linear, linear_to_db, link_levels, EnvelopeFollower, GainComputer, GainMode,
    LookaheadBuffer, TruePeakDetector,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters: deliberately no Attack (fixed 0.1ms) or Ratio (fixed
// ~1000:1, brick-wall).

const PARAM_CEILING: u32 = 0;
const PARAM_RELEASE: u32 = 1;
const PARAM_AUTO_RELEASE: u32 = 2;
const PARAM_LOOKAHEAD: u32 = 3;
const PARAM_TRUE_PEAK: u32 = 4;
const PARAM_STEREO_LINK: u32 = 5;
const PARAM_KNEE: u32 = 6;
const PARAM_DELTA_MONITOR: u32 = 7;
const PARAM_DITHER: u32 = 8;
const PARAM_DITHER_BIT_DEPTH: u32 = 9;
const PARAM_COUNT: u32 = 10;

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Ceiling", -3.0, 0.0, -0.3),
    ParamSpec::new("Release", 1.0, 2000.0, 100.0),
    ParamSpec::new("Auto Release", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Lookahead", 0.0, 10.0, 3.0),
    ParamSpec::new("True Peak", 0.0, 1.0, 1.0).stepped(),
    ParamSpec::new("Stereo Link", 0.0, 100.0, 100.0),
    ParamSpec::new("Knee", 0.0, 12.0, 1.0),
    ParamSpec::new("Delta Monitor", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Dither", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Dither Bit Depth", 0.0, 1.0, 0.0).stepped(), // 0 = 16-bit, 1 = 24-bit
];

const MAX_BLOCK_FRAMES: usize = 8192;
const MAX_LOOKAHEAD_SAMPLES: u32 = (10.0 / 1000.0 * 192_000.0) as u32;
/// Fixed, near-instant — see this file's own top-of-file doc comment
/// for why this isn't a user-facing param.
const FIXED_ATTACK_SECS: f32 = 0.0001;
/// Effectively brick-wall — see the same doc comment.
const FIXED_RATIO: f32 = 1000.0;
const AUTO_RELEASE_FAST_MS: f32 = 30.0;
const AUTO_RELEASE_SLOW_MS: f32 = 400.0;
const AUTO_RELEASE_FULLY_ENGAGED_DB: f32 = 12.0;

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// For the meter (main thread).
    last_gain_reduction_db: AtomicF32,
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
            PARAM_CEILING | PARAM_KNEE => format!("{value:+.2} dB"),
            PARAM_RELEASE | PARAM_LOOKAHEAD => format!("{value:.1} ms"),
            PARAM_STEREO_LINK => format!("{value:.0}%"),
            PARAM_AUTO_RELEASE | PARAM_TRUE_PEAK | PARAM_DELTA_MONITOR | PARAM_DITHER => {
                if value >= 0.5 {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            PARAM_DITHER_BIT_DEPTH => {
                if value >= 0.5 {
                    "24-bit".to_string()
                } else {
                    "16-bit".to_string()
                }
            }
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    computer: GainComputer,
    envelope_l: EnvelopeFollower,
    envelope_r: EnvelopeFollower,
    true_peak_l: TruePeakDetector,
    true_peak_r: TruePeakDetector,
    lookahead_l: LookaheadBuffer,
    lookahead_r: LookaheadBuffer,
    dither_l: TpdfDither,
    dither_r: TpdfDither,
    /// This block's own `(time, param_id, value)` events, bucketed once
    /// up front -- persisted and `clear()`-ed (never reallocated) each
    /// `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    fn apply_derived_state(&mut self, shared: &Shared) {
        let ceiling_db = shared.params[PARAM_CEILING as usize].get();
        let knee_db = shared.params[PARAM_KNEE as usize].get();
        self.computer = GainComputer::new(GainMode::Compress, ceiling_db, FIXED_RATIO, knee_db);

        let auto_release = shared.params[PARAM_AUTO_RELEASE as usize].get() >= 0.5;
        let release_ms = if auto_release {
            let engagement = (-shared.last_gain_reduction_db.get() / AUTO_RELEASE_FULLY_ENGAGED_DB)
                .clamp(0.0, 1.0);
            AUTO_RELEASE_FAST_MS + (AUTO_RELEASE_SLOW_MS - AUTO_RELEASE_FAST_MS) * engagement
        } else {
            shared.params[PARAM_RELEASE as usize].get()
        };
        self.envelope_l
            .set_times(FIXED_ATTACK_SECS, release_ms / 1000.0, self.sample_rate);
        self.envelope_r
            .set_times(FIXED_ATTACK_SECS, release_ms / 1000.0, self.sample_rate);

        let lookahead_samples = ((shared.params[PARAM_LOOKAHEAD as usize].get() / 1000.0)
            * self.sample_rate)
            .round()
            .clamp(0.0, MAX_LOOKAHEAD_SAMPLES as f32) as u32;
        self.lookahead_l.set_delay_samples(lookahead_samples);
        self.lookahead_r.set_delay_samples(lookahead_samples);
    }

    fn current_latency_samples(&self) -> u32 {
        self.lookahead_l.delay_samples()
    }

    fn detect_db(&mut self, shared: &Shared, l: f32, r: f32) -> (f32, f32) {
        let true_peak = shared.params[PARAM_TRUE_PEAK as usize].get() >= 0.5;
        let (level_l, level_r) = if true_peak {
            (self.true_peak_l.process(l), self.true_peak_r.process(r))
        } else {
            (l.abs(), r.abs())
        };
        let stereo_link = shared.params[PARAM_STEREO_LINK as usize].get() / 100.0;
        let (linked_l, linked_r) = link_levels(level_l, level_r, stereo_link);
        (linear_to_db(linked_l), linear_to_db(linked_r))
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
    Instance::new(
        host,
        Shared {
            params,
            last_gain_reduction_db: AtomicF32::new(0.0),
            latency: AtomicU32::new(0),
        },
        AudioState {
            sample_rate,
            computer: GainComputer::new(GainMode::Compress, -0.3, FIXED_RATIO, 1.0),
            envelope_l: EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, sample_rate),
            envelope_r: EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, sample_rate),
            true_peak_l: TruePeakDetector::new(),
            true_peak_r: TruePeakDetector::new(),
            lookahead_l: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            lookahead_r: LookaheadBuffer::new(MAX_LOOKAHEAD_SAMPLES),
            dither_l: TpdfDither::new(0x9E37_79B9),
            dither_r: TpdfDither::new(0x8564_1234),
            events: clap_plugin_support::ParamEvents::new(),
        },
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
        inst.sample_rate = sample_rate.max(1.0) as f32;
        inst.envelope_l = EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, inst.sample_rate);
        inst.envelope_r = EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, inst.sample_rate);
        inst.apply_derived_state(shared);
        shared
            .latency
            .store(inst.current_latency_samples(), Ordering::Relaxed);
        true
    })
}
unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        inst.envelope_l.reset();
        inst.envelope_r.reset();
        inst.true_peak_l.reset();
        inst.true_peak_r.reset();
        inst.lookahead_l.reset();
        inst.lookahead_r.reset();
    })
}

/// How close to its rest the gain must be before `process` lets the host
/// sleep the plugin (`CLAP_PROCESS_CONTINUE_IF_NOT_QUIET`).
const GAIN_AT_REST_DB: f32 = 0.01;

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
        let host = Plugin::host_of(plugin);
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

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
        let latency_before = inst.current_latency_samples();
        inst.apply_derived_state(shared);
        let latency = inst.current_latency_samples();
        shared.latency.store(latency, Ordering::Relaxed);
        if latency != latency_before && !host.is_null() {
            ((*host).request_restart)(host);
        }

        if proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        if output.channel_count < 2 || output.data32.is_null() {
            return CLAP_PROCESS_CONTINUE;
        }
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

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

        let mut event_idx = 0;
        let mut segment_start = 0usize;
        loop {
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
            let delta_monitor = shared.params[PARAM_DELTA_MONITOR as usize].get() >= 0.5;
            let dither_on = shared.params[PARAM_DITHER as usize].get() >= 0.5;
            let dither_bits = if shared.params[PARAM_DITHER_BIT_DEPTH as usize].get() >= 0.5 {
                24
            } else {
                16
            };
            for i in segment_start..segment_end {
                let dl = inst.lookahead_l.process(main_l[i]);
                let dr = inst.lookahead_r.process(main_r[i]);
                let (level_l_db, level_r_db) = inst.detect_db(shared, main_l[i], main_r[i]);
                let target_l = inst.computer.gain_db(level_l_db);
                let target_r = inst.computer.gain_db(level_r_db);
                let smoothed_l = inst.envelope_l.process(target_l);
                let smoothed_r = inst.envelope_r.process(target_r);
                shared
                    .last_gain_reduction_db
                    .set((smoothed_l + smoothed_r) * 0.5);
                let limited_l = dl * db_to_linear(smoothed_l);
                let limited_r = dr * db_to_linear(smoothed_r);
                let mut result_l = if delta_monitor {
                    dl - limited_l
                } else {
                    limited_l
                };
                let mut result_r = if delta_monitor {
                    dr - limited_r
                } else {
                    limited_r
                };
                if dither_on {
                    result_l += inst.dither_l.sample(dither_bits);
                    result_r += inst.dither_r.sample(dither_bits);
                }
                out_l[i] = result_l;
                out_r[i] = result_r;
            }
            segment_start = segment_end;
            if segment_start >= frame_count {
                break;
            }
        }

        // Once the gain is back at rest (no reduction), quiet in and out is
        // all the host needs to stop calling; asleep mid-release, it would
        // wake to a stale gain reduction.
        if shared.last_gain_reduction_db.get().abs() <= GAIN_AT_REST_DB {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        Plugin::shared_of(plugin).latency.load(Ordering::Relaxed)
    })
}
static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.state: params only, not the dither PRNG state (a fresh seed on
// reload is fine)

const STATE_MAGIC: u32 = 0x4c49_4d54; // "LIMT"
const STATE_VERSION: u32 = 1;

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
        (*out).gain_reduction_db = Plugin::shared_of(plugin).last_gain_reduction_db.get();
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

// clap.audio-ports: one stereo in/out, no sidechain

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}
unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if index != 0 || info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = 0;
        true
    })
}
static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.limiter";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Limiter",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A true-peak brick-wall limiter with lookahead, delta monitoring, and dither",
    features: &[c"audio-effect", c"limiter"],
};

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
