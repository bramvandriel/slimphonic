//! Slim Luthier, the bundled physical-modelling string instrument: a thin
//! CLAP wrapper around `physmod_core::instrument::Instrument` (plan
//! `20260925.Luthier.md`, phase 1: waveguide strings plucked by a
//! physical plectrum, a fixed Rounded body, one close mic). Implements
//! `clap.params` (fixed ids in plan 19.9's slot layout, so automation
//! bound by id survives later phases adding objects), `clap.state`
//! (JSON: params by id), `clap.note-ports`, `clap.audio-ports` (stereo
//! out) and `com.slimphonic.luthier.readouts` (voices, CPU budget, guard
//! counters), which the panel shows.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_luthier.so luthier.clap
//!
//! Main-thread/audio split as in the Dynamics plugins: parameter values
//! and readouts are plain atomics; `state_load`, `params.*` and the
//! readouts only ever touch those. The instrument itself lives in the
//! audio-thread state and is built (the only allocation) in `activate`.
//! `process` sets FTZ/DAZ for its duration and restores the caller's
//! mode (plan 3).

use clap_abi::*;
use physmod_core::instrument::{Instrument, POLYPHONY};
use physmod_core::params::{self, PARAMS};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(test)]
mod alloc_tracking;

/// `#[cfg(test)]`-only counting allocator -- see `alloc_tracking`'s own
/// doc comment.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

const PARAM_COUNT: usize = PARAMS.len();

/// An `f64` in an `AtomicU64` (the bits): a parameter value both threads
/// read and write.
struct AtomicF64(AtomicU64);

impl AtomicF64 {
    fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// What both threads touch: atomics only.
struct Shared {
    /// Parameter values, indexed like `PARAMS`, clamped to their ranges.
    values: [AtomicF64; PARAM_COUNT],
    readouts_valid: AtomicBool,
    voices: AtomicU32,
    budget_used_ns: AtomicU32,
    budget_ns: AtomicU32,
    runaway_voices: AtomicU32,
    network_resets: AtomicU32,
    fdtd_fallbacks: AtomicU32,
    events_dropped: AtomicU32,
}

impl Shared {
    fn value(&self, id: u32) -> Option<f64> {
        params::index_of(id).map(|i| self.values[i].get())
    }

    /// Stores `value` for `id`, clamped to its range; non-finite values
    /// and unknown ids are ignored.
    fn set_value(&self, id: u32, value: f64) {
        if let Some(i) = params::index_of(id) {
            if value.is_finite() {
                self.values[i].set(value.clamp(PARAMS[i].min, PARAMS[i].max));
            }
        }
    }

    fn publish(&self, inst: &Instrument) {
        let r = inst.readouts();
        self.voices.store(r.voices as u32, Ordering::Relaxed);
        self.budget_used_ns
            .store((r.budget_used_ns as f32).to_bits(), Ordering::Relaxed);
        self.budget_ns
            .store((r.budget_ns as f32).to_bits(), Ordering::Relaxed);
        self.runaway_voices
            .store(r.engine.runaway_voices, Ordering::Relaxed);
        self.network_resets
            .store(r.engine.network_resets, Ordering::Relaxed);
        self.fdtd_fallbacks
            .store(r.engine.fdtd_fallbacks, Ordering::Relaxed);
        self.events_dropped
            .store(r.events_dropped, Ordering::Relaxed);
        self.readouts_valid.store(true, Ordering::Release);
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    instrument: Instrument,
    /// The values last handed to the instrument, to notice changes the
    /// main thread made (`state_load`, `params.flush`).
    applied: [f64; PARAM_COUNT],
}

impl AudioState {
    /// Hands every parameter the main thread changed since the last
    /// block to the instrument, from the block's start.
    fn sync_params(&mut self, shared: &Shared) {
        for (i, spec) in PARAMS.iter().enumerate() {
            let v = shared.values[i].get();
            if v != self.applied[i] {
                self.applied[i] = v;
                self.instrument.set_param(spec.id, v);
            }
        }
    }
}

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed.
struct PluginInstance {
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `shared` is atomics only. `audio` is only ever dereferenced
// through `audio_of`, and only from `process` and `reset` (audio thread)
// or `activate`/`deactivate`/`destroy` (main thread, while no processing
// can happen); CLAP never runs two of those at once, so at most one
// `&mut AudioState` exists. The main-thread callbacks that may run
// alongside `process` (`params.*`, `state.*`, the readouts) read and
// write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    fn new() -> Self {
        let instrument = Instrument::new();
        Self {
            shared: Shared {
                values: std::array::from_fn(|i| AtomicF64::new(PARAMS[i].default)),
                readouts_valid: AtomicBool::new(false),
                voices: AtomicU32::new(0),
                budget_used_ns: AtomicU32::new(0),
                budget_ns: AtomicU32::new(0),
                runaway_voices: AtomicU32::new(0),
                network_resets: AtomicU32::new(0),
                fdtd_fallbacks: AtomicU32::new(0),
                events_dropped: AtomicU32::new(0),
            },
            audio: UnsafeCell::new(AudioState {
                applied: std::array::from_fn(|i| instrument.params().0[i]),
                instrument,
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

/// FTZ/DAZ on for the scope, the caller's MXCSR restored after (plan 3;
/// x86_64 only, a no-op elsewhere).
struct DenormalGuard {
    #[cfg(target_arch = "x86_64")]
    saved: u32,
}

impl DenormalGuard {
    fn new() -> Self {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            // MXCSR bit 15 = FTZ, bit 6 = DAZ.
            let mut csr: u32 = 0;
            std::arch::asm!("stmxcsr [{0}]", in(reg) &mut csr, options(nostack, preserves_flags));
            let saved = csr;
            csr |= 0x8040;
            std::arch::asm!("ldmxcsr [{0}]", in(reg) &csr, options(nostack, preserves_flags));
            Self { saved }
        }
        #[cfg(not(target_arch = "x86_64"))]
        Self {}
    }
}

impl Drop for DenormalGuard {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("ldmxcsr [{0}]", in(reg) &self.saved, options(nostack, preserves_flags));
        }
    }
}

// clap_plugin

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    drop(Box::from_raw((*plugin).plugin_data as *mut PluginInstance));
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    max_frames: u32,
) -> bool {
    let shared = &shared_of(plugin).shared;
    let audio = audio_of(plugin);
    // Everything the audio thread will need is allocated here.
    audio.instrument.activate(sample_rate, max_frames as usize);
    audio.applied.fill(f64::NAN);
    audio.sync_params(shared);
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    audio_of(plugin).instrument.reset();
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let _denormals = DenormalGuard::new();
    let shared = &shared_of(plugin).shared;
    let audio = audio_of(plugin);
    let proc = &*process;
    let frame_count = proc.frames_count as usize;

    audio.sync_params(shared);
    if !proc.in_events.is_null() {
        let list = &*proc.in_events;
        let n = (list.size)(proc.in_events);
        for i in 0..n {
            let header = (list.get)(proc.in_events, i);
            if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                continue;
            }
            let time = (*header).time;
            let inst = &mut audio.instrument;
            match (*header).event_type {
                CLAP_EVENT_PARAM_VALUE => {
                    let ev = &*(header as *const ClapEventParamValue);
                    shared.set_value(ev.param_id, ev.value);
                    if let (Some(i), Some(v)) =
                        (params::index_of(ev.param_id), shared.value(ev.param_id))
                    {
                        audio.applied[i] = v;
                        inst.set_param_at(ev.param_id, v, time);
                    }
                }
                CLAP_EVENT_NOTE_ON => {
                    let ev = &*(header as *const ClapEventNote);
                    if (0..128).contains(&ev.key) {
                        inst.note_on(ev.key as u8, ev.velocity, time);
                    }
                }
                CLAP_EVENT_NOTE_OFF => {
                    let ev = &*(header as *const ClapEventNote);
                    if (0..128).contains(&ev.key) {
                        inst.note_off(ev.key as u8, time);
                    }
                }
                CLAP_EVENT_NOTE_CHOKE => inst.all_notes_off(time),
                CLAP_EVENT_MIDI => {
                    // The MIDI dialect's note messages, for hosts that
                    // send them; everything else is not played yet.
                    let ev = &*(header as *const ClapEventMidi);
                    let [status, key, velocity] = ev.data;
                    let key = key & 0x7f;
                    match status & 0xf0 {
                        0x90 if velocity > 0 => inst.note_on(key, velocity as f64 / 127.0, time),
                        0x80 | 0x90 => inst.note_off(key, time),
                        0xb0 if key == 123 => inst.all_notes_off(time),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    let no_output = proc.audio_outputs_count == 0
        || frame_count == 0
        || (*proc.audio_outputs).channel_count < 2
        || (*proc.audio_outputs).data32.is_null();
    if no_output {
        // Nothing to render into: apply this block's events now (a
        // zero-length process does), so they are not replayed at stale
        // offsets inside the next block.
        audio.instrument.process(&mut [], &mut []);
        shared.publish(&audio.instrument);
        return CLAP_PROCESS_CONTINUE;
    }
    let output = &mut *proc.audio_outputs;
    let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
    let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);
    audio.instrument.process(out_l, out_r);
    shared.publish(&audio.instrument);
    CLAP_PROCESS_CONTINUE
}

// clap.state: `{"format":"slim-luthier","version":1,"params":{"<id>":v,...}}`,
// params by their fixed ids, so a later phase adding parameters still
// loads an older state (missing ones take their defaults).

const STATE_FORMAT: &str = "slim-luthier";
const STATE_VERSION: u32 = 1;
/// Longest state blob `state_load` reads.
const MAX_STATE_BYTES: usize = 1 << 16;

fn state_json(shared: &Shared) -> String {
    let mut s = format!(r#"{{"format":"{STATE_FORMAT}","version":{STATE_VERSION},"params":{{"#);
    for (i, spec) in PARAMS.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        // `{:?}` prints the shortest text that parses back to the same
        // f64, so a save after a load reproduces the loaded bytes.
        s.push_str(&format!(r#""{}":{:?}"#, spec.id, shared.values[i].get()));
    }
    s.push_str("}}");
    s
}

/// Parses `state_json`'s format. `None` for anything else; values out of
/// range are clamped by the caller, unknown ids ignored.
fn parse_state(text: &str) -> Option<Vec<(u32, f64)>> {
    let text = text.trim();
    let format_ok = text.contains(&format!(r#""format":"{STATE_FORMAT}""#));
    let version_ok = text.contains(&format!(r#""version":{STATE_VERSION}"#));
    if !format_ok || !version_ok {
        return None;
    }
    let start = text.find(r#""params":{"#)? + r#""params":{"#.len();
    let end = start + text[start..].find('}')?;
    let body = &text[start..end];
    let mut out = Vec::new();
    for pair in body.split(',').filter(|p| !p.trim().is_empty()) {
        let (key, value) = pair.split_once(':')?;
        let id: u32 = key.trim().trim_matches('"').parse().ok()?;
        let value: f64 = value.trim().parse().ok()?;
        out.push((id, value));
    }
    Some(out)
}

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

unsafe fn stream_read_to_end(stream: *const ClapIStream) -> Option<Vec<u8>> {
    let istream = &*stream;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = (istream.read)(stream, buf.as_mut_ptr() as *mut c_void, buf.len() as u64);
        if n < 0 {
            return None;
        }
        if n == 0 {
            return Some(bytes);
        }
        bytes.extend_from_slice(&buf[..n as usize]);
        if bytes.len() > MAX_STATE_BYTES {
            return None;
        }
    }
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    stream_write_all(stream, state_json(&shared_of(plugin).shared).as_bytes())
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    // Main thread, possibly during `process`: only the atomics; `process`
    // hands changes to the instrument at its next block.
    let shared = &shared_of(plugin).shared;
    let Some(bytes) = stream_read_to_end(stream) else {
        return false;
    };
    let Some(values) = std::str::from_utf8(&bytes).ok().and_then(parse_state) else {
        return false;
    };
    for (i, spec) in PARAMS.iter().enumerate() {
        let v = values
            .iter()
            .find(|(id, _)| *id == spec.id)
            .map_or(spec.default, |&(_, v)| v);
        shared.values[i].set(v.clamp(spec.min, spec.max));
    }
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// com.slimphonic.luthier.readouts

unsafe extern "C" fn readouts_get(
    plugin: *const ClapPlugin,
    out: *mut ClapLuthierReadouts,
) -> bool {
    let shared = &shared_of(plugin).shared;
    if out.is_null()
        || ((*out).size as usize) < std::mem::size_of::<ClapLuthierReadouts>()
        || !shared.readouts_valid.load(Ordering::Acquire)
    {
        return false;
    }
    let f = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
    *out = ClapLuthierReadouts {
        size: std::mem::size_of::<ClapLuthierReadouts>() as u32,
        voices: shared.voices.load(Ordering::Relaxed),
        max_voices: POLYPHONY as u32,
        budget_used_ns: f(&shared.budget_used_ns),
        budget_ns: f(&shared.budget_ns),
        runaway_voices: shared.runaway_voices.load(Ordering::Relaxed),
        network_resets: shared.network_resets.load(Ordering::Relaxed),
        fdtd_fallbacks: shared.fdtd_fallbacks.load(Ordering::Relaxed),
        events_dropped: shared.events_dropped.load(Ordering::Relaxed),
    };
    true
}

static READOUTS_EXT: ClapPluginLuthierReadouts = ClapPluginLuthierReadouts { get: readouts_get };

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_NOTE_PORTS {
        &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE_EXT as *const ClapPluginState as *const c_void
    } else if id == CLAP_EXT_LUTHIER_READOUTS {
        &READOUTS_EXT as *const ClapPluginLuthierReadouts as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

// clap.audio-ports: one stereo output

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        0
    } else {
        1
    }
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    if is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    write_c_string(&mut info.name, "Output");
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = u32::MAX;
    true
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input port, CLAP dialect preferred, MIDI fallback

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        1
    } else {
        0
    }
}

unsafe extern "C" fn note_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    if !is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_c_string(&mut info.name, "Notes In");
    true
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

// clap.params: ids are the fixed slot ids of `physmod_core::params`, not
// indices.

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    PARAM_COUNT as u32
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    let Some(spec) = PARAMS.get(index as usize) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = spec.id;
    info.cookie = std::ptr::null_mut();
    write_c_string(&mut info.name, spec.name);
    let module = if spec.id < params::STRING_0 {
        "Global"
    } else {
        "String 1"
    };
    write_c_string(&mut info.module, module);
    info.flags = CLAP_PARAM_IS_AUTOMATABLE;
    info.min_value = spec.min;
    info.max_value = spec.max;
    info.default_value = spec.default;
    true
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    match shared_of(plugin).shared.value(param_id) {
        Some(v) if !out_value.is_null() => {
            *out_value = v;
            true
        }
        _ => false,
    }
}

/// A value as its knob shows it.
fn format_value(id: u32, value: f64) -> Option<String> {
    let spec = params::spec(id)?;
    Some(match id {
        params::TUNING => format!("{value:+.2} st"),
        params::DAMPING => format!("{value:.2} s"),
        // B itself, in thousandths, not the knob position.
        params::STIFFNESS => format!("{:.3} x1e-3", params::stiffness_from_knob(value) * 1e3),
        params::PROTRUSION => format!("{value:.1} mm"),
        params::PICK_STIFFNESS => format!("{value:.0} N/m"),
        params::OUTPUT => format!("{value:+.1} dB"),
        _ if spec.max == 1.0 && spec.min == 0.0 => format!("{:.0} %", value * 100.0),
        _ => format!("{value:.3}"),
    })
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    let Some(text) = format_value(param_id, value) else {
        return false;
    };
    if out_buf.is_null() || out_size == 0 {
        return false;
    }
    let dst = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
    write_c_string(dst, &text);
    true
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    let Some(spec) = params::spec(param_id) else {
        return false;
    };
    if text.is_null() || out_value.is_null() {
        return false;
    }
    let Ok(text) = CStr::from_ptr(text).to_str() else {
        return false;
    };
    let numeric: String = text
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    let Ok(mut v) = numeric.parse::<f64>() else {
        return false;
    };
    if text.trim_end().ends_with('%') {
        v /= 100.0;
    }
    if param_id == params::STIFFNESS {
        // Typed in B's thousandths, as shown.
        v = params::stiffness_to_knob(v * 1e-3);
    }
    *out_value = v.clamp(spec.min, spec.max);
    true
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    // Either thread; only the atomics (`process` hands them on).
    let shared = &shared_of(plugin).shared;
    let events = &*in_events;
    let n = (events.size)(in_events);
    for i in 0..n {
        let header = (events.get)(in_events, i);
        if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
            continue;
        }
        let ev = &*(header as *const ClapEventParamValue);
        shared.set_value(ev.param_id, ev.value);
    }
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

const PLUGIN_ID: &CStr = c"com.slimphonic.luthier";
const PLUGIN_NAME: &CStr = c"Slim Luthier";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr =
    c"A physically modelled string instrument: plucked strings on a resonant body";
const FEATURE_INSTRUMENT: &CStr = c"instrument";
const FEATURE_SYNTHESIZER: &CStr = c"synthesizer";
const FEATURE_STEREO: &CStr = c"stereo";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_INSTRUMENT.as_ptr(),
            FEATURE_SYNTHESIZER.as_ptr(),
            FEATURE_STEREO.as_ptr(),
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
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    _host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    if CStr::from_ptr(plugin_id) != PLUGIN_ID {
        return std::ptr::null();
    }
    let instance = Box::new(PluginInstance::new());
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
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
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
mod tests {
    use super::*;
    use clap_test_host::TestPlugin;

    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &clap_entry,
            PLUGIN_ID,
            true,
            std::time::Duration::from_secs(1),
        );
    }

    #[test]
    fn state_round_trips_and_rejects_foreign_bytes() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let defaults = plugin.save().expect("state");
        let moved: Vec<(u32, f64)> = plugin
            .params()
            .iter()
            .map(|&(id, min, max)| (id, min + (max - min) * 0.3))
            .collect();
        plugin.flush_values(&moved);
        let changed = plugin.save().unwrap();
        assert_ne!(defaults, changed);
        assert!(plugin.load(&defaults));
        assert_eq!(plugin.save().unwrap(), defaults);
        assert!(!plugin.load(b"GATE\x01\x00\x00\x00"));
        assert!(plugin.load(&changed));
        for (id, v) in moved {
            let got = plugin.get_value(id).unwrap();
            assert!((got - v).abs() < 1e-12, "param {id}: {got} vs {v}");
        }
    }

    #[test]
    fn a_note_sounds_and_the_readouts_follow() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.process(None, &mut l, &mut r, &[57]);
        let mut peak = 0.0f32;
        for _ in 0..40 {
            plugin.process(None, &mut l, &mut r, &[]);
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        assert!(peak > 0.05, "peak {peak}");
        assert_eq!(l, r);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .expect("readouts extension")
        };
        let mut small = ClapLuthierReadouts::default();
        assert!(
            !unsafe { (ext.get)(plugin.ptr(), &mut small) },
            "a struct without its size set is refused"
        );
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        assert_eq!(out.events_dropped, 0);
        assert_eq!(out.voices, 1);
        assert_eq!(out.max_voices, POLYPHONY as u32);
        assert!(out.budget_used_ns > 0.0 && out.budget_used_ns < out.budget_ns);
    }

    /// Test 13 through the C ABI: after activation, blocks with notes
    /// allocate nothing (the counting allocator is thread-local).
    #[test]
    fn process_does_not_allocate() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process(None, &mut l, &mut r, &[]);
        let before = crate::alloc_tracking::thread_alloc_count();
        for block in 0..200i16 {
            let keys = [40 + block % 40, 45 + block % 30];
            plugin.process(None, &mut l, &mut r, &keys[..(block % 3) as usize]);
        }
        let after = crate::alloc_tracking::thread_alloc_count();
        assert_eq!(before, after, "process allocated");
    }

    /// A block with no frames (or no outputs) applies its events at
    /// once instead of leaving them queued: the note it carried sounds
    /// from the start of the next block, not at a stale offset.
    #[test]
    fn a_zero_frame_block_does_not_defer_its_events() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let (mut l, mut r) = (vec![0.0f32; 0], vec![0.0f32; 0]);
        plugin.process(None, &mut l, &mut r, &[57]);
        let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.process(None, &mut l, &mut r, &[]);
        let onset = l.iter().position(|v| v.abs() > 1e-6);
        assert!(onset.is_some_and(|i| i < 200), "onset {onset:?}");
    }

    #[test]
    fn null_text_pointers_are_refused() {
        let mut v = 0.0;
        let text = c"1.0";
        assert!(!unsafe { params_text_to_value(std::ptr::null(), 0, std::ptr::null(), &mut v) });
        assert!(!unsafe {
            params_text_to_value(std::ptr::null(), 0, text.as_ptr(), std::ptr::null_mut())
        });
    }

    #[test]
    fn parameter_text_round_trips() {
        for spec in PARAMS {
            let text = format_value(spec.id, spec.default).unwrap();
            let c = std::ffi::CString::new(text.clone()).unwrap();
            let mut v = f64::NAN;
            assert!(unsafe { params_text_to_value(std::ptr::null(), spec.id, c.as_ptr(), &mut v) });
            let tolerance = (spec.max - spec.min) * 0.01;
            assert!(
                (v - spec.default).abs() <= tolerance,
                "{}: {text} -> {v}",
                spec.name
            );
        }
    }
}
