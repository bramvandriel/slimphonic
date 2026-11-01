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

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

use biquad::OnePoleSmoother;
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, returns_true, write_c_string, Instance, MainThreadCell, ParamSpec, PluginInfo,
    PluginParams, PluginRender, RenderMode,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use waveshaping::{Adaa, OfflineAdaaOversampler2x, TanhSaturate};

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
    /// Export renders the saturation 2x oversampled (`clap.render`).
    render: RenderMode,
    /// What `clap.latency` reports: set at each activation.
    latency: AtomicU32,
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }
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
    /// The offline (2x) path, built at activation; `None` in playback.
    oversampled: Option<[OfflineAdaaOversampler2x; 2]>,
    drive_smoother: OnePoleSmoother,
    output_smoother: OnePoleSmoother,
}

impl AudioState {
    fn activate(&mut self, shared: &Shared, sample_rate: f64) {
        self.sample_rate = sample_rate.max(1.0);
        let sr = self.sample_rate as f32;
        self.left = Adaa::new(TanhSaturate);
        self.right = Adaa::new(TanhSaturate);
        // Fixed until the next activation; a render-mode change asks the host for one.
        let offline = shared.render.is_offline();
        self.oversampled = offline.then(|| {
            [
                OfflineAdaaOversampler2x::new(),
                OfflineAdaaOversampler2x::new(),
            ]
        });
        shared.latency.store(
            if offline {
                OfflineAdaaOversampler2x::latency_samples()
            } else {
                0
            },
            Ordering::Relaxed,
        );
        self.drive_smoother = OnePoleSmoother::new(shared.drive_db.get(), DRIVE_SMOOTH_MS, sr);
        self.output_smoother = OnePoleSmoother::new(shared.output_db.get(), OUTPUT_SMOOTH_MS, sr);
    }

    fn deactivate(&mut self) {
        self.left.reset();
        self.right.reset();
        if let Some(os) = &mut self.oversampled {
            os.iter_mut().for_each(OfflineAdaaOversampler2x::reset);
        }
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
            let (wet_l, wet_r) = match &mut self.oversampled {
                None => (
                    self.left.process(in_l[i] * drive_linear),
                    self.right.process(in_r[i] * drive_linear),
                ),
                Some([os_l, os_r]) => (
                    os_l.process(in_l[i] * drive_linear, |s| self.left.process(s)),
                    os_r.process(in_r[i] * drive_linear, |s| self.right.process(s)),
                ),
            };
            out_l[i] = wet_l * output_linear;
            out_r[i] = wet_r * output_linear;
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
            render: RenderMode::default(),
            latency: AtomicU32::new(0),
        },
        AudioState {
            sample_rate: sample_rate as f64,
            left: Adaa::new(TanhSaturate),
            right: Adaa::new(TanhSaturate),
            oversampled: None,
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
        let shared = Plugin::shared_of(plugin);
        Plugin::audio_of(plugin).activate(shared, sample_rate);
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        Plugin::shared_of(plugin).render.set_active(false);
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
        const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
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
        // Nothing here outlasts its input by more than its filters'
        // ringing: once input and output are quiet, the host may stop
        // calling until input returns.
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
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
        } else if id == CLAP_EXT_LATENCY {
            &LATENCY_EXT as *const ClapPluginLatency as *const c_void
        } else if id == CLAP_EXT_RENDER {
            &RENDER_EXT as *const ClapPluginRender as *const c_void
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

// clap.latency: the oversamplers' delay while Export renders, else none

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || {
        Plugin::shared_of(plugin).latency.load(Ordering::Relaxed)
    })
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

// clap.render: 2x oversampling for Export

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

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
mod alloc_tests {
    /// Once warmed up, `process` neither allocates nor frees, with every
    /// param moving mid-block.
    #[test]
    fn process_neither_allocates_nor_frees() {
        clap_test_host::assert_process_never_allocates(&super::clap_entry, super::PLUGIN_ID, false);
    }
}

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
mod playback_identity_tests {
    use super::*;

    #[test]
    fn the_playback_output_is_bit_identical_to_the_one_before_oversampling_existed() {
        let mut inst = PluginInstance::new();
        inst.set_value(PARAM_DRIVE_DB, 18.0);
        inst.set_value(PARAM_OUTPUT_DB, -3.0);
        inst.activate(48_000.0);
        let x: Vec<f32> = (0..4096)
            .map(|i| (std::f32::consts::TAU * 1234.5 * i as f32 / 48_000.0).sin() * 0.6)
            .collect();
        let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        for ((xi, li), ri) in x.chunks(256).zip(l.chunks_mut(256)).zip(r.chunks_mut(256)) {
            inst.process_block(xi, xi, li, ri);
        }
        let hash = l.iter().chain(&r).fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
            (h ^ v.to_bits() as u64).wrapping_mul(0x100_0000_01b3)
        });
        assert_eq!(hash, 0x82b3_06bf_d300_2ced);
    }
}

#[cfg(test)]
mod offline_render_tests {
    use super::*;

    const N: usize = 2048;

    fn instance(offline: bool, drive_db: f64) -> PluginInstance {
        let mut inst = PluginInstance::new();
        inst.0.shared().render.set(offline);
        inst.set_value(PARAM_DRIVE_DB, drive_db);
        inst.activate(48_000.0);
        inst
    }

    fn run(inst: &mut PluginInstance, x: &[f32]) -> Vec<f32> {
        let mut out_l = vec![0.0f32; x.len()];
        let mut out_r = vec![0.0f32; x.len()];
        for ((xi, li), ri) in x
            .chunks(256)
            .zip(out_l.chunks_mut(256))
            .zip(out_r.chunks_mut(256))
        {
            inst.process_block(xi, xi, li, ri);
        }
        out_l
    }

    /// Energy, in dB, of the harmonics (of a sine on DFT bin `k0`) above Nyquist, which fold
    /// back into the band: pure aliasing. Coherent sampling, no window.
    fn alias_energy_db(signal: &[f32], k0: usize) -> f64 {
        let mut total = 0.0;
        for h in 1..=60usize {
            if h * k0 <= N / 2 {
                continue;
            }
            let m = (h * k0) % N;
            let k = if m > N / 2 { N - m } else { m };
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in signal.iter().enumerate() {
                let a = -std::f64::consts::TAU * ((k * i) % N) as f64 / N as f64;
                re += v as f64 * a.cos();
                im += v as f64 * a.sin();
            }
            total += re * re + im * im;
        }
        10.0 * (total + 1e-30).log10()
    }

    #[test]
    fn offline_aliasing_of_a_driven_high_tone_is_at_least_10_db_below_playback() {
        // Bins 227, 331, 479 and 613 of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
        for k0 in [227usize, 331, 479, 613] {
            let x: Vec<f32> = (0..2 * N)
                .map(|i| {
                    (std::f64::consts::TAU * ((k0 * i) % N) as f64 / N as f64).sin() as f32 * 0.5
                })
                .collect();
            let plain = run(&mut instance(false, 18.0), &x);
            let over = run(&mut instance(true, 18.0), &x);
            let (a, b) = (
                alias_energy_db(&plain[N..], k0),
                alias_energy_db(&over[N..], k0),
            );
            println!(
                "portable gain alias bin {k0}: playback {a:.1} dB, 2x {b:.1} dB, gain {:.1} dB",
                a - b
            );
            assert!(a - b >= 10.0, "bin {k0}: playback {a} dB vs 2x {b} dB");
        }
    }

    #[test]
    fn the_reported_latency_is_where_an_impulse_comes_out() {
        let mut x = vec![0.0f32; 1024];
        x[100] = 0.1;
        for offline in [false, true] {
            let mut inst = instance(offline, 0.0);
            let reported = inst.0.shared().latency.load(Ordering::Relaxed) as usize;
            let out = run(&mut inst, &x);
            // The aligned oversampler cancels first-order ADAA's half oversampled sample;
            // the plain path keeps ADAA's half sample (no oversampler to fold it into).
            let (num, den) = out
                .iter()
                .enumerate()
                .fold((0.0f64, 0.0f64), |(n, d), (i, &v)| {
                    let e = (v as f64).powi(2);
                    (n + i as f64 * e, d + e)
                });
            let centroid = num / den;
            assert!(
                (centroid - (100 + reported) as f64).abs() <= if offline { 1e-3 } else { 0.5 },
                "offline {offline}: centroid {centroid}, reported {reported}"
            );
            assert_eq!(
                reported,
                if offline {
                    OfflineAdaaOversampler2x::latency_samples() as usize
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn processing_offline_neither_allocates_nor_frees() {
        let mut inst = instance(true, 12.0);
        let x = vec![0.3f32; 1024];
        let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
        inst.process_block(&x, &x, &mut l, &mut r);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        inst.process_block(&x, &x, &mut l, &mut r);
        assert_eq!(
            before,
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count()
            )
        );
    }

    #[test]
    fn a_render_mode_change_while_active_asks_the_host_to_restart_and_reports_the_new_latency() {
        use clap_test_host::TestPlugin;
        let plugin = TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
        let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }
            .expect("the plugin supports clap.render");
        assert_eq!(plugin.latency(), Some(0));
        assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
        assert_eq!(plugin.restart_requests(), 1);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 48_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        assert_eq!(
            plugin.latency(),
            Some(OfflineAdaaOversampler2x::latency_samples())
        );
    }

    /// `cargo test --release bench_ -- --ignored --nocapture`: plain against oversampled,
    /// interleaved in one process, ns per stereo frame.
    #[test]
    #[ignore]
    fn bench_the_oversampled_gain_against_the_plain_one() {
        let x: Vec<f32> = (0..96_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let time = |offline: bool| {
            let mut inst = instance(offline, 18.0);
            let t = std::time::Instant::now();
            std::hint::black_box(run(&mut inst, &x));
            t.elapsed().as_nanos() as f64 / x.len() as f64
        };
        let (mut plain, mut over) = (f64::MAX, f64::MAX);
        for _ in 0..7 {
            plain = plain.min(time(false));
            over = over.min(time(true));
        }
        println!(
            "portable gain: plain {plain:.1} ns/frame, 2x {over:.1} ns/frame ({:.1}x)",
            over / plain
        );
    }
}
