//! The bundled De-esser, a CLAP effect: `crates/deesser` (the high band's level against the whole
//! signal's turns the high band, or in Wide the whole signal, down by at most Range; Listen plays
//! what was removed). No latency, no tail of its own: the gain's release is the whole memory.
//! Implements `clap.state` and `com.slimphonic.dynamics.meter` (the gain reduction only).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_deesser
//!
//! Every parameter is a plain atomic; each segment between parameter events hands the crate
//! what they say. `process` returns `CLAP_PROCESS_CONTINUE_IF_NOT_QUIET` once the gain is at
//! rest, else a sleep would wake to a stale reduction.

#[cfg(test)]
mod tests;

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, port_channels, returns_true, AudioPort, Instance, ParamEvents,
    ParamSpec, PluginAudioPorts, PluginInfo, PluginParams, SegmentWalker,
};
use deesser::{DeEsser, Settings};
use std::ffi::{c_char, c_void, CStr};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder)

const PARAM_THRESHOLD: u32 = 0;
const PARAM_RANGE: u32 = 1;
const PARAM_FREQUENCY: u32 = 2;
const PARAM_BAND: u32 = 3;
const PARAM_LISTEN: u32 = 4;
const PARAM_COUNT: u32 = 5;

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Threshold", -40.0, 0.0, -20.0),
    ParamSpec::new("Range", 0.0, 24.0, 8.0),
    ParamSpec::new("Frequency", 2000.0, 12000.0, 6000.0),
    ParamSpec::choice("Band", &["Split", "Wide"], 0),
    ParamSpec::switch("Listen", false),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The last block's deepest gain in dB (at most 0; exactly 0 once at rest).
    last_gain_reduction_db: AtomicF32,
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.params.get(id as usize).map(|p| p.get() as f64)
    }

    /// Every value is clamped into its range: a loaded state may hold anything.
    fn set_value(&self, id: u32, value: f64) {
        let (Some(p), Some(spec)) = (self.params.get(id as usize), PARAM_SPECS.get(id as usize))
        else {
            return;
        };
        if value.is_finite() {
            p.set(value.clamp(spec.min, spec.max) as f32);
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_THRESHOLD | PARAM_RANGE => format!("{value:.1} dB"),
            PARAM_FREQUENCY => format!("{value:.0} Hz"),
            _ => Self::spec(id)?.text(value),
        })
    }
}

/// How close to its rest the gain must be before `process` lets the host sleep the plugin.
const GAIN_AT_REST_DB: f32 = 0.01;

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    de_esser: DeEsser,
    events: ParamEvents,
}

impl AudioState {
    fn new(sample_rate: f32) -> Self {
        Self {
            de_esser: DeEsser::new(sample_rate),
            events: ParamEvents::new(),
        }
    }

    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
    }

    /// Gives the crate what the atomics say for the next segment.
    fn configure(&mut self, shared: &Shared) {
        let p = |id: u32| shared.params[id as usize].get();
        self.de_esser.set(&Settings {
            threshold_db: p(PARAM_THRESHOLD),
            range_db: p(PARAM_RANGE),
            frequency_hz: p(PARAM_FREQUENCY),
            wide: p(PARAM_BAND) >= 0.5,
            listen: p(PARAM_LISTEN) >= 0.5,
        });
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32)),
        last_gain_reduction_db: AtomicF32::new(0.0),
    };
    Instance::new(host, shared, AudioState::new(48_000.0))
}

// clap_plugin

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        *Plugin::audio_of(plugin) = AudioState::new(sample_rate.max(1.0) as f32);
        true
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).de_esser.reset();
        Plugin::shared_of(plugin).last_gain_reduction_db.set(0.0);
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        inst.events.fill(proc.in_events);

        let io = port_channels(proc.audio_inputs, proc.audio_inputs_count, 0, 2)
            .zip(port_channels(
                proc.audio_outputs,
                proc.audio_outputs_count,
                0,
                2,
            ))
            .filter(|_| frame_count > 0);
        let Some((inputs, outputs)) = io else {
            // No audio to render: every event still lands in the atomics.
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        };
        let (out_ptr_l, out_ptr_r) = outputs;
        // Work in place on the output, which a host may share with the input (`copy`, not
        // `copy_nonoverlapping`).
        core::ptr::copy(inputs.0, out_ptr_l, frame_count);
        core::ptr::copy(inputs.1, out_ptr_r, frame_count);

        let mut deepest = 0.0_f32;
        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let f = segment.frames;
            if !f.is_empty() {
                let seg_l = std::slice::from_raw_parts_mut(out_ptr_l.add(f.start), f.len());
                let seg_r = std::slice::from_raw_parts_mut(out_ptr_r.add(f.start), f.len());
                inst.configure(shared);
                inst.de_esser.process_stereo(seg_l, seg_r);
                deepest = deepest.min(inst.de_esser.deepest_gain_db());
            }
        }
        // The meter reads 0 at rest, and a block at rest lets the host sleep the plugin.
        let at_rest = deepest.abs() <= GAIN_AT_REST_DB;
        shared
            .last_gain_reduction_db
            .set(if at_rest { 0.0 } else { deepest });
        if at_rest {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        } else {
            CLAP_PROCESS_CONTINUE
        }
    })
}

// clap.state: params only

const STATE_MAGIC: u32 = 0x4445_5353; // "DESS"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.params

static PARAMS_EXT: ClapPluginParams = Plugin::params_ext();

// com.slimphonic.dynamics.meter: the gain reduction only; the other fields keep the caller's
// defaults.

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
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_DYNAMICS_METER, ext(&DYNAMICS_METER_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
        ],
    )
}

// clap.audio-ports: one main stereo pair, no sidechain

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[AudioPort::stereo("Input")];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.deesser";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim De-esser",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description:
        c"A split-band de-esser: the high band turns down when it is loud against the whole",
    features: &[c"audio-effect", c"de-esser", c"stereo"],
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
