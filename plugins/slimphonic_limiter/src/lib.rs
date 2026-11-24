//! The bundled Limiter, a CLAP effect: a true-peak brick-wall limiter whose output never
//! passes its ceiling (`gain_path.rs`: required gain, held minimum, upward-only release, a
//! moving average, applied to audio delayed by the same window), with lookahead, a
//! delta-monitor mode (ignored while the host renders offline), an input Gain with an
//! optional Match (`input_gain.rs`) on top of `crates/dynamics_core` and `crates/loudness`. Lookahead is latched at `activate`; a
//! change asks the host to restart once it has rested for `RESTART_SETTLE_MS`, and until
//! then the old latency keeps running and is the one reported. Implements `clap.state` and `com.slimphonic.dynamics.meter`;
//! `ui/limiter_ui.rs` computes LUFS host-side from the tapped output. No sidechain port.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap slimphonic_limiter
//!
//! Every parameter is a plain atomic read fresh each block. Main-thread callbacks
//! (`state_load`, `params.*`, `latency.get`) touch only atomics (see
//! `PluginInstance`).

use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, returns_true, write_c_string, Instance,
    LatencyCell, ParamSpec, PluginInfo, PluginLatency, PluginParams, PluginRender, RenderMode,
    SegmentWalker,
};
use dynamics_core::time_to_coeff_f64;
use gain_path::{Channel, Curve};
use input_gain::InputGain;
use std::ffi::{c_char, c_void, CStr};

mod gain_path;
mod input_gain;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters: deliberately no Attack or Ratio (the gain path is a brick wall).

// In signal order: the input stage, the ceiling, the lookahead and release, the detector, the output.
const PARAM_GAIN: u32 = 0;
const PARAM_CEILING: u32 = 1;
const PARAM_KNEE: u32 = 2;
const PARAM_LOOKAHEAD: u32 = 3;
const PARAM_RELEASE: u32 = 4;
const PARAM_AUTO_RELEASE: u32 = 5;
const PARAM_STEREO_LINK: u32 = 6;
const PARAM_TRUE_PEAK: u32 = 7;
const PARAM_MATCH: u32 = 8;
const PARAM_DELTA_MONITOR: u32 = 9;
const PARAM_COUNT: u32 = 10;

/// The Gain parameter's range in dB, also what the stage clamps what it reads to.
const GAIN_RANGE_DB: (f64, f64) = (0.0, 24.0);

static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::new("Gain", GAIN_RANGE_DB.0, GAIN_RANGE_DB.1, 0.0),
    ParamSpec::new("Ceiling", -3.0, 0.0, -1.0),
    ParamSpec::new("Knee", 0.0, 12.0, 1.0),
    ParamSpec::new("Lookahead", 0.0, 10.0, 3.0),
    ParamSpec::new("Release", 1.0, 2000.0, 100.0),
    ParamSpec::new("Auto Release", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Stereo Link", 0.0, 100.0, 100.0),
    ParamSpec::new("True Peak", 0.0, 1.0, 1.0).stepped(),
    ParamSpec::new("Match", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::new("Delta Monitor", 0.0, 1.0, 0.0).stepped(),
];

/// The longest Lookahead parameter value, in ms.
const MAX_LOOKAHEAD_MS: f32 = 10.0;
/// How long the wanted latency must have stayed put before the host is asked to restart,
/// so a Lookahead drag costs one restart, not one per value it passes.
const RESTART_SETTLE_MS: f32 = 250.0;
/// Auto Release re-reads the applied gain every this many frames from `activate`.
const AUTO_RELEASE_GRID: u64 = 64;
const AUTO_RELEASE_FAST_MS: f64 = 30.0;
const AUTO_RELEASE_SLOW_MS: f64 = 400.0;
const AUTO_RELEASE_FULLY_ENGAGED_DB: f64 = 12.0;

/// What both threads touch: atomics only.
struct Shared {
    params: [AtomicF32; PARAM_COUNT as usize],
    /// For the meter (main thread).
    last_gain_reduction_db: AtomicF32,
    /// The latency running, set by `activate` for `latency.get` (main thread): a Lookahead
    /// change only asks for a restart, and the host reads the new latency after it.
    latency: LatencyCell,
    render: RenderMode,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }

    /// The mode is read live (Delta Monitor), nothing is built differently.
    fn render_mode_needs_restart(&self) -> bool {
        false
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
            PARAM_GAIN | PARAM_CEILING | PARAM_KNEE => format!("{value:+.2} dB"),
            PARAM_RELEASE | PARAM_LOOKAHEAD => format!("{value:.1} ms"),
            PARAM_STEREO_LINK => format!("{value:.0}%"),
            PARAM_AUTO_RELEASE | PARAM_TRUE_PEAK | PARAM_MATCH | PARAM_DELTA_MONITOR => {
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

/// Lookahead in frames for a parameter value: 1 at 0 ms.
fn lookahead_frames(ms: f32, sample_rate: f32) -> usize {
    ((ms.clamp(0.0, MAX_LOOKAHEAD_MS) / 1000.0 * sample_rate).round() as usize).max(1)
}

/// The latency of a lookahead of `n` frames: the audio is delayed by `n - 1` plus the
/// detector's group delay.
fn latency_frames(n: usize) -> u32 {
    (n - 1 + gain_path::DETECTOR_DELAY) as u32
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f32,
    /// The lookahead in frames, latched by `activate`.
    n: usize,
    /// The wanted latency seen at the last block's end, the frames it has stayed that
    /// since, and whether the host was asked to restart for it: a drag restarts once.
    seen_latency: u32,
    steady_frames: u32,
    asked: bool,
    /// `RESTART_SETTLE_MS` in frames.
    settle_frames: u32,
    curve: Curve,
    release_coef: f64,
    /// Frames since `activate`, for Auto Release's grid.
    frame: u64,
    /// The gain applied to the last frame, per channel, in dB.
    applied_db: (f64, f64),
    left: Channel,
    right: Channel,
    gain: InputGain,
    /// The deepest applied gain (dB, either channel) since the last publish.
    deepest_db: f64,
    /// This block's own `(time, param_id, value)` events, bucketed once
    /// up front -- persisted and `clear()`-ed (never reallocated) each
    /// `plugin_process` call.
    events: clap_plugin_support::ParamEvents,
}

impl AudioState {
    /// Allocates every line and latches the lookahead the params ask for.
    fn new(sample_rate: f32, shared: &Shared) -> Self {
        let max_n = lookahead_frames(MAX_LOOKAHEAD_MS, sample_rate);
        let n = lookahead_frames(shared.params[PARAM_LOOKAHEAD as usize].get(), sample_rate);
        debug_assert!(n <= max_n);
        let (mut left, mut right) = (Channel::new(max_n), Channel::new(max_n));
        left.latch(n);
        right.latch(n);
        let mut state = Self {
            sample_rate,
            n,
            seen_latency: latency_frames(n),
            steady_frames: 0,
            asked: false,
            settle_frames: (RESTART_SETTLE_MS / 1000.0 * sample_rate) as u32,
            curve: Curve::new(0.0, 0.0),
            release_coef: 1.0,
            frame: 0,
            applied_db: (0.0, 0.0),
            left,
            right,
            gain: InputGain::new(
                max_n + gain_path::DETECTOR_DELAY,
                latency_frames(n) as usize,
                sample_rate,
                shared.params[PARAM_GAIN as usize].get(),
                shared.params[PARAM_MATCH as usize].get() >= 0.5,
            ),
            deepest_db: 0.0,
            events: clap_plugin_support::ParamEvents::new(),
        };
        state.apply_derived_state(shared);
        state
    }

    /// Applies `params` (indices into this block's events) to the atomics,
    /// then re-derives from them.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>) {
        for &(_, id, value) in &self.events[params] {
            shared.set_value(id, value);
        }
        self.apply_derived_state(shared);
    }

    fn apply_derived_state(&mut self, shared: &Shared) {
        let p = |id: u32| shared.params[id as usize].get();
        self.curve = Curve::new(p(PARAM_CEILING), p(PARAM_KNEE));
        self.gain.set_targets(p(PARAM_GAIN), p(PARAM_MATCH) >= 0.5);
        // Auto Release picks its own time on the frame grid.
        if p(PARAM_AUTO_RELEASE) < 0.5 {
            self.release_coef = self.release_coef_for(p(PARAM_RELEASE));
        }
    }

    /// The latency of the lookahead the params ask for now: what the host's restart will
    /// latch, never what `latency.get` answers before it.
    fn wanted_latency(&self, shared: &Shared) -> u32 {
        let ms = shared.params[PARAM_LOOKAHEAD as usize].get();
        latency_frames(lookahead_frames(ms, self.sample_rate))
    }

    /// The one-pole factor of a release time in ms.
    fn release_coef_for(&self, release_ms: f32) -> f64 {
        time_to_coeff_f64(f64::from(release_ms) / 1000.0, f64::from(self.sample_rate))
    }

    /// Asks the host to restart once the params have wanted another latency than the
    /// running one for `settle_frames` in a row: nothing while the wish keeps moving, one
    /// request per settled wish (a host that ignores it is asked again at the next change).
    /// `frames` is the block just processed, silent ones included.
    ///
    /// # Safety
    /// `host` is null or the host the plugin was created with.
    unsafe fn ask_for_restart_on_lookahead_change(
        &mut self,
        host: *const ClapHost,
        shared: &Shared,
        frames: usize,
    ) {
        let wanted = self.wanted_latency(shared);
        if wanted != self.seen_latency {
            self.seen_latency = wanted;
            self.steady_frames = 0;
            self.asked = false;
            return;
        }
        self.steady_frames = self.steady_frames.saturating_add(frames as u32);
        if wanted != self.active_latency()
            && !self.asked
            && self.steady_frames >= self.settle_frames
            && !host.is_null()
        {
            self.asked = true;
            ((*host).request_restart)(host);
        }
    }

    /// The status a block that rendered fine ends with: the plugin stays awake until it
    /// has asked for the restart a Lookahead change needs (asleep, its settle count would
    /// never complete), and may sleep once the gain is back at rest.
    fn status_when_idle(&self, shared: &Shared) -> i32 {
        let restart_pending = !self.asked && self.wanted_latency(shared) != self.active_latency();
        if restart_pending || shared.last_gain_reduction_db.get().abs() > GAIN_AT_REST_DB {
            CLAP_PROCESS_CONTINUE
        } else {
            CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
        }
    }

    fn active_latency(&self) -> u32 {
        latency_frames(self.n)
    }

    /// Auto Release: the release time follows how hard the gain is working, re-read on
    /// a fixed frame grid so it does not depend on the host's block size.
    fn auto_release(&mut self, applied_db: f64) {
        if self.frame.is_multiple_of(AUTO_RELEASE_GRID) {
            let engagement = (-applied_db / AUTO_RELEASE_FULLY_ENGAGED_DB).clamp(0.0, 1.0);
            let ms =
                AUTO_RELEASE_FAST_MS + (AUTO_RELEASE_SLOW_MS - AUTO_RELEASE_FAST_MS) * engagement;
            self.release_coef = self.release_coef_for(ms as f32);
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let shared = Shared {
        params: std::array::from_fn(|i| AtomicF32::new(PARAM_SPECS[i].default as f32)),
        last_gain_reduction_db: AtomicF32::new(0.0),
        latency: LatencyCell::new(0),
        render: RenderMode::default(),
    };
    let audio = AudioState::new(48_000.0, &shared);
    shared.latency.set(audio.active_latency());
    Instance::new(host, shared, audio)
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
        // Allocates the lines and latches the lookahead: activate, never the callback.
        *inst = AudioState::new(sample_rate.max(1.0) as f32, shared);
        shared.latency.set(inst.active_latency());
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
        let inst = Plugin::audio_of(plugin);
        inst.left.reset();
        inst.right.reset();
        inst.gain.reset();
        inst.frame = 0;
        inst.applied_db = (0.0, 0.0);
        inst.deepest_db = 0.0;
    })
}

const CLAP_PROCESS_CONTINUE: i32 = 1;
const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;

/// How close to its rest the gain must be before `process` lets the host
/// sleep the plugin (`CLAP_PROCESS_CONTINUE_IF_NOT_QUIET`).
const GAIN_AT_REST_DB: f32 = 0.01;

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let host = Plugin::host_of(plugin);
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
            inst.ask_for_restart_on_lookahead_change(host, shared, frame_count);
            return CLAP_PROCESS_CONTINUE;
        }
        let output = &mut *proc.audio_outputs;
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        if proc.audio_inputs_count == 0 || (*proc.audio_inputs).data32.is_null() {
            out_l.fill(0.0);
            out_r.fill(0.0);
            inst.apply_params(shared, 0..inst.events.len());
            inst.ask_for_restart_on_lookahead_change(host, shared, frame_count);
            return CLAP_PROCESS_CONTINUE;
        }
        let main_in = &*proc.audio_inputs;
        let main_l = std::slice::from_raw_parts(*main_in.data32, frame_count);
        let main_r = if main_in.channel_count >= 2 {
            std::slice::from_raw_parts(*main_in.data32.add(1), frame_count)
        } else {
            main_l
        };

        let mut walk = SegmentWalker::new(frame_count);
        while let Some(segment) = walk.next(&inst.events) {
            inst.apply_params(shared, segment.params);
            let p = |id: u32| shared.params[id as usize].get();
            let delta_monitor = p(PARAM_DELTA_MONITOR) >= 0.5 && !shared.render.is_offline();
            let true_peak = p(PARAM_TRUE_PEAK) >= 0.5;
            let auto_release = p(PARAM_AUTO_RELEASE) >= 0.5;
            let link = (p(PARAM_STEREO_LINK) / 100.0).clamp(0.0, 1.0) as f64;
            for i in segment.frames {
                let curve = inst.curve;
                let (push, matched) = inst.gain.next();
                let g_l = inst.left.required_db(main_l[i] * push, true_peak, &curve);
                let g_r = inst.right.required_db(main_r[i] * push, true_peak, &curve);
                let lowest = g_l.min(g_r);
                if auto_release {
                    inst.auto_release((inst.applied_db.0 + inst.applied_db.1) * 0.5);
                }
                inst.frame += 1;
                let coef = inst.release_coef;
                inst.applied_db = (
                    inst.left.smooth(g_l - link * (g_l - lowest), coef),
                    inst.right.smooth(g_r - link * (g_r - lowest), coef),
                );
                let (dl, dr) = (inst.left.delayed(), inst.right.delayed());
                let applied_db = inst.applied_db;
                let (limited_l, limited_r) = (
                    dl * decibel::db_to_gain_f64(applied_db.0) as f32,
                    dr * decibel::db_to_gain_f64(applied_db.1) as f32,
                );
                inst.deepest_db = inst.deepest_db.min(applied_db.0).min(applied_db.1);
                let (result_l, result_r) = if delta_monitor {
                    (dl - limited_l, dr - limited_r)
                } else {
                    (limited_l, limited_r)
                };
                // Match: back down by the Gain this frame's audio was pushed with.
                (out_l[i], out_r[i]) = (result_l * matched, result_r * matched);
            }
        }
        // The block's deepest reduction, so a short peak inside it shows in the trace.
        shared.last_gain_reduction_db.set(inst.deepest_db as f32);
        inst.deepest_db = 0.0;
        inst.ask_for_restart_on_lookahead_change(host, shared, frame_count);

        // Asleep mid-release, the host would wake the plugin to a stale gain reduction.
        inst.status_when_idle(shared)
    })
}

// clap.latency, clap.render

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();
static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

// clap.state: params only

const STATE_MAGIC: u32 = 0x4c49_4d54; // "LIMT"
const STATE_VERSION: u32 = 2;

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
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
            (CLAP_EXT_DYNAMICS_METER, ext(&DYNAMICS_METER_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
        ],
    )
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

const PLUGIN_ID: &CStr = c"com.slimphonic.limiter";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Limiter",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A true-peak brick-wall limiter with lookahead, input gain and delta monitoring",
    features: &[c"audio-effect", c"limiter"],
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
mod ceiling_tests;
#[cfg(test)]
mod gain_tests;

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
            super::PARAM_DELTA_MONITOR,
            1.0,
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
