//! Hosts CLAP plugins (CLever Audio Plugin — https://cleveraudio.org).
//! Unlike LADSPA's tiny, decades-frozen ABI, CLAP is a modern, much larger
//! C API (entry point → factory → plugin → extensions, event-based
//! parameter changes, non-interleaved per-port audio buffers). The struct
//! layouts here were transcribed field-for-field from the authoritative
//! headers at github.com/free-audio/clap (`include/clap/{plugin,host,
//! process,events,audio-buffer,entry}.h` and `ext/{audio-ports,params}.h`,
//! version 1.2.10) rather than from memory, since a wrong field order or
//! size here is a memory-safety bug, not just a logic bug.
//!
//! Hosts two shapes of CLAP plugin: `ClapEffect` (audio-in/audio-out plus
//! `params`, the same role LADSPA plays in this DAW's effect chain) and
//! `ClapInstrument` (no audio input, one note-input port, `params`, and
//! optionally `clap.state` for loading a sample — this is how the built-in
//! Sampler and Additive Synth are implemented today, as real bundled CLAP
//! plugins rather than special-cased Rust modules; see
//! `plugins/minimal_daw_sampler`/`plugins/minimal_daw_synth`).
//! `ClapInstrument` implements the same `instrument::Instrument` trait any
//! instrument slot expects, so the rest of the DAW never needs to know a
//! channel's instrument is plugin-hosted.
//!
//! It doesn't implement a plugin GUI window (params are edited via the
//! same generic slider window LADSPA effect controls use), and its
//! host-callback vtable is intentionally minimal — `request_callback` is
//! a no-op, so a plugin that depends on a scheduled main-thread callback
//! to finish initializing may not fully come up. Good enough to host
//! straightforward effect and instrument plugins; one that needs more
//! host cooperation than that is out of scope for now.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::Arc;

use crate::audio;
use crate::effects::{Effect, EffectControl};
use crate::params::AtomicF32;

// --- raw FFI layout, transcribed field-for-field from the CLAP headers ---

#[repr(C)]
#[derive(Clone, Copy)]
struct ClapVersion {
    major: u32,
    minor: u32,
    revision: u32,
}

const CLAP_VERSION: ClapVersion = ClapVersion { major: 1, minor: 2, revision: 10 };

#[repr(C)]
struct ClapPluginEntry {
    clap_version: ClapVersion,
    init: unsafe extern "C" fn(*const c_char) -> bool,
    deinit: unsafe extern "C" fn(),
    get_factory: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";
const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";

#[repr(C)]
struct ClapPluginFactory {
    get_plugin_count: unsafe extern "C" fn(*const ClapPluginFactory) -> u32,
    get_plugin_descriptor: unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    create_plugin: unsafe extern "C" fn(*const ClapPluginFactory, *const ClapHost, *const c_char) -> *const ClapPlugin,
}

#[repr(C)]
struct ClapPluginDescriptor {
    clap_version: ClapVersion,
    id: *const c_char,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    manual_url: *const c_char,
    support_url: *const c_char,
    version: *const c_char,
    description: *const c_char,
    features: *const *const c_char,
}

#[repr(C)]
struct ClapHost {
    clap_version: ClapVersion,
    host_data: *mut c_void,
    name: *const c_char,
    vendor: *const c_char,
    url: *const c_char,
    version: *const c_char,
    get_extension: unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void,
    request_restart: unsafe extern "C" fn(*const ClapHost),
    request_process: unsafe extern "C" fn(*const ClapHost),
    request_callback: unsafe extern "C" fn(*const ClapHost),
}

#[repr(C)]
struct ClapPlugin {
    desc: *const ClapPluginDescriptor,
    plugin_data: *mut c_void,
    init: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    activate: unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool,
    deactivate: unsafe extern "C" fn(*const ClapPlugin),
    start_processing: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    stop_processing: unsafe extern "C" fn(*const ClapPlugin),
    reset: unsafe extern "C" fn(*const ClapPlugin),
    process: unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32,
    get_extension: unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void,
    on_main_thread: unsafe extern "C" fn(*const ClapPlugin),
}

#[repr(C)]
struct ClapAudioBuffer {
    data32: *mut *mut f32,
    data64: *mut *mut f64,
    channel_count: u32,
    latency: u32,
    constant_mask: u64,
}

#[repr(C)]
struct ClapEventHeader {
    size: u32,
    time: u32,
    space_id: u16,
    event_type: u16,
    flags: u32,
}
const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
const CLAP_EVENT_PARAM_VALUE: u16 = 5;

#[repr(C)]
struct ClapEventParamValue {
    header: ClapEventHeader,
    param_id: u32,
    cookie: *mut c_void,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    value: f64,
}

#[repr(C)]
struct ClapInputEvents {
    ctx: *mut c_void,
    size: unsafe extern "C" fn(*const ClapInputEvents) -> u32,
    get: unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader,
}

#[repr(C)]
struct ClapOutputEvents {
    ctx: *mut c_void,
    try_push: unsafe extern "C" fn(*const ClapOutputEvents, *const ClapEventHeader) -> bool,
}

#[repr(C)]
struct ClapProcess {
    steady_time: i64,
    frames_count: u32,
    transport: *const c_void,
    audio_inputs: *const ClapAudioBuffer,
    audio_outputs: *mut ClapAudioBuffer,
    audio_inputs_count: u32,
    audio_outputs_count: u32,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
}

#[repr(C)]
struct ClapAudioPortInfo {
    id: u32,
    name: [c_char; 256],
    flags: u32,
    channel_count: u32,
    port_type: *const c_char,
    in_place_pair: u32,
}

#[repr(C)]
struct ClapPluginAudioPorts {
    count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapAudioPortInfo) -> bool,
}

#[repr(C)]
struct ClapParamInfo {
    id: u32,
    flags: u32,
    cookie: *mut c_void,
    name: [c_char; 256],
    module: [c_char; 1024],
    min_value: f64,
    max_value: f64,
    default_value: f64,
}

#[repr(C)]
struct ClapPluginParams {
    count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    get_info: unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapParamInfo) -> bool,
    get_value: unsafe extern "C" fn(*const ClapPlugin, u32, *mut f64) -> bool,
    value_to_text: unsafe extern "C" fn(*const ClapPlugin, u32, f64, *mut c_char, u32) -> bool,
    text_to_value: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *mut f64) -> bool,
    flush: unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const ClapOutputEvents),
}

// --- note events (for instruments — see `ClapInstrument`) ---
const CLAP_EVENT_NOTE_ON: u16 = 0;
const CLAP_EVENT_NOTE_OFF: u16 = 1;

#[repr(C)]
struct ClapEventNote {
    header: ClapEventHeader,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    velocity: f64,
}

// --- clap.state (for loading a sample into the bundled sampler
// instrument — see `ClapInstrument::load_sample`) ---
const CLAP_EXT_STATE: &[u8] = b"clap.state\0";

#[repr(C)]
struct ClapIStream {
    ctx: *mut c_void,
    read: unsafe extern "C" fn(*const ClapIStream, *mut c_void, u64) -> i64,
}

#[repr(C)]
struct ClapOStream {
    ctx: *mut c_void,
    write: unsafe extern "C" fn(*const ClapOStream, *const c_void, u64) -> i64,
}

#[repr(C)]
struct ClapPluginState {
    save: unsafe extern "C" fn(*const ClapPlugin, *const ClapOStream) -> bool,
    load: unsafe extern "C" fn(*const ClapPlugin, *const ClapIStream) -> bool,
}

unsafe fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

fn c_char_array_to_string(arr: &[c_char]) -> String {
    let bytes: Vec<u8> = arr.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Where installed CLAP plugins usually live — `$CLAP_PATH` if set
/// (colon-separated, same convention as LADSPA_PATH), else `~/.clap` and
/// `/usr/lib/clap`, the standard Linux locations from the CLAP spec.
fn default_search_paths() -> Vec<PathBuf> {
    if let Ok(p) = std::env::var("CLAP_PATH") {
        if !p.is_empty() {
            return std::env::split_paths(&p).collect();
        }
    }
    let mut paths = vec![
        PathBuf::from("/usr/lib/clap"),
        PathBuf::from("/usr/local/lib/clap"),
        // The bundled Sampler/Additive Synth live here, not in a system
        // CLAP dir — scanning it too means they (and any other plugin
        // dropped alongside them) show up in the generic Plugins browser,
        // not just via their special-cased "Basic" entries.
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/minimal_daw_sampler")),
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/minimal_daw_synth")),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".clap"));
    }
    paths
}

/// Enough about one plugin (one `.clap` file can bundle several) to list
/// it in the Plugins tab and, on drop, load it for real.
#[derive(Clone)]
pub struct ClapPluginInfo {
    pub path: PathBuf,
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    /// Whether the descriptor's `features` list includes
    /// `CLAP_PLUGIN_FEATURE_INSTRUMENT` ("instrument") — an instrument
    /// plugin is droppable onto a channel row like the bundled Sampler/
    /// Additive Synth, never onto an effect chain (it has no audio
    /// input); anything else is treated as an effect, droppable only onto
    /// a channel's or Master's effect chain.
    pub is_instrument: bool,
}

/// Walks a descriptor's null-terminated `features` array looking for
/// `"instrument"`. Safe to call as long as `features` (if non-null)
/// really does point at a null-terminated array of valid C strings, which
/// every CLAP plugin's descriptor is required to provide.
unsafe fn descriptor_is_instrument(features: *const *const c_char) -> bool {
    if features.is_null() {
        return false;
    }
    let mut i = 0isize;
    loop {
        let entry = *features.offset(i);
        if entry.is_null() {
            return false;
        }
        if CStr::from_ptr(entry).to_str() == Ok("instrument") {
            return true;
        }
        i += 1;
    }
}

pub fn scan_plugins() -> Vec<ClapPluginInfo> {
    let mut found = Vec::new();
    for dir in default_search_paths() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            found.extend(plugins_in_file(&entry.path()));
        }
    }
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    found
}

/// Every plugin exported by one specific `.clap` file — dlopens it just
/// long enough to init the entry point and read each descriptor, then
/// deinits and lets it close. The CLAP spec explicitly anticipates and
/// endorses this "quick load for scanning, then reload later to actually
/// use" pattern (see the comment on `clap_plugin_entry::init` upstream).
pub fn plugins_in_file(path: &std::path::Path) -> Vec<ClapPluginInfo> {
    if path.extension().and_then(|e| e.to_str()) != Some("clap") {
        return Vec::new();
    }
    let mut found = Vec::new();
    unsafe {
        let Ok(lib) = libloading::Library::new(path) else { return found };
        let Ok(entry_sym) = lib.get::<*const ClapPluginEntry>(b"clap_entry\0") else { return found };
        let entry_ptr: *const ClapPluginEntry = *entry_sym;
        if entry_ptr.is_null() {
            return found;
        }
        let entry = &*entry_ptr;
        if entry.clap_version.major < 1 {
            return found; // pre-1.0 ABI, not compatible with this host
        }
        let Ok(path_c) = CString::new(path.to_string_lossy().as_bytes()) else { return found };
        if !(entry.init)(path_c.as_ptr()) {
            return found;
        }

        let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char) as *const ClapPluginFactory;
        if !factory_ptr.is_null() {
            let factory = &*factory_ptr;
            let count = (factory.get_plugin_count)(factory_ptr);
            for i in 0..count {
                let desc_ptr = (factory.get_plugin_descriptor)(factory_ptr, i);
                if desc_ptr.is_null() {
                    continue;
                }
                let desc = &*desc_ptr;
                found.push(ClapPluginInfo {
                    path: path.to_path_buf(),
                    plugin_id: c_str_to_string(desc.id),
                    name: c_str_to_string(desc.name),
                    vendor: c_str_to_string(desc.vendor),
                    is_instrument: descriptor_is_instrument(desc.features),
                });
            }
        }
        (entry.deinit)();
    }
    found
}

unsafe extern "C" fn clap_host_get_extension(_host: *const ClapHost, _id: *const c_char) -> *const c_void {
    std::ptr::null() // we don't offer any host extensions to the plugin
}
unsafe extern "C" fn clap_host_noop(_host: *const ClapHost) {}

/// Owns the C strings `ClapHost` points to — must outlive every use of
/// the host struct, so it's kept alongside it in `ClapEffect` rather than
/// dropped after `instantiate` returns.
struct ClapHostStrings {
    name: CString,
    vendor: CString,
    url: CString,
    version: CString,
}
impl ClapHostStrings {
    fn new() -> Self {
        Self {
            name: CString::new("minimal DAW").unwrap(),
            vendor: CString::new("minimal DAW").unwrap(),
            url: CString::new("").unwrap(),
            version: CString::new("0.1.0").unwrap(),
        }
    }
}

/// A single pending-events buffer for one `process()` call, exposed to
/// the plugin through the `ClapInputEvents` vtable via its `ctx` pointer.
/// Holds heterogeneous event types (param-value changes, note on/off) as
/// raw bytes in one arena — every CLAP event starts with a
/// `ClapEventHeader`, so a `*const ClapEventHeader` into the right offset
/// is all the plugin ever needs, regardless of which concrete event type
/// actually lives there. Never mutated once passed to `process()` (all
/// `push`es happen first), so the pointers handed out stay valid for the
/// call's duration despite `arena` being a plain growable `Vec`.
#[derive(Default)]
struct EventList {
    arena: Vec<u8>,
    offsets: Vec<usize>,
}

impl EventList {
    fn push<T>(&mut self, event: T) {
        let offset = self.arena.len();
        let bytes = unsafe { std::slice::from_raw_parts(&event as *const T as *const u8, std::mem::size_of::<T>()) };
        self.arena.extend_from_slice(bytes);
        self.offsets.push(offset);
    }
}

unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    let ctx = (*list).ctx as *const EventList;
    (*ctx).offsets.len() as u32
}
unsafe extern "C" fn events_get(list: *const ClapInputEvents, index: u32) -> *const ClapEventHeader {
    let ctx: &EventList = &*((*list).ctx as *const EventList);
    match ctx.offsets.get(index as usize) {
        Some(&offset) => ctx.arena.as_ptr().add(offset) as *const ClapEventHeader,
        None => std::ptr::null(),
    }
}
unsafe extern "C" fn out_events_try_push(_list: *const ClapOutputEvents, _event: *const ClapEventHeader) -> bool {
    // Accepted and discarded — this minimal host doesn't act on
    // plugin-originated events (a param change from the plugin's own
    // GUI, note-end, ...).
    true
}

/// The audio-thread side of one loaded CLAP instance. Audio ports are
/// grouped per-port (not per-channel, unlike LADSPA) as non-interleaved
/// `f32` buffers; parameters are pushed as `CLAP_EVENT_PARAM_VALUE`
/// events each block rather than written through a raw pointer — the
/// spec-correct way to change a CLAP parameter during `process()`.
pub struct ClapEffect {
    _library: Arc<libloading::Library>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    entry_ptr: *const ClapPluginEntry,
    plugin_ptr: *const ClapPlugin,
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    last_values: Vec<f32>,
    steady_time: i64,
    max_block: usize,
}

// The raw pointers here (the plugin instance, the boxed host vtable, the
// entry point) only ever get touched from whichever single thread owns
// this `Box<dyn Effect>` at a time (the audio callback thread, via the
// chain's `try_lock`) — never concurrently, so it's safe to move between
// threads even though it isn't `Sync`.
unsafe impl Send for ClapEffect {}

impl Drop for ClapEffect {
    fn drop(&mut self) {
        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.stop_processing)(self.plugin_ptr);
            (plugin.deactivate)(self.plugin_ptr);
            (plugin.destroy)(self.plugin_ptr);
            let entry = &*self.entry_ptr;
            (entry.deinit)();
        }
    }
}

impl Effect for ClapEffect {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        if channels == 0 {
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        let n_in = self.in_bufs.len();
        for (slot, buf) in self.in_bufs.iter_mut().enumerate() {
            for frame in 0..frame_count {
                let base = frame * channels;
                buf[frame] = if n_in >= 2 {
                    if slot == 0 {
                        buffer[base]
                    } else {
                        *buffer.get(base + 1).unwrap_or(&buffer[base])
                    }
                } else {
                    (0..channels).map(|c| buffer[base + c]).sum::<f32>() / channels as f32
                };
            }
        }

        let mut in_ptrs: Vec<*mut f32> = self.in_bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let mut out_ptrs: Vec<*mut f32> = self.out_bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();

        let audio_in = ClapAudioBuffer {
            data32: in_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.in_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };
        let mut audio_out = ClapAudioBuffer {
            data32: out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        let mut pending = EventList::default();
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                pending.push(ClapEventParamValue {
                    header: ClapEventHeader {
                        size: std::mem::size_of::<ClapEventParamValue>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        event_type: CLAP_EVENT_PARAM_VALUE,
                        flags: 0,
                    },
                    param_id: self.param_ids[i],
                    cookie: std::ptr::null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value: current as f64,
                });
                self.last_values[i] = current;
            }
        }
        let in_events = ClapInputEvents { ctx: &mut pending as *mut EventList as *mut c_void, size: events_size, get: events_get };
        let out_events = ClapOutputEvents { ctx: std::ptr::null_mut(), try_push: out_events_try_push };

        let has_in = n_in > 0;
        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: std::ptr::null(),
            audio_inputs: if has_in { &audio_in } else { std::ptr::null() },
            audio_outputs: &mut audio_out,
            audio_inputs_count: if has_in { 1 } else { 0 },
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += frame_count as i64;

        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.process)(self.plugin_ptr, &process);
        }

        let n_out = self.out_bufs.len();
        if n_out == 0 {
            return; // no audio output port — leaves the buffer untouched
        }
        for frame in 0..frame_count {
            let base = frame * channels;
            if n_out >= 2 {
                if channels >= 1 {
                    buffer[base] = self.out_bufs[0][frame];
                }
                if channels >= 2 {
                    buffer[base + 1] = self.out_bufs[1][frame];
                }
                for c in 2..channels {
                    buffer[base + c] = (self.out_bufs[0][frame] + self.out_bufs[1][frame]) * 0.5;
                }
            } else {
                let v = self.out_bufs[0][frame];
                for c in 0..channels {
                    buffer[base + c] = v;
                }
            }
        }
    }
}

/// Everything both `instantiate` (effects) and `instantiate_instrument`
/// share: dlopen, find the entry point, get the factory, create+init+
/// activate+start the specific plugin by id. Kept as one owned struct
/// (rather than a tuple) so field names stay meaningful when both callers
/// destructure it into their own final type.
struct LoadedClapPlugin {
    library: Arc<libloading::Library>,
    host: Box<ClapHost>,
    host_strings: ClapHostStrings,
    entry_ptr: *const ClapPluginEntry,
    plugin_ptr: *const ClapPlugin,
}

unsafe fn load_and_activate(path: &std::path::Path, plugin_id: &str, name: &str, sample_rate: u32, max_block: usize) -> Result<LoadedClapPlugin, String> {
    let lib = Arc::new(libloading::Library::new(path).map_err(|e| e.to_string())?);
    let entry_ptr: *const ClapPluginEntry = {
        let sym: libloading::Symbol<*const ClapPluginEntry> = lib.get(b"clap_entry\0").map_err(|e| e.to_string())?;
        *sym
    };
    if entry_ptr.is_null() {
        return Err("clap_entry is null".to_string());
    }
    let entry = &*entry_ptr;
    if entry.clap_version.major < 1 {
        return Err(format!("{name} uses a pre-1.0 CLAP ABI, not supported"));
    }
    let path_c = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    if !(entry.init)(path_c.as_ptr()) {
        return Err(format!("{name} failed to init"));
    }

    let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char) as *const ClapPluginFactory;
    if factory_ptr.is_null() {
        (entry.deinit)();
        return Err(format!("{name} has no plugin factory"));
    }
    let factory = &*factory_ptr;

    let plugin_id_c = CString::new(plugin_id).map_err(|e| e.to_string())?;

    let host_strings = ClapHostStrings::new();
    // Boxed so its heap address stays stable for the plugin's whole
    // lifetime — the plugin captures this pointer in `create_plugin` and
    // may call back into it (via `get_extension` etc.) any time afterward.
    let host = Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: std::ptr::null_mut(),
        name: host_strings.name.as_ptr(),
        vendor: host_strings.vendor.as_ptr(),
        url: host_strings.url.as_ptr(),
        version: host_strings.version.as_ptr(),
        get_extension: clap_host_get_extension,
        request_restart: clap_host_noop,
        request_process: clap_host_noop,
        request_callback: clap_host_noop,
    });
    let host_ptr: *const ClapHost = &*host;

    let plugin_ptr = (factory.create_plugin)(factory_ptr, host_ptr, plugin_id_c.as_ptr());
    if plugin_ptr.is_null() {
        (entry.deinit)();
        return Err(format!("{name} failed to create_plugin"));
    }
    let plugin = &*plugin_ptr;

    if !(plugin.init)(plugin_ptr) {
        (entry.deinit)();
        return Err(format!("{name} failed to init"));
    }

    let max_frames = max_block as u32;
    if !(plugin.activate)(plugin_ptr, sample_rate as f64, 1, max_frames) {
        (entry.deinit)();
        return Err(format!("{name} failed to activate"));
    }
    if !(plugin.start_processing)(plugin_ptr) {
        (entry.deinit)();
        return Err(format!("{name} failed to start processing"));
    }

    Ok(LoadedClapPlugin { library: lib, host, host_strings, entry_ptr, plugin_ptr })
}

/// Parameters: enumerate once at load time and mirror each into a shared
/// atomic the GUI writes directly — refreshed into `CLAP_EVENT_PARAM_
/// VALUE` events each block by whichever of `ClapEffect`/`ClapInstrument`
/// owns this plugin instance.
unsafe fn enumerate_params(plugin_ptr: *const ClapPlugin) -> (Vec<u32>, Vec<Arc<AtomicF32>>, Vec<f32>, Vec<EffectControl>) {
    let plugin = &*plugin_ptr;
    let mut controls = Vec::new();
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut last_values: Vec<f32> = Vec::new();
    let params_ext = (plugin.get_extension)(plugin_ptr, CLAP_EXT_PARAMS.as_ptr() as *const c_char) as *const ClapPluginParams;
    if !params_ext.is_null() {
        let params = &*params_ext;
        let count = (params.count)(plugin_ptr);
        for i in 0..count {
            let mut param_info: ClapParamInfo = std::mem::zeroed();
            if !(params.get_info)(plugin_ptr, i, &mut param_info) {
                continue;
            }
            let name = c_char_array_to_string(&param_info.name);
            let default = param_info.default_value as f32;
            let atomic = Arc::new(AtomicF32::new(default));
            param_ids.push(param_info.id);
            param_atomics.push(atomic.clone());
            last_values.push(default);
            controls.push(EffectControl { name, value: atomic, min: param_info.min_value as f32, max: param_info.max_value as f32 });
        }
    }
    (param_ids, param_atomics, last_values, controls)
}

/// Loads `info` for real: dlopens its `.clap`, creates the specific
/// plugin by id, activates and starts processing it, reads its main
/// audio ports' channel counts and its `params` extension (if any) for
/// the GUI-facing control list.
pub fn instantiate(info: &ClapPluginInfo, sample_rate: u32, max_block: usize) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    unsafe {
        let loaded = load_and_activate(&info.path, &info.plugin_id, &info.name, sample_rate, max_block)?;
        let plugin_ptr = loaded.plugin_ptr;
        let plugin = &*plugin_ptr;

        // Assume a single main input port and single main output port —
        // true of essentially every effect plugin — and read their
        // channel counts. No audio-ports extension means "no audio I/O",
        // which for an effect plugin would be unusual but not impossible.
        let mut in_channels = 0usize;
        let mut out_channels = 0usize;
        let ports_ext = (plugin.get_extension)(plugin_ptr, CLAP_EXT_AUDIO_PORTS.as_ptr() as *const c_char) as *const ClapPluginAudioPorts;
        if !ports_ext.is_null() {
            let ports = &*ports_ext;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            if (ports.count)(plugin_ptr, true) > 0 && (ports.get)(plugin_ptr, 0, true, &mut port_info) {
                in_channels = port_info.channel_count as usize;
            }
            if (ports.count)(plugin_ptr, false) > 0 && (ports.get)(plugin_ptr, 0, false, &mut port_info) {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_ids, param_atomics, last_values, controls) = enumerate_params(plugin_ptr);

        let effect = ClapEffect {
            _library: loaded.library,
            _host: loaded.host,
            _host_strings: loaded.host_strings,
            entry_ptr: loaded.entry_ptr,
            plugin_ptr,
            in_bufs: vec![vec![0.0f32; max_block]; in_channels],
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            param_ids,
            param_atomics,
            last_values,
            steady_time: 0,
            max_block,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}

/// The audio-thread side of one loaded CLAP **instrument** instance — no
/// audio input, one stereo output port, note-on/off delivered as
/// `CLAP_EVENT_NOTE_ON`/`_OFF` events (this host always sends them on
/// note port 0 without querying `clap.note-ports` first, since it only
/// ever loads its own two bundled instruments; a plugin with no note
/// input simply never reads them). Implements `instrument::Instrument`
/// directly, so a channel's instrument slot never needs to know it's
/// plugin-hosted.
pub struct ClapInstrument {
    _library: Arc<libloading::Library>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    entry_ptr: *const ClapPluginEntry,
    plugin_ptr: *const ClapPlugin,
    /// Cached `clap.state` extension pointer, if the plugin implements it
    /// (only the Sampler does, for loading a `.wav`) — `None` otherwise.
    state_ext: Option<*const ClapPluginState>,
    out_bufs: Vec<Vec<f32>>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    last_values: Vec<f32>,
    /// Notes queued by `note_on`/`note_off` (called from whatever thread
    /// drives live input) since the last `render` call (audio thread) —
    /// safe as plain, unsynchronized state because both are only ever
    /// reached through the same outer `Mutex` in `TrackHandle`, which
    /// already serializes them.
    pending_notes: Vec<(u8, u8, bool)>,
    steady_time: i64,
    max_block: usize,
}

unsafe impl Send for ClapInstrument {}

impl Drop for ClapInstrument {
    fn drop(&mut self) {
        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.stop_processing)(self.plugin_ptr);
            (plugin.deactivate)(self.plugin_ptr);
            (plugin.destroy)(self.plugin_ptr);
            let entry = &*self.entry_ptr;
            (entry.deinit)();
        }
    }
}

impl crate::instrument::Instrument for ClapInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.pending_notes.push((note, velocity, true));
    }

    fn note_off(&mut self, note: u8) {
        self.pending_notes.push((note, 0, false));
    }

    fn render(&mut self, output: &mut [f32], out_channels: usize, _sample_rate: u32, gain_l: f32, gain_r: f32) {
        if out_channels == 0 {
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        let mut out_ptrs: Vec<*mut f32> = self.out_bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();
        let mut audio_out = ClapAudioBuffer {
            data32: out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        let mut events = EventList::default();
        for (note, velocity, is_on) in self.pending_notes.drain(..) {
            events.push(ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: if is_on { CLAP_EVENT_NOTE_ON } else { CLAP_EVENT_NOTE_OFF },
                    flags: 0,
                },
                note_id: -1,
                port_index: 0,
                channel: 0,
                key: note as i16,
                velocity: velocity as f64 / 127.0,
            });
        }
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                events.push(ClapEventParamValue {
                    header: ClapEventHeader {
                        size: std::mem::size_of::<ClapEventParamValue>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        event_type: CLAP_EVENT_PARAM_VALUE,
                        flags: 0,
                    },
                    param_id: self.param_ids[i],
                    cookie: std::ptr::null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value: current as f64,
                });
                self.last_values[i] = current;
            }
        }

        let in_events = ClapInputEvents { ctx: &events as *const EventList as *mut c_void, size: events_size, get: events_get };
        let out_events = ClapOutputEvents { ctx: std::ptr::null_mut(), try_push: out_events_try_push };

        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: std::ptr::null(),
            audio_inputs: std::ptr::null(),
            audio_outputs: &mut audio_out,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += frame_count as i64;

        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.process)(self.plugin_ptr, &process);
        }

        let n_out = self.out_bufs.len();
        if n_out == 0 {
            return;
        }
        for frame in 0..frame_count {
            let base = frame * out_channels;
            if n_out >= 2 {
                let l = self.out_bufs[0][frame];
                let r = self.out_bufs[1][frame];
                if out_channels >= 1 {
                    output[base] += l * gain_l;
                }
                if out_channels >= 2 {
                    output[base + 1] += r * gain_r;
                }
                let mono = (l + r) * 0.5 * (gain_l + gain_r) * 0.5;
                for c in output.iter_mut().skip(base + 2).take(out_channels.saturating_sub(2)) {
                    *c += mono;
                }
            } else {
                let m = self.out_bufs[0][frame] * (gain_l + gain_r) * 0.5;
                for c in output.iter_mut().skip(base).take(out_channels) {
                    *c += m;
                }
            }
        }
    }

    fn reset(&mut self) {
        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.reset)(self.plugin_ptr);
        }
        self.pending_notes.clear();
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl ClapInstrument {
    /// Feeds `buffer` into the plugin via `clap.state.load()` — the
    /// spec-correct way to hand a CLAP plugin arbitrary state beyond what
    /// its numeric params can express, used here to load a `.wav` into
    /// the bundled Sampler plugin. `[main-thread]` per the CLAP spec, so
    /// this must only ever be called from the GUI/main thread (it is:
    /// from the WAV-drop handler and project-open code), never from the
    /// audio callback. Returns `false` if the plugin has no `clap.state`
    /// extension (the Additive Synth doesn't) or declined to load it.
    pub fn load_sample(&mut self, buffer: &audio::AudioBuffer) -> bool {
        let Some(state_ext) = self.state_ext else { return false };
        let mut bytes = Vec::with_capacity(4 + buffer.samples.len() * 4);
        bytes.extend_from_slice(&(buffer.frames as u32).to_le_bytes());
        for s in &buffer.samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut reader = SliceIStream { data: &bytes, pos: 0 };
        let istream = ClapIStream { ctx: &mut reader as *mut SliceIStream as *mut c_void, read: slice_istream_read };
        unsafe {
            let state = &*state_ext;
            (state.load)(self.plugin_ptr, &istream)
        }
    }
}

struct SliceIStream<'a> {
    data: &'a [u8],
    pos: usize,
}

unsafe extern "C" fn slice_istream_read(stream: *const ClapIStream, buffer: *mut c_void, size: u64) -> i64 {
    let reader = &mut *((*stream).ctx as *mut SliceIStream);
    let remaining = reader.data.len() - reader.pos;
    let n = (size as usize).min(remaining);
    if n == 0 {
        return 0;
    }
    std::ptr::copy_nonoverlapping(reader.data.as_ptr().add(reader.pos), buffer as *mut u8, n);
    reader.pos += n;
    n as i64
}

/// Loads `info` as an instrument: same dlopen/create/activate dance as
/// `instantiate`, but with no audio input, note events instead of any
/// audio-in deinterleaving, and a cached `clap.state` pointer for sample
/// loading.
pub fn instantiate_instrument(info: &ClapPluginInfo, sample_rate: u32, max_block: usize) -> Result<(Box<dyn crate::instrument::Instrument>, Vec<EffectControl>), String> {
    unsafe {
        let loaded = load_and_activate(&info.path, &info.plugin_id, &info.name, sample_rate, max_block)?;
        let plugin_ptr = loaded.plugin_ptr;
        let plugin = &*plugin_ptr;

        // Assume a single main stereo output port — true of both bundled
        // instruments — defaulting to stereo if the extension is somehow
        // missing rather than silently producing no sound.
        let mut out_channels = 2usize;
        let ports_ext = (plugin.get_extension)(plugin_ptr, CLAP_EXT_AUDIO_PORTS.as_ptr() as *const c_char) as *const ClapPluginAudioPorts;
        if !ports_ext.is_null() {
            let ports = &*ports_ext;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            if (ports.count)(plugin_ptr, false) > 0 && (ports.get)(plugin_ptr, 0, false, &mut port_info) {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_ids, param_atomics, last_values, controls) = enumerate_params(plugin_ptr);

        let state_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_STATE.as_ptr() as *const c_char) as *const ClapPluginState;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };

        let instrument = ClapInstrument {
            _library: loaded.library,
            _host: loaded.host,
            _host_strings: loaded.host_strings,
            entry_ptr: loaded.entry_ptr,
            plugin_ptr,
            state_ext,
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            param_ids,
            param_atomics,
            last_values,
            pending_notes: Vec::new(),
            steady_time: 0,
            max_block,
        };

        Ok((Box::new(instrument) as Box<dyn crate::instrument::Instrument>, controls))
    }
}
