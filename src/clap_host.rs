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
//! Sampler and TriWave are implemented today, as real bundled CLAP
//! plugins rather than special-cased Rust modules; see
//! `plugins/slimphony_sampler`/`plugins/slimphony_triwave`).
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
// "NOTE_CHOKE is meant to choke the voice(s)... the user double-clicks the
// DAW's stop button in the transport which then stops the sound on every
// track" — verbatim the CLAP spec's own example for this, and exactly
// `ClapInstrument::reset`'s use of it below (transport Stop).
const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
// Raw MIDI passthrough — this host's own vehicle for clip-bound
// automation's CC/pitch-bend emission (plans/D.Automation.md section
// 4.2): a plain 3-byte MIDI message (status + 2 data bytes), exactly
// like `clap_event_midi` in the real CLAP SDK. Every CLAP instrument
// that responds to CC/pitch-bend at all understands this regardless of
// whether it otherwise prefers `CLAP_EVENT_NOTE_*` for notes.
const CLAP_EVENT_MIDI: u16 = 10;

#[repr(C)]
struct ClapEventMidi {
    header: ClapEventHeader,
    port_index: u16,
    data: [u8; 3],
}

#[repr(C)]
struct ClapEventNote {
    header: ClapEventHeader,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    velocity: f64,
}

// --- transport info (fed to every instrument's `process()` call via
// `ClapProcess::transport` — see `crate::instrument::TransportInfo` and
// `ClapInstrument::render`). Field-for-field from `clap/events.h` and
// `clap/fixedpoint.h`: `clap_beattime`/`clap_sectime` are both a 1<<31
// fixed-point `int64_t` (whole units = raw value / CLAP_BEATTIME_FACTOR).
const CLAP_EVENT_TRANSPORT: u16 = 9;
const CLAP_BEATTIME_FACTOR: f64 = (1i64 << 31) as f64;
const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;

#[repr(C)]
struct ClapEventTransport {
    header: ClapEventHeader,
    flags: u32,
    song_pos_beats: i64,
    song_pos_seconds: i64,
    tempo: f64,
    tempo_inc: f64,
    loop_start_beats: i64,
    loop_end_beats: i64,
    loop_start_seconds: i64,
    loop_end_seconds: i64,
    bar_start: i64,
    bar_number: i32,
    tsig_num: u16,
    tsig_denom: u16,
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

// --- com.slimphony.sampler.playhead — a small custom (non-CLAP-spec)
// extension only the bundled Sampler implements
// (`plugins/slimphony_sampler`'s own `ClapPluginSamplerPlayhead`), in
// the same spirit as `clap.state`'s own private loading convention
// above: lets the host's waveform editor (`ui/sampler_ui.rs`) draw a
// live playhead marker without a generic "plugin reports a meter
// value" CLAP extension for a need this specific. ---
const CLAP_EXT_SAMPLER_PLAYHEAD: &[u8] = b"com.slimphony.sampler.playhead\0";

#[repr(C)]
struct ClapPluginSamplerPlayhead {
    get: unsafe extern "C" fn(*const ClapPlugin, *mut f32) -> bool,
}

// --- clap.gui (embedding a third-party plugin's own native GUI — see
// `ClapInstrument::gui_*` and `src/embedded_gui.rs`, which drives these
// through that safe wrapper rather than touching this raw FFI directly).
// Field layout transcribed from `clap/ext/gui.h`; verified end-to-end
// against Vital's own CLAP build in `tools/clap_gui_probe` before being
// carried over here — see that tool's doc comment. ---
const CLAP_EXT_GUI: &[u8] = b"clap.gui\0";
const CLAP_WINDOW_API_X11: &[u8] = b"x11\0";

#[repr(C)]
struct ClapWindow {
    api: *const c_char,
    // The union's widest member (a pointer, or `clap_xwnd` = `unsigned
    // long`) is 8 bytes on every 64-bit platform CLAP targets; we only
    // ever populate the x11 variant, so a raw u64 here is bit-compatible
    // with the C union's layout.
    handle: u64,
}

#[repr(C)]
struct ClapGuiResizeHints {
    can_resize_horizontally: bool,
    can_resize_vertically: bool,
    preserve_aspect_ratio: bool,
    aspect_ratio_width: u32,
    aspect_ratio_height: u32,
}

#[repr(C)]
struct ClapPluginGui {
    is_api_supported: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    get_preferred_api: unsafe extern "C" fn(*const ClapPlugin, *mut *const c_char, *mut bool) -> bool,
    create: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    destroy: unsafe extern "C" fn(*const ClapPlugin),
    set_scale: unsafe extern "C" fn(*const ClapPlugin, f64) -> bool,
    get_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    can_resize: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    get_resize_hints: unsafe extern "C" fn(*const ClapPlugin, *mut ClapGuiResizeHints) -> bool,
    adjust_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    set_size: unsafe extern "C" fn(*const ClapPlugin, u32, u32) -> bool,
    set_parent: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    set_transient: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    suggest_title: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
    show: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    hide: unsafe extern "C" fn(*const ClapPlugin) -> bool,
}

#[repr(C)]
struct ClapHostGui {
    resize_hints_changed: unsafe extern "C" fn(*const ClapHost),
    request_resize: unsafe extern "C" fn(*const ClapHost, u32, u32) -> bool,
    request_show: unsafe extern "C" fn(*const ClapHost) -> bool,
    request_hide: unsafe extern "C" fn(*const ClapHost) -> bool,
    closed: unsafe extern "C" fn(*const ClapHost, bool),
}

// --- clap.timer-support (a plugin's GUI toolkit — Vital's JUCE, for
// instance — typically needs a periodic main-thread callback to animate;
// see `ClapInstrument::gui_pump`). ---
const CLAP_EXT_TIMER_SUPPORT: &[u8] = b"clap.timer-support\0";

#[repr(C)]
struct ClapPluginTimerSupport {
    on_timer: unsafe extern "C" fn(*const ClapPlugin, u32),
}

#[repr(C)]
struct ClapHostTimerSupport {
    register_timer: unsafe extern "C" fn(*const ClapHost, u32, *mut u32) -> bool,
    unregister_timer: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
}

// --- clap.thread-check (host-only — there's no plugin-side
// `clap_plugin_thread_check` to look up, just our own answers to a
// plugin's `is_main_thread`/`is_audio_thread` queries). ---
#[repr(C)]
struct ClapHostThreadCheck {
    is_main_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
    is_audio_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
}

/// Per-instance host-side state a plugin's GUI extensions call back into
/// (reached via `ClapHost::host_data`) — timers it has registered via
/// `clap.timer-support`, anything it's asked the host to do
/// asynchronously (resize, close) since we last checked, and the
/// `clap.thread-check` bookkeeping described on `main_thread_id` and
/// `pretend_audio_thread` below. Lives in a `Box` on
/// `LoadedClapPlugin`/`ClapInstrument` so its heap address stays stable
/// for the plugin's whole lifetime, same reasoning as `ClapHost` itself.
struct ClapHostState {
    timers: Vec<ClapHostTimer>,
    next_timer_id: u32,
    pending_resize: Option<(u32, u32)>,
    gui_closed: bool,
    /// The OS thread that loaded this plugin — every call into it *except*
    /// `render`/`process` (the real cpal audio callback thread) and the
    /// two exceptions below happens from here, so `clap.thread-check`
    /// answers by comparing the calling thread's id against this one.
    main_thread_id: std::thread::ThreadId,
    /// `start_processing`/`stop_processing` are spec'd `[audio-thread]`
    /// only, but this host calls them from the main thread: once at load
    /// (`load_and_activate`, immediately after `activate`) and once at
    /// teardown (`Drop`), never concurrently with a real `process()` call
    /// on the same instance either time — `render`'s `try_lock` and the
    /// GUI thread's blocking `lock` on the same `TrackHandle.instrument`
    /// mutex already guarantee that mutual exclusion. Setting this before
    /// each of those two calls (and clearing it right after) answers
    /// `clap.thread-check` honestly about *why* it's safe — same
    /// non-concurrency guarantee a real audio-thread call would have —
    /// without a genuine cross-thread handoff a hobby-scale host like
    /// this one doesn't otherwise need. A plugin like Vital validates
    /// this strictly enough to abort the process on a wrong answer here
    /// (confirmed live — this is what fixed it), so it isn't just a
    /// defensive nicety.
    pretend_audio_thread: bool,
}

impl ClapHostState {
    fn new() -> Self {
        Self {
            timers: Vec::new(),
            next_timer_id: 1,
            pending_resize: None,
            gui_closed: false,
            main_thread_id: std::thread::current().id(),
            pretend_audio_thread: false,
        }
    }
}

struct ClapHostTimer {
    id: u32,
    period: std::time::Duration,
    next_due: std::time::Instant,
}

unsafe extern "C" fn host_gui_resize_hints_changed(_host: *const ClapHost) {}

unsafe extern "C" fn host_gui_request_resize(host: *const ClapHost, width: u32, height: u32) -> bool {
    let state = &mut *((*host).host_data as *mut ClapHostState);
    state.pending_resize = Some((width, height));
    true
}
unsafe extern "C" fn host_gui_request_show(_host: *const ClapHost) -> bool {
    true
}
unsafe extern "C" fn host_gui_request_hide(_host: *const ClapHost) -> bool {
    true
}
unsafe extern "C" fn host_gui_closed(host: *const ClapHost, _was_destroyed: bool) {
    let state = &mut *((*host).host_data as *mut ClapHostState);
    state.gui_closed = true;
}
static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: host_gui_resize_hints_changed,
    request_resize: host_gui_request_resize,
    request_show: host_gui_request_show,
    request_hide: host_gui_request_hide,
    closed: host_gui_closed,
};

unsafe extern "C" fn host_register_timer(host: *const ClapHost, period_ms: u32, timer_id_out: *mut u32) -> bool {
    let state = &mut *((*host).host_data as *mut ClapHostState);
    let id = state.next_timer_id;
    state.next_timer_id += 1;
    // "30 Hz should be allowed" per the spec — clamp anything shorter
    // than that up to our own polling granularity rather than rejecting
    // it outright.
    let period = std::time::Duration::from_millis(period_ms.max(16) as u64);
    state.timers.push(ClapHostTimer { id, period, next_due: std::time::Instant::now() + period });
    *timer_id_out = id;
    true
}
unsafe extern "C" fn host_unregister_timer(host: *const ClapHost, timer_id: u32) -> bool {
    let state = &mut *((*host).host_data as *mut ClapHostState);
    let before = state.timers.len();
    state.timers.retain(|t| t.id != timer_id);
    state.timers.len() != before
}
static HOST_TIMER_SUPPORT: ClapHostTimerSupport = ClapHostTimerSupport { register_timer: host_register_timer, unregister_timer: host_unregister_timer };

unsafe extern "C" fn host_is_main_thread(host: *const ClapHost) -> bool {
    let state = &*((*host).host_data as *const ClapHostState);
    !state.pretend_audio_thread && std::thread::current().id() == state.main_thread_id
}
unsafe extern "C" fn host_is_audio_thread(host: *const ClapHost) -> bool {
    let state = &*((*host).host_data as *const ClapHostState);
    state.pretend_audio_thread || std::thread::current().id() != state.main_thread_id
}
static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck { is_main_thread: host_is_main_thread, is_audio_thread: host_is_audio_thread };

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
        // The bundled Sampler/TriWave/Parametric EQ live here, not in a
        // system CLAP dir — scanning it too means they (and any other
        // plugin dropped alongside them) show up in the generic Plugins
        // browser, not just via their special-cased "Basic" entries.
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/slimphony_sampler")),
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/slimphony_triwave")),
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/slimphony_parametric_eq")),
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
    /// TriWave, never onto an effect chain (it has no audio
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
    found.sort_by_key(|a| a.name.to_lowercase());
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

unsafe extern "C" fn clap_host_get_extension(_host: *const ClapHost, id: *const c_char) -> *const c_void {
    match CStr::from_ptr(id).to_bytes() {
        b"clap.gui" => &HOST_GUI as *const ClapHostGui as *const c_void,
        b"clap.timer-support" => &HOST_TIMER_SUPPORT as *const ClapHostTimerSupport as *const c_void,
        b"clap.thread-check" => &HOST_THREAD_CHECK as *const ClapHostThreadCheck as *const c_void,
        _ => std::ptr::null(),
    }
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
            name: CString::new("Slimphony").unwrap(),
            vendor: CString::new("Slimphony").unwrap(),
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
    _library: Arc<LeakedLibrary>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    // `ClapHost::host_data` points into this for the plugin's whole
    // lifetime (see `load_and_activate`) — Drop below also uses it to
    // answer `clap.thread-check` correctly around `stop_processing`, same
    // as `ClapInstrument`.
    host_state: Box<ClapHostState>,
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
            // See `ClapHostState::pretend_audio_thread` — `stop_processing`
            // is spec'd `[audio-thread]` but this always runs wherever the
            // effect chain's `Mutex<EffectChain>` last gets dropped from.
            self.host_state.pretend_audio_thread = true;
            (plugin.stop_processing)(self.plugin_ptr);
            self.host_state.pretend_audio_thread = false;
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
            for (frame, buf_sample) in buf.iter_mut().enumerate().take(frame_count) {
                let base = frame * channels;
                *buf_sample = if n_in >= 2 {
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
    library: Arc<LeakedLibrary>,
    host: Box<ClapHost>,
    host_strings: ClapHostStrings,
    host_state: Box<ClapHostState>,
    entry_ptr: *const ClapPluginEntry,
    plugin_ptr: *const ClapPlugin,
}

/// Wraps a loaded plugin `.so`/`.clap` so it's never actually unloaded.
/// `libloading::Library`'s own `Drop` calls `dlclose()`, which is well
/// known not to be safe on Linux for a library that pulls in a
/// proprietary GPU driver mid-process — confirmed here by a real crash:
/// a segfault deep inside `libnvidia-gpucomp.so`'s own static
/// destructors, running as part of `dlclose`-ing a synth plugin (Vital)
/// whose GPU-accelerated GUI had loaded it. NVIDIA's driver libraries
/// are documented (informally, across many other projects that have hit
/// this) to assume they're only ever torn down at actual process exit,
/// not via an explicit mid-session unload. `ManuallyDrop` makes this
/// structural rather than a "please remember not to drop this" rule —
/// there is no code path left that can trigger the real `Drop` here.
/// The cost is a few MB of leaked address space per *distinct* plugin
/// file ever loaded this session (see `load_library_cached`, which also
/// keeps that to one mapping per file rather than one per instance) —
/// trivial next to a crash.
struct LeakedLibrary(std::mem::ManuallyDrop<libloading::Library>);

impl LeakedLibrary {
    fn new(lib: libloading::Library) -> Self {
        Self(std::mem::ManuallyDrop::new(lib))
    }
}

impl std::ops::Deref for LeakedLibrary {
    type Target = libloading::Library;
    fn deref(&self) -> &libloading::Library {
        &self.0
    }
}

/// Every plugin `.so`/`.clap` file loaded so far this session, keyed by
/// the exact path it was loaded from — so opening several instances of
/// the same plugin (ten Vital instances, say) only ever `dlopen`s the
/// underlying file once instead of once per instance, each entry then
/// shared via a cloned `Arc`. Combined with `LeakedLibrary` never
/// actually unloading anything, this also means there's at most one
/// mapped copy of any given plugin file's code for the whole process,
/// however many instances of it get added/removed over the session.
fn library_cache() -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Loads `path` via `library_cache`, `dlopen`-ing it only the first time
/// any plugin instance asks for this exact path this session.
/// `[main-thread]` — same as every other plugin-instantiation entry
/// point that calls this.
unsafe fn load_library_cached(path: &std::path::Path) -> Result<Arc<LeakedLibrary>, String> {
    let mut cache = library_cache().lock().unwrap();
    if let Some(lib) = cache.get(path) {
        return Ok(lib.clone());
    }
    let lib = Arc::new(LeakedLibrary::new(libloading::Library::new(path).map_err(|e| e.to_string())?));
    cache.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

unsafe fn load_and_activate(path: &std::path::Path, plugin_id: &str, name: &str, sample_rate: u32, max_block: usize) -> Result<LoadedClapPlugin, String> {
    let lib = load_library_cached(path)?;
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
    // Same reasoning as `host` below: boxed so the plugin can hold this
    // pointer (via `ClapHost::host_data`) for its whole lifetime and call
    // back into it any time (`clap.gui`'s request_resize/closed,
    // `clap.timer-support`'s register_timer) — must exist before
    // `create_plugin` in case the plugin queries host extensions
    // synchronously during creation.
    let mut host_state = Box::new(ClapHostState::new());
    let host_state_ptr: *mut ClapHostState = &mut *host_state;

    // Boxed so its heap address stays stable for the plugin's whole
    // lifetime — the plugin captures this pointer in `create_plugin` and
    // may call back into it (via `get_extension` etc.) any time afterward.
    let host = Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: host_state_ptr as *mut c_void,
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
    // `start_processing` is spec'd `[audio-thread]` — see
    // `ClapHostState::pretend_audio_thread` for why answering
    // `clap.thread-check` this way here is safe despite `load_and_activate`
    // itself always running on the main/GUI thread.
    host_state.pretend_audio_thread = true;
    let started = (plugin.start_processing)(plugin_ptr);
    host_state.pretend_audio_thread = false;
    if !started {
        (entry.deinit)();
        return Err(format!("{name} failed to start processing"));
    }

    Ok(LoadedClapPlugin { library: lib, host, host_strings, host_state, entry_ptr, plugin_ptr })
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
            controls.push(EffectControl { name, value: atomic, min: param_info.min_value as f32, max: param_info.max_value as f32, default });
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
            host_state: loaded.host_state,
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
    _library: Arc<LeakedLibrary>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    /// `ClapHost::host_data` points into this — see `gui_*` below for the
    /// only thing that actually reads/writes it (timer registrations,
    /// pending-resize/closed flags from `clap.gui`/`clap.timer-support`).
    host_state: Box<ClapHostState>,
    entry_ptr: *const ClapPluginEntry,
    plugin_ptr: *const ClapPlugin,
    /// Cached `clap.state` extension pointer, if the plugin implements it
    /// (only the Sampler does, for loading a `.wav`) — `None` otherwise.
    state_ext: Option<*const ClapPluginState>,
    /// Cached `com.slimphony.sampler.playhead` extension pointer — see
    /// that extension's own doc comment. `None` for any plugin besides
    /// the bundled Sampler.
    sampler_playhead_ext: Option<*const ClapPluginSamplerPlayhead>,
    /// Cached `clap.gui`/`clap.timer-support` extension pointers, if the
    /// plugin implements them (a third-party synth like Vital; neither
    /// bundled instrument does) — `None` otherwise. See `gui_*` below.
    gui_ext: Option<*const ClapPluginGui>,
    timer_ext: Option<*const ClapPluginTimerSupport>,
    /// Whether `gui_create` has been called (without a matching
    /// `gui_destroy` yet) — the CLAP spec requires `create()` before any
    /// other `clap.gui` method, so this guards against calling e.g.
    /// `gui_embed` twice in a row without the plugin having asked for it.
    gui_created: bool,
    /// The size `clap.gui`'s `get_size` reported right after `create()` —
    /// cached so `gui_create` is safe (and cheap) to call every frame
    /// once the GUI already exists, instead of the caller having to track
    /// "did I already create this" itself.
    gui_native_size: Option<(u32, u32)>,
    /// Set once `gui_set_size` has actually been tried and returned
    /// `false` — after that, `gui_set_size` stops calling into the
    /// plugin at all rather than retrying every single frame. Some
    /// plugins (Vital observed doing this) log their own warning/error
    /// every time `set_size()` is called while they consider themselves
    /// non-resizable, so calling it once per frame regardless spams that
    /// continuously; this remembers the answer instead. Reset on
    /// `gui_create`/`gui_destroy` so a later re-embed gets a fresh try.
    gui_resize_confirmed_unsupported: bool,
    out_bufs: Vec<Vec<f32>>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// Parallel to `param_ids`/`param_atomics` — kept on this (audio-side)
    /// struct too, not just the GUI-facing `EffectControl` list, so
    /// `set_param_by_name` can look a param up without needing any
    /// GUI-side state at all. Used today only by the sample-clip
    /// playback scheduler (`audio.rs`) to set the bundled Sampler's
    /// "Start Offset" param right before a note-on, from the audio
    /// thread — see `set_param_by_name`'s own doc comment.
    param_names: Vec<String>,
    last_values: Vec<f32>,
    /// Notes queued by `note_on`/`note_off` (called from whatever thread
    /// drives live input) since the last `render` call (audio thread) —
    /// safe as plain, unsynchronized state because both are only ever
    /// reached through the same outer `Mutex` in `TrackHandle`, which
    /// already serializes them.
    pending_notes: Vec<(u8, u8, bool)>,
    /// Raw 3-byte MIDI messages queued by `control_change`/`pitch_bend`
    /// since the last `render` call — same reasoning/safety as
    /// `pending_notes` (both only ever reached through the same outer
    /// `TrackHandle` mutex).
    pending_midi_bytes: Vec<[u8; 3]>,
    /// Set by `reset` (transport Stop), consumed by the next `render` call
    /// — a `CLAP_EVENT_NOTE_CHOKE` delivered through the normal event
    /// queue, same as `pending_notes`, rather than anything synchronous:
    /// `reset` itself only clears buffers/DSP state per spec, it doesn't
    /// guarantee silence the way an actual choke event does.
    pending_choke: bool,
    steady_time: i64,
    max_block: usize,
}

unsafe impl Send for ClapInstrument {}

impl Drop for ClapInstrument {
    fn drop(&mut self) {
        unsafe {
            // Safety net: a well-behaved caller calls `gui_destroy` when
            // the editor window closes, but if the instrument is dropped
            // first (channel removed while its editor was open), the
            // plugin still needs `destroy()` before the instance itself
            // goes away.
            if self.gui_created {
                self.gui_destroy();
            }
            let plugin = &*self.plugin_ptr;
            // See `ClapHostState::pretend_audio_thread` — `stop_processing`
            // is spec'd `[audio-thread]` but this always runs on whatever
            // thread drops the instrument (removing/replacing a channel is
            // a GUI-thread action).
            self.host_state.pretend_audio_thread = true;
            (plugin.stop_processing)(self.plugin_ptr);
            self.host_state.pretend_audio_thread = false;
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

    fn control_change(&mut self, cc: u8, value: u8) {
        // 0xB0 = Control Change, channel 0.
        self.pending_midi_bytes.push([0xB0, cc & 0x7F, value & 0x7F]);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        // 0xE0 = Pitch Bend, channel 0 — 14-bit value split LSB-first
        // per the MIDI spec.
        let v = value_14bit.min(0x3FFF);
        self.pending_midi_bytes.push([0xE0, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]);
    }

    fn render(&mut self, output: &mut [f32], out_channels: usize, _sample_rate: u32, gain_l: f32, gain_r: f32, transport: &crate::instrument::TransportInfo) {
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
        // Params pushed *before* note on/off/choke below — deliberately:
        // every event here still carries `time: 0` (this host is block-
        // granular, not sample-accurate, throughout), so array order is
        // all that decides which a plugin sees "first" within one block.
        // A param change queued from the same call site as a note trigger
        // (see the Sampler's "Start Offset" param, set right before
        // `note_on` by the sample-clip playback scheduler in `audio.rs`)
        // needs to already be applied by the time that note-on is
        // processed, not the other way around — and for every other,
        // ordinary param (a knob turned while a note happens to land in
        // the same block) applying it slightly earlier is, if anything,
        // more correct, never less.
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
        for data in self.pending_midi_bytes.drain(..) {
            events.push(ClapEventMidi {
                header: ClapEventHeader { size: std::mem::size_of::<ClapEventMidi>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, event_type: CLAP_EVENT_MIDI, flags: 0 },
                port_index: 0,
                data,
            });
        }
        if self.pending_choke {
            self.pending_choke = false;
            // port/channel/key/note_id all -1: a wildcard per the spec's
            // own PCKN convention, matching every currently-sounding
            // voice regardless of which port/channel/key it's on.
            events.push(ClapEventNote {
                header: ClapEventHeader {
                    size: std::mem::size_of::<ClapEventNote>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    event_type: CLAP_EVENT_NOTE_CHOKE,
                    flags: 0,
                },
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                velocity: 0.0,
            });
        }

        let in_events = ClapInputEvents { ctx: &events as *const EventList as *mut c_void, size: events_size, get: events_get };
        let out_events = ClapOutputEvents { ctx: std::ptr::null_mut(), try_push: out_events_try_push };

        let transport_event = ClapEventTransport {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventTransport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: CLAP_TRANSPORT_HAS_TEMPO
                | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
                | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
                | if transport.playing { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
            song_pos_beats: (transport.song_pos_beats * CLAP_BEATTIME_FACTOR) as i64,
            song_pos_seconds: 0,
            tempo: transport.tempo_bpm as f64,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: transport.time_sig_num.min(u16::MAX as u32) as u16,
            tsig_denom: transport.time_sig_den.min(u16::MAX as u32) as u16,
        };

        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: &transport_event as *const ClapEventTransport as *const c_void,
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
            // `reset` is spec'd `[audio-thread]` too, same reasoning as
            // `start_processing`/`stop_processing` — see
            // `ClapHostState::pretend_audio_thread`. Called from transport
            // Stop (`TrackHandle::reset_instrument`), always on the
            // GUI/main thread, never concurrently with a real `process()`
            // on this same instance (same mutex).
            self.host_state.pretend_audio_thread = true;
            (plugin.reset)(self.plugin_ptr);
            self.host_state.pretend_audio_thread = false;
        }
        self.pending_notes.clear();
        // `reset` itself only guarantees clearing DSP/buffer state per
        // spec ("clears all buffers... kills all voices" is `reset`'s own
        // doc, but a plugin's *audible* silence is more reliably driven
        // through its normal event queue) — pairing it with an explicit
        // choke event delivered on the next `render` is the documented
        // way a host signals "the transport just stopped, silence
        // everything now" (see `CLAP_EVENT_NOTE_CHOKE`'s own doc comment).
        self.pending_choke = true;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl ClapInstrument {
    /// Forces one synchronous `render` call (its audio output discarded)
    /// with `clap.thread-check` answering as if this were the real audio
    /// thread — see `ClapHostState::pretend_audio_thread`. Used by
    /// `TrackHandle::reset_instrument` to make sure a just-queued
    /// `note_off`/choke (from `reset`/`note_off` themselves, called just
    /// before this) actually reaches the plugin's `process()` right now,
    /// instead of staying queued for the real audio thread's next block
    /// — which might not come in time if the app is about to exit (see
    /// `SlimphonyApp::on_exit`).
    pub fn flush_pending_events(&mut self) {
        self.host_state.pretend_audio_thread = true;
        let mut scratch = [0.0f32; 64];
        let transport = crate::instrument::TransportInfo { tempo_bpm: 120.0, time_sig_num: 4, time_sig_den: 4, playing: false, song_pos_beats: 0.0 };
        crate::instrument::Instrument::render(self, &mut scratch, 2, 48000, 0.0, 0.0, &transport);
        self.host_state.pretend_audio_thread = false;
    }

    /// Feeds `buffer` into the plugin via `clap.state.load()` — the
    /// spec-correct way to hand a CLAP plugin arbitrary state beyond what
    /// its numeric params can express, used here to load a `.wav` into
    /// the bundled Sampler plugin. `[main-thread]` per the CLAP spec, so
    /// this must only ever be called from the GUI/main thread (it is:
    /// from the WAV-drop handler and project-open code), never from the
    /// audio callback. Returns `false` if the plugin has no `clap.state`
    /// extension (the TriWave doesn't) or declined to load it.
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

    /// Queries the bundled Sampler's own custom playhead extension
    /// (`com.slimphony.sampler.playhead`) for its currently active
    /// voice's position, `0.0..=1.0` — `None` if the loaded plugin
    /// doesn't implement it (TriWave, any third-party plugin) or no
    /// voice is currently active/audible. `[main-thread]`; called once
    /// per frame from `ui/sampler_ui.rs` to animate its waveform's
    /// playhead marker, same cost class as `gui_supported`'s own
    /// per-frame extension-pointer check.
    pub fn sampler_playhead(&mut self) -> Option<f32> {
        let ext = self.sampler_playhead_ext?;
        let mut position = 0.0f32;
        unsafe {
            let ext = &*ext;
            if (ext.get)(self.plugin_ptr, &mut position) {
                Some(position)
            } else {
                None
            }
        }
    }

    /// Sets a param by its display name — real-time-safe (just an atomic
    /// store, same as a GUI knob's own `EffectControl::value.set` would
    /// do, since both are the exact same `Arc<AtomicF32>`), unlike
    /// `load_sample`. `false` (no-op) if this plugin has no param by that
    /// name; used by the sample-clip playback scheduler (`audio.rs`) to
    /// set the bundled Sampler's "Start Offset" param immediately before
    /// triggering a note-on for a placed sample clip, from the audio
    /// thread, where there's no `ClapInstrumentHandle`/GUI-side control
    /// list at hand — only this `ClapInstrument` (reached via
    /// `Instrument::as_any_mut`'s downcast) is. Relies on `render`'s own
    /// params-before-notes event ordering (see its comment) so the
    /// plugin actually applies this before the note-on that follows.
    pub fn set_param_by_name(&mut self, name: &str, value: f32) -> bool {
        if let Some(idx) = self.param_names.iter().position(|n| n == name) {
            self.param_atomics[idx].set(value);
            true
        } else {
            false
        }
    }

    /// Whether this plugin can embed its own GUI into a window we own,
    /// via `clap.gui`'s `x11` API — checked once by the wrapper to decide
    /// whether the "Native" tab is even offered (see `WrapperTab`).
    /// `[main-thread]`.
    pub fn gui_supported(&self) -> bool {
        let Some(gui_ext) = self.gui_ext else { return false };
        unsafe {
            let gui = &*gui_ext;
            (gui.is_api_supported)(self.plugin_ptr, CLAP_WINDOW_API_X11.as_ptr() as *const c_char, false)
        }
    }

    /// Allocates the plugin's GUI resources and returns its initial size
    /// in physical pixels (the x11 API's own convention — see
    /// `embedded_gui`). Must be called before `gui_embed`; `None` means
    /// either the plugin has no `clap.gui` extension or it declined.
    /// `[main-thread]`.
    pub fn gui_create(&mut self) -> Option<(u32, u32)> {
        if self.gui_created {
            return self.gui_native_size;
        }
        let gui_ext = self.gui_ext?;
        unsafe {
            let gui = &*gui_ext;
            if !(gui.create)(self.plugin_ptr, CLAP_WINDOW_API_X11.as_ptr() as *const c_char, false) {
                return None;
            }
            self.gui_created = true;
            self.gui_resize_confirmed_unsupported = false;
            let mut width = 0u32;
            let mut height = 0u32;
            if !(gui.get_size)(self.plugin_ptr, &mut width, &mut height) {
                return None;
            }
            let size = (width.max(1), height.max(1));
            self.gui_native_size = Some(size);
            Some(size)
        }
    }

    /// Embeds into the given x11 window id (a plain container window we
    /// created and own — see `embedded_gui::EmbeddedPluginGui`) and shows
    /// it. Must be called after a successful `gui_create`. `[main-thread]`.
    pub fn gui_embed(&mut self, x11_window: u64) -> bool {
        let Some(gui_ext) = self.gui_ext else { return false };
        if !self.gui_created {
            return false;
        }
        let window = ClapWindow { api: CLAP_WINDOW_API_X11.as_ptr() as *const c_char, handle: x11_window };
        unsafe {
            let gui = &*gui_ext;
            (gui.set_parent)(self.plugin_ptr, &window) && (gui.show)(self.plugin_ptr)
        }
    }

    /// Re-shows a GUI previously hidden via `gui_hide` (without having
    /// been destroyed) — the counterpart to it. Safe to call every frame
    /// regardless of whether it's already shown (CLAP's `show()` is
    /// spec'd idempotent, same trust `gui_create`/`gui_set_size` already
    /// place in `create()`/`set_size()`), or if the GUI was never created
    /// at all (a no-op then). `[main-thread]`.
    pub fn gui_show(&mut self) {
        if !self.gui_created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.show)(self.plugin_ptr);
            }
        }
    }

    /// Hides the plugin's GUI *without* releasing its resources — the
    /// deliberately soft close used by every "get this out of the way for
    /// now" gesture (the editor window's own close button, opening a
    /// different channel's editor, the main window regaining focus):
    /// reopening is then just `gui_show`, cheap and immediate, rather
    /// than a full destroy/recreate cycle. That distinction matters
    /// concretely, not just for speed — a fast close-then-reopen through
    /// `gui_destroy` + `gui_create` was observed crashing Vital's own
    /// EGL/BGFX surface setup outright ("Failed to create surface",
    /// `abort()`), almost certainly because its teardown from the
    /// previous `destroy()` hadn't actually finished settling yet. Safe
    /// to call even if the GUI was never created. `[main-thread]`.
    pub fn gui_hide(&mut self) {
        if !self.gui_created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.hide)(self.plugin_ptr);
            }
        }
    }

    /// Tells the plugin its container window's size changed (we drive
    /// this, not drag-resize by the plugin itself — the embedded GUI
    /// tracks the wrapper viewport's own reserved rect, see
    /// `embedded_gui`). `[main-thread]`.
    ///
    /// Stops actually calling into the plugin once it's confirmed (by a
    /// prior call returning `false`) that it won't resize — some plugins
    /// (Vital, observed directly) log their own warning/error every time
    /// `set_size()` is called while they consider themselves
    /// non-resizable ("clap_plugin_gui.set_size() was called but the gui
    /// is not resizable"), so retrying every single frame regardless
    /// spams that continuously for no benefit. Cleared on the next
    /// `gui_create`, so a fresh embed gets its own fresh try.
    pub fn gui_set_size(&mut self, width: u32, height: u32) -> bool {
        if self.gui_resize_confirmed_unsupported {
            return false;
        }
        let Some(gui_ext) = self.gui_ext else { return false };
        let ok = unsafe {
            let gui = &*gui_ext;
            (gui.set_size)(self.plugin_ptr, width, height)
        };
        if !ok {
            self.gui_resize_confirmed_unsupported = true;
        }
        ok
    }

    /// Services any `clap.timer-support` timers due since the last call —
    /// call this once per host frame while the GUI is open, so a
    /// JUCE-toolkit plugin like Vital keeps animating. `[main-thread]`.
    pub fn gui_pump(&mut self) {
        let Some(timer_ext) = self.timer_ext else { return };
        let now = std::time::Instant::now();
        // Collect due ids first — `on_timer` could plausibly call back
        // into `register_timer`/`unregister_timer` (mutating
        // `self.host_state.timers`), so it can't run while we're still
        // borrowing that `Vec` to iterate it.
        let mut due = Vec::new();
        for t in &mut self.host_state.timers {
            if now >= t.next_due {
                due.push(t.id);
                t.next_due = now + t.period;
            }
        }
        if due.is_empty() {
            return;
        }
        unsafe {
            let timer = &*timer_ext;
            for id in due {
                (timer.on_timer)(self.plugin_ptr, id);
            }
        }
    }

    /// A size the plugin itself asked for via `clap_host_gui`'s
    /// `request_resize` since the last call, if any (draining it, so it's
    /// only ever handed back once). `[main-thread]`.
    pub fn gui_take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.host_state.pending_resize.take()
    }

    /// Whether the plugin reported its GUI closed since the last call —
    /// for an embedded (non-floating) GUI like ours this shouldn't
    /// normally fire (there's no plugin-owned window chrome to close),
    /// but it's handled so a plugin that does it anyway doesn't leave us
    /// pointing at a dead window. `[main-thread]`.
    pub fn gui_was_closed(&mut self) -> bool {
        std::mem::take(&mut self.host_state.gui_closed)
    }

    /// Frees the plugin's GUI resources — call when the "Native" tab is
    /// hidden or the editor window closes. Safe to call even if
    /// `gui_create` was never called or already failed. `[main-thread]`.
    pub fn gui_destroy(&mut self) {
        if !self.gui_created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                (gui.destroy)(self.plugin_ptr);
            }
        }
        self.gui_created = false;
        self.gui_native_size = None;
        self.gui_resize_confirmed_unsupported = false;
        self.host_state.timers.clear();
        self.host_state.pending_resize = None;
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
        let param_names: Vec<String> = controls.iter().map(|c| c.name.clone()).collect();

        let state_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_STATE.as_ptr() as *const c_char) as *const ClapPluginState;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let sampler_playhead_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_SAMPLER_PLAYHEAD.as_ptr() as *const c_char) as *const ClapPluginSamplerPlayhead;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let gui_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_GUI.as_ptr() as *const c_char) as *const ClapPluginGui;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let timer_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_TIMER_SUPPORT.as_ptr() as *const c_char) as *const ClapPluginTimerSupport;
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
            host_state: loaded.host_state,
            entry_ptr: loaded.entry_ptr,
            plugin_ptr,
            state_ext,
            sampler_playhead_ext,
            gui_ext,
            timer_ext,
            gui_created: false,
            gui_native_size: None,
            gui_resize_confirmed_unsupported: false,
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            param_ids,
            param_atomics,
            param_names,
            last_values,
            pending_notes: Vec::new(),
            pending_midi_bytes: Vec::new(),
            pending_choke: false,
            steady_time: 0,
            max_block,
        };

        Ok((Box::new(instrument) as Box<dyn crate::instrument::Instrument>, controls))
    }
}

#[cfg(test)]
mod parametric_eq_hosting_tests {
    use super::*;

    /// End-to-end verification for `plans/F.ParametricEq.md` phase 2's
    /// own acceptance criterion — "verify by hosting it in Slimphony and
    /// confirming parameter changes ... audibly affect playback
    /// correctly" — run for real through this same host's own
    /// `scan_plugins`/`instantiate`, the exact path a dropped effect
    /// takes in the running app, not a hand-rolled substitute. Skips
    /// itself (rather than failing) if the plugin hasn't been built yet
    /// (`plugins/slimphony_parametric_eq/parametric_eq.clap` is a
    /// committed prebuilt binary, same as the Sampler/TriWave, but a
    /// clean checkout before the first `cargo build --release` there
    /// wouldn't have it).
    fn find_parametric_eq() -> Option<ClapPluginInfo> {
        scan_plugins().into_iter().find(|p| p.name == "Slimphony Parametric EQ")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        assert!(!info.is_instrument, "a 7-band EQ is an effect, not an instrument — it must not offer to load onto a track's instrument slot");

        let (_effect, controls) = instantiate(&info, 48_000, 512).expect("hosting our own plugin through our own host must succeed");
        // 7 bands x (Type, Freq, Gain, Q, Slope) + Input Gain + Output
        // Gain + Mode + Precision (phase 6).
        assert_eq!(controls.len(), 39, "expected 39 total parameters, got {}: {:?}", controls.len(), controls.iter().map(|c| &c.name).collect::<Vec<_>>());
        assert!(controls.iter().any(|c| c.name == "Band 1 Freq"), "expected a \"Band 1 Freq\" parameter among {:?}", controls.iter().map(|c| &c.name).collect::<Vec<_>>());
        assert!(controls.iter().any(|c| c.name == "Input Gain"));
        assert!(controls.iter().any(|c| c.name == "Output Gain"));

        // `ui/parametric_eq_ui.rs`'s own custom panel doesn't look up a
        // control by name at all — it indexes `controls[band*5+slot]`
        // directly (see that file's own doc comment for why it can't
        // share the plugin's `SLOT_*`/`FILTER_KIND_ORDER` constants
        // across the crate boundary), so *this* is the assumption that
        // actually has to hold, not just "the right names exist
        // somewhere in the list."
        for band in 0..7 {
            let expect = |slot: usize, suffix: &str| assert_eq!(controls[band * 5 + slot].name, format!("Band {} {suffix}", band + 1), "controls[{}] (band {}, slot {slot})", band * 5 + slot, band + 1);
            expect(0, "Type");
            expect(1, "Freq");
            expect(2, "Gain");
            expect(3, "Q");
            expect(4, "Slope");
        }
        assert_eq!(controls[35].name, "Input Gain");
        assert_eq!(controls[36].name, "Output Gain");
        assert_eq!(controls[37].name, "Mode");
        assert_eq!(controls[38].name, "Precision");
    }

    /// The user's own spec for a fresh instance's starting point: a
    /// High Pass/Low Pass "bookend" pair clearing sub-bass rumble and
    /// air/hiss, a High Shelf for the presence region, plain Peaking
    /// everywhere in between — not every band defaulting to Peaking
    /// regardless of its own zone.
    #[test]
    fn bands_default_to_the_users_own_starting_template() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let (_effect, controls) = instantiate(&info, 48_000, 512).expect("hosting our own plugin through our own host must succeed");
        // FILTER_KIND_ORDER (plugin's own file): LowPass=1, HighPass=2,
        // BandPass=3, Notch=4, Peaking=5, LowShelf=6, HighShelf=7 — see
        // BandType::to_param_value.
        let expected_type_param_value = [2.0, 5.0, 5.0, 5.0, 5.0, 7.0, 1.0];
        for (band, &expected) in expected_type_param_value.iter().enumerate() {
            let type_control = &controls[band * 5];
            assert_eq!(type_control.name, format!("Band {} Type", band + 1));
            assert_eq!(type_control.default, expected, "Band {}'s own default Type param value", band + 1);
            assert_eq!(type_control.value.get(), expected, "Band {}'s own live Type value on a fresh instance", band + 1);
        }
    }

    #[test]
    fn a_low_shelf_boost_audibly_raises_a_low_frequency_tone() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512).expect("hosting our own plugin through our own host must succeed");

        // Band 1 defaults to High Pass at 40Hz — retarget it to a Low
        // Shelf with its own corner raised to 1kHz, so a 100Hz test
        // tone sits solidly *below* that corner, inside the shelf's own
        // boosted region (a low shelf boosts everything below its
        // corner, passes everything above it unchanged — see
        // `biquad`'s own `low_shelf_applies_its_own_gain_below_corner_
        // and_nothing_above` test).
        if let Some(type_control) = controls.iter().find(|c| c.name == "Band 1 Type") {
            // FILTER_KIND_ORDER (that plugin's own file): LowPass=1,
            // HighPass=2, BandPass=3, Notch=4, Peaking=5, LowShelf=6,
            // HighShelf=7 — see BandType::to_param_value.
            type_control.value.set(6.0);
        }
        if let Some(freq_control) = controls.iter().find(|c| c.name == "Band 1 Freq") {
            freq_control.value.set(1000.0);
        }
        let gain_control = controls.iter().find(|c| c.name == "Band 1 Gain").expect("Band 1 Gain must exist");

        // Interleaved stereo, matching `Effect::process`'s own buffer
        // shape — long enough (4096 frames, ~85ms @ 48kHz) to comfortably
        // clear the ~10ms smoothing time constant a parameter change
        // glides over before this test measures anything.
        let frames = 4096;
        let tone = |gain_db: f32| -> Vec<f32> {
            gain_control.value.set(gain_db);
            let mut buffer = vec![0.0f32; frames * 2];
            for i in 0..frames {
                let t = i as f32 / sample_rate as f32;
                let s = (2.0 * std::f32::consts::PI * 100.0 * t).sin();
                buffer[i * 2] = s;
                buffer[i * 2 + 1] = s;
            }
            buffer
        };

        let mut flat = tone(0.0);
        effect.process(&mut flat, 2, sample_rate);
        assert!(flat.iter().all(|s| s.is_finite()), "expected finite output from a flat (0dB) low shelf, got a NaN/inf sample");
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        let mut boosted = tone(12.0);
        effect.process(&mut boosted, 2, sample_rate);
        assert!(boosted.iter().all(|s| s.is_finite()), "expected finite output from a +12dB low shelf, got a NaN/inf sample");
        let boosted_peak = boosted.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        assert!(
            boosted_peak > flat_peak * 1.5,
            "expected a +12dB low-shelf boost to audibly raise a 100Hz tone's peak level well above the flat (0dB) case, got flat={flat_peak:.4} boosted={boosted_peak:.4}"
        );
    }

    /// Phase 5: pushing a band's own frequency above roughly fs/4 makes
    /// the plugin switch to running its whole cascade at 2x internally
    /// (`plugins/slimphony_parametric_eq/src/oversample.rs`) — this
    /// doesn't (and can't, without host-side `clap.latency` support this
    /// app doesn't have yet) verify the reported latency value itself,
    /// but it does exercise the real oversampled code path end to end
    /// through the actual hosted plugin: stable, finite, audibly-
    /// filtering output, including across the engage/disengage
    /// transition itself (a fresh filter rebuild, per that module's own
    /// doc comment on `Oversample2x::reset`).
    #[test]
    fn a_band_above_fs_over_4_still_filters_correctly_once_oversampling_engages() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32; // fs/4 = 12kHz
        let (mut effect, controls) = instantiate(&info, sample_rate, 512).expect("hosting our own plugin through our own host must succeed");

        // Band 7 ("Air") defaults to Low Pass at 10kHz — below the
        // threshold. Retarget it to a High Shelf with its own corner
        // pushed to 15kHz, comfortably above fs/4, so processing a block
        // makes the plugin engage oversampling.
        if let Some(c) = controls.iter().find(|c| c.name == "Band 7 Type") {
            c.value.set(7.0); // HighShelf — see FILTER_KIND_ORDER in the other test above
        }
        if let Some(c) = controls.iter().find(|c| c.name == "Band 7 Freq") {
            c.value.set(15_000.0);
        }
        let gain_control = controls.iter().find(|c| c.name == "Band 7 Gain").expect("Band 7 Gain must exist");

        let frames = 2048;
        let tone = |freq_hz: f32, gain_db: f32| -> Vec<f32> {
            gain_control.value.set(gain_db);
            let mut buffer = vec![0.0f32; frames * 2];
            for i in 0..frames {
                let t = i as f32 / sample_rate as f32;
                let s = (2.0 * std::f32::consts::PI * freq_hz * t).sin();
                buffer[i * 2] = s;
                buffer[i * 2 + 1] = s;
            }
            buffer
        };

        // First block: plain (below-threshold default) params — no
        // oversampling engaged yet.
        let mut warm_up = tone(1000.0, 0.0);
        effect.process(&mut warm_up, 2, sample_rate);
        assert!(warm_up.iter().all(|s| s.is_finite()));

        // Second block: the retargeted Band 7 now sits above fs/4 —
        // this call is exactly where the engage transition happens.
        let mut flat = tone(16_000.0, 0.0);
        effect.process(&mut flat, 2, sample_rate);
        assert!(flat.iter().all(|s| s.is_finite()), "expected finite output right through the oversampling engage transition");
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // Third block: still oversampling, now with the shelf boosted —
        // exercises the steady-state oversampled path, not just the
        // transition.
        let mut boosted = tone(16_000.0, 12.0);
        effect.process(&mut boosted, 2, sample_rate);
        assert!(boosted.iter().all(|s| s.is_finite()), "expected finite output from the steady-state oversampled path");
        let boosted_peak = boosted.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        assert!(
            boosted_peak > flat_peak * 1.5,
            "expected a +12dB high-shelf boost above its own corner to audibly raise a 16kHz tone's peak level, got flat={flat_peak:.4} boosted={boosted_peak:.4}"
        );
    }

    /// Phase 6: switching to Linear Phase mode (the FFT block-convolution
    /// engine, `plugins/slimphony_parametric_eq/src/linear_phase.rs`)
    /// through the real hosted plugin — several blocks of settling
    /// (this mode's own added latency, plus the crossfade a parameter
    /// change queues), then a measurable boost from a Peaking band, the
    /// same shape of check the Standard-mode tests above make.
    #[test]
    fn linear_phase_mode_audibly_boosts_a_peaking_band() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512).expect("hosting our own plugin through our own host must succeed");

        controls.iter().find(|c| c.name == "Mode").expect("Mode must exist").value.set(1.0); // Linear Phase
        if let Some(c) = controls.iter().find(|c| c.name == "Band 1 Type") {
            c.value.set(5.0); // Peaking — see FILTER_KIND_ORDER in the tests above
        }
        if let Some(c) = controls.iter().find(|c| c.name == "Band 1 Freq") {
            c.value.set(1000.0);
        }
        let gain_control = controls.iter().find(|c| c.name == "Band 1 Gain").expect("Band 1 Gain must exist");

        let frames = 512;
        let tone = |gain_db: f32| -> Vec<f32> {
            gain_control.value.set(gain_db);
            let mut buffer = vec![0.0f32; frames * 2];
            for i in 0..frames {
                let t = i as f32 / sample_rate as f32;
                let s = (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
                buffer[i * 2] = s;
                buffer[i * 2 + 1] = s;
            }
            buffer
        };

        // Several blocks flat (0dB) — the mode switch itself (a fresh,
        // non-crossfaded impulse response) plus this mode's own added
        // latency both need real wall-clock blocks to settle through
        // before anything measured below is meaningful.
        for _ in 0..8 {
            let mut b = tone(0.0);
            effect.process(&mut b, 2, sample_rate);
            assert!(b.iter().all(|s| s.is_finite()), "expected finite output while Linear Phase mode settles in");
        }
        let mut flat = tone(0.0);
        effect.process(&mut flat, 2, sample_rate);
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // One block to let the +12dB change's own one-chunk crossfade
        // complete, then measure the next one.
        let mut settling = tone(12.0);
        effect.process(&mut settling, 2, sample_rate);
        assert!(settling.iter().all(|s| s.is_finite()), "expected finite output through the +12dB IR crossfade");
        let mut boosted = tone(12.0);
        effect.process(&mut boosted, 2, sample_rate);
        assert!(boosted.iter().all(|s| s.is_finite()));
        let boosted_peak = boosted.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        assert!(
            boosted_peak > flat_peak * 1.5,
            "expected a +12dB peaking boost at 1kHz to audibly raise a 1kHz tone's peak level in Linear Phase mode, got flat={flat_peak:.4} boosted={boosted_peak:.4}"
        );
    }
}
