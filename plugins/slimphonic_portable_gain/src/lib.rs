//! Experimental: a minimal CLAP effect carrying its own native GUI, so
//! it works the same in Slimphonic or any other CLAP host. Every other
//! bundled plugin has no `clap.gui` (its panel is drawn by the host);
//! this one is the experiment in the other direction, rendering itself
//! via `clap.gui`'s `x11` API, the other side of `src/embedded_gui.rs`.
//! GUI toolkit: `baseview` + `egui-baseview`, a scoped exception to the
//! no-second-toolkit rule. DSP: trivial Drive + Output through
//! `waveshaping::TanhSaturate` via `Adaa`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_portable_gain.so portable_gain.clap.tmp && mv portable_gain.clap.tmp portable_gain.clap
//!
//! `process` and the `clap.gui` callbacks share only the two param
//! atomics; the DSP state is the audio thread's alone and the GUI state the
//! main thread's (see `Shared`).

mod gui;

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, write_c_string, Instance, MainThreadCell, ParamSpec, PluginInfo,
    PluginParams,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::Arc;
use waveshaping::{Adaa, TanhSaturate};

const PARAM_DRIVE_DB: u32 = 0;
const PARAM_OUTPUT_DB: u32 = 1;
const TOTAL_PARAM_COUNT: u32 = 2;

const DRIVE_MIN_DB: f64 = 0.0;
const DRIVE_MAX_DB: f64 = 24.0;
const OUTPUT_MIN_DB: f64 = -24.0;
const OUTPUT_MAX_DB: f64 = 24.0;

const DRIVE_SMOOTH_MS: f32 = 15.0;
const OUTPUT_SMOOTH_MS: f32 = 15.0;

/// Both parameters in id order: name, range and default.
static PARAM_SPECS: [ParamSpec; TOTAL_PARAM_COUNT as usize] = [
    ParamSpec::new("Drive", DRIVE_MIN_DB, DRIVE_MAX_DB, 0.0),
    ParamSpec::new("Output", OUTPUT_MIN_DB, OUTPUT_MAX_DB, 0.0),
];

pub(crate) fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

const MAX_BLOCK_FRAMES: usize = 8192;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// `clap.gui` state: main thread only, reached through `gui::gui_of`.
    /// First, so it drops before the rest, as it always has.
    gui: MainThreadCell<Option<gui::GuiState>>,
    // `Arc`, so the GUI (on baseview's event loop thread) holds handles to
    // the same atomics the audio thread reads: no locks, no queue.
    drive_db: Arc<AtomicF32>,
    output_db: Arc<AtomicF32>,
}

impl PluginParams for Shared {
    const COUNT: u32 = TOTAL_PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn set_value(&self, id: u32, value: f64) {
        match id {
            PARAM_DRIVE_DB => self.drive_db.set(value as f32),
            PARAM_OUTPUT_DB => self.output_db.set(value as f32),
            _ => {}
        }
    }

    fn value(&self, id: u32) -> Option<f64> {
        Some(match id {
            PARAM_DRIVE_DB => self.drive_db.get() as f64,
            PARAM_OUTPUT_DB => self.output_db.get() as f64,
            _ => return None,
        })
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Some(match id {
            PARAM_DRIVE_DB | PARAM_OUTPUT_DB => format!("{value:+.1} dB"),
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,

    left: Adaa<TanhSaturate>,
    right: Adaa<TanhSaturate>,
    drive_smoother: OnePoleSmoother,
    output_smoother: OnePoleSmoother,
}

impl AudioState {
    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.left = Adaa::new(TanhSaturate);
        self.right = Adaa::new(TanhSaturate);
        self.drive_smoother = OnePoleSmoother::new(shared.drive_db.get(), DRIVE_SMOOTH_MS, sr);
        self.output_smoother = OnePoleSmoother::new(shared.output_db.get(), OUTPUT_SMOOTH_MS, sr);
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    fn process_block(
        &mut self,
        shared: &Shared,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        self.drive_smoother.set_target(
            shared
                .drive_db
                .get()
                .clamp(DRIVE_MIN_DB as f32, DRIVE_MAX_DB as f32),
        );
        self.output_smoother.set_target(
            shared
                .output_db
                .get()
                .clamp(OUTPUT_MIN_DB as f32, OUTPUT_MAX_DB as f32),
        );

        let n = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        for i in 0..n {
            let drive_linear = db_to_linear(self.drive_smoother.tick());
            let output_linear = db_to_linear(self.output_smoother.tick());
            out_l[i] = self.left.process(in_l[i] * drive_linear) * output_linear;
            out_r[i] = self.right.process(in_r[i] * drive_linear) * output_linear;
        }
    }
}

/// The instance behind `plugin_data`: `Shared` (the params and the
/// main-thread GUI cell) for every callback, `AudioState` for the
/// audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    let sample_rate = 48_000.0f32;
    Instance::new(
        host,
        Shared {
            gui: MainThreadCell::new(None),
            drive_db: Arc::new(AtomicF32::new(
                PARAM_SPECS[PARAM_DRIVE_DB as usize].default as f32,
            )),
            output_db: Arc::new(AtomicF32::new(
                PARAM_SPECS[PARAM_OUTPUT_DB as usize].default as f32,
            )),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            left: Adaa::new(TanhSaturate),
            right: Adaa::new(TanhSaturate),
            drive_smoother: OnePoleSmoother::new(
                PARAM_SPECS[PARAM_DRIVE_DB as usize].default as f32,
                DRIVE_SMOOTH_MS,
                sample_rate,
            ),
            output_smoother: OnePoleSmoother::new(
                PARAM_SPECS[PARAM_OUTPUT_DB as usize].default as f32,
                OUTPUT_SMOOTH_MS,
                sample_rate,
            ),
        },
    )
}

/// Test conveniences over the split state: the tests drive the DSP
/// directly, without the C ABI.
#[cfg(test)]
struct PluginInstance(Plugin);

#[cfg(test)]
impl PluginInstance {
    fn new() -> Self {
        Self(new_instance(std::ptr::null()))
    }

    fn set_value(&self, id: u32, value: f64) {
        self.0.shared().set_value(id, value)
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.0.shared().value(id)
    }

    fn activate(&mut self, sample_rate: f64) {
        let (shared, audio) = self.0.parts_mut();
        audio.activate(shared, sample_rate)
    }

    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let (shared, audio) = self.0.parts_mut();
        audio.process_block(shared, in_l, in_r, out_l, out_r)
    }
}

// clap_plugin vtable

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::audio_of(plugin).activate(Plugin::shared_of(plugin), sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

        if !proc.in_events.is_null() {
            let events = &*proc.in_events;
            let n = (events.size)(proc.in_events);
            for i in 0..n {
                let header = (events.get)(proc.in_events, i);
                if header.is_null()
                    || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
                    || (*header).event_type != CLAP_EVENT_PARAM_VALUE
                {
                    continue;
                }
                let ev = &*(header as *const ClapEventParamValue);
                shared.set_value(ev.param_id, ev.value);
            }
        }

        if proc.audio_inputs_count == 0 || proc.audio_outputs_count == 0 || frame_count == 0 {
            return CLAP_PROCESS_CONTINUE;
        }
        let input = &*proc.audio_inputs;
        let output = &mut *proc.audio_outputs;
        if input.channel_count < 2
            || output.channel_count < 2
            || input.data32.is_null()
            || output.data32.is_null()
        {
            return CLAP_PROCESS_CONTINUE;
        }
        let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
        let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
        let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
        let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

        inst.process_block(shared, in_l, in_r, out_l, out_r);
        CLAP_PROCESS_CONTINUE
    })
}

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
        } else if id == CLAP_EXT_STATE {
            &STATE_EXT as *const ClapPluginState as *const c_void
        } else if id == CLAP_EXT_GUI {
            &gui::GUI_EXT as *const ClapPluginGui as *const c_void
        } else {
            std::ptr::null()
        }
    })
}

// clap.audio-ports: one stereo input, one stereo output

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

// clap.state

const STATE_MAGIC: u32 = 0x5047_414e; // "PGAN" (Portable GAiN)
const STATE_VERSION: u32 = 1;

static STATE_EXT: ClapPluginState = Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>();

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.portablegain";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Portable Gain (experimental)",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"Experimental: a minimal Drive/Output effect that carries its own native GUI (baseview + egui) so it looks the same in Slimphonic and in other CLAP hosts",
    features: &[c"audio-effect", c"distortion"],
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
mod tests {
    use super::*;

    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new();
        for &(id, value) in params {
            inst.set_value(id, value);
        }
        inst.activate(sample_rate);
        inst
    }

    fn run_sine(inst: &mut PluginInstance, freq: f32, sample_rate: f32, n: usize) -> Vec<f32> {
        let in_block: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin() * 0.5)
            .collect();
        let mut out_l = vec![0.0f32; n];
        let mut out_r = vec![0.0f32; n];
        inst.process_block(&in_block, &in_block, &mut out_l, &mut out_r);
        out_l
    }

    #[test]
    fn zero_drive_leaves_a_quiet_signal_essentially_unchanged() {
        let mut inst =
            instance_with_params(48_000.0, &[(PARAM_DRIVE_DB, 0.0), (PARAM_OUTPUT_DB, 0.0)]);
        let out = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = out[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(
            (peak - 0.5).abs() < 0.05,
            "expected an undriven quiet signal to pass through near its own peak, got {peak}"
        );
    }

    #[test]
    fn high_drive_visibly_saturates_the_peaks() {
        let mut inst =
            instance_with_params(48_000.0, &[(PARAM_DRIVE_DB, 24.0), (PARAM_OUTPUT_DB, 0.0)]);
        let out = run_sine(&mut inst, 200.0, 48_000.0, 4096);
        let peak = out[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        // ADAA's finite difference can overshoot tanh's ceiling by a hair at
        // a peak sample; expected and harmless.
        assert!(
            peak > 0.85 && peak < 1.01,
            "expected the driven signal to sit near the tanh curve's own ceiling, got {peak}"
        );
    }

    #[test]
    fn output_trim_scales_the_result() {
        let mut quiet =
            instance_with_params(48_000.0, &[(PARAM_DRIVE_DB, 0.0), (PARAM_OUTPUT_DB, -6.0)]);
        let out = run_sine(&mut quiet, 200.0, 48_000.0, 4096);
        let peak = out[1000..]
            .iter()
            .cloned()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        let expected = 0.5 * db_to_linear(-6.0);
        assert!(
            (peak - expected).abs() < 0.02,
            "expected -6dB output trim to halve-ish the peak, got {peak} (expected ~{expected})"
        );
    }

    #[test]
    fn state_round_trips_every_parameter() {
        let inst = PluginInstance::new();
        inst.set_value(PARAM_DRIVE_DB, 12.0);
        inst.set_value(PARAM_OUTPUT_DB, -3.0);

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&STATE_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
        for index in 0..TOTAL_PARAM_COUNT {
            let id = index;
            bytes.extend_from_slice(&inst.value(id).unwrap().to_le_bytes());
        }

        let loaded = PluginInstance::new();
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(magic, STATE_MAGIC);
        assert_eq!(version, STATE_VERSION);
        let mut offset = 8;
        for index in 0..TOTAL_PARAM_COUNT {
            let id = index;
            let value = f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            loaded.set_value(id, value);
            offset += 8;
        }
        assert_eq!(loaded.value(PARAM_DRIVE_DB), Some(12.0));
        assert_eq!(loaded.value(PARAM_OUTPUT_DB), Some(-3.0));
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
