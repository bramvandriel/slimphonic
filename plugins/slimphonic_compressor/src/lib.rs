//! The bundled Compressor, a CLAP effect built directly on
//! `dynamics_core::DynamicsProcessor::process_stereo` (no hysteresis
//! state machine needed): detect, curve, smooth, makeup, mix.
//! Implements `clap.state` and `com.slimphonic.dynamics.meter`. The
//! external-sidechain port is declared and handled honestly.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_compressor.so compressor.clap.tmp && mv compressor.clap.tmp compressor.clap
//!
//! Auto Release blends the effective release between 50ms and 800ms
//! based on the previous block's gain reduction (more reduction, slower
//! release), recomputed per event sub-block; feeding back the previous
//! result keeps it causal. Every parameter is a plain atomic read fresh
//! each block; main-thread callbacks (`state_load`, `params.*`) touch only
//! atomics (see `PluginInstance`).

use clap_abi::*;
use dynamics_core::{DetectorMode, DynamicsProcessor, GainComputer, GainMode, MakeupGain};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};

#[cfg(test)]
mod alloc_tracking;

/// `#[cfg(test)]`-only counting allocator -- see `alloc_tracking`'s own
/// doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

// Parameters

const PARAM_THRESHOLD: u32 = 0;
const PARAM_RATIO: u32 = 1;
const PARAM_KNEE: u32 = 2;
const PARAM_ATTACK: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_AUTO_RELEASE: u32 = 5;
const PARAM_MAKEUP: u32 = 6;
const PARAM_AUTO_MAKEUP: u32 = 7;
const PARAM_MIX: u32 = 8;
const PARAM_SIDECHAIN_HP: u32 = 9;
const PARAM_SIDECHAIN_LP: u32 = 10;
const PARAM_EXTERNAL_SIDECHAIN: u32 = 11;
const PARAM_STEREO_LINK: u32 = 12;
const PARAM_COUNT: u32 = 13;

struct ParamSpec {
    name: &'static str,
    min: f64,
    max: f64,
    default: f64,
    stepped: bool,
}

const PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec {
        name: "Threshold",
        min: -60.0,
        max: 0.0,
        default: -20.0,
        stepped: false,
    },
    ParamSpec {
        name: "Ratio",
        min: 1.0,
        max: 20.0,
        default: 4.0,
        stepped: false,
    },
    ParamSpec {
        name: "Knee",
        min: 0.0,
        max: 24.0,
        default: 6.0,
        stepped: false,
    },
    ParamSpec {
        name: "Attack",
        min: 0.1,
        max: 200.0,
        default: 10.0,
        stepped: false,
    },
    ParamSpec {
        name: "Release",
        min: 1.0,
        max: 2000.0,
        default: 150.0,
        stepped: false,
    },
    ParamSpec {
        name: "Auto Release",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Makeup Gain",
        min: -12.0,
        max: 24.0,
        default: 0.0,
        stepped: false,
    },
    ParamSpec {
        name: "Auto Makeup",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Mix",
        min: 0.0,
        max: 100.0,
        default: 100.0,
        stepped: false,
    },
    ParamSpec {
        name: "Sidechain HP",
        min: 20.0,
        max: 2000.0,
        default: 20.0,
        stepped: false,
    },
    ParamSpec {
        name: "Sidechain LP",
        min: 200.0,
        max: 20_000.0,
        default: 20_000.0,
        stepped: false,
    },
    ParamSpec {
        name: "External Sidechain",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Stereo Link",
        min: 0.0,
        max: 100.0,
        default: 100.0,
        stepped: false,
    },
];

const MAX_BLOCK_FRAMES: usize = 8192;
const AUTO_RELEASE_FAST_MS: f32 = 50.0;
const AUTO_RELEASE_SLOW_MS: f32 = 800.0;
/// How much reduction (dB) counts as fully engaged for Auto Release's
/// blend.
const AUTO_RELEASE_FULLY_ENGAGED_DB: f32 = 18.0;

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The average (L/R) reduction the previous block settled at: Auto
    /// Release's feedback signal, and read by the meter (main thread).
    last_gain_reduction_db: AtomicF32,
}

impl Shared {
    fn param_value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }
    fn apply_param_value(&self, id: u32, value: f64) {
        if let Some(p) = self.params.get(id as usize) {
            p.set(value as f32);
        }
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: f32,
    processor: DynamicsProcessor,
    sidechain_hp_applied_hz: f32,
    sidechain_lp_applied_hz: f32,
    /// This block's own `(time, param_id, value)` events, bucketed once
    /// up front -- persisted and `clear()`-ed (never reallocated) each
    /// `plugin_process` call.
    events: Vec<(u32, u32, f64)>,
}

impl AudioState {
    /// Recomputes every derived value from the atomics, once per event
    /// sub-block.
    fn apply_derived_state(&mut self, shared: &Shared) {
        let threshold_db = shared.params[PARAM_THRESHOLD as usize].get();
        let ratio = shared.params[PARAM_RATIO as usize].get();
        let knee_db = shared.params[PARAM_KNEE as usize].get();
        self.processor.computer =
            GainComputer::new(GainMode::Compress, threshold_db, ratio, knee_db);

        let attack_secs = shared.params[PARAM_ATTACK as usize].get() / 1000.0;
        let auto_release = shared.params[PARAM_AUTO_RELEASE as usize].get() >= 0.5;
        let release_ms = if auto_release {
            let engagement = (-shared.last_gain_reduction_db.get() / AUTO_RELEASE_FULLY_ENGAGED_DB)
                .clamp(0.0, 1.0);
            AUTO_RELEASE_FAST_MS + (AUTO_RELEASE_SLOW_MS - AUTO_RELEASE_FAST_MS) * engagement
        } else {
            shared.params[PARAM_RELEASE as usize].get()
        };
        self.processor
            .set_envelope_times(attack_secs, release_ms / 1000.0, self.sample_rate);

        self.processor.makeup = MakeupGain {
            manual_db: shared.params[PARAM_MAKEUP as usize].get(),
            auto: shared.params[PARAM_AUTO_MAKEUP as usize].get() >= 0.5,
        };
        self.processor.stereo_link = shared.params[PARAM_STEREO_LINK as usize].get() / 100.0;

        let hp_hz = shared.params[PARAM_SIDECHAIN_HP as usize].get();
        if (hp_hz - self.sidechain_hp_applied_hz).abs() > f32::EPSILON {
            self.sidechain_hp_applied_hz = hp_hz;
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
}

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed. No `clap.latency` here (no
/// lookahead), so the host pointer is never needed.
struct PluginInstance {
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `shared` is atomics only. `audio` is only
// ever dereferenced through `audio_of`, and only from `process` and
// `reset` (audio thread) or `activate`/`deactivate`/`destroy` (main
// thread, while no processing can happen); CLAP never runs two of those at
// once, so at most one `&mut AudioState` exists. The main-thread callbacks
// that may run alongside `process` (`params.*`, `state.*` and the other
// getters) read and write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new(_host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
        let mut processor = DynamicsProcessor::new(GainMode::Compress, sample_rate);
        processor.set_detector_mode(DetectorMode::Rms { window_ms: 5.0 }, sample_rate);
        Self {
            shared: Shared {
                params,
                last_gain_reduction_db: AtomicF32::new(0.0),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate,
                processor,
                sidechain_hp_applied_hz: PARAM_SPECS[PARAM_SIDECHAIN_HP as usize].default as f32,
                sidechain_lp_applied_hz: PARAM_SPECS[PARAM_SIDECHAIN_LP as usize].default as f32,
                events: Vec::new(),
            }),
        }
    }
}

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`
/// and `process` (see `PluginInstance`'s `Sync` argument), once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

// clap_plugin

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        drop(Box::from_raw((*plugin).plugin_data as *mut PluginInstance));
        clap_abi::drop_guarded_plugin(plugin);
    })
}
unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0) as f32;
        inst.processor = DynamicsProcessor::new(GainMode::Compress, inst.sample_rate);
        inst.processor
            .set_detector_mode(DetectorMode::Rms { window_ms: 5.0 }, inst.sample_rate);
        inst.sidechain_hp_applied_hz = f32::NAN;
        inst.sidechain_lp_applied_hz = f32::NAN;
        inst.apply_derived_state(shared);
        true
    })
}
unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).processor.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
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
                shared.apply_param_value(ev.param_id, ev.value);
                inst.events.push(((*header).time, ev.param_id, ev.value));
            }
            inst.events.sort_by_key(|&(time, _, _)| time);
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

        let external_wanted = shared.params[PARAM_EXTERNAL_SIDECHAIN as usize].get() >= 0.5;
        let sidechain: Option<(&[f32], &[f32])> = if external_wanted && proc.audio_inputs_count >= 2
        {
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
        let (detector_l, detector_r) = sidechain.unwrap_or((main_l, main_r));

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
            let mix = shared.params[PARAM_MIX as usize].get() / 100.0;
            for i in segment_start..segment_end {
                let (gain_l, gain_r) = inst.processor.process_stereo(detector_l[i], detector_r[i]);
                shared
                    .last_gain_reduction_db
                    .set((gain_l.gain_db + gain_r.gain_db) * 0.5);
                let makeup_linear = dynamics_core::db_to_linear(
                    inst.processor.makeup.resolve_db(&inst.processor.computer),
                );
                let wet_l = main_l[i] * gain_l.gain_linear * makeup_linear;
                let wet_r = main_r[i] * gain_r.gain_linear * makeup_linear;
                out_l[i] = main_l[i] * (1.0 - mix) + wet_l * mix;
                out_r[i] = main_r[i] * (1.0 - mix) + wet_r * mix;
            }
            segment_start = segment_end;
            if segment_start >= frame_count {
                break;
            }
        }

        CLAP_PROCESS_CONTINUE
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x434d_5052; // "CMPR"
const STATE_VERSION: u32 = 1;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(
            stream,
            buf[filled..].as_mut_ptr() as *mut c_void,
            (buf.len() - filled) as u64,
        );
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
        if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes())
            || !stream_write_all(stream, &STATE_VERSION.to_le_bytes())
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let value = inst.param_value(id).unwrap_or(0.0);
            if !stream_write_all(stream, &value.to_le_bytes()) {
                return false;
            }
        }
        true
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        // Main thread, possibly during `process`: only the atomics; `process`
        // re-derives from them each block.
        let inst = &shared_of(plugin).shared;
        let mut magic_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut magic_buf)
            || u32::from_le_bytes(magic_buf) != STATE_MAGIC
        {
            return false;
        }
        let mut version_buf = [0u8; 4];
        if !stream_read_exact(stream, &mut version_buf)
            || u32::from_le_bytes(version_buf) != STATE_VERSION
        {
            return false;
        }
        for id in 0..PARAM_COUNT {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            inst.apply_param_value(id, f64::from_le_bytes(buf));
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// com.slimphonic.dynamics.meter: reports `last_gain_reduction_db`

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        (*out).gain_reduction_db = shared_of(plugin).shared.last_gain_reduction_db.get();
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
        } else if id == CLAP_EXT_DYNAMICS_METER {
            &DYNAMICS_METER_EXT as *const ClapPluginDynamicsMeter as *const c_void
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

// clap.audio-ports: one main stereo pair plus an optional sidechain

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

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

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(spec) = PARAM_SPECS.get(index as usize) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = index;
        info.cookie = std::ptr::null_mut();
        write_c_string(&mut info.name, spec.name);
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE
            | if spec.stepped {
                CLAP_PARAM_IS_STEPPED
            } else {
                0
            };
        info.min_value = spec.min;
        info.max_value = spec.max;
        info.default_value = spec.default;
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        match shared_of(plugin).shared.param_value(param_id) {
            Some(v) => {
                *out_value = v;
                true
            }
            None => false,
        }
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let text = match param_id {
            PARAM_THRESHOLD | PARAM_KNEE | PARAM_MAKEUP => format!("{value:+.1} dB"),
            PARAM_ATTACK | PARAM_RELEASE => format!("{value:.1} ms"),
            PARAM_RATIO => format!("{value:.1}:1"),
            PARAM_MIX | PARAM_STEREO_LINK => format!("{value:.0}%"),
            PARAM_SIDECHAIN_HP | PARAM_SIDECHAIN_LP => format!("{value:.0} Hz"),
            PARAM_AUTO_RELEASE | PARAM_AUTO_MAKEUP | PARAM_EXTERNAL_SIDECHAIN => {
                if value >= 0.5 {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            _ => return false,
        };
        let dst = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
        write_c_string(dst, &text);
        true
    })
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Ok(text) = CStr::from_ptr(text).to_str() else {
            return false;
        };
        let numeric: String = text
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
            .collect();
        match numeric.parse::<f64>() {
            Ok(v) => {
                *out_value = v;
                true
            }
            Err(_) => false,
        }
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        if in_events.is_null() {
            return;
        }
        // Either thread; only the atomics (`process` re-derives each block).
        let inst = &shared_of(plugin).shared;
        let events = &*in_events;
        let n = (events.size)(in_events);
        for i in 0..n {
            let header = (events.get)(in_events, i);
            if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            inst.apply_param_value(ev.param_id, ev.value);
        }
    })
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.compressor";
const PLUGIN_NAME: &CStr = c"Slim Compressor";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr =
    c"A feedforward compressor with sidechain filtering, auto release/makeup, and parallel mix";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_COMPRESSOR: &CStr = c"compressor";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_COMPRESSOR.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    clap_abi::ffi_guard(0, || 1)
}
unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    clap_abi::ffi_guard(std::ptr::null(), || {
        if index != 0 {
            return std::ptr::null();
        }
        static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
        DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
    })
}
unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
            return std::ptr::null();
        };
        if id != PLUGIN_ID.to_str().unwrap() {
            return std::ptr::null();
        }
        let instance = Box::new(PluginInstance::new(host));
        let plugin = ClapPlugin {
            desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
            plugin_data: Box::into_raw(instance) as *mut c_void,
            init: plugin_init,
            destroy: plugin_destroy,
            activate: plugin_activate,
            deactivate: plugin_deactivate,
            start_processing: plugin_start_processing,
            stop_processing: plugin_stop_processing,
            reset: plugin_reset,
            process: plugin_process,
            get_extension: plugin_get_extension,
            on_main_thread: plugin_on_main_thread,
        };
        clap_abi::into_guarded_plugin(plugin)
    })
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn entry_deinit() {
    clap_abi::ffi_guard((), || {})
}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    clap_abi::ffi_guard(std::ptr::null(), || {
        let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
        if id == CLAP_PLUGIN_FACTORY_ID {
            &FACTORY as *const ClapPluginFactory as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

#[no_mangle]
#[allow(non_upper_case_globals)]
pub static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

#[cfg(test)]
mod scratch_alloc_tests {
    use super::*;

    /// `events` used to be a local `Vec::new()` rebuilt every
    /// `plugin_process` call (found by an adversarial performance
    /// review) -- now a persisted `PluginInstance` field, `clear()`-ed
    /// rather than reallocated.
    #[test]
    fn events_does_not_reallocate_once_warmed_up() {
        let mut instance = PluginInstance::new(std::ptr::null());
        let inst = instance.audio.get_mut();

        // Warm-up, deliberately excluded from the count.
        inst.events.push((0, 0, 0.0));
        inst.events.clear();

        let before = crate::alloc_tracking::thread_alloc_count();
        for _ in 0..50 {
            inst.events.clear();
            inst.events.push((0, 0, 0.0));
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "expected zero heap allocations across 50 repeated clear+push cycles once events has grown past zero capacity once");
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
