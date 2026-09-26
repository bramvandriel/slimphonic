//! Slim Luthier, the bundled physical-modelling string instrument: a thin
//! CLAP wrapper around `physmod_core::instrument::Instrument` (plan
//! `20260925.Luthier.md`: waveguide strings played by a pick, a finger,
//! a hammer or a bow, a fixed Rounded body, one close mic). Implements
//! `clap.params` (fixed ids in plan 19.9's slot layout, so automation
//! bound by id survives later phases adding objects), `clap.state`
//! (JSON: params by id), `clap.note-ports`, `clap.audio-ports` (stereo
//! out) and `com.slimphonic.luthier.readouts` (voices, CPU budget, guard
//! counters), which the panel shows.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphonic_luthier.so luthier.clap.tmp && mv luthier.clap.tmp luthier.clap
//!
//! Main-thread/audio split as in the Dynamics plugins: parameter values
//! and readouts are plain atomics; `state_load`, `params.*` and the
//! readouts only ever touch those. The instrument itself lives in the
//! audio-thread state and is built (the only allocation) in `activate`.
//! `process` sets FTZ/DAZ for its duration and restores the caller's
//! mode (plan 3).

use clap_abi::*;
use physmod_core::instrument::{self, Instrument, NoteMatch};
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
const KEY_VEL_COUNT: usize = 2 * params::kv::COUNT;
const _: () = assert!(KEY_VEL_COUNT == CLAP_LUTHIER_KEY_VEL_SLIDERS);
/// How far from its macro's share a Key/Vel slider must be set to
/// detach (a host round-tripping the shown value must not detach it).
const DETACH_EPSILON: f64 = 1e-6;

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
    /// A Key/Vel slider's is its own value, which counts only once it is
    /// detached from its macro.
    values: [AtomicF64; PARAM_COUNT],
    /// Key/Vel sliders detached from their macro, by `id - KEY_VEL`.
    detached: [AtomicBool; KEY_VEL_COUNT],
    readouts_valid: AtomicBool,
    voices: AtomicU32,
    voice_cap: AtomicU32,
    budget_used_ns: AtomicU32,
    budget_ns: AtomicU32,
    runaway_voices: AtomicU32,
    network_resets: AtomicU32,
    fdtd_fallbacks: AtomicU32,
    events_dropped: AtomicU32,
    hard_cuts: AtomicU32,
}

impl Shared {
    /// A parameter's stored value. For a Key/Vel slider that is its own
    /// value, which counts only once it is detached; an attached one's
    /// effective value (its macro's share) reaches the panel through the
    /// readouts. Reporting the share here made every Dynamics move look
    /// like a plugin-side change of each attached slider to the host's
    /// parameter poll.
    fn value(&self, id: u32) -> Option<f64> {
        params::index_of(id).map(|i| self.values[i].get())
    }

    fn macro_share(&self, id: u32) -> Option<f64> {
        let get = |id| params::index_of(id).map_or(0.0, |i| self.values[i].get());
        instrument::macro_share(id, get(params::DYNAMICS), get(params::KEY_FOLLOW))
    }

    fn is_detached(&self, id: u32) -> bool {
        params::key_vel(id).is_some()
            && self.detached[(id - params::KEY_VEL) as usize].load(Ordering::Relaxed)
    }

    /// Stores `value` for `id`, clamped to its range (a choice rounded to
    /// its step); non-finite values and unknown ids are ignored. A Key/Vel
    /// slider set onto its macro's share reattaches; set to anything other
    /// than both that share and its stored value it detaches (plan 19.9),
    /// so a host writing back the value it read changes nothing.
    fn set_value(&self, id: u32, value: f64) {
        let Some(i) = params::index_of(id) else {
            return;
        };
        let Some(v) = params::sanitize(&PARAMS[i], value) else {
            return;
        };
        if let Some(share) = self.macro_share(id) {
            let flag = &self.detached[(id - params::KEY_VEL) as usize];
            if (v - share).abs() <= DETACH_EPSILON {
                flag.store(false, Ordering::Relaxed);
            } else if (v - self.values[i].get()).abs() > DETACH_EPSILON {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.values[i].set(v);
    }

    fn publish(&self, inst: &Instrument) {
        let r = inst.readouts();
        self.voices.store(r.voices as u32, Ordering::Relaxed);
        self.voice_cap.store(r.voice_cap as u32, Ordering::Relaxed);
        self.hard_cuts.store(r.hard_cuts, Ordering::Relaxed);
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
    /// The host transport was playing at the last block (a rising edge
    /// reseeds the notes, plan 3).
    was_playing: bool,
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
        for k in 0..KEY_VEL_COUNT {
            let id = params::KEY_VEL + k as u32;
            let detached = shared.is_detached(id);
            if detached != self.instrument.key_vel_detached(id) {
                self.instrument.set_key_vel_detached(id, detached);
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
                detached: std::array::from_fn(|_| AtomicBool::new(false)),
                readouts_valid: AtomicBool::new(false),
                voices: AtomicU32::new(0),
                voice_cap: AtomicU32::new(0),
                budget_used_ns: AtomicU32::new(0),
                budget_ns: AtomicU32::new(0),
                runaway_voices: AtomicU32::new(0),
                network_resets: AtomicU32::new(0),
                fdtd_fallbacks: AtomicU32::new(0),
                events_dropped: AtomicU32::new(0),
                hard_cuts: AtomicU32::new(0),
            },
            audio: UnsafeCell::new(AudioState {
                applied: std::array::from_fn(|i| instrument.params().0[i]),
                instrument,
                was_playing: false,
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
    if !proc.transport.is_null() {
        let transport = &*(proc.transport as *const ClapEventTransport);
        let playing = transport.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
        if playing && !audio.was_playing {
            audio.instrument.transport_started(0);
        }
        audio.was_playing = playing;
    }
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
                    if let Some(i) = params::index_of(ev.param_id) {
                        let v = shared.values[i].get();
                        audio.applied[i] = v;
                        inst.set_key_vel_detached(ev.param_id, shared.is_detached(ev.param_id));
                        inst.set_param_at(ev.param_id, v, time);
                    }
                }
                CLAP_EVENT_NOTE_ON => {
                    let ev = &*(header as *const ClapEventNote);
                    // A note-on names one key; a wildcard there is a
                    // host bug with nothing to play.
                    if (0..128).contains(&ev.key) {
                        let id = (ev.note_id >= 0).then_some(ev.note_id);
                        inst.note_on_with(ev.key as u8, ev.channel, id, ev.velocity, time);
                    }
                }
                CLAP_EVENT_NOTE_OFF => {
                    let ev = &*(header as *const ClapEventNote);
                    if let Some(m) = note_match(ev) {
                        inst.note_off_matching(m, time);
                    }
                }
                CLAP_EVENT_NOTE_CHOKE => {
                    let ev = &*(header as *const ClapEventNote);
                    if let Some(m) = note_match(ev) {
                        inst.choke(m, time);
                    }
                }
                CLAP_EVENT_MIDI => {
                    // Raw MIDI: notes (for hosts that send them this way),
                    // all-notes-off, pitch bend, the mod wheel and the sustain
                    // pedal (the host's way for the last three).
                    let ev = &*(header as *const ClapEventMidi);
                    let [status, key, velocity] = ev.data;
                    let (key, channel) = (key & 0x7f, (status & 0x0f) as i16);
                    let on_channel = NoteMatch {
                        key: Some(key),
                        channel: Some(channel),
                        note_id: None,
                    };
                    match status & 0xf0 {
                        0x90 if velocity > 0 => {
                            inst.note_on_with(key, channel, None, velocity as f64 / 127.0, time)
                        }
                        0x80 | 0x90 => inst.note_off_matching(on_channel, time),
                        // Channel-wide on this instrument (one set of
                        // voices): the 14-bit bend and the mod wheel.
                        0xe0 => {
                            let (lsb, msb) = (key as u16, velocity as u16 & 0x7f);
                            let value = (msb << 7 | lsb) as f64;
                            inst.pitch_bend((value - 8192.0) / 8192.0, time);
                        }
                        0xb0 if key == 1 => inst.mod_wheel(velocity as f64 / 127.0, time),
                        0xb0 if key == 64 => inst.sustain_pedal(velocity >= 64, time),
                        0xb0 if key == 67 => inst.una_corda(velocity >= 64, time),
                        0xb0 if key == 123 => inst.note_off_matching(
                            NoteMatch {
                                channel: Some(channel),
                                ..NoteMatch::all()
                            },
                            time,
                        ),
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

/// A CLAP note-off/choke's addressing: `-1` in key, channel or note id is
/// a wildcard. `None` for a key outside 0..128 that isn't the wildcard
/// (nothing can match it).
fn note_match(ev: &ClapEventNote) -> Option<NoteMatch> {
    let key = match ev.key {
        -1 => None,
        k if (0..128).contains(&k) => Some(k as u8),
        _ => return None,
    };
    Some(NoteMatch {
        key,
        channel: (ev.channel >= 0).then_some(ev.channel),
        note_id: (ev.note_id >= 0).then_some(ev.note_id),
    })
}

// clap.state: JSON through an explicit schema (the project's convention:
// a hand-written, versioned on-disk shape, not a derive on runtime
// state). Params by their fixed ids, so a state from before a parameter
// existed still loads (missing ones take their defaults); unknown ids
// are ignored.

const STATE_FORMAT: &str = "slim-luthier";
const STATE_VERSION: u32 = 2;
/// Longest state blob `state_load` reads.
const MAX_STATE_BYTES: usize = 1 << 16;

#[derive(serde::Serialize, serde::Deserialize)]
struct StateData {
    format: String,
    version: u32,
    /// Parameter values by id (JSON object keys are the ids as text). A
    /// Key/Vel slider's is its own value, used only if it is detached.
    params: std::collections::BTreeMap<u32, f64>,
    /// The Key/Vel sliders detached from their macro, by id.
    detached: Vec<u32>,
}

fn state_json(shared: &Shared) -> String {
    let state = StateData {
        format: STATE_FORMAT.to_string(),
        version: STATE_VERSION,
        params: PARAMS
            .iter()
            .enumerate()
            .map(|(i, spec)| (spec.id, shared.values[i].get()))
            .collect(),
        detached: (params::KEY_VEL..params::KEY_VEL + KEY_VEL_COUNT as u32)
            .filter(|&id| shared.is_detached(id))
            .collect(),
    };
    // A map of numbers cannot fail to serialise.
    serde_json::to_string(&state).unwrap_or_default()
}

/// Parses `state_json`'s format: `None` for anything else (another
/// format, another version, malformed JSON). Values out of range are
/// clamped by the caller.
fn parse_state(bytes: &[u8]) -> Option<StateData> {
    let state: StateData = serde_json::from_slice(bytes).ok()?;
    (state.format == STATE_FORMAT && state.version == STATE_VERSION).then_some(state)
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
    let Some(state) = parse_state(&bytes) else {
        return false;
    };
    for (i, spec) in PARAMS.iter().enumerate() {
        let v = state.params.get(&spec.id).copied().unwrap_or(spec.default);
        let v = params::sanitize(spec, v).unwrap_or(spec.default);
        shared.values[i].set(v);
    }
    for (k, flag) in shared.detached.iter().enumerate() {
        let id = params::KEY_VEL + k as u32;
        flag.store(state.detached.contains(&id), Ordering::Relaxed);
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
        voice_cap: shared.voice_cap.load(Ordering::Relaxed),
        budget_used_ns: f(&shared.budget_used_ns),
        budget_ns: f(&shared.budget_ns),
        runaway_voices: shared.runaway_voices.load(Ordering::Relaxed),
        network_resets: shared.network_resets.load(Ordering::Relaxed),
        fdtd_fallbacks: shared.fdtd_fallbacks.load(Ordering::Relaxed),
        events_dropped: shared.events_dropped.load(Ordering::Relaxed),
        hard_cuts: shared.hard_cuts.load(Ordering::Relaxed),
        key_vel_detached: (0..KEY_VEL_COUNT)
            .filter(|&k| shared.detached[k].load(Ordering::Relaxed))
            .fold(0, |mask, k| mask | 1 << k),
        key_vel_share: std::array::from_fn(|k| {
            shared
                .macro_share(params::KEY_VEL + k as u32)
                .unwrap_or(0.0) as f32
        }),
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
    if spec.is_stepped() {
        info.flags |= CLAP_PARAM_IS_STEPPED;
    }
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
/// Every excited-string slot's copy of `base` (slot 0's id) maps to it,
/// so each slot's knob reads like slot 0's (and the Background's B like
/// Stiffness).
fn slot_base(id: u32) -> u32 {
    if id == params::BG_STIFFNESS {
        return params::STIFFNESS;
    }
    for base in [params::STEP, params::FINE, params::STIFFNESS] {
        if (0..params::MAX_EXCITED).any(|s| params::slot_param(base, s) == id) {
            return base;
        }
    }
    id
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// MIDI note `value` as a name, C4 = 60.
fn note_name(value: f64) -> String {
    let n = value.round() as i64;
    format!(
        "{}{}",
        NOTE_NAMES[n.rem_euclid(12) as usize],
        n.div_euclid(12) - 1
    )
}

/// A note name ("C3", "f#4") back to its MIDI number.
fn parse_note(text: &str) -> Option<f64> {
    let t = text.trim().to_ascii_uppercase();
    let (name, octave) = t.split_at(t.find(|c: char| c.is_ascii_digit() || c == '-')?);
    let pc = NOTE_NAMES.iter().position(|n| *n == name)?;
    let octave: i64 = octave.parse().ok()?;
    Some(((octave + 1) * 12 + pc as i64) as f64)
}

fn format_value(id: u32, value: f64) -> Option<String> {
    let spec = params::spec(id)?;
    if spec.is_choice() {
        return spec.label(value).map(str::to_string);
    }
    Some(match (slot_base(id), spec.unit) {
        (params::STEP, _) => format!("{:+.0} st", value.round()),
        (params::FINE, _) => format!("{value:+.0} ct"),
        // B itself, in thousandths, not the knob position.
        (params::STIFFNESS, _) => {
            format!("{:.3} x1e-3", params::stiffness_from_knob(value) * 1e3)
        }
        (params::OUTPUT, _) => format!("{value:+.1} dB"),
        (_, "") if spec.max == 1.0 && spec.min == 0.0 => format!("{:.0} %", value * 100.0),
        (_, "") => format!("{value:.3}"),
        // The Key/Vel sliders, -1..1 shown as -100..+100 %.
        (_, "%") => format!("{:+.0} %", value * 100.0),
        (_, "note") => note_name(value),
        (_, unit @ ("s" | "g" | "m/s" | "Hz" | "x" | "m")) => format!("{value:.2} {unit}"),
        (_, unit @ ("mm" | "cm")) => format!("{value:.1} {unit}"),
        (_, unit) => format!("{value:.0} {unit}"),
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
    if spec.is_choice() {
        let Some(i) = spec
            .labels
            .iter()
            .position(|l| l.eq_ignore_ascii_case(text.trim()))
        else {
            return false;
        };
        *out_value = i as f64;
        return true;
    }
    let numeric: String = text
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .collect();
    let note = (spec.unit == "note").then(|| parse_note(text)).flatten();
    let Some(mut v) = note.or_else(|| numeric.parse::<f64>().ok()) else {
        return false;
    };
    if text.trim_end().ends_with('%') {
        v /= 100.0;
    }
    if slot_base(param_id) == params::STIFFNESS {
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
    c"A physically modelled string instrument: plucked, struck and bowed strings on a resonant body";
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
            // A choice rounds to its step.
            let v = params::sanitize(params::spec(id).unwrap(), v).unwrap();
            assert!((got - v).abs() < 1e-12, "param {id}: {got} vs {v}");
        }
    }

    /// The readouts' view of Key/Vel slider `k`: (detached, macro share).
    fn key_vel_readout(plugin: &TestPlugin, k: usize) -> (bool, f32) {
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process(None, &mut l, &mut r, &[]);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .expect("readouts extension")
        };
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        (out.key_vel_detached >> k & 1 == 1, out.key_vel_share[k])
    }

    /// Plan 19.9: an attached Key/Vel slider follows its macro (the share
    /// reaches the panel through the readouts; `get_value` keeps the
    /// slider's own stored value, so moving Dynamics never looks like a
    /// change of the slider to the host's poll). Setting it away from both
    /// its share and its stored value detaches it, and it then keeps its
    /// value through macro moves and a state round trip; a host writing
    /// back the value it read changes nothing; setting it onto the share
    /// reattaches it.
    #[test]
    fn key_vel_sliders_detach_and_reattach() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let k = 2 * params::kv::HARDNESS + 1;
        let id = params::KEY_VEL + k as u32;
        let share = |d: f64| instrument::macro_share(id, d, 0.4).unwrap() as f32;
        assert_eq!(plugin.get_value(id), Some(0.0));
        plugin.flush_values(&[(params::DYNAMICS, 0.3)]);
        assert_eq!(plugin.get_value(id), Some(0.0), "the macro doesn't move it");
        assert_eq!(key_vel_readout(&plugin, k), (false, share(0.3)));
        plugin.flush_values(&[(id, 0.0)]);
        assert!(
            !key_vel_readout(&plugin, k).0,
            "a round trip stays attached"
        );

        plugin.flush_values(&[(id, -0.25)]);
        plugin.flush_values(&[(params::DYNAMICS, 0.9)]);
        assert_eq!(plugin.get_value(id), Some(-0.25));
        assert!(key_vel_readout(&plugin, k).0, "detached");
        plugin.flush_values(&[(id, -0.25)]);
        assert!(key_vel_readout(&plugin, k).0, "a round trip stays detached");
        let saved = plugin.save().unwrap();
        let fresh = TestPlugin::new(&clap_entry, PLUGIN_ID);
        assert!(fresh.load(&saved));
        assert_eq!(fresh.get_value(id), Some(-0.25));
        fresh.flush_values(&[(params::DYNAMICS, 0.2)]);
        assert!(key_vel_readout(&fresh, k).0, "stays detached");

        fresh.flush_values(&[(id, share(0.2) as f64)]);
        assert_eq!(
            key_vel_readout(&fresh, k),
            (false, share(0.2)),
            "reattached"
        );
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
        assert!(
            out.voice_cap >= 8 && out.voice_cap <= 16,
            "{}",
            out.voice_cap
        );
        assert_eq!(out.hard_cuts, 0);
        assert!(out.budget_used_ns > 0.0 && out.budget_used_ns < out.budget_ns);
    }

    fn note_event(event_type: u16, key: i16, channel: i16, note_id: i32) -> ClapEventNote {
        ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type,
                flags: 0,
            },
            note_id,
            port_index: 0,
            channel,
            key,
            velocity: 0.8,
        }
    }

    struct Events<'a>(&'a [ClapEventNote]);

    unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
        let events = &*((*list).ctx as *const Events);
        events.0.len() as u32
    }

    unsafe extern "C" fn events_get(
        list: *const ClapInputEvents,
        index: u32,
    ) -> *const ClapEventHeader {
        let events = &*((*list).ctx as *const Events);
        events
            .0
            .get(index as usize)
            .map_or(std::ptr::null(), |e| &e.header)
    }

    /// One block through the C ABI with CLAP note events (ids, channels,
    /// wildcards) and an optional transport; returns the voice count.
    fn process_notes(
        plugin: &TestPlugin,
        events: &[ClapEventNote],
        playing: Option<bool>,
        frames: usize,
    ) -> (Vec<f32>, u32) {
        let list = Events(events);
        let in_events = ClapInputEvents {
            ctx: &list as *const Events as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let transport = playing.map(|p| ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: if p { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
            song_pos_beats: 0,
            song_pos_seconds: 0,
            tempo: 120.0,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        });
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let mut channels = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut output = ClapAudioBuffer {
            data32: channels.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let process = ClapProcess {
            steady_time: -1,
            frames_count: frames as u32,
            transport: transport.as_ref().map_or(std::ptr::null(), |t| {
                t as *const ClapEventTransport as *const c_void
            }),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut output,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: std::ptr::null(),
        };
        unsafe { ((*plugin.ptr()).process)(plugin.ptr(), &process) };
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .unwrap()
        };
        let mut out = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut out) });
        (l, out.voices)
    }

    /// Plan 22 queue item 5 through the C ABI: note ids and channels
    /// address single notes; `-1` is a wildcard; a choke stops only what
    /// it names.
    #[test]
    fn clap_note_ids_channels_and_wildcards() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let on = |key, ch, id| note_event(CLAP_EVENT_NOTE_ON, key, ch, id);
        let off = |key, ch, id| note_event(CLAP_EVENT_NOTE_OFF, key, ch, id);
        let choke = |key, ch, id| note_event(CLAP_EVENT_NOTE_CHOKE, key, ch, id);
        let (_, v) = process_notes(
            &plugin,
            &[on(60, 0, 1), on(64, 0, 2), on(67, 3, 3)],
            None,
            256,
        );
        assert_eq!(v, 3);
        // Choke by id only (key and channel wildcards).
        process_notes(&plugin, &[choke(-1, -1, 2)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        assert_eq!(v, 2);
        // A choke on key 60 but another channel matches nothing.
        process_notes(&plugin, &[choke(60, 5, -1)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        assert_eq!(v, 2);
        // An off for channel 3, any key and id, releases note 3 only.
        process_notes(&plugin, &[off(-1, 3, -1)], None, 256);
        process_notes(&plugin, &[choke(60, -1, -1)], None, 512);
        let (_, v) = process_notes(&plugin, &[], None, 512);
        // Note 3 is released (still ringing), note 1 choked.
        assert_eq!(v, 1);
    }

    /// Plan 3 / queue item 6: the transport's rising edge reseeds, so the
    /// same note after two starts renders bit-identically (Mechanics on,
    /// everything rung down in between).
    #[test]
    fn a_transport_start_reseeds_through_the_abi() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        let take = |extra: bool| {
            process_notes(&plugin, &[], Some(false), 256);
            let (first, _) = process_notes(
                &plugin,
                &[note_event(CLAP_EVENT_NOTE_ON, 52, 0, -1)],
                Some(true),
                4_096,
            );
            if extra {
                process_notes(
                    &plugin,
                    &[note_event(CLAP_EVENT_NOTE_ON, 70, 0, -1)],
                    Some(true),
                    256,
                );
            }
            process_notes(
                &plugin,
                &[note_event(CLAP_EVENT_NOTE_CHOKE, -1, -1, -1)],
                Some(true),
                256,
            );
            for _ in 0..(20 * 48_000 / 8_192) {
                process_notes(&plugin, &[], Some(true), 8_192);
            }
            first
        };
        let a = take(true);
        let b = take(false);
        assert!(a.iter().any(|v| *v != 0.0));
        assert_eq!(a, b);
    }

    /// Plan 11: the plugin activates and plays at 192 kHz (the budget then
    /// holds fewer voices, and says so), without allocating in process.
    #[test]
    fn activates_and_plays_at_192_khz() {
        let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
        unsafe {
            let p = plugin.ptr();
            ((*p).stop_processing)(p);
            ((*p).deactivate)(p);
            assert!(((*p).activate)(p, 192_000.0, 1, 8192));
            assert!(((*p).start_processing)(p));
        }
        let chord: Vec<_> = (0..6)
            .map(|i| note_event(CLAP_EVENT_NOTE_ON, 48 + 4 * i, 0, -1))
            .collect();
        let (first, voices) = process_notes(&plugin, &chord, None, 1_024);
        assert!(voices >= 1);
        let mut peak = first.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let (mut l, mut r) = (vec![0.0f32; 1_024], vec![0.0f32; 1_024]);
        let before = crate::alloc_tracking::thread_alloc_count();
        for block in 0..200 {
            let keys = [60, 72];
            plugin.process(None, &mut l, &mut r, &keys[..(block % 7 / 5)]);
            assert!(l.iter().all(|v| v.is_finite()));
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
        assert_eq!(crate::alloc_tracking::thread_alloc_count(), before);
        let ext = unsafe {
            plugin
                .extension::<ClapPluginLuthierReadouts>(CLAP_EXT_LUTHIER_READOUTS)
                .unwrap()
        };
        let mut r = ClapLuthierReadouts::for_get();
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut r) });
        println!(
            "192 kHz: peak {peak:.3}, voice cap {}, budget {:.0}/{:.0} ns",
            r.voice_cap, r.budget_used_ns, r.budget_ns
        );
        assert!(peak > 0.05, "plays at 192 kHz: {peak}");
        assert!(r.voice_cap >= 1 && r.voice_cap < 8);
        assert_eq!(r.hard_cuts, 0);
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
