//! The bundled Transient Shaper, a CLAP effect: a thin wrapper over
//! `transient_core::TransientShaper` (a two-band, threshold-free shaper with a short
//! lookahead). Implements `clap.state`, `clap.latency` (the lookahead) and
//! `com.slimphonic.dynamics.meter` (the high band's applied gain, signed: a boost is positive).
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap transient_shaper
//!
//! Every parameter is a plain atomic read fresh each block; main-thread callbacks
//! (`state_load`, `params.*`, `latency.get`) touch only atomics (see `Shared`).

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, returns_true, write_c_string, Instance,
    LatencyCell, ParamSpec, PluginInfo, PluginLatency, PluginParams, PluginRender, RenderMode,
    SegmentWalker,
};
use std::ffi::{c_char, c_void, CStr};
use transient_core::{ShaperParams, TransientShaper};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters (ids are saved state: never reorder)

const PARAM_ATTACK: u32 = 0;
const PARAM_SUSTAIN: u32 = 1;
const PARAM_DETAIL: u32 = 2;
const PARAM_TRANSIENT_LENGTH: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_ATTACK_CURVE: u32 = 5;
const PARAM_RELEASE_CURVE: u32 = 6;
const PARAM_SPLIT: u32 = 7;
const PARAM_LOW: u32 = 8;
const PARAM_DRIVE: u32 = 9;
const PARAM_MIX: u32 = 10;
const PARAM_OUTPUT: u32 = 11;
const PARAM_LINK: u32 = 12;
const PARAM_CLIP: u32 = 13;
const PARAM_COUNT: u32 = 14;

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Transient gain", -100.0, 100.0, 0.0),
    ParamSpec::new("Tail gain", -100.0, 100.0, 0.0),
    ParamSpec::new("Sensitivity", 0.0, 100.0, 0.0),
    ParamSpec::new("Transient length", 2.0, 30.0, 3.0),
    ParamSpec::new("Tail length", 50.0, 1500.0, 150.0),
    ParamSpec::new("Bite \u{2194} Round", -100.0, 100.0, 0.0),
    ParamSpec::new("Drop \u{2194} Fade", -100.0, 100.0, 0.0),
    ParamSpec::new("Low band freq", 60.0, 1000.0, 150.0),
    ParamSpec::new("Low band share", 0.0, 100.0, 60.0),
    ParamSpec::new("Drive", 0.0, 100.0, 0.0),
    ParamSpec::new("Mix", 0.0, 100.0, 100.0),
    ParamSpec::new("Output", -12.0, 12.0, 0.0),
    ParamSpec::switch("Auto level", false),
    ParamSpec::switch("Ceiling", false),
];

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// The high band's applied gain at the last hop (dB, boost positive), for the meter.
    last_gain_db: AtomicF32,
    /// The latency in effect, published by `activate` for `latency.get` (main thread).
    latency: LatencyCell,
    /// Export runs the Drive and the Clip 2x oversampled (`clap.render`).
    render: RenderMode,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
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
            PARAM_ATTACK | PARAM_SUSTAIN | PARAM_ATTACK_CURVE | PARAM_RELEASE_CURVE => {
                format!("{value:+.0}%")
            }
            PARAM_DETAIL | PARAM_LOW | PARAM_DRIVE | PARAM_MIX => format!("{value:.0}%"),
            PARAM_TRANSIENT_LENGTH => format!("{value:.1} ms"),
            PARAM_RELEASE => format!("{value:.0} ms"),
            PARAM_SPLIT => format!("{value:.0} Hz"),
            PARAM_OUTPUT => format!("{value:+.1} dB"),
            _ => Self::spec(id)?.text(value),
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    shaper: TransientShaper,
    /// This block's own `(time, param_id, value)` events -- persisted and `clear()`-ed (never
    /// reallocated) each `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    /// Applies `params` (indices into this block's events) to the atomics,
    /// then re-derives from them.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.apply_value(id, value);
        }
        self.apply_derived_state(shared);
    }

    /// Builds the core's parameters from the atomics, once per event segment (the core
    /// recomputes only what changed).
    fn apply_derived_state(&mut self, shared: &Shared) {
        let p = |id: u32| shared.params[id as usize].get();
        self.shaper.set_params(&ShaperParams {
            attack_pct: p(PARAM_ATTACK),
            sustain_pct: p(PARAM_SUSTAIN),
            detail_pct: p(PARAM_DETAIL),
            transient_ms: p(PARAM_TRANSIENT_LENGTH),
            release_ms: p(PARAM_RELEASE),
            attack_curve: p(PARAM_ATTACK_CURVE),
            release_curve: p(PARAM_RELEASE_CURVE),
            split_hz: p(PARAM_SPLIT),
            low_pct: p(PARAM_LOW),
            drive_pct: p(PARAM_DRIVE),
            mix_pct: p(PARAM_MIX),
            output_db: p(PARAM_OUTPUT),
            link: p(PARAM_LINK) >= 0.5,
            clip: p(PARAM_CLIP) >= 0.5,
        });
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0;
    let params = std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32));
    let shaper = TransientShaper::new(sample_rate);
    let latency = LatencyCell::new(shaper.latency_samples());
    Instance::new(
        host,
        Shared {
            params,
            last_gain_db: AtomicF32::new(0.0),
            latency,
            render: RenderMode::default(),
        },
        AudioState {
            sample_rate,
            shaper,
            // Room for every event a block could carry, so `push` never reallocates.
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
        // Allocates the lookahead ring: activate, never the callback.
        inst.shaper.set_sample_rate(inst.sample_rate);
        // Fixed until the next activation; a render-mode change asks the host for one.
        inst.shaper.set_oversampled(shared.render.is_offline());
        inst.apply_derived_state(shared);
        shared.latency.set(inst.shaper.latency_samples());
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
    })
}
unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).shaper.reset();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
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
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_ptr_l = *output.data32;
        let out_ptr_r = *output.data32.add(1);

        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            std::slice::from_raw_parts_mut(out_ptr_l, frame_count).fill(0.0);
            std::slice::from_raw_parts_mut(out_ptr_r, frame_count).fill(0.0);
            inst.apply_params(shared, 0..inst.events.len());
            return CLAP_PROCESS_CONTINUE;
        }
        let main_in = &*proc.audio_inputs;
        let in_ptr_l = *main_in.data32;
        let in_ptr_r = if main_in.channel_count >= 2 {
            *main_in.data32.add(1)
        } else {
            in_ptr_l
        };
        // The shaper works in place and a host may hand us the same buffers for input and
        // output, so copy first (`copy`, not `copy_nonoverlapping`: they may be one buffer).
        core::ptr::copy(in_ptr_l, out_ptr_l, frame_count);
        core::ptr::copy(in_ptr_r, out_ptr_r, frame_count);

        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            if !segment.frames.is_empty() {
                let len = segment.frames.len();
                let seg_l =
                    std::slice::from_raw_parts_mut(out_ptr_l.add(segment.frames.start), len);
                let seg_r =
                    std::slice::from_raw_parts_mut(out_ptr_r.add(segment.frames.start), len);
                inst.shaper.process_stereo(seg_l, seg_r);
            }
        }
        shared.last_gain_db.set(inst.shaper.take_shaping_peak_db());

        CLAP_PROCESS_CONTINUE
    })
}

// clap.state

const STATE_MAGIC: u32 = 0x5452_4e53; // "TRNS"
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// clap.latency: the lookahead, fixed for a sample rate (set at activate)

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.render: the Drive and the Clip 2x oversampled for Export

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

// com.slimphonic.dynamics.meter: reports the signed high-band gain (a boost is positive)

unsafe extern "C" fn dynamics_meter_get(
    plugin: *const ClapPlugin,
    out: *mut ClapDynamicsMeter,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        (*out).gain_reduction_db = Plugin::shared_of(plugin).last_gain_db.get();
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
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
        ],
    )
}

// clap.audio-ports: one main stereo pair, no sidechain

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
        if info.is_null() || index != 0 {
            return false;
        }
        let info = &mut *info;
        info.id = 0;
        write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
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

const PLUGIN_ID: &CStr = c"com.slimphonic.transient_shaper";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Transient Shaper",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A two-band, threshold-free transient shaper: attack and sustain, up or down",
    features: &[c"audio-effect", c"transient-shaper"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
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
    #[test]
    fn every_parameter_text_round_trips() {
        clap_plugin_support::assert_param_text_round_trips::<super::Shared>();
    }

    /// Once warmed up, `process` neither allocates nor frees, with every param moving
    /// mid-block.
    #[test]
    fn assert_process_never_allocates() {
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
            6.0,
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
    fn process_while_loading_states() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use clap_test_host::TestPlugin;

    /// A render-mode change while active asks the host to restart, and the
    /// restart reports the lookahead plus the Drive's and the Clip's oversamplers.
    #[test]
    fn a_render_mode_change_while_active_asks_the_host_to_restart_and_reports_the_new_latency() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }
            .expect("the plugin supports clap.render");
        assert_eq!(plugin.latency(), Some(72));
        assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
        assert_eq!(plugin.restart_requests(), 1);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        assert_eq!(plugin.latency(), Some(72 + 2 * OFFLINE_OVERSAMPLER_LATENCY));
    }

    /// `waveshaping::OfflineAdaaOversampler2x`'s latency at 48 kHz.
    const OFFLINE_OVERSAMPLER_LATENCY: u32 = 31;
}
