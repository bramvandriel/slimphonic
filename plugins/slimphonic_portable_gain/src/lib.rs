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
//! main thread's (see `PluginInstance`).

mod gui;

use biquad::OnePoleSmoother;
use clap_abi::*;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::Arc;
use waveshaping::{Adaa, TanhSaturate};

const PARAM_DRIVE_DB: u32 = 0;
const PARAM_OUTPUT_DB: u32 = 1;
const TOTAL_PARAM_COUNT: u32 = 2;

const DRIVE_MIN_DB: f64 = 0.0;
const DRIVE_MAX_DB: f64 = 24.0;
const DEFAULT_DRIVE_DB: f64 = 0.0;
const OUTPUT_MIN_DB: f64 = -24.0;
const OUTPUT_MAX_DB: f64 = 24.0;
const DEFAULT_OUTPUT_DB: f64 = 0.0;

const DRIVE_SMOOTH_MS: f32 = 15.0;
const OUTPUT_SMOOTH_MS: f32 = 15.0;

fn param_id_at_index(index: u32) -> Option<u32> {
    if index < TOTAL_PARAM_COUNT {
        Some(index)
    } else {
        None
    }
}

pub(crate) fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

const MAX_BLOCK_FRAMES: usize = 8192;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    // `Arc`, so the GUI (on baseview's event loop thread) holds handles to
    // the same atomics the audio thread reads: no locks, no queue.
    drive_db: Arc<AtomicF32>,
    output_db: Arc<AtomicF32>,
}

impl Shared {
    fn apply_param_value(&self, id: u32, value: f64) {
        match id {
            PARAM_DRIVE_DB => self.drive_db.set(value as f32),
            PARAM_OUTPUT_DB => self.output_db.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        Some(match id {
            PARAM_DRIVE_DB => self.drive_db.get() as f64,
            PARAM_OUTPUT_DB => self.output_db.get() as f64,
            _ => return None,
        })
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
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

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed.
struct PluginInstance {
    #[allow(dead_code)]
    host: *const ClapHost,

    /// `clap.gui` state: main thread only, reached through `gui::gui_of`.
    gui: UnsafeCell<Option<gui::GuiState>>,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `host` is never dereferenced. `shared` is atomics only (the GUI's
// event-loop thread holds its own `Arc`s of the two it edits). `audio` is only
// ever dereferenced through `audio_of`, and only from `process` and `reset`
// (audio thread) or `activate`/`deactivate`/`destroy` (main thread, while no
// processing can happen); CLAP never runs two of those at once, so at most one
// `&mut AudioState` exists. The main-thread callbacks that may run alongside
// `process` (`params.*`, `state.*`) read and write only `shared`. `gui` is
// only dereferenced through `gui::gui_of`, from the `clap.gui` callbacks,
// which CLAP runs on the main thread, one at a time; they read `shared`, never
// `audio`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}
impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        let sample_rate = 48_000.0f32;
        Self {
            host,
            gui: UnsafeCell::new(None),
            shared: Shared {
                drive_db: Arc::new(AtomicF32::new(DEFAULT_DRIVE_DB as f32)),
                output_db: Arc::new(AtomicF32::new(DEFAULT_OUTPUT_DB as f32)),
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate: sample_rate as f64,
                left: Adaa::new(TanhSaturate),
                right: Adaa::new(TanhSaturate),
                drive_smoother: OnePoleSmoother::new(
                    DEFAULT_DRIVE_DB as f32,
                    DRIVE_SMOOTH_MS,
                    sample_rate,
                ),
                output_smoother: OnePoleSmoother::new(
                    DEFAULT_OUTPUT_DB as f32,
                    OUTPUT_SMOOTH_MS,
                    sample_rate,
                ),
            }),
        }
    }
}

/// Test conveniences over the split state: the tests drive the DSP
/// directly, without the C ABI.
#[cfg(test)]
impl PluginInstance {
    fn apply_param_value(&self, id: u32, value: f64) {
        self.shared.apply_param_value(id, value)
    }

    fn param_value(&self, id: u32) -> Option<f64> {
        self.shared.param_value(id)
    }

    fn activate(&mut self, sample_rate: f64) {
        self.audio.get_mut().activate(&self.shared, sample_rate)
    }

    fn process_block(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        self.audio
            .get_mut()
            .process_block(&self.shared, in_l, in_r, out_l, out_r)
    }
}

// clap_plugin vtable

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

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
        drop(inst);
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
        audio_of(plugin).activate(&shared_of(plugin).shared, sample_rate);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || true)
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        audio_of(plugin).deactivate();
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        const CLAP_PROCESS_CONTINUE: i32 = 1;
        let shared = &shared_of(plugin).shared;
        let inst = audio_of(plugin);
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
                shared.apply_param_value(ev.param_id, ev.value);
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

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {})
}

// clap.audio-ports: one stereo input, one stereo output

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
    clap_abi::ffi_guard(0, || TOTAL_PARAM_COUNT)
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(id) = param_id_at_index(index) else {
            return false;
        };
        if info.is_null() {
            return false;
        }
        let info = &mut *info;
        info.id = id;
        info.cookie = std::ptr::null_mut();
        match id {
            PARAM_DRIVE_DB => {
                write_c_string(&mut info.name, "Drive");
                write_c_string(&mut info.module, "");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = DRIVE_MIN_DB;
                info.max_value = DRIVE_MAX_DB;
                info.default_value = DEFAULT_DRIVE_DB;
            }
            PARAM_OUTPUT_DB => {
                write_c_string(&mut info.name, "Output");
                write_c_string(&mut info.module, "");
                info.flags = CLAP_PARAM_IS_AUTOMATABLE;
                info.min_value = OUTPUT_MIN_DB;
                info.max_value = OUTPUT_MAX_DB;
                info.default_value = DEFAULT_OUTPUT_DB;
            }
            _ => return false,
        }
        true
    })
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let inst = &shared_of(plugin).shared;
        match inst.param_value(param_id) {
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
            PARAM_DRIVE_DB | PARAM_OUTPUT_DB => format!("{value:+.1} dB"),
            _ => return false,
        };
        let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
        let bytes = text.as_bytes();
        let n = bytes.len().min(out.len().saturating_sub(1));
        out[..n].copy_from_slice(&bytes[..n]);
        if n < out.len() {
            out[n] = 0;
        }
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

// clap.state

const STATE_MAGIC: u32 = 0x5047_414e; // "PGAN" (Portable GAiN)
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
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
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
        let inst = &shared_of(plugin).shared;
        let mut header = [0u8; 8];
        if !stream_read_exact(stream, &mut header) {
            return false;
        }
        let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if magic != STATE_MAGIC || version != STATE_VERSION {
            return false;
        }
        for index in 0..TOTAL_PARAM_COUNT {
            let mut buf = [0u8; 8];
            if !stream_read_exact(stream, &mut buf) {
                return false;
            }
            let value = f64::from_le_bytes(buf);
            let id = param_id_at_index(index).unwrap();
            inst.apply_param_value(id, value);
        }
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.portablegain";
const PLUGIN_NAME: &CStr = c"Slim Portable Gain (experimental)";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"Experimental: a minimal Drive/Output effect that carries its own native GUI (baseview + egui) so it looks the same in Slimphonic and in other CLAP hosts";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_DISTORTION: &CStr = c"distortion";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_DISTORTION.as_ptr(),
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
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn instance_with_params(sample_rate: f64, params: &[(u32, f64)]) -> PluginInstance {
        let mut inst = PluginInstance::new(std::ptr::null());
        for &(id, value) in params {
            inst.apply_param_value(id, value);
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
        let inst = PluginInstance::new(std::ptr::null());
        inst.apply_param_value(PARAM_DRIVE_DB, 12.0);
        inst.apply_param_value(PARAM_OUTPUT_DB, -3.0);

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&STATE_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&STATE_VERSION.to_le_bytes());
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
            bytes.extend_from_slice(&inst.param_value(id).unwrap().to_le_bytes());
        }

        let loaded = PluginInstance::new(std::ptr::null());
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(magic, STATE_MAGIC);
        assert_eq!(version, STATE_VERSION);
        let mut offset = 8;
        for index in 0..TOTAL_PARAM_COUNT {
            let id = param_id_at_index(index).unwrap();
            let value = f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            loaded.apply_param_value(id, value);
            offset += 8;
        }
        assert_eq!(loaded.param_value(PARAM_DRIVE_DB), Some(12.0));
        assert_eq!(loaded.param_value(PARAM_OUTPUT_DB), Some(-3.0));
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
