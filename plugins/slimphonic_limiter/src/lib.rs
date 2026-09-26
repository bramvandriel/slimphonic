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
use dither::TpdfDither;
use dynamics_core::{
    db_to_linear, linear_to_db, link_levels, EnvelopeFollower, GainComputer, GainMode,
    LookaheadBuffer, TruePeakDetector,
};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(test)]
mod alloc_tracking;

/// `#[cfg(test)]`-only counting allocator -- see `alloc_tracking`'s own
/// doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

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

struct ParamSpec {
    name: &'static str,
    min: f64,
    max: f64,
    default: f64,
    stepped: bool,
}

const PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec {
        name: "Ceiling",
        min: -3.0,
        max: 0.0,
        default: -0.3,
        stepped: false,
    },
    ParamSpec {
        name: "Release",
        min: 1.0,
        max: 2000.0,
        default: 100.0,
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
        name: "Lookahead",
        min: 0.0,
        max: 10.0,
        default: 3.0,
        stepped: false,
    },
    ParamSpec {
        name: "True Peak",
        min: 0.0,
        max: 1.0,
        default: 1.0,
        stepped: true,
    },
    ParamSpec {
        name: "Stereo Link",
        min: 0.0,
        max: 100.0,
        default: 100.0,
        stepped: false,
    },
    ParamSpec {
        name: "Knee",
        min: 0.0,
        max: 12.0,
        default: 1.0,
        stepped: false,
    },
    ParamSpec {
        name: "Delta Monitor",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Dither",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    },
    ParamSpec {
        name: "Dither Bit Depth",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: true,
    }, // 0 = 16-bit, 1 = 24-bit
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
    events: Vec<(u32, u32, f64)>,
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

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed.
struct PluginInstance {
    host: *const ClapHost,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `host` is immutable and the host's callbacks this plugin uses
// are `[thread-safe]`. `shared` is atomics only. `audio` is only
// ever dereferenced through `audio_of`, and only from `process` and
// `reset` (audio thread) or `activate`/`deactivate`/`destroy` (main
// thread, while no processing can happen); CLAP never runs two of those at
// once, so at most one `&mut AudioState` exists. The main-thread callbacks
// that may run alongside `process` (`params.*`, `state.*` and the other
// getters) read and write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0;
        let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
        Self {
            host,
            shared: Shared {
                params,
                last_gain_reduction_db: AtomicF32::new(0.0),
                latency: AtomicU32::new(0),
            },
            audio: UnsafeCell::new(AudioState {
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
        inst.envelope_l = EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, inst.sample_rate);
        inst.envelope_r = EnvelopeFollower::new(FIXED_ATTACK_SECS, 0.1, inst.sample_rate);
        inst.apply_derived_state(shared);
        shared
            .latency
            .store(inst.current_latency_samples(), Ordering::Relaxed);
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
        let inst = audio_of(plugin);
        inst.envelope_l.reset();
        inst.envelope_r.reset();
        inst.true_peak_l.reset();
        inst.true_peak_r.reset();
        inst.lookahead_l.reset();
        inst.lookahead_r.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let host = shared_of(plugin).host;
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

        CLAP_PROCESS_CONTINUE
    })
}

// clap.latency

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        shared_of(plugin).shared.latency.load(Ordering::Relaxed)
    })
}
static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.state: params only, not the dither PRNG state (a fresh seed on
// reload is fine)

const STATE_MAGIC: u32 = 0x4c49_4d54; // "LIMT"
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

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

// clap.audio-ports: one stereo in/out, no sidechain

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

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

const PLUGIN_ID: &CStr = c"com.slimphonic.limiter";
const PLUGIN_NAME: &CStr = c"Slim Limiter";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr =
    c"A true-peak brick-wall limiter with lookahead, delta monitoring, and dither";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_LIMITER: &CStr = c"limiter";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_LIMITER.as_ptr(),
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
