//! Hosts CLAP plugins (https://cleveraudio.org). The ABI structs live in
//! `crates/clap_abi`, transcribed from the upstream headers (v1.2.10):
//! a wrong field order there is a memory-safety bug, not a logic bug.
//!
//! Two shapes: `ClapEffect` (audio in/out + params, an effect-chain
//! slot) and `ClapInstrument` (note input, params, optional `clap.state`
//! for sample loading) — every bundled instrument is a real CLAP plugin.
//! Both can embed a native `clap.gui` (`ClapGui`, via `embedded_gui.rs`).
//! `request_callback` is honoured: the GUI's per-frame pass calls the
//! plugin's `on_main_thread` (`SlimphonicApp::service_plugin_callbacks`).

use crate::lock::LockIgnorePoison;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::audio;
use crate::effects::{Effect, EffectControl};

// Raw FFI layout: `crates/clap_abi`, shared byte-for-byte with the
// bundled Rust plugins.
use clap_abi::*;

#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod vital_tests;

/// Host-callback state reachable from inside `process()`
/// (`clap.thread-check`, `clap.thread-pool`). Written only while loading,
/// before `start_processing`; read-only from then on, from any thread.
struct ClapThreadCheckState {
    /// The thread that loaded the plugin, the only one `clap.thread-check`
    /// calls the main thread. Every `[audio-thread]` call this host makes
    /// runs elsewhere: on the callback, a pool worker, or a
    /// `run_as_audio_role` helper. Vital aborts the process on a wrong
    /// answer.
    main_thread_id: std::thread::ThreadId,
    /// This instance's `plugin_ptr`, so `clap.thread-pool`'s
    /// `request_exec` can call back into the plugin. Null until
    /// instantiation sets it.
    plugin_ptr: *const ClapPlugin,
    /// The plugin's `clap.thread-pool` `exec`, if it implements it.
    thread_pool_exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
}

impl ClapThreadCheckState {
    fn new() -> Self {
        Self {
            main_thread_id: std::thread::current().id(),
            plugin_ptr: std::ptr::null(),
            thread_pool_exec: None,
        }
    }
}

/// Host-callback state for the `[main-thread]` callbacks of
/// `clap.timer-support`/`clap.undo`/`clap.preset-load`/`clap.note-name`,
/// never reached from another thread. `clap.gui`'s callbacks are
/// `[thread-safe]`, so what they record lives in `ClapHostData`'s atomics
/// instead. Lives in `ClapPluginCore::gui_host`; see its SAFETY comment.
struct ClapGuiHostState {
    timers: Vec<ClapHostTimer>,
    next_timer_id: u32,
    /// `clap.undo` callbacks since the last per-frame drain.
    pending_undo_events: Vec<PendingUndoEvent>,
    /// Stored so the call succeeds; nothing pushes can-undo/redo updates
    /// back into the plugin yet (see `host_undo_set_wants_context_updates`).
    #[allow(dead_code)]
    wants_undo_context_updates: bool,
    /// Result of the last `load_preset`, polled by the UI.
    pending_preset_result: Option<Result<(), String>>,
    /// `clap.note-name`'s `changed`: `ClapMainThread::note_names` re-reads.
    note_names_changed: bool,
}

impl ClapGuiHostState {
    fn new() -> Self {
        Self {
            timers: Vec::new(),
            next_timer_id: 1,
            pending_undo_events: Vec::new(),
            wants_undo_context_updates: false,
            pending_preset_result: None,
            note_names_changed: false,
        }
    }
}

/// What `ClapHost::host_data` points to (a stable `Box` in
/// `ClapPluginCore`, which outlives the plugin).
struct ClapHostData {
    thread_check: ClapThreadCheckState,
    /// `ClapPluginCore::gui_host`'s contents. Never null after
    /// `load_and_activate`.
    gui: *mut ClapGuiHostState,
    /// The instance's lock-free GUI state; `request_callback` sets its
    /// `callback_requested` flag, which the GUI reads without any lock.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// Set by `latency_changed` and `request_restart` (`[thread-safe]`
    /// enough to be called from anywhere); `ClapMainThread::latency_if_due`
    /// re-queries right away instead of waiting for its next poll.
    latency_dirty: std::sync::atomic::AtomicBool,
    /// `clap.gui`'s `request_resize` (`[thread-safe]`): the latest size
    /// packed by `pack_size`, or `NO_PENDING_RESIZE`; taken by
    /// `ClapMainThread::gui_take_pending_resize`.
    pending_resize: AtomicU64,
    /// `clap.gui`'s `closed` (`[thread-safe]`); taken by
    /// `ClapMainThread::gui_was_closed`.
    gui_closed: AtomicBool,
}

impl ClapHostData {
    fn new(gui: *mut ClapGuiHostState) -> Self {
        Self {
            thread_check: ClapThreadCheckState::new(),
            gui,
            readouts: Arc::new(Default::default()),
            latency_dirty: AtomicBool::new(false),
            pending_resize: AtomicU64::new(NO_PENDING_RESIZE),
            gui_closed: AtomicBool::new(false),
        }
    }

    /// `[thread-safe]` callbacks may use only this shared part of the host
    /// data, never `gui`.
    unsafe fn of<'a>(host: *const ClapHost) -> &'a ClapHostData {
        &*((*host).host_data as *const ClapHostData)
    }
}

/// `ClapHostData::pending_resize` when no resize is pending; no plugin
/// asks for a 4-billion-pixel square.
const NO_PENDING_RESIZE: u64 = u64::MAX;

fn pack_size(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

fn unpack_size(packed: u64) -> Option<(u32, u32)> {
    (packed != NO_PENDING_RESIZE).then_some(((packed >> 32) as u32, packed as u32))
}

/// The GUI-side host state for `host`. `[main-thread]` callbacks only,
/// each deriving its `&mut` for just its own body (see
/// `ClapPluginCore::gui_host`).
unsafe fn gui_state_ptr(host: *const ClapHost) -> *mut ClapGuiHostState {
    (*((*host).host_data as *const ClapHostData)).gui
}

/// A `clap.undo` host callback, queued for the UI's per-frame poll
/// (acting on it needs `SlimphonicApp`, which this module can't see).
pub(crate) enum PendingUndoEvent {
    /// The plugin started an edit: the host pushes an undo snapshot now.
    BeginChange,
    /// The edit was abandoned: pop the snapshot `BeginChange` pushed.
    CancelChange,
    /// The edit landed. The delta bytes are not stored: this host's undo
    /// is snapshot-based (params), so a plugin edit invisible through its
    /// params isn't undoable here.
    ChangeMade,
    RequestUndo,
    RequestRedo,
}

struct ClapHostTimer {
    id: u32,
    period: std::time::Duration,
    next_due: std::time::Instant,
}

unsafe extern "C" fn host_gui_resize_hints_changed(_host: *const ClapHost) {}

unsafe extern "C" fn host_gui_request_resize(
    host: *const ClapHost,
    width: u32,
    height: u32,
) -> bool {
    ClapHostData::of(host)
        .pending_resize
        .store(pack_size(width, height), Ordering::Release);
    true
}
unsafe extern "C" fn host_gui_request_show(_host: *const ClapHost) -> bool {
    true
}
unsafe extern "C" fn host_gui_request_hide(_host: *const ClapHost) -> bool {
    true
}
unsafe extern "C" fn host_gui_closed(host: *const ClapHost, _was_destroyed: bool) {
    ClapHostData::of(host)
        .gui_closed
        .store(true, Ordering::Release);
}
static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: host_gui_resize_hints_changed,
    request_resize: host_gui_request_resize,
    request_show: host_gui_request_show,
    request_hide: host_gui_request_hide,
    closed: host_gui_closed,
};

unsafe extern "C" fn host_register_timer(
    host: *const ClapHost,
    period_ms: u32,
    timer_id_out: *mut u32,
) -> bool {
    let state = &mut *gui_state_ptr(host);
    let id = state.next_timer_id;
    state.next_timer_id += 1;
    // "30 Hz should be allowed" per spec; shorter periods clamp to our
    // polling granularity.
    let period = std::time::Duration::from_millis(period_ms.max(16) as u64);
    state.timers.push(ClapHostTimer {
        id,
        period,
        next_due: std::time::Instant::now() + period,
    });
    *timer_id_out = id;
    true
}
unsafe extern "C" fn host_unregister_timer(host: *const ClapHost, timer_id: u32) -> bool {
    let state = &mut *gui_state_ptr(host);
    let before = state.timers.len();
    state.timers.retain(|t| t.id != timer_id);
    state.timers.len() != before
}
static HOST_TIMER_SUPPORT: ClapHostTimerSupport = ClapHostTimerSupport {
    register_timer: host_register_timer,
    unregister_timer: host_unregister_timer,
};

unsafe extern "C" fn host_is_main_thread(host: *const ClapHost) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    let state = &(*((*host).host_data as *const ClapHostData)).thread_check;
    std::thread::current().id() == state.main_thread_id
}
unsafe extern "C" fn host_is_audio_thread(host: *const ClapHost) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    let state = &(*((*host).host_data as *const ClapHostData)).thread_check;
    std::thread::current().id() != state.main_thread_id
}
static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck {
    is_main_thread: host_is_main_thread,
    is_audio_thread: host_is_audio_thread,
};

// clap.latency / clap.tail. `latency.get()` is `[main-thread]`, and the
// audio thread reads the result from an atomic on the slot or track
// (`EffectSlot::latency`, `TrackHandle::instrument_latency`), which the GUI
// refreshes through `ClapMainThread::latency_if_due`. This callback marks
// it due; the GUI's next frame (at most `PLUGIN_SERVICE_INTERVAL` away
// while idle) re-queries. Plugins call this from `process()`, so it only
// stores a flag: no repaint request, which would lock and allocate.

unsafe extern "C" fn host_latency_changed(host: *const ClapHost) {
    let data = &*((*host).host_data as *const ClapHostData);
    data.latency_dirty.store(true, Ordering::Release);
}
static HOST_LATENCY: ClapHostLatency = ClapHostLatency {
    changed: host_latency_changed,
};

unsafe extern "C" fn host_tail_changed(_host: *const ClapHost) {}
static HOST_TAIL: ClapHostTail = ClapHostTail {
    changed: host_tail_changed,
};

// clap.note-name: `ClapMainThread` caches the names and re-reads them
// after its own pad edits or state loads, or when the plugin says so here
// (`[main-thread]`).

unsafe extern "C" fn host_note_name_changed(host: *const ClapHost) {
    (*gui_state_ptr(host)).note_names_changed = true;
}
static HOST_NOTE_NAME: ClapHostNoteName = ClapHostNoteName {
    changed: host_note_name_changed,
};

// clap.note-ports (host side): this host sends CLAP or MIDI dialect and
// never changes its port setup.

unsafe extern "C" fn host_note_ports_supported_dialects(_host: *const ClapHost) -> u32 {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}
unsafe extern "C" fn host_note_ports_rescan(_host: *const ClapHost, _flags: u32) {}
static HOST_NOTE_PORTS: ClapHostNotePorts = ClapHostNotePorts {
    supported_dialects: host_note_ports_supported_dialects,
    rescan: host_note_ports_rescan,
};

// clap.thread-pool: `request_exec` calls back into the plugin's `exec`
// through the pool in `thread_pool.rs`.

#[cfg(test)]
pub(crate) fn global_thread_pool_worker_count() -> usize {
    global_thread_pool().worker_count()
}

/// Built (workers spawned) the first time this is called. `instantiate`/
/// `instantiate_instrument` call it eagerly on the main thread so the
/// spawn never lands on the audio thread, where `request_exec` runs.
fn global_thread_pool() -> &'static crate::thread_pool::ThreadPool {
    static POOL: std::sync::OnceLock<crate::thread_pool::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(crate::thread_pool::ThreadPool::new)
}

unsafe extern "C" fn host_thread_pool_request_exec(host: *const ClapHost, num_tasks: u32) -> bool {
    let state = &(*((*host).host_data as *const ClapHostData)).thread_check;
    let Some(exec) = state.thread_pool_exec else {
        return false;
    };
    if state.plugin_ptr.is_null() {
        return false;
    }
    global_thread_pool().execute(state.plugin_ptr, exec, num_tasks);
    true
}
static HOST_THREAD_POOL: ClapHostThreadPool = ClapHostThreadPool {
    request_exec: host_thread_pool_request_exec,
};

// clap.undo (draft): every callback queues a `PendingUndoEvent` for the
// UI's per-frame poll.

unsafe extern "C" fn host_undo_begin_change(host: *const ClapHost) {
    let state = &mut *gui_state_ptr(host);
    state
        .pending_undo_events
        .push(PendingUndoEvent::BeginChange);
}
unsafe extern "C" fn host_undo_cancel_change(host: *const ClapHost) {
    let state = &mut *gui_state_ptr(host);
    state
        .pending_undo_events
        .push(PendingUndoEvent::CancelChange);
}
unsafe extern "C" fn host_undo_change_made(
    host: *const ClapHost,
    _name: *const c_char,
    _delta: *const c_void,
    _delta_size: usize,
    _delta_can_undo: bool,
) {
    let state = &mut *gui_state_ptr(host);
    state.pending_undo_events.push(PendingUndoEvent::ChangeMade);
}
unsafe extern "C" fn host_undo_request_undo(host: *const ClapHost) {
    let state = &mut *gui_state_ptr(host);
    state
        .pending_undo_events
        .push(PendingUndoEvent::RequestUndo);
}
unsafe extern "C" fn host_undo_request_redo(host: *const ClapHost) {
    let state = &mut *gui_state_ptr(host);
    state
        .pending_undo_events
        .push(PendingUndoEvent::RequestRedo);
}
/// Stored, not acted on: pushing can-undo/can-redo state back into a
/// subscribed plugin would need this module to observe every app-level
/// undo/redo. A subscribed plugin works; its own undo button may not
/// reflect host state.
unsafe extern "C" fn host_undo_set_wants_context_updates(
    host: *const ClapHost,
    is_subscribed: bool,
) {
    let state = &mut *gui_state_ptr(host);
    state.wants_undo_context_updates = is_subscribed;
}
static HOST_UNDO: ClapHostUndo = ClapHostUndo {
    begin_change: host_undo_begin_change,
    cancel_change: host_undo_cancel_change,
    change_made: host_undo_change_made,
    request_undo: host_undo_request_undo,
    request_redo: host_undo_request_redo,
    set_wants_context_updates: host_undo_set_wants_context_updates,
};

// clap.preset-load (host side): the outcome of a `load_preset` call,
// queued for the next frame's poll.

unsafe extern "C" fn host_preset_load_on_error(
    host: *const ClapHost,
    _location_kind: u32,
    _location: *const c_char,
    _load_key: *const c_char,
    os_error: i32,
    msg: *const c_char,
) {
    let state = &mut *gui_state_ptr(host);
    let text = c_str_to_string(msg);
    let text = if text.is_empty() {
        format!("preset load failed (os error {os_error})")
    } else {
        text
    };
    state.pending_preset_result = Some(Err(text));
}
unsafe extern "C" fn host_preset_load_loaded(
    host: *const ClapHost,
    _location_kind: u32,
    _location: *const c_char,
    _load_key: *const c_char,
) {
    let state = &mut *gui_state_ptr(host);
    state.pending_preset_result = Some(Ok(()));
}
static HOST_PRESET_LOAD: ClapHostPresetLoad = ClapHostPresetLoad {
    on_error: host_preset_load_on_error,
    loaded: host_preset_load_loaded,
};

unsafe fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

fn c_char_array_to_string(arr: &[c_char]) -> String {
    let bytes: Vec<u8> = arr
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// One extension pointer on an instantiated plugin, `None` if absent.
unsafe fn query_ext<T>(
    plugin: &ClapPlugin,
    plugin_ptr: *const ClapPlugin,
    ext_id: &[u8],
) -> Option<*const T> {
    let ptr = (plugin.get_extension)(plugin_ptr, ext_id.as_ptr() as *const c_char) as *const T;
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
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
        // The bundled plugins live here, not in a system CLAP dir.
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_sampler"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_triadic_synth"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_luthier"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_parametric_eq"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_recorder"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_delay"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_reverb"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_drumkit"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_gate"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_compressor"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_limiter"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_wummsgeber"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphonic_saturation"
        )),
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
    /// `features` contains "instrument": droppable on a track, never on
    /// an effect chain.
    pub is_instrument: bool,
}

/// Walks the null-terminated `features` array for `"instrument"`.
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

/// Cached process-wide: many tests construct a `SlimphonicApp`, each of
/// which would otherwise rescan.
static SCAN_CACHE: std::sync::OnceLock<Vec<ClapPluginInfo>> = std::sync::OnceLock::new();

pub fn scan_plugins() -> Vec<ClapPluginInfo> {
    SCAN_CACHE
        .get_or_init(|| {
            let mut found = Vec::new();
            for dir in default_search_paths() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    found.extend(plugins_in_file(&entry.path()));
                }
            }
            // A bundled plugin's directory and `~/.clap` (symlinked by
            // `tools/install_clap_plugins.sh`) can both list the same plugin;
            // dedupe on the spec-unique plugin id, keeping the first (the
            // bundled path).
            let mut seen_ids = std::collections::HashSet::new();
            found.retain(|p| seen_ids.insert(p.plugin_id.clone()));
            found.sort_by_key(|a| a.name.to_lowercase());
            found
        })
        .clone()
}

/// Every plugin exported by one `.clap` file. Goes through
/// `load_library_cached` and never calls `entry.deinit()`: a scan-scoped
/// load that `dlclose`d on return crashed intermittently inside Vital
/// (see `LeakedLibrary`), and a later re-`init()` is a spec'd no-op.
pub fn plugins_in_file(path: &std::path::Path) -> Vec<ClapPluginInfo> {
    if path.extension().and_then(|e| e.to_str()) != Some("clap") {
        return Vec::new();
    }
    let mut found = Vec::new();
    // See `CLAP_ENTRY_LOCK`.
    let _clap_entry_guard = CLAP_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let Ok(lib) = load_library_cached(path) else {
            return found;
        };
        let Ok(entry_sym) = lib.get::<*const ClapPluginEntry>(b"clap_entry\0") else {
            return found;
        };
        let entry_ptr: *const ClapPluginEntry = *entry_sym;
        if entry_ptr.is_null() {
            return found;
        }
        let entry = &*entry_ptr;
        if entry.clap_version.major < 1 {
            return found; // pre-1.0 ABI, not compatible with this host
        }
        let Ok(path_c) = CString::new(path.to_string_lossy().as_bytes()) else {
            return found;
        };
        if !(entry.init)(path_c.as_ptr()) {
            return found;
        }

        let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
            as *const ClapPluginFactory;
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
        // No `entry.deinit()` — see above.
    }
    found
}

unsafe extern "C" fn clap_host_get_extension(
    _host: *const ClapHost,
    id: *const c_char,
) -> *const c_void {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    match CStr::from_ptr(id).to_bytes() {
        b"clap.gui" => &HOST_GUI as *const ClapHostGui as *const c_void,
        b"clap.timer-support" => {
            &HOST_TIMER_SUPPORT as *const ClapHostTimerSupport as *const c_void
        }
        b"clap.thread-check" => &HOST_THREAD_CHECK as *const ClapHostThreadCheck as *const c_void,
        b"clap.latency" => &HOST_LATENCY as *const ClapHostLatency as *const c_void,
        b"clap.tail" => &HOST_TAIL as *const ClapHostTail as *const c_void,
        b"clap.note-ports" => &HOST_NOTE_PORTS as *const ClapHostNotePorts as *const c_void,
        b"clap.thread-pool" => &HOST_THREAD_POOL as *const ClapHostThreadPool as *const c_void,
        b"clap.undo/4" => &HOST_UNDO as *const ClapHostUndo as *const c_void,
        b"clap.preset-load/2" => &HOST_PRESET_LOAD as *const ClapHostPresetLoad as *const c_void,
        b"clap.note-name" => &HOST_NOTE_NAME as *const ClapHostNoteName as *const c_void,
        _ => std::ptr::null(),
    }
}
unsafe extern "C" fn clap_host_noop(_host: *const ClapHost) {}

/// `request_callback` (`[thread-safe]`): the plugin wants `on_main_thread`
/// called. Only flagged, since plugins call this from `process()`; the
/// GUI's next frame services it (see `PLUGIN_SERVICE_INTERVAL`).
unsafe extern "C" fn host_request_callback(host: *const ClapHost) {
    let data = &*((*host).host_data as *const ClapHostData);
    data.readouts.request_main_thread_callback();
}

/// Calls `on_main_thread` if `readouts` holds a request, clearing it.
/// `[main-thread]`; returns whether it called.
unsafe fn run_requested_main_thread_callback(
    readouts: &crate::plugin_readouts::PluginReadouts,
    plugin_ptr: *const ClapPlugin,
) -> bool {
    if !readouts.take_main_thread_callback() {
        return false;
    }
    ((*plugin_ptr).on_main_thread)(plugin_ptr);
    true
}

/// `request_restart`: the plugin wants a deactivate/activate cycle (a
/// latency change is the usual reason). This host doesn't perform it; it
/// marks the latency for re-query, like `latency_changed`.
unsafe extern "C" fn host_request_restart(host: *const ClapHost) {
    host_latency_changed(host);
}

/// Owns the C strings `ClapHost` points to; must outlive the host struct.
struct ClapHostStrings {
    name: CString,
    vendor: CString,
    url: CString,
    version: CString,
}
impl ClapHostStrings {
    fn new() -> Self {
        Self {
            name: CString::new("Slimphonic").unwrap(),
            vendor: CString::new("Slimphonic").unwrap(),
            url: CString::new("").unwrap(),
            version: CString::new("0.1.0").unwrap(),
        }
    }
}

/// The input-event buffer for one `process()` call: heterogeneous events
/// as raw bytes in one arena (every CLAP event starts with a
/// `ClapEventHeader`). Never mutated once handed to the plugin, so the
/// pointers stay valid.
#[derive(Default)]
struct EventList {
    arena: Vec<u8>,
    offsets: Vec<usize>,
}

/// The largest event this host ever queues, for pre-sizing `EventList`.
const MAX_QUEUED_EVENT_SIZE: usize = {
    let sizes = [
        std::mem::size_of::<ClapEventTransport>(),
        std::mem::size_of::<ClapEventParamValue>(),
        std::mem::size_of::<ClapEventNote>(),
        std::mem::size_of::<ClapEventMidi>(),
    ];
    let mut max = 0;
    let mut i = 0;
    while i < sizes.len() {
        if sizes[i] > max {
            max = sizes[i];
        }
        i += 1;
    }
    max
};

/// Events per block a plugin's lists are sized for beyond one per param:
/// notes, MIDI and the transport. More only grows the list once.
const EVENT_HEADROOM: usize = 512;

impl EventList {
    /// Room for `events` events, so a block's pushes don't grow it on the
    /// audio thread.
    fn with_capacity(events: usize) -> Self {
        Self {
            arena: Vec::with_capacity(events * MAX_QUEUED_EVENT_SIZE),
            offsets: Vec::with_capacity(events),
        }
    }

    fn push<T>(&mut self, event: T) {
        let offset = self.arena.len();
        let bytes = unsafe {
            std::slice::from_raw_parts(&event as *const T as *const u8, std::mem::size_of::<T>())
        };
        self.arena.extend_from_slice(bytes);
        self.offsets.push(offset);
    }

    /// Clears for reuse, keeping capacity (no per-block allocation).
    fn clear(&mut self) {
        self.arena.clear();
        self.offsets.clear();
    }
}

unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    let ctx = (*list).ctx as *const EventList;
    (*ctx).offsets.len() as u32
}
unsafe extern "C" fn events_get(
    list: *const ClapInputEvents,
    index: u32,
) -> *const ClapEventHeader {
    let ctx: &EventList = &*((*list).ctx as *const EventList);
    match ctx.offsets.get(index as usize) {
        Some(&offset) => ctx.arena.as_ptr().add(offset) as *const ClapEventHeader,
        None => std::ptr::null(),
    }
}
/// `ctx` is the instance's `PluginReadouts`. A plugin-originated
/// parameter change (a knob dragged in its native GUI, a context-menu
/// action) only sets the instance's dirty flag; the value itself is read
/// back on the main thread by `SlimphonicApp::poll_plugin_params`, so
/// nothing here parses a payload or crosses threads beyond one bit.
/// Note-end and other events are still discarded.
unsafe extern "C" fn out_events_try_push(
    list: *const ClapOutputEvents,
    event: *const ClapEventHeader,
) -> bool {
    if list.is_null() || event.is_null() {
        return true;
    }
    let ctx = (*list).ctx as *const crate::plugin_readouts::PluginReadouts;
    if ctx.is_null() {
        return true;
    }
    let header = &*event;
    if header.space_id == CLAP_CORE_EVENT_SPACE_ID && header.event_type == CLAP_EVENT_PARAM_VALUE {
        (*ctx).mark_params_dirty();
    }
    true
}

/// The audio half of a hosted CLAP effect: non-interleaved per-port
/// buffers, params delivered as `CLAP_EVENT_PARAM_VALUE` events. Every
/// `[audio-thread]` call goes through `&mut self`, behind the slot's
/// processor mutex.
pub struct ClapEffect {
    core: Arc<ClapPluginCore>,
    /// The main-thread half until `take_main_thread` moves it out
    /// (`EffectSlot::new`); a test that never takes it keeps it here.
    main_thread: Option<Box<ClapMainThread>>,
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    /// The plugin's second (sidechain) input port, empty if it declares
    /// none; filled from `process_with_sidechain`'s `sidechain` argument.
    sidechain_in_bufs: Vec<Vec<f32>>,
    sidechain_in_ptrs: Vec<*mut f32>,
    /// Raw pointers into the buffers, sized once and overwritten per
    /// block (no per-block allocation).
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    /// Reused per block, see `EventList::clear`.
    pending_events: EventList,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// What the plugin last received per param; see `push_param_changes`.
    last_sent: Arc<[AtomicF32]>,
    steady_time: i64,
    max_block: usize,
    /// Transport state set by `Effect::set_transport` each block and
    /// forwarded as the CLAP transport event (the Recorder arms itself
    /// on play).
    transport: Option<(crate::instrument::TransportInfo, u64)>,
    /// The last `process()` return status. Not read yet (logging on error
    /// from the callback would itself be unsafe); kept for a future
    /// status-bar consumer.
    last_process_status: AtomicI32,
    /// Meter/recorder values polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

// The buffer pointers point into the struct's own buffers and are only
// touched by whichever thread holds the slot's mutex.
unsafe impl Send for ClapEffect {}

impl Drop for ClapEffect {
    fn drop(&mut self) {
        // Dropped on the main thread, after the slot left what the audio
        // thread renders, so nothing processes the plugin any more.
        self.core.stop_processing();
    }
}

impl Effect for ClapEffect {
    fn set_transport(
        &mut self,
        transport: &crate::instrument::TransportInfo,
        playhead_samples: u64,
    ) {
        self.transport = Some((*transport, playhead_samples));
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn deliver_requested_params(&mut self) {
        let request = self.core.flush_request.load(Ordering::Acquire);
        if request != self.core.flush_ack.load(Ordering::Relaxed) {
            self.flush_pending_params();
            self.core.acknowledge_flush(request);
        }
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, sample_rate: u32) {
        self.process_with_sidechain(buffer, None, channels, sample_rate);
    }

    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        channels: usize,
        _sample_rate: u32,
    ) {
        if channels == 0 || !self.core.is_processing() {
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

        // Sidechain port: same per-channel fill from `sidechain`; silence
        // when unconnected, mono-downmixed on a channel-count mismatch.
        let n_sc = self.sidechain_in_bufs.len();
        if n_sc > 0 {
            let sc_channels = sidechain
                .map(|s| {
                    if frame_count > 0 {
                        s.len() / frame_count.max(1)
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
            for (slot, buf) in self.sidechain_in_bufs.iter_mut().enumerate() {
                for (frame, buf_sample) in buf.iter_mut().enumerate().take(frame_count) {
                    *buf_sample = match sidechain {
                        Some(sc) if sc_channels >= 2 => {
                            let base = frame * sc_channels;
                            if slot == 0 {
                                sc[base]
                            } else {
                                *sc.get(base + 1).unwrap_or(&sc[base])
                            }
                        }
                        Some(sc) if sc_channels == 1 => sc[frame],
                        _ => 0.0,
                    };
                }
            }
        }

        for (dst, buf) in self.in_ptrs.iter_mut().zip(self.in_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }
        for (dst, buf) in self
            .sidechain_in_ptrs
            .iter_mut()
            .zip(self.sidechain_in_bufs.iter_mut())
        {
            *dst = buf.as_mut_ptr();
        }
        for (dst, buf) in self.out_ptrs.iter_mut().zip(self.out_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }

        let audio_ins = [
            ClapAudioBuffer {
                data32: self.in_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: self.in_bufs.len() as u32,
                latency: 0,
                constant_mask: 0,
            },
            ClapAudioBuffer {
                data32: self.sidechain_in_ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: self.sidechain_in_bufs.len() as u32,
                latency: 0,
                constant_mask: 0,
            },
        ];
        let audio_inputs_count: u32 = if n_sc > 0 {
            2
        } else if n_in > 0 {
            1
        } else {
            0
        };
        let mut audio_out = ClapAudioBuffer {
            data32: self.out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        self.pending_events.clear();
        // Read before the atomics, so a save's request covers every host
        // change made before it (see `ClapMainThread::await_param_delivery`).
        let flush_request = self.core.flush_request.load(Ordering::Acquire);
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.param_atomics,
            &self.last_sent,
        );
        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: Arc::as_ptr(&self.readouts) as *mut c_void,
            try_push: out_events_try_push,
        };

        // The CLAP transport event; `None` only before the first
        // `set_transport`.
        let transport_storage =
            self.transport
                .map(|(transport, _playhead_samples)| ClapEventTransport {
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
                        | if transport.playing {
                            CLAP_TRANSPORT_IS_PLAYING
                        } else {
                            0
                        },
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
                });
        let transport_ptr = match &transport_storage {
            Some(t) => t as *const ClapEventTransport as *const c_void,
            None => std::ptr::null(),
        };

        let process = ClapProcess {
            steady_time: self.steady_time,
            frames_count: frame_count as u32,
            transport: transport_ptr,
            audio_inputs: if audio_inputs_count > 0 {
                audio_ins.as_ptr()
            } else {
                std::ptr::null()
            },
            audio_outputs: &mut audio_out,
            audio_inputs_count,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += frame_count as i64;

        unsafe {
            let plugin_ptr = self.core.plugin_ptr;
            let status = ((*plugin_ptr).process)(plugin_ptr, &process);
            self.last_process_status.store(status, Ordering::Relaxed);
            self.readouts
                .set_process_failed(status == CLAP_PROCESS_ERROR);
        }
        self.core.acknowledge_flush(flush_request);
        self.publish_readouts();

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

/// A `clap.context-menu` item decoded for `ui/effects_ui.rs`.
pub(crate) enum ClapMenuItem {
    Entry {
        label: String,
        enabled: bool,
        action_id: u32,
    },
    CheckEntry {
        label: String,
        enabled: bool,
        checked: bool,
        action_id: u32,
    },
    Separator,
    BeginSubmenu {
        label: String,
        enabled: bool,
    },
    EndSubmenu,
    Title {
        title: String,
        enabled: bool,
    },
}

/// A `clap.note-name` entry; `port`/`key`/`channel` of `-1` mean "any".
#[derive(Clone)]
pub struct ClapNoteNameEntry {
    pub name: String,
    #[allow(dead_code)]
    // kept from the raw entry; the single-port piano roll doesn't use it
    pub port: i16,
    pub key: i16,
    #[allow(dead_code)]
    pub channel: i16,
}

/// Every item kind this host knows how to decode — used both to answer
/// `supports` honestly and to decode `add_item`.
unsafe extern "C" fn context_menu_builder_supports(
    _builder: *const ClapContextMenuBuilder,
    item_kind: u32,
) -> bool {
    matches!(
        item_kind,
        CLAP_CONTEXT_MENU_ITEM_ENTRY
            | CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY
            | CLAP_CONTEXT_MENU_ITEM_SEPARATOR
            | CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU
            | CLAP_CONTEXT_MENU_ITEM_END_SUBMENU
            | CLAP_CONTEXT_MENU_ITEM_TITLE
    )
}
/// `builder.ctx` is a `*mut Vec<ClapMenuItem>` for the `populate` call.
unsafe extern "C" fn context_menu_builder_add_item(
    builder: *const ClapContextMenuBuilder,
    item_kind: u32,
    item_data: *const c_void,
) -> bool {
    let items = &mut *((*builder).ctx as *mut Vec<ClapMenuItem>);
    match item_kind {
        CLAP_CONTEXT_MENU_ITEM_ENTRY => {
            let e = &*(item_data as *const ClapContextMenuEntry);
            items.push(ClapMenuItem::Entry {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
                action_id: e.action_id,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY => {
            let e = &*(item_data as *const ClapContextMenuCheckEntry);
            items.push(ClapMenuItem::CheckEntry {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
                checked: e.is_checked,
                action_id: e.action_id,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_SEPARATOR => items.push(ClapMenuItem::Separator),
        CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU => {
            let e = &*(item_data as *const ClapContextMenuSubmenu);
            items.push(ClapMenuItem::BeginSubmenu {
                label: c_str_to_string(e.label),
                enabled: e.is_enabled,
            });
        }
        CLAP_CONTEXT_MENU_ITEM_END_SUBMENU => items.push(ClapMenuItem::EndSubmenu),
        CLAP_CONTEXT_MENU_ITEM_TITLE => {
            let e = &*(item_data as *const ClapContextMenuItemTitle);
            items.push(ClapMenuItem::Title {
                title: c_str_to_string(e.title),
                enabled: e.is_enabled,
            });
        }
        _ => return false,
    }
    true
}

impl ClapEffect {
    /// Not read yet — see the field.
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }

    /// Whether the plugin declared a second (sidechain) input port.
    pub fn has_sidechain_port(&self) -> bool {
        !self.sidechain_in_bufs.is_empty()
    }

    pub fn context_menu_supported(&self) -> bool {
        self.core.context_menu_ext.is_some()
    }

    pub fn preset_load_supported(&self) -> bool {
        self.core.preset_load_ext.is_some()
    }

    /// See `ClapPluginCore::inject_param_value_for_test`.
    #[cfg(test)]
    pub fn inject_param_value_for_test(&mut self, index: usize, value: f32) {
        self.core
            .inject_param_value_for_test(index, value, &self.readouts);
    }

    /// Delivers every pending host-side param change now, for a save with
    /// no stream running (see `ClapMainThread::await_param_delivery` for
    /// the running case). Call only as the audio role
    /// (`run_as_audio_role`), holding this half's lock, so nothing else
    /// processes the plugin.
    pub fn flush_pending_params_offline(&mut self) {
        self.flush_pending_params();
    }

    /// See `flush_pending_param_changes`.
    fn flush_pending_params(&mut self) {
        unsafe {
            flush_pending_param_changes(
                &self.core,
                &self.param_atomics,
                &self.last_sent,
                &mut self.pending_events,
                &self.readouts,
            )
        }
    }

    /// The GUI's lock-free view of this instance's meter/recorder values.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    /// Stands in for the plugin calling `host.request_callback`.
    #[cfg(test)]
    pub fn simulate_callback_request(&self) {
        unsafe { host_request_callback(&*self.core._host) }
    }

    /// The main-thread half while it is still here, before `EffectSlot::new`
    /// takes it (tests that host an effect directly).
    #[cfg(test)]
    pub fn main_thread_mut(&mut self) -> Option<&mut ClapMainThread> {
        self.main_thread.as_deref_mut()
    }

    /// Moves the main-thread half out for `EffectSlot::new` to own;
    /// `None` on a second call.
    pub fn take_main_thread(&mut self) -> Option<Box<ClapMainThread>> {
        self.main_thread.take()
    }

    /// Polls this plugin's own meter/recorder extensions (cheap plugin-
    /// side reads) and stores the values for the GUI — called on the
    /// audio thread right after `process()`, so the GUI never needs the
    /// instance mutex for them.
    fn publish_readouts(&self) {
        let plugin_ptr = self.core.plugin_ptr;
        if let Some(ext) = self.core.dynamics_meter_ext {
            let mut meter = ClapDynamicsMeter::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut meter) };
            self.readouts
                .set_gain_reduction_db(ok.then_some(meter.gain_reduction_db));
        }
        if let Some(ext) = self.core.envelope_phase_ext {
            let mut reading = ClapEnvelopePhase::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut reading) };
            self.readouts
                .set_envelope_phase(ok.then_some((reading.phase, reading.cycle_samples)));
        }
        if let Some(ext) = self.core.recorder_status_ext {
            let mut s = ClapRecorderStatus::default();
            let ok = unsafe { ((*ext).get)(plugin_ptr, &mut s) };
            self.readouts
                .set_recorder(ok.then_some(crate::plugin_readouts::RecorderReadout {
                    state: s.state,
                    frames_captured: s.frames_captured,
                    peak_level: s.peak_level,
                    overrun_count: s.overrun_count,
                    pre_roll_seconds: s.pre_roll_seconds,
                }));
        }
    }
}

/// One hosted CLAP instance: the library, the host structs the plugin
/// points into, the plugin pointer and every extension pointer. Shared,
/// through an `Arc`, by the audio half (`ClapEffect`/`ClapInstrument`) and
/// the main-thread half (`ClapMainThread`); dropping the last one
/// deactivates and destroys the plugin, so the host state it points into
/// outlives `destroy()` by construction.
pub(crate) struct ClapPluginCore {
    _library: Arc<LeakedLibrary>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    // `ClapHost::host_data` points into this.
    host_data: Box<ClapHostData>,
    /// `ClapHostData::gui` points into this. Only `[main-thread]` host
    /// callbacks and `ClapMainThread` touch it, each deriving a `&mut`
    /// just for its own body, never across a call into the plugin.
    gui_host: Box<std::cell::UnsafeCell<ClapGuiHostState>>,
    plugin_ptr: *const ClapPlugin,
    /// `clap.params`, null if the plugin has none.
    params_ext: *const ClapPluginParams,
    /// The real CLAP id of each param, by index (ids need not be
    /// positional).
    param_ids: Vec<u32>,
    latency_ext: Option<*const ClapPluginLatency>,
    tail_ext: Option<*const ClapPluginTail>,
    state_ext: Option<*const ClapPluginState>,
    context_menu_ext: Option<*const ClapPluginContextMenu>,
    preset_load_ext: Option<*const ClapPluginPresetLoad>,
    /// `clap.note-name` (the Drum Kit names its pads).
    note_name_ext: Option<*const ClapPluginNoteName>,
    /// Slimphonic's own extensions, `None` on every other plugin.
    drumkit_pad_ext: Option<*const ClapPluginDrumkitPad>,
    sampler_playhead_ext: Option<*const ClapPluginSamplerPlayhead>,
    recorder_status_ext: Option<*const ClapPluginRecorderStatus>,
    recorder_control_ext: Option<*const ClapPluginRecorderControl>,
    dynamics_meter_ext: Option<*const ClapPluginDynamicsMeter>,
    envelope_phase_ext: Option<*const ClapPluginEnvelopePhase>,
    luthier_readouts_ext: Option<*const ClapPluginLuthierReadouts>,
    /// Between a successful `start_processing` and its `stop_processing`.
    processing_started: AtomicBool,
    /// A save's request that every host-side param change reach the
    /// plugin (`ClapMainThread::await_param_delivery`): bumped by the main
    /// thread, and stored into `flush_ack` by the audio half once a block
    /// delivered everything pending when it read the request.
    flush_request: AtomicU64,
    flush_ack: AtomicU64,
    /// `warm_up` calls, for the tests.
    #[cfg(test)]
    warm_ups: std::sync::atomic::AtomicU32,
}

// SAFETY: every pointer is fixed at construction. `[main-thread]` calls
// run on the main thread only: through `&mut ClapMainThread`, behind a
// GUI-only mutex (`TrackHandle::native_gui`, `EffectSlot::native_gui`), or
// through the audio half while the main thread holds its mutex.
// `[audio-thread]` calls go through `&mut ClapEffect`/`ClapInstrument`,
// behind the audio mutex, or through `run_as_audio_role` while nothing
// processes the plugin. CLAP allows the two sets to overlap. `gui_host`
// is touched only on the main thread, synchronously inside a main-thread
// call or `Drop`. The atomics are the only state both halves write, and
// the only state `[thread-safe]` host callbacks (`request_callback`,
// `latency_changed`, `clap.gui`'s `request_resize`/`closed`, ...) touch.
unsafe impl Send for ClapPluginCore {}
unsafe impl Sync for ClapPluginCore {}

impl ClapPluginCore {
    /// Whether the plugin is activated and processing, so the audio half
    /// may call `process` (after a refused `reactivate` it isn't).
    fn is_processing(&self) -> bool {
        self.processing_started.load(Ordering::Acquire)
    }

    /// The spec's full cycle for a new sample rate: `stop_processing` and
    /// `start_processing` on an audio-role thread, `deactivate` and
    /// `activate` here. Main thread, while nothing processes the plugin.
    /// `false` if it refused to activate or start; it then stays stopped.
    fn reactivate(&self, sample_rate: u32, max_block: usize) -> bool {
        self.stop_processing();
        unsafe {
            let plugin = &*self.plugin_ptr;
            (plugin.deactivate)(self.plugin_ptr);
            if !(plugin.activate)(self.plugin_ptr, sample_rate as f64, 1, max_block as u32) {
                return false;
            }
        }
        let started = crate::audio_role::run_as_audio_role(|| unsafe {
            ((*self.plugin_ptr).start_processing)(self.plugin_ptr)
        });
        self.processing_started.store(started, Ordering::Release);
        if started {
            self.warm_up(max_block);
        }
        started
    }

    /// Renders one silent `max_block`-frame block on an audio-role thread
    /// right after every (re)activation, before the audio thread can
    /// process the instance: a new one isn't published yet, and a
    /// reactivation runs with no stream. Plugins that allocate lazily on
    /// their first `process` (Vital: ≈8.4 MB in `setOversampleAmount` →
    /// `Delay::setMaxSamples`) then do it here, not on the audio thread.
    ///
    /// Nothing audible changes: the block has no events, silent inputs, a
    /// stopped transport and no steady time, which is what any host sends
    /// first after `start_processing`. It still runs with the default
    /// params, before the project's values arrive, so state it leaves
    /// behind (an envelope follower, a gain smoother, an LFO's phase)
    /// could colour the first real block; `reset` right after it (CLAP:
    /// "clears all buffers, ... filters, oscillators, envelopes, lfo")
    /// puts that back while keeping whatever the block allocated. The
    /// output is discarded and the status ignored: a failing plugin shows
    /// that on its first real block. The audio halves count steady time
    /// on their own from 0, which "not available" (`-1`) here leaves
    /// valid.
    fn warm_up(&self, max_block: usize) {
        // `clap.audio-ports` is `[main-thread]`: queried here, not inside
        // the audio role.
        let ports = unsafe { AudioPortChannels::query(self.plugin_ptr) };
        crate::audio_role::run_as_audio_role(|| unsafe {
            process_silent_block(self.plugin_ptr, &ports, max_block);
            ((*self.plugin_ptr).reset)(self.plugin_ptr);
        });
        #[cfg(test)]
        self.warm_ups.fetch_add(1, Ordering::Relaxed);
    }

    /// `stop_processing`, if processing, on an audio-role thread. The
    /// caller guarantees nothing processes the plugin any more.
    fn stop_processing(&self) {
        if self.processing_started.swap(false, Ordering::AcqRel) {
            crate::audio_role::run_as_audio_role(|| unsafe {
                ((*self.plugin_ptr).stop_processing)(self.plugin_ptr)
            });
        }
    }

    /// The main-thread host state. SAFETY: main thread only, and the
    /// reference must not live across a call into the plugin (whose host
    /// callbacks derive their own).
    #[allow(clippy::mut_from_ref)]
    unsafe fn gui_host(&self) -> &mut ClapGuiHostState {
        &mut *self.gui_host.get()
    }

    /// Latest-wins `flush_ack` from the audio half; `request` is what it
    /// read from `flush_request` before building that block's events.
    fn acknowledge_flush(&self, request: u64) {
        if self.flush_ack.load(Ordering::Relaxed) != request {
            self.flush_ack.store(request, Ordering::Release);
        }
    }
}

// Calls both halves make, each on the thread its CLAP annotation names.
impl ClapPluginCore {
    /// `clap.params.get_value` for the param at `index` (`[main-thread]`);
    /// `None` without the extension or if the plugin refuses.
    fn live_param_value(&self, index: usize) -> Option<f32> {
        let id = *self.param_ids.get(index)?;
        if self.params_ext.is_null() {
            return None;
        }
        let mut out = 0.0f64;
        let ok = unsafe { ((*self.params_ext).get_value)(self.plugin_ptr, id, &mut out) };
        ok.then_some(out as f32)
    }

    /// The plugin's full `clap.state` blob (a synth's patch, a drum kit's
    /// pads, ...); `None` without the extension or if it declines.
    /// `[main-thread]`.
    fn save_state(&self) -> Option<Vec<u8>> {
        let ext = self.state_ext?;
        let mut out = VecOStream(Vec::new());
        let stream = ClapOStream {
            ctx: &mut out as *mut VecOStream as *mut c_void,
            write: vec_ostream_write,
        };
        unsafe { ((*ext).save)(self.plugin_ptr, &stream) }.then_some(out.0)
    }

    /// `clap.latency.get` (`[main-thread]`), 0 without the extension.
    fn latency(&self) -> u32 {
        match self.latency_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        }
    }

    /// `clap.tail.get`, 0 without the extension. No consumer yet (an
    /// offline bounce would need it).
    #[allow(dead_code)]
    fn tail(&self) -> u32 {
        match self.tail_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        }
    }

    /// The plugin's menu items for a target (`GLOBAL`/`PARAM`); empty if
    /// unsupported. `[main-thread]`.
    fn context_menu_populate(&self, target_kind: u32, target_id: u32) -> Vec<ClapMenuItem> {
        let Some(ext) = self.context_menu_ext else {
            return Vec::new();
        };
        let mut items: Vec<ClapMenuItem> = Vec::new();
        unsafe {
            let target = ClapContextMenuTarget {
                kind: target_kind,
                id: target_id,
            };
            let builder = ClapContextMenuBuilder {
                ctx: &mut items as *mut Vec<ClapMenuItem> as *mut c_void,
                add_item: context_menu_builder_add_item,
                supports: context_menu_builder_supports,
            };
            ((*ext).populate)(self.plugin_ptr, &target, &builder);
        }
        items
    }

    /// Performs `action_id` from `context_menu_populate`. `[main-thread]`.
    fn context_menu_perform(&self, target_kind: u32, target_id: u32, action_id: u32) -> bool {
        let Some(ext) = self.context_menu_ext else {
            return false;
        };
        unsafe {
            let target = ClapContextMenuTarget {
                kind: target_kind,
                id: target_id,
            };
            ((*ext).perform)(self.plugin_ptr, &target, action_id)
        }
    }

    /// Loads the preset file at `path` (the only location kind this host
    /// supports). Returns whether the call was accepted; the result
    /// arrives via `ClapMainThread::take_preset_result`. `[main-thread]`.
    fn load_preset(&self, path: &str) -> bool {
        let Some(ext) = self.preset_load_ext else {
            return false;
        };
        let Ok(location) = std::ffi::CString::new(path) else {
            return false;
        };
        unsafe {
            ((*ext).from_location)(
                self.plugin_ptr,
                CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                location.as_ptr(),
                std::ptr::null(),
            )
        }
    }

    /// Calls `on_main_thread` if `readouts` holds a request
    /// (`request_callback`). `[main-thread]`.
    fn run_requested_main_thread_callback(
        &self,
        readouts: &crate::plugin_readouts::PluginReadouts,
    ) -> bool {
        unsafe { run_requested_main_thread_callback(readouts, self.plugin_ptr) }
    }

    /// Feeds one `CLAP_EVENT_PARAM_VALUE` through `clap.params.flush`, with
    /// `readouts` as the output-events context so the plugin's own echo (if
    /// any) marks it dirty exactly as a `process()` call would: a change
    /// made inside the plugin behind the host's back, as its native GUI
    /// would. The test runs no process thread, so this thread may flush.
    #[cfg(test)]
    fn inject_param_value_for_test(
        &self,
        index: usize,
        value: f32,
        readouts: &Arc<crate::plugin_readouts::PluginReadouts>,
    ) {
        assert!(!self.params_ext.is_null(), "plugin has no clap.params");
        let mut events = EventList::default();
        events.push(ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: self.param_ids[index],
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: value as f64,
        });
        let in_events = ClapInputEvents {
            ctx: &mut events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: Arc::as_ptr(readouts) as *mut c_void,
            try_push: out_events_try_push,
        };
        unsafe { ((*self.params_ext).flush)(self.plugin_ptr, &in_events, &out_events) };
    }
}

impl Drop for ClapPluginCore {
    fn drop(&mut self) {
        #[cfg(test)]
        crate::lock::test_counters::note_plugin_code();
        debug_assert_eq!(
            std::thread::current().id(),
            self.host_data.thread_check.main_thread_id,
            "a CLAP plugin must be destroyed on the thread that loaded it"
        );
        // Normally already stopped by the audio half's drop.
        self.stop_processing();
        unsafe {
            let plugin = &*self.plugin_ptr;
            // No `CLAP_ENTRY_LOCK`: `destroy()` touches only this instance,
            // and no `entry.deinit()`: the library is shared and cached,
            // possibly backing other live instances (deinit-ing it here
            // caused test-suite segfaults).
            (plugin.deactivate)(self.plugin_ptr);
            (plugin.destroy)(self.plugin_ptr);
        }
    }
}

/// A loaded plugin library that is never `dlclose`d. Unloading a plugin
/// whose GUI pulled in a proprietary GPU driver crashed inside
/// `libnvidia-gpucomp.so`'s static destructors (Vital); those drivers
/// assume teardown only at process exit. `ManuallyDrop` makes that
/// structural. Cost: one leaked mapping per distinct plugin file.
struct LeakedLibrary(std::mem::ManuallyDrop<libloading::Library>);

/// Serializes every call into a `.clap`'s entry/factory/lifecycle
/// functions process-wide. The CLAP spec forbids concurrent calls into
/// the same DSO's init code; the app trivially complies, but `cargo
/// test`'s parallel tests loading plugins concurrently produced an
/// intermittent segfault inside Vital. Loading is rare and never on the
/// audio thread, so a global lock costs nothing.
static CLAP_ENTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

/// One `dlopen` per plugin file per session, shared by every instance
/// via `Arc`.
fn library_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// `dlopen` with `RTLD_NOW`: with the default lazy binding a plugin's
/// first call into an external symbol resolves through the dynamic
/// linker's lock — on the audio thread, mid-block, racing a `dlopen` of
/// another plugin on the GUI thread (a real segfault inside `dlsym`).
/// Eager binding resolves everything here, on the serialized load path.
fn open_library_eager(path: &std::path::Path) -> Result<libloading::Library, String> {
    unsafe {
        libloading::os::unix::Library::open(
            Some(path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
    }
    .map(libloading::Library::from)
    .map_err(|e| e.to_string())
}

/// Loads `path` once per session via `library_cache`. Main thread.
unsafe fn load_library_cached(path: &std::path::Path) -> Result<Arc<LeakedLibrary>, String> {
    let mut cache = library_cache().lock_ignore_poison();
    if let Some(lib) = cache.get(path) {
        return Ok(lib.clone());
    }
    let lib = Arc::new(LeakedLibrary::new(open_library_eager(path)?));
    cache.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

/// dlopen, entry, factory, create+init+activate, every extension, and
/// `start_processing` (on an audio-role thread): what `instantiate` and
/// `instantiate_instrument` share. `param_ids` is left empty for
/// `enumerate_params` to fill.
unsafe fn load_and_activate(
    path: &std::path::Path,
    plugin_id: &str,
    name: &str,
    sample_rate: u32,
    max_block: usize,
) -> Result<ClapPluginCore, String> {
    // See `CLAP_ENTRY_LOCK`; held for the whole load.
    let _clap_entry_guard = CLAP_ENTRY_LOCK.lock_ignore_poison();
    let lib = load_library_cached(path)?;
    let entry_ptr: *const ClapPluginEntry = {
        let sym: libloading::Symbol<*const ClapPluginEntry> =
            lib.get(b"clap_entry\0").map_err(|e| e.to_string())?;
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

    let factory_ptr = (entry.get_factory)(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char)
        as *const ClapPluginFactory;
    if factory_ptr.is_null() {
        // No `entry.deinit()` on failure: the library is shared with other
        // instances (see `plugins_in_file`).
        return Err(format!("{name} has no plugin factory"));
    }
    let factory = &*factory_ptr;

    let plugin_id_c = CString::new(plugin_id).map_err(|e| e.to_string())?;

    let host_strings = ClapHostStrings::new();
    // Both boxed so the plugin can hold pointers into them for its whole
    // lifetime, and both must exist before `create_plugin`.
    let gui_host = Box::new(std::cell::UnsafeCell::new(ClapGuiHostState::new()));
    let mut host_data = Box::new(ClapHostData::new(gui_host.get()));
    let host_data_ptr: *mut ClapHostData = &mut *host_data;

    // Boxed for a stable address; the plugin keeps this pointer.
    let host = Box::new(ClapHost {
        clap_version: CLAP_VERSION,
        host_data: host_data_ptr as *mut c_void,
        name: host_strings.name.as_ptr(),
        vendor: host_strings.vendor.as_ptr(),
        url: host_strings.url.as_ptr(),
        version: host_strings.version.as_ptr(),
        get_extension: clap_host_get_extension,
        request_restart: host_request_restart,
        request_process: clap_host_noop,
        request_callback: host_request_callback,
    });
    let host_ptr: *const ClapHost = &*host;

    let plugin_ptr = (factory.create_plugin)(factory_ptr, host_ptr, plugin_id_c.as_ptr());
    if plugin_ptr.is_null() {
        return Err(format!("{name} failed to create_plugin"));
    }
    let plugin = &*plugin_ptr;

    if !(plugin.init)(plugin_ptr) {
        return Err(format!("{name} failed to init"));
    }

    let max_frames = max_block as u32;
    if !(plugin.activate)(plugin_ptr, sample_rate as f64, 1, max_frames) {
        return Err(format!("{name} failed to activate"));
    }

    // Before `start_processing`, so `ClapThreadCheckState` is final by the
    // time any audio-role thread can read it.
    host_data.thread_check.plugin_ptr = plugin_ptr;
    host_data.thread_check.thread_pool_exec =
        query_ext::<ClapPluginThreadPool>(plugin, plugin_ptr, CLAP_EXT_THREAD_POOL)
            .map(|ext| (*ext).exec);
    let params_ext = query_ext::<ClapPluginParams>(plugin, plugin_ptr, CLAP_EXT_PARAMS)
        .unwrap_or(std::ptr::null());
    let core = ClapPluginCore {
        _library: lib,
        _host: host,
        _host_strings: host_strings,
        host_data,
        gui_host,
        plugin_ptr,
        params_ext,
        param_ids: Vec::new(),
        latency_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_LATENCY),
        tail_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_TAIL),
        state_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_STATE),
        context_menu_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_CONTEXT_MENU),
        preset_load_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_PRESET_LOAD),
        note_name_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_NOTE_NAME),
        drumkit_pad_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_DRUMKIT_PAD),
        sampler_playhead_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_SAMPLER_PLAYHEAD),
        recorder_status_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_RECORDER_STATUS),
        recorder_control_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_RECORDER_CONTROL),
        dynamics_meter_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_DYNAMICS_METER),
        envelope_phase_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_ENVELOPE_PHASE),
        luthier_readouts_ext: query_ext(plugin, plugin_ptr, CLAP_EXT_LUTHIER_READOUTS),
        processing_started: AtomicBool::new(false),
        flush_request: AtomicU64::new(0),
        flush_ack: AtomicU64::new(0),
        #[cfg(test)]
        warm_ups: Default::default(),
    };
    // From here on, a failure drops `core`, which deactivates and destroys.
    let started = crate::audio_role::run_as_audio_role(|| {
        let core = &core;
        ((*core.plugin_ptr).start_processing)(core.plugin_ptr)
    });
    if !started {
        return Err(format!("{name} failed to start processing"));
    }
    core.processing_started.store(true, Ordering::Release);
    core.warm_up(max_block);
    Ok(core)
}

/// Channels per audio port, in port order, as `process_silent_block`
/// shapes its buffers.
struct AudioPortChannels {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
}

impl AudioPortChannels {
    /// `[main-thread]` (`clap.audio-ports`); no ports without the extension.
    unsafe fn query(plugin_ptr: *const ClapPlugin) -> Self {
        let plugin = &*plugin_ptr;
        let ports = query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS);
        let port_channels = |is_input: bool| -> Vec<u32> {
            let Some(ports) = ports else {
                return Vec::new();
            };
            let ports = &*ports;
            (0..(ports.count)(plugin_ptr, is_input))
                .map(|i| {
                    let mut info: ClapAudioPortInfo = std::mem::zeroed();
                    if (ports.get)(plugin_ptr, i, is_input, &mut info) {
                        info.channel_count
                    } else {
                        0
                    }
                })
                .collect()
        };
        Self {
            inputs: port_channels(true),
            outputs: port_channels(false),
        }
    }
}

/// One block of silence through `process`, with buffers shaped by the
/// plugin's audio ports (`ports`, queried on the main thread), no input
/// events, a stopped transport at beat 0 and no steady time. Output is
/// discarded; returns the status. Call on an audio-role thread while
/// nothing else processes the plugin. Allocates its buffers, so never on
/// the real audio thread.
unsafe fn process_silent_block(
    plugin_ptr: *const ClapPlugin,
    ports: &AudioPortChannels,
    frames: usize,
) -> i32 {
    let plugin = &*plugin_ptr;
    let make = |channels: &[u32]| -> Vec<Vec<Vec<f32>>> {
        channels
            .iter()
            .map(|&n| vec![vec![0.0f32; frames]; n as usize])
            .collect()
    };
    let mut in_data = make(&ports.inputs);
    let mut out_data = make(&ports.outputs);
    let pointers = |data: &mut Vec<Vec<Vec<f32>>>| -> Vec<Vec<*mut f32>> {
        data.iter_mut()
            .map(|port| port.iter_mut().map(|ch| ch.as_mut_ptr()).collect())
            .collect()
    };
    let mut in_ptrs = pointers(&mut in_data);
    let mut out_ptrs = pointers(&mut out_data);
    let buffer = |ptrs: &mut Vec<*mut f32>| ClapAudioBuffer {
        data32: ptrs.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: ptrs.len() as u32,
        latency: 0,
        constant_mask: 0,
    };
    let inputs: Vec<ClapAudioBuffer> = in_ptrs.iter_mut().map(buffer).collect();
    let mut outputs: Vec<ClapAudioBuffer> = out_ptrs.iter_mut().map(buffer).collect();
    let mut events = EventList::default();
    let in_events = ClapInputEvents {
        ctx: &mut events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_events = ClapOutputEvents {
        ctx: std::ptr::null_mut(),
        try_push: out_events_try_push,
    };
    let transport = ClapEventTransport {
        header: ClapEventHeader {
            size: std::mem::size_of::<ClapEventTransport>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        // Stopped: no `CLAP_TRANSPORT_IS_PLAYING`.
        flags: CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE,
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
    };
    let process = ClapProcess {
        // "Not available", so the first real block's 0 is still valid.
        steady_time: -1,
        frames_count: frames as u32,
        transport: &transport as *const ClapEventTransport as *const c_void,
        audio_inputs: inputs.as_ptr(),
        audio_outputs: outputs.as_mut_ptr(),
        audio_inputs_count: inputs.len() as u32,
        audio_outputs_count: outputs.len() as u32,
        in_events: &in_events,
        out_events: &out_events,
    };
    (plugin.process)(plugin_ptr, &process)
}

/// A `clap.state` output stream into a `Vec`.
struct VecOStream(Vec<u8>);

unsafe extern "C" fn vec_ostream_write(
    stream: *const ClapOStream,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    let out = &mut *((*stream).ctx as *mut VecOStream);
    out.0.extend_from_slice(std::slice::from_raw_parts(
        buffer as *const u8,
        size as usize,
    ));
    size as i64
}

/// Whether param `i`'s host atomic differs from what was last delivered
/// to the plugin (`last_sent`): a host change the plugin hasn't received.
fn param_pending(param_atomics: &[Arc<AtomicF32>], last_sent: &[AtomicF32], i: usize) -> bool {
    (param_atomics[i].get() - last_sent[i].get()).abs() > f32::EPSILON
}

/// Queues a `CLAP_EVENT_PARAM_VALUE` at time 0 for every pending param
/// (`param_pending`), and records it as delivered. Audio half only: it
/// is the one writer of `last_sent` besides the main thread's adoption
/// and state load (see `adopt_plugin_param_value`). Returns whether it
/// queued anything.
fn push_param_changes(
    events: &mut EventList,
    param_ids: &[u32],
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
) -> bool {
    let mut any = false;
    for (i, &param_id) in param_ids.iter().enumerate() {
        if !param_pending(param_atomics, last_sent, i) {
            continue;
        }
        let current = param_atomics[i].get();
        events.push(ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: current as f64,
        });
        last_sent[i].set(current);
        any = true;
    }
    any
}

/// Delivers every pending host-side param change through
/// `clap.params.flush`, for when no `process` call will: a muted track, a
/// bypassed slot, or no stream at all. `[audio-thread]` while active, so
/// the caller is the audio half on the audio thread, or runs this through
/// `run_as_audio_role` while nothing processes the plugin. `events` is
/// the audio half's reused list, so nothing allocates.
unsafe fn flush_pending_param_changes(
    core: &ClapPluginCore,
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
    events: &mut EventList,
    readouts: &Arc<crate::plugin_readouts::PluginReadouts>,
) {
    if core.params_ext.is_null() {
        return;
    }
    events.clear();
    if !push_param_changes(events, &core.param_ids, param_atomics, last_sent) {
        return;
    }
    let in_events = ClapInputEvents {
        ctx: events as *mut EventList as *mut c_void,
        size: events_size,
        get: events_get,
    };
    let out_events = ClapOutputEvents {
        ctx: Arc::as_ptr(readouts) as *mut c_void,
        try_push: out_events_try_push,
    };
    ((*core.params_ext).flush)(core.plugin_ptr, &in_events, &out_events);
}

/// Adopts `live` (the plugin's own value, read on the main thread) into
/// the host's control if the plugin changed it on its own: `live` differs
/// from what the host last delivered (`last_sent`) by more than `epsilon`,
/// and the host has no write of its own waiting for the next block (the
/// atomic still equals `last_sent`). The atomic takes `live` by
/// compare-exchange from the value just checked, then `last_sent` does,
/// so the next block doesn't send the old value back. Returns the adopted
/// value. `control` is the host control holding the atomic; its
/// automation override is latched before the exchange (see
/// `EffectControl::latched_for`), so automation can't overwrite the
/// adopted value before the latch lands.
///
/// Races with the audio half, which reads the atomic and writes
/// `last_sent` every block:
/// - It reads the new atomic before `last_sent` is stored, and sends
///   `live`, which the plugin already has. Harmless.
/// - A knob or automation write between the check and the exchange makes
///   the exchange fail, so nothing is adopted and the write wins.
/// - An ABA case: the check sees `S`; the user moves to `X`; the audio
///   thread sends `X`; the user moves back to `S`; the exchange `S -> L`
///   succeeds. The plugin then holds `X` while the host shows `L`. The
///   next poll sees `live = X != last_sent = L` and adopts `X`, so it heals
///   within a frame or two. Accepted rather than guarded against.
fn adopt_plugin_param_value(
    live: f32,
    control: &EffectControl,
    last_sent: &[AtomicF32],
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    let sent = last_sent.get(index)?.get();
    let current = control.value.get();
    if (current - sent).abs() > epsilon || (live - sent).abs() <= epsilon {
        return None;
    }
    control.latched_for(|| control.value.compare_exchange(current, live).ok())?;
    last_sent[index].set(live);
    Some(live)
}

/// Enumerates `core`'s params once, filling `core.param_ids`, and mirrors
/// each into a shared atomic the GUI writes; the audio half turns changes
/// into `CLAP_EVENT_PARAM_VALUE` events each block. Returns the atomics,
/// the values last delivered (`last_sent`, shared by both halves) and the
/// controls.
unsafe fn enumerate_params(
    core: &mut ClapPluginCore,
) -> (Vec<Arc<AtomicF32>>, Arc<[AtomicF32]>, Vec<EffectControl>) {
    let plugin_ptr = core.plugin_ptr;
    let params_ext = core.params_ext;
    let mut controls = Vec::new();
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut last_values: Vec<f32> = Vec::new();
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
            // The plugin's *current* value, not its declared default: the
            // two differ whenever an instance starts from something other
            // than its defaults (a restored state, a plugin's own init
            // patch), and the host's copy must match what's really there.
            let mut current = param_info.default_value;
            let current = if (params.get_value)(plugin_ptr, param_info.id, &mut current) {
                current as f32
            } else {
                default
            };
            let atomic = Arc::new(AtomicF32::new(current));
            param_ids.push(param_info.id);
            param_atomics.push(atomic.clone());
            last_values.push(current);
            controls.push(EffectControl::new(
                name,
                atomic,
                param_info.min_value as f32,
                param_info.max_value as f32,
                default,
            ));
        }
    }
    core.param_ids = param_ids;
    let last_sent = last_values.into_iter().map(AtomicF32::new).collect();
    (param_atomics, last_sent, controls)
}

/// Loads `info` as an effect: ports, params, extensions.
pub fn instantiate(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Eager pool init off the audio thread — see `global_thread_pool`.
    let _ = global_thread_pool();
    unsafe {
        let mut core = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
        )?;
        let plugin_ptr = core.plugin_ptr;
        let plugin = &*plugin_ptr;

        // One main output port; input port 0 plus an optional second
        // (sidechain) input port.
        let mut in_channels = 0usize;
        let mut sidechain_channels = 0usize;
        let mut out_channels = 0usize;
        if let Some(ports) =
            query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS)
        {
            let ports = &*ports;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            let in_port_count = (ports.count)(plugin_ptr, true);
            if in_port_count > 0 && (ports.get)(plugin_ptr, 0, true, &mut port_info) {
                in_channels = port_info.channel_count as usize;
            }
            if in_port_count >= 2 && (ports.get)(plugin_ptr, 1, true, &mut port_info) {
                sidechain_channels = port_info.channel_count as usize;
            }
            if (ports.count)(plugin_ptr, false) > 0
                && (ports.get)(plugin_ptr, 0, false, &mut port_info)
            {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_atomics, last_sent, controls) = enumerate_params(&mut core);
        let readouts = core.host_data.readouts.clone();
        let core = Arc::new(core);
        let effect = ClapEffect {
            main_thread: Some(Box::new(ClapMainThread::new(
                core.clone(),
                param_atomics.clone(),
                last_sent.clone(),
            ))),
            core,
            in_bufs: vec![vec![0.0f32; max_block]; in_channels],
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            sidechain_in_bufs: vec![vec![0.0f32; max_block]; sidechain_channels],
            sidechain_in_ptrs: vec![std::ptr::null_mut(); sidechain_channels],
            in_ptrs: vec![std::ptr::null_mut(); in_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::with_capacity(param_atomics.len() + EVENT_HEADROOM),
            param_atomics,
            last_sent,
            steady_time: 0,
            max_block,
            transport: None,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            readouts,
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}

/// `clap.gui`/`clap.timer-support` embedding state, shared by effects
/// and instruments (the extension has no notion of either). Holds only
/// GUI-specific state; the owner passes its own `plugin_ptr`/host state
/// in.
struct ClapGui {
    gui_ext: Option<*const ClapPluginGui>,
    timer_ext: Option<*const ClapPluginTimerSupport>,
    /// `create()` was called without a matching `destroy()` yet.
    created: bool,
    /// Size reported right after `create()`, so `create` is cheap to call
    /// every frame.
    native_size: Option<(u32, u32)>,
    /// `set_size` returned `false` once; stop calling it (Vital logs a
    /// warning on every call while non-resizable). Reset on create/destroy.
    resize_confirmed_unsupported: bool,
    /// The last size *requested*: an identical request skips the call
    /// (calling `set_size` 60x/s into a JUCE plugin contributed to audio
    /// stutter). Reset on create/destroy.
    last_size: Option<(u32, u32)>,
    /// The size actually applied last time (post-`adjust_size`), returned
    /// on a repeated identical request.
    last_applied_size: Option<(u32, u32)>,
}

impl ClapGui {
    /// Looks up the GUI extensions once, right after activation.
    unsafe fn lookup(plugin_ptr: *const ClapPlugin) -> Self {
        let plugin = &*plugin_ptr;
        let gui_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_GUI.as_ptr() as *const c_char)
                as *const ClapPluginGui;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let timer_ext = {
            let ptr = (plugin.get_extension)(
                plugin_ptr,
                CLAP_EXT_TIMER_SUPPORT.as_ptr() as *const c_char,
            ) as *const ClapPluginTimerSupport;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        Self {
            gui_ext,
            timer_ext,
            created: false,
            native_size: None,
            resize_confirmed_unsupported: false,
            last_size: None,
            last_applied_size: None,
        }
    }

    /// Whether the plugin can embed via `clap.gui`'s x11 API. `[main-thread]`.
    fn supported(&self, plugin_ptr: *const ClapPlugin) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        unsafe {
            let gui = &*gui_ext;
            (gui.is_api_supported)(
                plugin_ptr,
                CLAP_WINDOW_API_X11.as_ptr() as *const c_char,
                false,
            )
        }
    }

    /// Creates the GUI and returns its size in physical pixels; must
    /// precede `embed`. `[main-thread]`.
    fn create(&mut self, plugin_ptr: *const ClapPlugin) -> Option<(u32, u32)> {
        if self.created {
            return self.native_size;
        }
        let gui_ext = self.gui_ext?;
        unsafe {
            let gui = &*gui_ext;
            if !(gui.create)(
                plugin_ptr,
                CLAP_WINDOW_API_X11.as_ptr() as *const c_char,
                false,
            ) {
                return None;
            }
            self.created = true;
            self.resize_confirmed_unsupported = false;
            self.last_size = None;
            self.last_applied_size = None;
            let mut width = 0u32;
            let mut height = 0u32;
            if !(gui.get_size)(plugin_ptr, &mut width, &mut height) {
                return None;
            }
            let size = (width.max(1), height.max(1));
            self.native_size = Some(size);
            Some(size)
        }
    }

    /// Reparents into our x11 container window and shows. `[main-thread]`.
    fn embed(&mut self, plugin_ptr: *const ClapPlugin, x11_window: u64) -> bool {
        let Some(gui_ext) = self.gui_ext else {
            return false;
        };
        if !self.created {
            return false;
        }
        let window = ClapWindow {
            api: CLAP_WINDOW_API_X11.as_ptr() as *const c_char,
            handle: x11_window,
        };
        unsafe {
            let gui = &*gui_ext;
            (gui.set_parent)(plugin_ptr, &window) && (gui.show)(plugin_ptr)
        }
    }

    /// Re-shows a hidden GUI; idempotent, no-op if never created.
    fn show(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.show)(plugin_ptr);
            }
        }
    }

    /// Hides without releasing resources: reopening is a cheap `show`. A
    /// fast destroy+create cycle crashed Vital's EGL surface setup.
    fn hide(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                let _ = (gui.hide)(plugin_ptr);
            }
        }
    }

    /// Tells the plugin its container size changed; returns the size
    /// actually applied (see `adjust_size` below).
    fn set_size(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        if self.resize_confirmed_unsupported {
            return None;
        }
        // Same request as last time: skip the call (see `last_size`).
        if self.last_size == Some((width, height)) {
            return self.last_applied_size;
        }
        let gui_ext = self.gui_ext?;
        // The spec requires `adjust_size()` first and `set_size()` with
        // exactly that result; skipping it made size-constrained plugins
        // (Surge XT) silently apply a different size while our window kept
        // the requested one — a resize fight every frame.
        let (mut adjusted_w, mut adjusted_h) = (width, height);
        unsafe {
            let gui = &*gui_ext;
            (gui.adjust_size)(plugin_ptr, &mut adjusted_w, &mut adjusted_h);
        }
        let ok = unsafe {
            let gui = &*gui_ext;
            (gui.set_size)(plugin_ptr, adjusted_w, adjusted_h)
        };
        if ok {
            self.last_size = Some((width, height));
            self.last_applied_size = Some((adjusted_w, adjusted_h));
            Some((adjusted_w, adjusted_h))
        } else {
            self.resize_confirmed_unsupported = true;
            None
        }
    }

    /// Marks up to 16 due `clap.timer-support` timers as fired and returns
    /// their ids; any beyond that fire next frame. Collected first, and the
    /// host-state borrow ends here, because `on_timer` may re-enter the
    /// host (register or unregister a timer) with its own borrow.
    fn collect_due(host_state: &mut ClapGuiHostState) -> ([u32; 16], usize) {
        let now = std::time::Instant::now();
        let mut due = [0u32; 16];
        let mut count = 0;
        for t in &mut host_state.timers {
            if count == due.len() {
                break;
            }
            if now >= t.next_due {
                due[count] = t.id;
                count += 1;
                t.next_due = now + t.period;
            }
        }
        (due, count)
    }

    /// Frees the GUI resources; safe if never created. The caller clears
    /// the host-side timers and pending resize afterwards.
    fn destroy(&mut self, plugin_ptr: *const ClapPlugin) {
        if !self.created {
            return;
        }
        if let Some(gui_ext) = self.gui_ext {
            unsafe {
                let gui = &*gui_ext;
                (gui.destroy)(plugin_ptr);
            }
        }
        self.created = false;
        self.native_size = None;
        self.resize_confirmed_unsupported = false;
        self.last_size = None;
        self.last_applied_size = None;
    }
}

/// The main-thread half of a hosted CLAP instance (an effect or an
/// instrument): every `[main-thread]` call the host makes (`clap.gui`,
/// param reads and adoption, state save and load, latency, note names,
/// presets, the context menu, `on_main_thread`, and the bundled plugins'
/// pad, sample and recorder calls), all without the audio mutex. Owned by
/// `TrackHandle::native_gui`/`EffectSlot::native_gui` behind the
/// `plugin_gui::NativeGui` trait object, so every call is serialized by
/// that GUI-only mutex.
pub struct ClapMainThread {
    core: Arc<ClapPluginCore>,
    gui: ClapGui,
    /// The same atomics the controls and the audio half hold.
    param_atomics: Vec<Arc<AtomicF32>>,
    /// Shared with the audio half; see `adopt_plugin_param_value`.
    last_sent: Arc<[AtomicF32]>,
    /// `clap.note-name`'s list, read once and again only after a change
    /// (a pad edit, a state load, the plugin's own `changed`).
    note_names: Option<Vec<ClapNoteNameEntry>>,
    /// The Recorder's output folder as last set, so an unchanged one
    /// isn't sent again every frame.
    last_recorder_dir: Option<PathBuf>,
    /// Where the next dirty-param read starts, and how many reads the
    /// current pass still has (0 = no pass running); see
    /// `next_dirty_param`.
    dirty_resume_index: usize,
    dirty_pass_remaining: usize,
    /// When `latency.get` last ran; see `latency_if_due`.
    last_latency_query: Option<std::time::Instant>,
}

// `ClapGui` holds extension pointers, fixed at construction; see
// `ClapPluginCore`'s SAFETY comment for the rest.
unsafe impl Send for ClapMainThread {}

impl Drop for ClapMainThread {
    fn drop(&mut self) {
        self.gui_destroy();
    }
}

/// How long a save waits for the audio thread to deliver pending param
/// changes (`ClapMainThread::await_param_delivery`): a few blocks even at
/// the largest buffer size.
const PARAM_DELIVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(50);

/// How often `ClapMainThread::latency_if_due` re-queries a plugin that
/// didn't announce a change: the bundled EQ and Saturation change latency
/// with a parameter without calling `latency.changed`.
const LATENCY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

impl ClapMainThread {
    fn new(
        core: Arc<ClapPluginCore>,
        param_atomics: Vec<Arc<AtomicF32>>,
        last_sent: Arc<[AtomicF32]>,
    ) -> Self {
        let gui = unsafe { ClapGui::lookup(core.plugin_ptr) };
        Self {
            core,
            gui,
            param_atomics,
            last_sent,
            note_names: None,
            last_recorder_dir: None,
            dirty_resume_index: 0,
            dirty_pass_remaining: 0,
            last_latency_query: None,
        }
    }

    // `clap.gui`/`clap.timer-support` delegations.
    pub fn gui_supported(&self) -> bool {
        self.gui.supported(self.core.plugin_ptr)
    }
    pub fn gui_create(&mut self) -> Option<(u32, u32)> {
        self.gui.create(self.core.plugin_ptr)
    }
    pub fn gui_embed(&mut self, x11_window: u64) -> bool {
        self.gui.embed(self.core.plugin_ptr, x11_window)
    }
    pub fn gui_show(&mut self) {
        self.gui.show(self.core.plugin_ptr)
    }
    pub fn gui_hide(&mut self) {
        self.gui.hide(self.core.plugin_ptr)
    }
    pub fn gui_set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui.set_size(self.core.plugin_ptr, width, height)
    }
    /// Fires due timers; once per frame while open.
    pub fn gui_pump(&mut self) {
        let Some(timer_ext) = self.gui.timer_ext else {
            return;
        };
        let (due, count) = ClapGui::collect_due(unsafe { self.core.gui_host() });
        for &id in &due[..count] {
            unsafe { ((*timer_ext).on_timer)(self.core.plugin_ptr, id) };
        }
    }
    /// A size the plugin requested via `request_resize`, once.
    pub fn gui_take_pending_resize(&mut self) -> Option<(u32, u32)> {
        unpack_size(
            self.core
                .host_data
                .pending_resize
                .swap(NO_PENDING_RESIZE, Ordering::AcqRel),
        )
    }
    /// Whether the plugin reported its GUI closed (unusual for an embedded
    /// GUI, handled anyway).
    pub fn gui_was_closed(&mut self) -> bool {
        self.core.host_data.gui_closed.swap(false, Ordering::AcqRel)
    }
    pub fn gui_destroy(&mut self) {
        if !self.gui.created {
            return;
        }
        self.gui.destroy(self.core.plugin_ptr);
        unsafe { self.core.gui_host() }.timers.clear();
        self.core
            .host_data
            .pending_resize
            .store(NO_PENDING_RESIZE, Ordering::Release);
    }

    /// The result of the last `load_preset`, once.
    pub fn take_preset_result(&mut self) -> Option<Result<(), String>> {
        unsafe { self.core.gui_host() }.pending_preset_result.take()
    }

    /// `clap.undo` callbacks since the last poll.
    pub fn drain_undo_events(&mut self) -> Vec<PendingUndoEvent> {
        std::mem::take(&mut unsafe { self.core.gui_host() }.pending_undo_events)
    }

    /// Calls `on_main_thread` if the plugin asked for it (`request_callback`).
    pub fn run_requested_main_thread_callback(&mut self) -> bool {
        self.core
            .run_requested_main_thread_callback(&self.core.host_data.readouts)
    }

    /// The real CLAP param id for `controls[index]` (ids need not be
    /// positional).
    pub fn param_id_at_index(&self, index: usize) -> Option<u32> {
        self.core.param_ids.get(index).copied()
    }

    /// See `ClapPluginCore::context_menu_populate`.
    pub fn context_menu_populate(&self, target_kind: u32, target_id: u32) -> Vec<ClapMenuItem> {
        self.core.context_menu_populate(target_kind, target_id)
    }
    /// See `ClapPluginCore::context_menu_perform`.
    pub fn context_menu_perform(&self, target_kind: u32, target_id: u32, action_id: u32) -> bool {
        self.core
            .context_menu_perform(target_kind, target_id, action_id)
    }

    /// See `ClapPluginCore::load_preset`.
    pub fn load_preset(&self, path: &str) -> bool {
        self.core.load_preset(path)
    }

    /// The plugin's own current value of param `index` via
    /// `clap.params.get_value`.
    pub fn live_param_value(&self, index: usize) -> Option<f32> {
        self.core.live_param_value(index)
    }

    /// Reads param `index` from the plugin and adopts it into `control`
    /// (the host control for that param) if the plugin changed it on its
    /// own; see the free function of the same name.
    pub fn adopt_plugin_param_value(
        &self,
        index: usize,
        epsilon: f32,
        control: &EffectControl,
    ) -> Option<f32> {
        let live = self.live_param_value(index)?;
        adopt_plugin_param_value(live, control, &self.last_sent, index, epsilon)
    }

    /// The next param to read back for a plugin that reported its own
    /// param changes (`PluginReadouts::take_params_dirty`), or `None` once
    /// nothing is dirty. A pass covers every param once, starting where
    /// the last read left off, so a frame's read budget
    /// (`SlimphonicApp::poll_plugin_params`) never leaves the high params
    /// of a large plugin unread. The dirty bit is taken when a pass starts,
    /// so a change reported mid-pass starts another pass after it.
    pub fn next_dirty_param(&mut self) -> Option<usize> {
        let count = self.core.param_ids.len();
        if count == 0 {
            return None;
        }
        if self.dirty_pass_remaining == 0 {
            if !self.core.host_data.readouts.take_params_dirty() {
                return None;
            }
            self.dirty_pass_remaining = count;
        }
        let index = self.dirty_resume_index % count;
        self.dirty_resume_index = (index + 1) % count;
        self.dirty_pass_remaining -= 1;
        Some(index)
    }

    /// Asks the audio half to deliver every host-side param change made so
    /// far, and waits until a block did: at most `PARAM_DELIVERY_TIMEOUT`,
    /// and only while `heartbeat` (the callback's) advances. Returns at
    /// once when nothing is pending. The audio half acknowledges from
    /// `process`, or through `deliver_requested_params` in a block where
    /// it isn't processed. `false` if it gave up; a save then misses only
    /// changes made in that window, which the host's atomics still hold.
    pub fn await_param_delivery(&self, heartbeat: &AtomicU64) -> bool {
        let pending = (0..self.last_sent.len())
            .any(|i| param_pending(&self.param_atomics, &self.last_sent, i));
        if !pending {
            return true;
        }
        let request = self.core.flush_request.fetch_add(1, Ordering::AcqRel) + 1;
        crate::audio::wait_while_callback_runs(
            heartbeat,
            PARAM_DELIVERY_TIMEOUT,
            std::time::Duration::from_millis(1),
            || self.core.flush_ack.load(Ordering::Acquire) >= request,
        )
    }

    /// The plugin's full `clap.state` blob, for project save. Pending host
    /// param changes must have reached the plugin first
    /// (`await_param_delivery`, or `flush_pending_params_offline` on the
    /// audio half with no stream).
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        self.core.save_state()
    }

    /// Restores a `save_state` blob, then re-reads every parameter into
    /// the host's atomics and `last_sent`: otherwise the next block sends
    /// the host's pre-load values straight back and undoes the load. The
    /// audio half may run meanwhile; see `adopt_plugin_param_value` for
    /// why sharing `last_sent` that way is safe.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(ext) = self.core.state_ext else {
            return false;
        };
        let mut reader = SliceIStream {
            data: bytes,
            pos: 0,
        };
        let stream = ClapIStream {
            ctx: &mut reader as *mut SliceIStream as *mut c_void,
            read: slice_istream_read,
        };
        if !unsafe { ((*ext).load)(self.core.plugin_ptr, &stream) } {
            return false;
        }
        for i in 0..self.core.param_ids.len() {
            if let Some(live) = self.core.live_param_value(i) {
                self.param_atomics[i].set(live);
                self.last_sent[i].set(live);
            }
        }
        self.note_names = None;
        true
    }

    /// Loads `buffer` via `clap.state.load()` (the bundled Sampler's raw
    /// PCM form); `false` without the extension.
    pub fn load_sample(&mut self, buffer: &audio::AudioBuffer) -> bool {
        let Some(state_ext) = self.core.state_ext else {
            return false;
        };
        let mut bytes = Vec::with_capacity(4 + buffer.samples.len() * 4);
        bytes.extend_from_slice(&(buffer.frames as u32).to_le_bytes());
        for s in &buffer.samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let mut reader = SliceIStream {
            data: &bytes,
            pos: 0,
        };
        let istream = ClapIStream {
            ctx: &mut reader as *mut SliceIStream as *mut c_void,
            read: slice_istream_read,
        };
        unsafe { ((*state_ext).load)(self.core.plugin_ptr, &istream) }
    }

    /// The plugin's `clap.note-name` list (empty without the extension),
    /// cached until something changes it.
    pub fn note_names(&mut self) -> Vec<ClapNoteNameEntry> {
        if std::mem::take(&mut unsafe { self.core.gui_host() }.note_names_changed) {
            self.note_names = None;
        }
        if let Some(names) = &self.note_names {
            return names.clone();
        }
        let names = self.read_note_names();
        self.note_names = Some(names.clone());
        names
    }

    fn read_note_names(&self) -> Vec<ClapNoteNameEntry> {
        let Some(ext) = self.core.note_name_ext else {
            return Vec::new();
        };
        let plugin_ptr = self.core.plugin_ptr;
        unsafe {
            let count = ((*ext).count)(plugin_ptr);
            let mut names = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut raw: ClapNoteName = std::mem::zeroed();
                if ((*ext).get)(plugin_ptr, i, &mut raw) {
                    names.push(ClapNoteNameEntry {
                        name: c_char_array_to_string(&raw.name),
                        port: raw.port,
                        key: raw.key,
                        channel: raw.channel,
                    });
                }
            }
            names
        }
    }

    /// Loads the file at `path` onto pad `pad_index` via Slimphonic's
    /// drum-pad extension (`false` for other plugins). Real file I/O; the
    /// plugin hands the decoded pad to `process` itself.
    pub fn load_drum_pad(&mut self, pad_index: u32, path: &str) -> bool {
        let Some(ext) = self.core.drumkit_pad_ext else {
            return false;
        };
        self.note_names = None;
        unsafe {
            ((*ext).load_pad)(
                self.core.plugin_ptr,
                pad_index,
                path.as_ptr(),
                path.len() as u32,
            )
        }
    }

    /// The pads whose sample the last `load_state` couldn't load (a
    /// missing or undecodable file), with the path the state named, via
    /// the drum-pad extension; empty for other plugins.
    pub fn unloaded_drum_pads(&self) -> Vec<(u32, String)> {
        let Some(ext) = self.core.drumkit_pad_ext else {
            return Vec::new();
        };
        let mut buf = vec![0u8; 1024];
        (0..CLAP_DRUMKIT_PAD_COUNT)
            .filter_map(|pad| {
                let get = |buf: &mut Vec<u8>| unsafe {
                    ((*ext).get_unloaded_path)(
                        self.core.plugin_ptr,
                        pad,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                    ) as usize
                };
                let mut len = get(&mut buf);
                if len > buf.len() {
                    buf.resize(len, 0);
                    len = get(&mut buf).min(buf.len());
                }
                (len > 0).then(|| (pad, String::from_utf8_lossy(&buf[..len]).into_owned()))
            })
            .collect()
    }

    /// Overrides a pad's display name (the SFZ importer uses `.idf` names).
    pub fn set_drum_pad_name(&mut self, pad_index: u32, name: &str) -> bool {
        let Some(ext) = self.core.drumkit_pad_ext else {
            return false;
        };
        self.note_names = None;
        unsafe {
            ((*ext).set_pad_name)(
                self.core.plugin_ptr,
                pad_index,
                name.as_ptr(),
                name.len() as u32,
            )
        }
    }

    /// Where the Recorder writes its takes (a plugin can't know the
    /// project folder); sent only when it changed.
    pub fn set_recorder_output_dir(&mut self, dir: &std::path::Path) {
        let Some(ext) = self.core.recorder_control_ext else {
            return;
        };
        if self.last_recorder_dir.as_deref() == Some(dir) {
            return;
        }
        let text = dir.to_string_lossy();
        let bytes = text.as_bytes();
        unsafe {
            ((*ext).set_output_dir)(self.core.plugin_ptr, bytes.as_ptr(), bytes.len() as u32);
        }
        self.last_recorder_dir = Some(dir.to_path_buf());
    }

    /// The Recorder's last finished take, for adding it to the sample
    /// library.
    pub fn recorder_last_take_path(&self) -> Option<PathBuf> {
        let ext = self.core.recorder_status_ext?;
        let plugin_ptr = self.core.plugin_ptr;
        unsafe {
            let ext = &*ext;
            let needed = (ext.get_last_take_path)(plugin_ptr, std::ptr::null_mut(), 0);
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let written = (ext.get_last_take_path)(plugin_ptr, buf.as_mut_ptr(), buf.len() as u32);
            buf.truncate(written as usize);
            String::from_utf8(buf).ok().map(PathBuf::from)
        }
    }

    /// Finalizes the Recorder's pre-roll buffer as a new take now
    /// ("Capture"); `false` if a take is in progress or nothing is
    /// buffered.
    pub fn capture_now(&self) -> bool {
        let Some(ext) = self.core.recorder_control_ext else {
            return false;
        };
        unsafe { ((*ext).capture_now)(self.core.plugin_ptr) }
    }
}

impl crate::plugin_gui::NativeGui for ClapMainThread {
    fn supported(&mut self) -> bool {
        self.gui_supported()
    }
    fn create(&mut self) -> Option<(u32, u32)> {
        self.gui_create()
    }
    fn embed(&mut self, x11_window: u64) -> bool {
        self.gui_embed(x11_window)
    }
    fn show(&mut self) {
        self.gui_show()
    }
    fn hide(&mut self) {
        self.gui_hide()
    }
    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui_set_size(width, height)
    }
    fn pump(&mut self) {
        self.gui_pump()
    }
    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.gui_take_pending_resize()
    }
    fn was_closed(&mut self) -> bool {
        self.gui_was_closed()
    }
    fn destroy(&mut self) {
        self.gui_destroy()
    }
    fn query_latency(&mut self) -> u32 {
        self.last_latency_query = Some(std::time::Instant::now());
        self.core.latency()
    }
    fn latency_if_due(&mut self) -> Option<u32> {
        let dirty = self
            .core
            .host_data
            .latency_dirty
            .swap(false, Ordering::AcqRel);
        let due = self
            .last_latency_query
            .is_none_or(|at| at.elapsed() >= LATENCY_POLL_INTERVAL);
        (dirty || due).then(|| self.query_latency())
    }
    fn as_clap_main_mut(&mut self) -> Option<&mut ClapMainThread> {
        Some(self)
    }
}

/// The audio half of a hosted CLAP instrument: no audio input, one
/// stereo output, notes delivered on the port/dialect `clap.note-ports`
/// reported (default: port 0, CLAP dialect). Implements
/// `instrument::Instrument`; every `[audio-thread]` call goes through
/// `&mut self`, behind `TrackHandle::instrument`.
pub struct ClapInstrument {
    core: Arc<ClapPluginCore>,
    /// The main-thread half until `take_main_thread` moves it out
    /// (`TrackHandle::set_instrument`); a test that never takes it keeps
    /// it here.
    main_thread: Option<Box<ClapMainThread>>,
    /// Note port id and dialect from `clap.note-ports`; `(0, CLAP)`
    /// without the extension.
    note_port_id: u32,
    note_dialect: u32,
    /// See `ClapEffect`.
    last_process_status: AtomicI32,
    out_bufs: Vec<Vec<f32>>,
    /// Sized once, overwritten per block.
    out_ptrs: Vec<*mut f32>,
    /// Reused per block.
    pending_events: EventList,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// One `ParamCell` per param so `mix_callback`'s automation pass can
    /// write through `&dyn Instrument`.
    param_cells: Vec<crate::effects::ParamCell>,
    /// Param names, for `set_param_by_name` (the sample-clip scheduler's
    /// "Start Offset").
    param_names: Vec<String>,
    /// See `ClapEffect::last_sent`.
    last_sent: Arc<[AtomicF32]>,
    /// Note and raw-MIDI events queued since the last `render` call,
    /// each with the intra-block sample offset it should land on (see
    /// `Instrument::note_on_at`). Plain unsynchronized state: every
    /// caller reaches it through the same outer `TrackHandle` mutex.
    /// Sorted by `(offset, seq)` at render time — CLAP requires the
    /// input event list to be time-ordered, and `seq` keeps two events
    /// at the same offset (a note-off then a retriggering note-on of the
    /// same key) in the order they were queued.
    pending: Vec<QueuedEvent>,
    /// Set by `reset`: a choke event goes out on the next `render`
    /// (`reset` alone doesn't guarantee silence).
    pending_choke: bool,
    steady_time: i64,
    max_block: usize,
    /// The Sampler playhead, polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

/// One entry of `ClapInstrument::pending`.
struct QueuedEvent {
    offset: u32,
    seq: u32,
    kind: QueuedKind,
}

enum QueuedKind {
    Note { key: u8, velocity: u8, on: bool },
    Midi([u8; 3]),
}

impl ClapInstrument {
    fn queue(&mut self, offset: u32, kind: QueuedKind) {
        let seq = self.pending.len() as u32;
        self.pending.push(QueuedEvent { offset, seq, kind });
    }
}

// See `ClapEffect`'s `Send`.
unsafe impl Send for ClapInstrument {}

impl Drop for ClapInstrument {
    fn drop(&mut self) {
        // See `ClapEffect::drop`.
        self.core.stop_processing();
    }
}

impl crate::instrument::Instrument for ClapInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.queue(
            0,
            QueuedKind::Note {
                key: note,
                velocity,
                on: true,
            },
        );
    }

    fn note_off(&mut self, note: u8) {
        self.queue(
            0,
            QueuedKind::Note {
                key: note,
                velocity: 0,
                on: false,
            },
        );
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, offset_frames: u32) {
        self.queue(
            offset_frames,
            QueuedKind::Note {
                key: note,
                velocity,
                on: true,
            },
        );
    }

    fn note_off_at(&mut self, note: u8, offset_frames: u32) {
        self.queue(
            offset_frames,
            QueuedKind::Note {
                key: note,
                velocity: 0,
                on: false,
            },
        );
    }

    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        self.pitch_bend_at(value_14bit, 0);
    }

    fn control_change_at(&mut self, cc: u8, value: u8, offset_frames: u32) {
        // 0xB0 = Control Change, channel 0.
        self.queue(
            offset_frames,
            QueuedKind::Midi([0xB0, cc & 0x7F, value & 0x7F]),
        );
    }

    fn pitch_bend_at(&mut self, value_14bit: u16, offset_frames: u32) {
        // 0xE0 = Pitch Bend, channel 0 — 14-bit value split LSB-first
        // per the MIDI spec.
        let v = value_14bit.min(0x3FFF);
        self.queue(
            offset_frames,
            QueuedKind::Midi([0xE0, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]),
        );
    }

    fn deliver_requested_params(&mut self) {
        let request = self.core.flush_request.load(Ordering::Acquire);
        if request != self.core.flush_ack.load(Ordering::Relaxed) {
            self.flush_pending_params();
            self.core.acknowledge_flush(request);
        }
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn param_cells(&self) -> &[crate::effects::ParamCell] {
        &self.param_cells
    }

    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        if out_channels == 0 || !self.core.is_processing() {
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        for (dst, buf) in self.out_ptrs.iter_mut().zip(self.out_bufs.iter_mut()) {
            *dst = buf.as_mut_ptr();
        }
        let mut audio_out = ClapAudioBuffer {
            data32: self.out_ptrs.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: self.out_bufs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };

        self.pending_events.clear();
        // Params (and the choke) go out at `time: 0`, ahead of every
        // note/MIDI event: a param change queued from the same call site
        // as a note trigger (the Sampler's "Start Offset", set right
        // before a sample-clip note-on in `audio.rs`) must already be
        // applied when that note-on is processed. Notes/MIDI follow,
        // sorted by their own sample offsets. The flush request is read
        // before the atomics; see `ClapEffect::process_with_sidechain`.
        let flush_request = self.core.flush_request.load(Ordering::Acquire);
        push_param_changes(
            &mut self.pending_events,
            &self.core.param_ids,
            &self.param_atomics,
            &self.last_sent,
        );
        // A MIDI-dialect port gets raw `CLAP_EVENT_MIDI` bytes instead of
        // `ClapEventNote`.
        if self.pending_choke {
            self.pending_choke = false;
            // All -1: a wildcard choke for every sounding voice.
            self.pending_events.push(ClapEventNote {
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
        // An offset past this block's end (the caller's frame count
        // exceeded `max_block`, or a late event) lands on the last frame.
        let last_frame = frame_count as u32 - 1;
        // `sort_unstable`: no allocation on the audio thread; `seq` makes
        // the order total, so instability can't reorder anything.
        self.pending
            .sort_unstable_by_key(|e| (e.offset.min(last_frame), e.seq));
        for event in self.pending.drain(..) {
            let time = event.offset.min(last_frame);
            match event.kind {
                QueuedKind::Note { key, velocity, on } => {
                    if self.note_dialect == CLAP_NOTE_DIALECT_MIDI {
                        let status = if on { 0x90 } else { 0x80 };
                        self.pending_events.push(ClapEventMidi {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventMidi>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: CLAP_EVENT_MIDI,
                                flags: 0,
                            },
                            port_index: self.note_port_id as u16,
                            data: [status, key, velocity],
                        });
                    } else {
                        self.pending_events.push(ClapEventNote {
                            header: ClapEventHeader {
                                size: std::mem::size_of::<ClapEventNote>() as u32,
                                time,
                                space_id: CLAP_CORE_EVENT_SPACE_ID,
                                event_type: if on {
                                    CLAP_EVENT_NOTE_ON
                                } else {
                                    CLAP_EVENT_NOTE_OFF
                                },
                                flags: 0,
                            },
                            note_id: -1,
                            port_index: self.note_port_id as i16,
                            channel: 0,
                            key: key as i16,
                            velocity: velocity as f64 / 127.0,
                        });
                    }
                }
                QueuedKind::Midi(data) => {
                    self.pending_events.push(ClapEventMidi {
                        header: ClapEventHeader {
                            size: std::mem::size_of::<ClapEventMidi>() as u32,
                            time,
                            space_id: CLAP_CORE_EVENT_SPACE_ID,
                            event_type: CLAP_EVENT_MIDI,
                            flags: 0,
                        },
                        port_index: 0,
                        data,
                    });
                }
            }
        }

        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: Arc::as_ptr(&self.readouts) as *mut c_void,
            try_push: out_events_try_push,
        };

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
                | if transport.playing {
                    CLAP_TRANSPORT_IS_PLAYING
                } else {
                    0
                },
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
            let plugin_ptr = self.core.plugin_ptr;
            let status = ((*plugin_ptr).process)(plugin_ptr, &process);
            self.last_process_status.store(status, Ordering::Relaxed);
            self.readouts
                .set_process_failed(status == CLAP_PROCESS_ERROR);
        }
        self.core.acknowledge_flush(flush_request);
        if self.core.sampler_playhead_ext.is_some() {
            let playhead = self.sampler_playhead();
            self.readouts.set_sampler_playhead(playhead);
        }
        if let Some(ext) = self.core.luthier_readouts_ext {
            let mut r = ClapLuthierReadouts::for_get();
            let ok = unsafe { ((*ext).get)(self.core.plugin_ptr, &mut r) };
            self.readouts
                .set_luthier(ok.then_some(crate::plugin_readouts::LuthierReadout {
                    voices: r.voices,
                    voice_cap: r.voice_cap,
                    budget_used_ns: r.budget_used_ns,
                    budget_ns: r.budget_ns,
                    events_dropped: r.events_dropped,
                    runaway_voices: r.runaway_voices,
                    network_resets: r.network_resets,
                    fdtd_fallbacks: r.fdtd_fallbacks,
                    hard_cuts: r.hard_cuts,
                    key_vel_detached: r.key_vel_detached,
                    key_vel_share: r.key_vel_share,
                }));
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
                for c in output
                    .iter_mut()
                    .skip(base + 2)
                    .take(out_channels.saturating_sub(2))
                {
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
        // `[audio-thread]`: called from the audio callback's Stop reset, or
        // from `TrackHandle::reset_offline`'s helper thread, never the main
        // thread, so thread-check already answers "audio thread".
        unsafe {
            let plugin_ptr = self.core.plugin_ptr;
            ((*plugin_ptr).reset)(plugin_ptr);
        }
        self.pending.clear();
        // A choke event on the next render: `reset` clears state but
        // doesn't guarantee audible silence.
        self.pending_choke = true;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl ClapInstrument {
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }
    pub fn preset_load_supported(&self) -> bool {
        self.core.preset_load_ext.is_some()
    }

    /// The GUI's lock-free view of this instance's Sampler playhead.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    // Audio thread only: the bundled Sampler's `Sync` argument relies on it.
    fn sampler_playhead(&mut self) -> Option<f32> {
        let ext = self.core.sampler_playhead_ext?;
        let mut position = 0.0f32;
        unsafe { ((*ext).get)(self.core.plugin_ptr, &mut position) }.then_some(position)
    }

    #[cfg(test)]
    pub fn inject_param_value_for_test(&mut self, index: usize, value: f32) {
        self.core
            .inject_param_value_for_test(index, value, &self.readouts);
    }

    /// See `ClapEffect::flush_pending_params_offline`.
    pub fn flush_pending_params_offline(&mut self) {
        self.flush_pending_params();
    }

    /// See `flush_pending_param_changes`.
    fn flush_pending_params(&mut self) {
        unsafe {
            flush_pending_param_changes(
                &self.core,
                &self.param_atomics,
                &self.last_sent,
                &mut self.pending_events,
                &self.readouts,
            )
        }
    }

    /// Sets a param by display name — an atomic store, real-time safe.
    /// Used by the sample-clip scheduler on the audio thread for "Start
    /// Offset"; `render` emits params before notes so it applies first.
    pub fn set_param_by_name(&mut self, name: &str, value: f32) -> bool {
        if let Some(idx) = self.param_names.iter().position(|n| n == name) {
            self.param_atomics[idx].set(value);
            true
        } else {
            false
        }
    }

    /// The main-thread half while it is still here: between instantiation
    /// and `TrackHandle::set_instrument`, before the audio thread can see
    /// this instrument (a project load restores its state then).
    pub fn main_thread_mut(&mut self) -> Option<&mut ClapMainThread> {
        self.main_thread.as_deref_mut()
    }

    /// Moves the main-thread half out for `TrackHandle::set_instrument` to
    /// own; `None` on a second call.
    pub fn take_main_thread(&mut self) -> Option<Box<ClapMainThread>> {
        self.main_thread.take()
    }
}

struct SliceIStream<'a> {
    data: &'a [u8],
    pos: usize,
}

unsafe extern "C" fn slice_istream_read(
    stream: *const ClapIStream,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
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

/// Loads `info` as an instrument.
pub fn instantiate_instrument(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
) -> Result<(Box<dyn crate::instrument::Instrument>, Vec<EffectControl>), String> {
    // Eager pool init — see `global_thread_pool`.
    let _ = global_thread_pool();
    unsafe {
        let mut core = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
        )?;
        let plugin_ptr = core.plugin_ptr;
        let plugin = &*plugin_ptr;

        // One main stereo output port; default to stereo if the extension
        // is missing.
        let mut out_channels = 2usize;
        if let Some(ports) =
            query_ext::<ClapPluginAudioPorts>(plugin, plugin_ptr, CLAP_EXT_AUDIO_PORTS)
        {
            let ports = &*ports;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            if (ports.count)(plugin_ptr, false) > 0
                && (ports.get)(plugin_ptr, 0, false, &mut port_info)
            {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_atomics, last_sent, controls) = enumerate_params(&mut core);
        let param_names: Vec<String> = controls.iter().map(|c| c.name.clone()).collect();
        let param_cells: Vec<crate::effects::ParamCell> =
            controls.iter().map(|c| c.cell()).collect();

        // `clap.note-ports`: which port id and dialect to send notes on.
        let (note_port_id, note_dialect) = {
            let mut port_id = 0u32;
            let mut dialect = CLAP_NOTE_DIALECT_CLAP;
            if let Some(ext) =
                query_ext::<ClapPluginNotePorts>(plugin, plugin_ptr, CLAP_EXT_NOTE_PORTS)
            {
                let count = ((*ext).count)(plugin_ptr, true);
                let mut info: ClapNotePortInfo = std::mem::zeroed();
                if count > 0 && ((*ext).get)(plugin_ptr, 0, true, &mut info) {
                    port_id = info.id;
                    // Prefer CLAP dialect when accepted; `preferred_dialect`
                    // is only a preference.
                    dialect = if info.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0 {
                        CLAP_NOTE_DIALECT_CLAP
                    } else {
                        info.preferred_dialect
                    };
                }
            }
            (port_id, dialect)
        };
        let readouts = core.host_data.readouts.clone();
        let core = Arc::new(core);

        let instrument = ClapInstrument {
            main_thread: Some(Box::new(ClapMainThread::new(
                core.clone(),
                param_atomics.clone(),
                last_sent.clone(),
            ))),
            core,
            note_port_id,
            note_dialect,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::with_capacity(param_atomics.len() + EVENT_HEADROOM),
            pending: Vec::with_capacity(EVENT_HEADROOM),
            param_atomics,
            param_cells,
            param_names,
            last_sent,
            pending_choke: false,
            steady_time: 0,
            max_block,
            readouts,
        };

        Ok((
            Box::new(instrument) as Box<dyn crate::instrument::Instrument>,
            controls,
        ))
    }
}

#[cfg(test)]
mod thread_pool_hosting_tests {
    use super::*;

    /// Against a real plugin that uses `clap.thread-pool` (Vital): the
    /// eager, off-audio-thread pool init must not panic or hang, and
    /// output must stay finite. Skips if Vital isn't installed.
    fn find_vital() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument && p.name.to_lowercase().contains("vital"))
    }

    #[test]
    fn a_real_thread_pool_using_plugin_instantiates_and_renders_many_blocks_without_panicking() {
        let Some(info) = find_vital() else {
            eprintln!("skipping: no Vital CLAP instrument found by scan_plugins (install it under ~/.clap or a system CLAP dir to exercise this test)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("Vital should instantiate cleanly");
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        instrument.note_on(60, 100);
        // Enough blocks for `request_exec` to run while a voice sounds.
        for _ in 0..50 {
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            assert!(
                buf.iter().all(|s| s.is_finite()),
                "rendered output while a note is held should never be non-finite"
            );
        }
        instrument.note_off(60);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().all(|s| s.is_finite()),
            "rendered output right after note-off should never be non-finite"
        );
    }

    /// The two halves go in either order, and the plugin is destroyed
    /// only after both: its shutdown may still call a GUI host callback
    /// (Vital did), which once was a use-after-free.
    #[test]
    fn dropping_the_audio_half_before_the_main_thread_half_does_not_crash() {
        let Some(info) = find_vital() else {
            eprintln!("skipping: no Vital CLAP instrument found by scan_plugins (install it under ~/.clap or a system CLAP dir to exercise this test)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("Vital should instantiate cleanly");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("instantiate_instrument returns a real ClapInstrument");
        let gui_state = clap_instrument.take_main_thread();
        assert!(
            gui_state.is_some(),
            "a freshly instantiated CLAP instrument always has a main-thread half to take"
        );
        drop(instrument);
        drop(gui_state);
    }
}

#[cfg(test)]
mod parametric_eq_hosting_tests {
    use super::*;

    /// Hosts the bundled EQ through the real scan/instantiate path; skips
    /// if the plugin binary isn't built.
    fn find_parametric_eq() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Parametric EQ")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return;
        };
        assert!(!info.is_instrument, "a 7-band EQ is an effect, not an instrument — it must not offer to load onto a track's instrument slot");

        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // 7 bands x (Type, Freq, Gain, Q, Slope) + Output Gain.
        assert_eq!(
            controls.len(),
            36,
            "expected 36 total parameters, got {}: {:?}",
            controls.len(),
            controls.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        assert!(
            controls.iter().any(|c| c.name == "Band 1 Freq"),
            "expected a \"Band 1 Freq\" parameter among {:?}",
            controls.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        assert!(controls.iter().any(|c| c.name == "Output Gain"));

        // `ui/parametric_eq_ui.rs` indexes `controls[band*5+slot]` directly,
        // so the order is the real contract.
        for band in 0..7 {
            let expect = |slot: usize, suffix: &str| {
                assert_eq!(
                    controls[band * 5 + slot].name,
                    format!("Band {} {suffix}", band + 1),
                    "controls[{}] (band {}, slot {slot})",
                    band * 5 + slot,
                    band + 1
                )
            };
            expect(0, "Type");
            expect(1, "Freq");
            expect(2, "Gain");
            expect(3, "Q");
            expect(4, "Slope");
        }
        assert_eq!(controls[35].name, "Output Gain");
    }

    /// A fresh instance's template: High Pass / Peaking x4 / High Shelf /
    /// Low Pass.
    #[test]
    fn bands_default_to_the_users_own_starting_template() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return;
        };
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // FILTER_KIND_ORDER: LowPass=1, HighPass=2, BandPass=3, Notch=4,
        // Peaking=5, LowShelf=6, HighShelf=7.
        let expected_type_param_value = [2.0, 5.0, 5.0, 5.0, 5.0, 7.0, 1.0];
        for (band, &expected) in expected_type_param_value.iter().enumerate() {
            let type_control = &controls[band * 5];
            assert_eq!(type_control.name, format!("Band {} Type", band + 1));
            assert_eq!(
                type_control.default(),
                expected,
                "Band {}'s own default Type param value",
                band + 1
            );
            assert_eq!(
                type_control.value.get(),
                expected,
                "Band {}'s own live Type value on a fresh instance",
                band + 1
            );
        }
    }

    #[test]
    fn a_low_shelf_boost_audibly_raises_a_low_frequency_tone() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");

        // Band 1 defaults to a 40Hz High Pass; retarget it to a 1kHz Low
        // Shelf so a 100Hz tone sits in the boosted region.
        if let Some(type_control) = controls.iter().find(|c| c.name == "Band 1 Type") {
            // LowShelf — see FILTER_KIND_ORDER above.
            type_control.value.set(6.0);
        }
        if let Some(freq_control) = controls.iter().find(|c| c.name == "Band 1 Freq") {
            freq_control.value.set(1000.0);
        }
        let gain_control = controls
            .iter()
            .find(|c| c.name == "Band 1 Gain")
            .expect("Band 1 Gain must exist");

        // 4096 frames clears the ~10ms parameter smoothing before measuring.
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
        assert!(
            flat.iter().all(|s| s.is_finite()),
            "expected finite output from a flat (0dB) low shelf, got a NaN/inf sample"
        );
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        let mut boosted = tone(12.0);
        effect.process(&mut boosted, 2, sample_rate);
        assert!(
            boosted.iter().all(|s| s.is_finite()),
            "expected finite output from a +12dB low shelf, got a NaN/inf sample"
        );
        let boosted_peak = boosted.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        assert!(
            boosted_peak > flat_peak * 1.5,
            "expected a +12dB low-shelf boost to audibly raise a 100Hz tone's peak level well above the flat (0dB) case, got flat={flat_peak:.4} boosted={boosted_peak:.4}"
        );
    }

    /// A band above fs/4 makes the plugin run 2x oversampled internally;
    /// the transition and steady state must stay finite and still filter.
    #[test]
    fn a_band_above_fs_over_4_still_filters_correctly_once_oversampling_engages() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slim Parametric EQ not found by scan_plugins (build plugins/slimphonic_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32; // fs/4 = 12kHz
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");

        // Band 7 defaults to a 10kHz Low Pass; a 15kHz High Shelf engages
        // oversampling.
        if let Some(c) = controls.iter().find(|c| c.name == "Band 7 Type") {
            c.value.set(7.0); // HighShelf — see FILTER_KIND_ORDER in the other test above
        }
        if let Some(c) = controls.iter().find(|c| c.name == "Band 7 Freq") {
            c.value.set(15_000.0);
        }
        let gain_control = controls
            .iter()
            .find(|c| c.name == "Band 7 Gain")
            .expect("Band 7 Gain must exist");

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

        // Below threshold: no oversampling yet.
        let mut warm_up = tone(1000.0, 0.0);
        effect.process(&mut warm_up, 2, sample_rate);
        assert!(warm_up.iter().all(|s| s.is_finite()));

        // The engage transition.
        let mut flat = tone(16_000.0, 0.0);
        effect.process(&mut flat, 2, sample_rate);
        assert!(
            flat.iter().all(|s| s.is_finite()),
            "expected finite output right through the oversampling engage transition"
        );
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // Steady-state oversampled path.
        let mut boosted = tone(16_000.0, 12.0);
        effect.process(&mut boosted, 2, sample_rate);
        assert!(
            boosted.iter().all(|s| s.is_finite()),
            "expected finite output from the steady-state oversampled path"
        );
        let boosted_peak = boosted.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        assert!(
            boosted_peak > flat_peak * 1.5,
            "expected a +12dB high-shelf boost above its own corner to audibly raise a 16kHz tone's peak level, got flat={flat_peak:.4} boosted={boosted_peak:.4}"
        );
    }
}

/// Hosts the bundled Gate through the real path; skips if not built.
#[cfg(test)]
mod gate_hosting_tests {
    use super::*;

    fn find_gate() -> Option<ClapPluginInfo> {
        scan_plugins().into_iter().find(|p| p.name == "Slim Gate")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_gate() else {
            eprintln!("skipping: Slim Gate not found by scan_plugins (build plugins/slimphonic_gate first)");
            return;
        };
        assert!(!info.is_instrument, "a gate is an effect, not an instrument — it must not offer to load onto a track's instrument slot");
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let names: Vec<&String> = controls.iter().map(|c| &c.name).collect();
        assert_eq!(
            controls.len(),
            12,
            "expected 12 parameters, got {}: {:?}",
            controls.len(),
            names
        );
        for name in [
            "Threshold",
            "Range",
            "Attack",
            "Hold",
            "Release",
            "Hysteresis",
            "Ratio",
            "Knee",
            "Lookahead",
            "Sidechain HP",
            "Sidechain LP",
            "External Sidechain",
        ] {
            assert!(
                controls.iter().any(|c| c.name == name),
                "expected a {name:?} parameter among {:?}",
                names
            );
        }
    }

    #[test]
    fn gates_a_quiet_signal_and_lets_a_loud_one_through() {
        let Some(info) = find_gate() else {
            eprintln!("skipping: Slim Gate not found by scan_plugins (build plugins/slimphonic_gate first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -30.0);
        set("Attack", 0.1);
        set("Release", 10.0);
        set("Hold", 0.0);
        set("Hysteresis", 0.0);
        set("Range", 80.0);

        // A loud (well above threshold) tone should pass through close
        // to unchanged once the envelope has settled open.
        let mut block = vec![0.0f32; 512 * 2];
        let mut loud_out = 0.0f32;
        for _ in 0..50 {
            block.fill(0.8);
            effect.process(&mut block, 2, sample_rate);
            loud_out = block[0];
        }
        assert!(loud_out > 0.6, "expected a loud signal well above threshold to pass through mostly unattenuated once settled, got {loud_out}");

        // A quiet (well below threshold) signal should be gated down
        // toward silence once the envelope settles closed.
        let mut quiet_out = 0.0f32;
        for _ in 0..400 {
            block.fill(0.001);
            effect.process(&mut block, 2, sample_rate);
            quiet_out = block[0];
        }
        assert!(quiet_out.abs() < 0.0005, "expected a quiet signal well below threshold to be gated down close to silence once settled, got {quiet_out}");

        // The meter must report the settled gate's real reduction.
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a hosted CLAP effect must downcast back to ClapEffect");
        let gain_reduction_db = clap_effect
            .readouts()
            .gain_reduction_db()
            .expect("Slim Gate must implement com.slimphonic.dynamics.meter");
        assert!(gain_reduction_db < -20.0, "expected the meter to report substantial gain reduction once the gate settled closed, got {gain_reduction_db}");
    }

    /// The gate must follow the sidechain port, not the main buffer:
    /// quiet main + loud sidechain opens it, loud main + quiet sidechain
    /// closes it.
    #[test]
    fn external_sidechain_drives_gating_off_the_second_port_not_the_main_one() {
        let Some(info) = find_gate() else {
            eprintln!("skipping: Slim Gate not found by scan_plugins (build plugins/slimphonic_gate first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slim Gate declares a second input port — the host must see it"
        );
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -30.0);
        set("Attack", 0.1);
        set("Release", 10.0);
        set("Hold", 0.0);
        set("Hysteresis", 0.0);
        set("Range", 80.0);
        set("External Sidechain", 1.0);

        let mut main = vec![0.0f32; 512 * 2];
        let mut sidechain = vec![0.0f32; 512 * 2];

        // Quiet main, loud sidechain: the detector reads the sidechain,
        // so the gate should open and pass the quiet main through
        // close to unattenuated once it settles.
        let mut quiet_main_out = 0.0f32;
        for _ in 0..50 {
            main.fill(0.05);
            sidechain.fill(0.8);
            effect.process_with_sidechain(&mut main, Some(&sidechain), 2, sample_rate);
            quiet_main_out = main[0];
        }
        assert!(quiet_main_out.abs() > 0.03, "expected a loud sidechain to open the gate even though main is quiet, got {quiet_main_out}");

        // Loud main, quiet sidechain: must close.
        let mut loud_main_out = 0.0f32;
        for _ in 0..400 {
            main.fill(0.8);
            sidechain.fill(0.001);
            effect.process_with_sidechain(&mut main, Some(&sidechain), 2, sample_rate);
            loud_main_out = main[0];
        }
        assert!(loud_main_out.abs() < 0.1, "expected a quiet sidechain to close the gate even though main is loud, got {loud_main_out}");
    }
}

/// Hosts the bundled Compressor through the real path.
#[cfg(test)]
mod compressor_hosting_tests {
    use super::*;

    fn find_compressor() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Compressor")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_compressor() else {
            eprintln!("skipping: Slim Compressor not found by scan_plugins (build plugins/slimphonic_compressor first)");
            return;
        };
        assert!(!info.is_instrument);
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let names: Vec<&String> = controls.iter().map(|c| &c.name).collect();
        assert_eq!(
            controls.len(),
            13,
            "expected 13 parameters, got {}: {:?}",
            controls.len(),
            names
        );
        for name in [
            "Threshold",
            "Ratio",
            "Knee",
            "Attack",
            "Release",
            "Auto Release",
            "Makeup Gain",
            "Auto Makeup",
            "Mix",
            "Sidechain HP",
            "Sidechain LP",
            "External Sidechain",
            "Stereo Link",
        ] {
            assert!(
                controls.iter().any(|c| c.name == name),
                "expected a {name:?} parameter among {:?}",
                names
            );
        }
    }

    #[test]
    fn compresses_a_loud_signal_toward_the_threshold() {
        let Some(info) = find_compressor() else {
            eprintln!("skipping: Slim Compressor not found by scan_plugins (build plugins/slimphonic_compressor first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -20.0);
        set("Ratio", 4.0);
        set("Knee", 0.0);
        set("Attack", 0.1);
        set("Release", 5.0);
        set("Mix", 100.0);
        set("Makeup Gain", 0.0);

        // 0dBFS at 4:1 over a -20dB threshold: about 15dB of reduction
        // once settled.
        let mut block = vec![0.0f32; 512 * 2];
        let mut out = 0.0f32;
        for _ in 0..100 {
            block.fill(0.9);
            effect.process(&mut block, 2, sample_rate);
            out = block[0];
        }
        assert!(
            out < 0.9 * 0.9,
            "expected real gain reduction on a loud, well-above-threshold signal, in=0.9 out={out}"
        );
        assert!(
            out > 0.9 * 0.1,
            "expected the compressor not to over-attenuate at a modest 4:1 ratio, in=0.9 out={out}"
        );
    }

    #[test]
    fn mix_zero_leaves_the_signal_completely_dry() {
        let Some(info) = find_compressor() else {
            eprintln!("skipping: Slim Compressor not found by scan_plugins (build plugins/slimphonic_compressor first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -40.0);
        set("Ratio", 20.0);
        set("Mix", 0.0);

        let mut block = vec![0.0f32; 512 * 2];
        block.fill(0.9);
        effect.process(&mut block, 2, sample_rate);
        assert!(
            (block[0] - 0.9).abs() < 1e-4,
            "Mix=0 should leave the signal bit-for-bit dry, got {}",
            block[0]
        );
    }
}

/// Hosts the bundled Limiter through the real path.
#[cfg(test)]
mod limiter_hosting_tests {
    use super::*;

    fn find_limiter() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Limiter")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_limiter() else {
            eprintln!("skipping: Slim Limiter not found by scan_plugins (build plugins/slimphonic_limiter first)");
            return;
        };
        assert!(!info.is_instrument);
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let names: Vec<&String> = controls.iter().map(|c| &c.name).collect();
        assert_eq!(
            controls.len(),
            10,
            "expected 10 parameters, got {}: {:?}",
            controls.len(),
            names
        );
        for name in [
            "Ceiling",
            "Release",
            "Auto Release",
            "Lookahead",
            "True Peak",
            "Stereo Link",
            "Knee",
            "Delta Monitor",
            "Dither",
            "Dither Bit Depth",
        ] {
            assert!(
                controls.iter().any(|c| c.name == name),
                "expected a {name:?} parameter among {:?}",
                names
            );
        }
    }

    #[test]
    fn never_lets_a_hot_signal_exceed_the_ceiling_once_settled() {
        let Some(info) = find_limiter() else {
            eprintln!("skipping: Slim Limiter not found by scan_plugins (build plugins/slimphonic_limiter first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Ceiling", -1.0);
        set("Release", 5.0);
        set("Lookahead", 0.0);
        set("True Peak", 0.0);
        set("Knee", 0.0);
        set("Delta Monitor", 0.0);
        set("Dither", 0.0);

        let ceiling_linear = 10f32.powf(-1.0 / 20.0);
        let mut block = vec![0.0f32; 512 * 2];
        // Only the settled last block matters; the first block's attack
        // transient may exceed the ceiling.
        let mut settled_peak = 0.0f32;
        for _ in 0..50 {
            block.fill(1.5); // well above 0dBFS
            effect.process(&mut block, 2, sample_rate);
            settled_peak = block.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
        }
        assert!(settled_peak <= ceiling_linear * 1.05, "expected the limiter to keep a hot signal at/under its own ceiling once settled, ceiling={ceiling_linear} got {settled_peak}");
    }

    #[test]
    fn delta_monitor_reports_only_the_removed_signal() {
        let Some(info) = find_limiter() else {
            eprintln!("skipping: Slim Limiter not found by scan_plugins (build plugins/slimphonic_limiter first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Ceiling", -6.0);
        set("Release", 5.0);
        set("Lookahead", 0.0);
        set("True Peak", 0.0);
        set("Delta Monitor", 1.0);
        set("Dither", 0.0);

        let mut block = vec![0.0f32; 512 * 2];
        let mut last_delta = 0.0f32;
        for _ in 0..50 {
            block.fill(0.9);
            effect.process(&mut block, 2, sample_rate);
            last_delta = block[0];
        }
        assert!(last_delta.abs() > 0.01, "expected a meaningfully reduced signal's delta to be clearly nonzero once settled, got {last_delta}");
    }
}

#[cfg(test)]
mod drumkit_hosting_tests {
    use super::*;

    fn find_drum_kit() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Drum Kit")
    }

    fn temp_wav(name: &str, sample_rate: u32, frames: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_drumkit_test_{name}_{}.wav",
            std::process::id()
        ));
        // A constant tone, so "stopped" is distinguishable from "finished".
        let interleaved: Vec<f32> = (0..frames * 2)
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
            .collect();
        crate::audio::write_wav_stereo_f32(&path, sample_rate, &interleaved)
            .expect("write_wav_stereo_f32 failed");
        path
    }

    #[test]
    fn discovers_and_hosts_the_real_drum_kit() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        assert!(
            info.is_instrument,
            "a drum kit is an instrument — it must offer to load onto a track's instrument slot"
        );

        let (_instrument, controls) = instantiate_instrument(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // 16 pads x (Volume, Pan, Tune, Choke Group, Note-Off Stops Sample) + Glue + Warmth.
        assert_eq!(
            controls.len(),
            82,
            "expected 82 total parameters, got {}: {:?}",
            controls.len(),
            controls.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        assert!(controls.iter().any(|c| c.name == "Pad 1 Volume"));
        assert!(controls.iter().any(|c| c.name == "Pad 16 Choke Group"));
        assert!(controls.iter().any(|c| c.name == "Glue"));
        assert!(controls.iter().any(|c| c.name == "Warmth"));
    }

    #[test]
    fn note_names_default_to_plain_pad_labels() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        let names = clap_instrument.main_thread_mut().unwrap().note_names();
        assert_eq!(names.len(), 16);
        assert_eq!(names[0].name, "Pad 1");
        assert_eq!(
            names[0].key, 36,
            "pad 1 should trigger on MIDI note 36 (this app's own MPC-style low-note convention)"
        );
        assert_eq!(names[15].key, 51);
    }

    #[test]
    fn loading_a_sample_updates_that_pads_own_note_name() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");

        let wav = temp_wav("note_name", 48_000, 4800);
        let expected_stem = wav.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(
            clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(2, &wav.display().to_string()),
            "load_drum_pad should succeed for a real WAV file"
        );
        let names = clap_instrument.main_thread_mut().unwrap().note_names();
        assert_eq!(names[2].name, expected_stem, "pad 3's own note name should reflect the loaded sample's own file stem, not stay \"Pad 3\"");

        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn a_choke_group_actually_stops_the_other_pad_not_just_a_graceful_fade() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");

        // A long, sustained, always-audible tone on pad 1 only — pad 2
        // stays empty. Both pads share choke group 1.
        let wav = temp_wav("choke", 48_000, 48_000);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(0, &wav.display().to_string()));
        }
        controls
            .iter()
            .find(|c| c.name == "Pad 1 Choke Group")
            .expect("Pad 1 Choke Group control")
            .value
            .set(1.0);
        controls
            .iter()
            .find(|c| c.name == "Pad 2 Choke Group")
            .expect("Pad 2 Choke Group control")
            .value
            .set(1.0);

        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        instrument.note_on(36, 100); // pad 1
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().any(|&s| s.abs() > 1e-6),
            "pad 1's own sustained tone should be audible right after triggering it"
        );

        instrument.note_on(37, 100); // pad 2 — empty, but shares pad 1's own choke group
        let mut buf2 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf2, 2, 48_000, 1.0, 1.0, &transport);
        assert!(buf2.iter().all(|&s| s == 0.0), "triggering pad 2 should choke pad 1's own still-sustaining voice immediately, not let it ring out — got {:?}", &buf2[..8]);

        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn note_off_stops_a_pad_only_when_its_own_setting_is_on() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let wav = temp_wav("note_off", 48_000, 48_000);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(0, &wav.display().to_string()));
        }
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        // Default (off): note-off is a no-op, the pad is a one-shot.
        instrument.note_on(36, 100);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().any(|&s| s.abs() > 1e-6),
            "pad 1 should be audible right after triggering it"
        );
        instrument.note_off(36);
        let mut buf2 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf2, 2, 48_000, 1.0, 1.0, &transport);
        assert!(buf2.iter().any(|&s| s.abs() > 1e-6), "with \"Note-Off Stops Sample\" off (the default), note-off must NOT stop the pad — it's a one-shot");

        // Turn the setting on, then confirm note-off now stops it.
        controls
            .iter()
            .find(|c| c.name == "Pad 1 Note-Off Stops Sample")
            .expect("Pad 1 Note-Off Stops Sample control")
            .value
            .set(1.0);
        instrument.note_on(36, 100);
        let mut buf3 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf3, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf3.iter().any(|&s| s.abs() > 1e-6),
            "pad 1 should be audible again after re-triggering it"
        );
        instrument.note_off(36);
        let mut buf4 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf4, 2, 48_000, 1.0, 1.0, &transport);
        assert!(buf4.iter().all(|&s| s == 0.0), "with \"Note-Off Stops Sample\" on, note-off should choke the pad immediately — got {:?}", &buf4[..8]);

        std::fs::remove_file(&wav).ok();
    }

    /// Velocity must scale loudness (it was once read off the event and
    /// dropped).
    #[test]
    fn velocity_actually_scales_pad_loudness() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let wav = temp_wav("velocity", 48_000, 48_000);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        // A fresh instance per velocity: pads are one-shot, so two triggers
        // on one instance would sum.
        let peak_at_velocity = |velocity: u8| -> f32 {
            let (mut instrument, _controls) =
                instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(0, &wav.display().to_string()));
            instrument.note_on(36, velocity);
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            buf.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
        };

        let loud_peak = peak_at_velocity(127);
        let quiet_peak = peak_at_velocity(20);

        assert!(
            loud_peak > 0.3,
            "expected a velocity-127 hit to be clearly audible, got peak {loud_peak}"
        );
        assert!(quiet_peak < loud_peak * 0.5, "expected a soft (velocity 20) hit to be measurably quieter than a hard (velocity 127) one, got quiet={quiet_peak} loud={loud_peak}");

        std::fs::remove_file(&wav).ok();
    }

    /// `note_on_at`'s offset must reach the plugin as the event's own
    /// `time`: frames before it stay silent, frames after it sound.
    #[test]
    fn a_note_on_with_a_sample_offset_starts_sounding_at_that_offset() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let wav = temp_wav("offset", 48_000, 48_000);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        assert!(clap_instrument
            .main_thread_mut()
            .unwrap()
            .load_drum_pad(0, &wav.display().to_string()));
        instrument.note_on_at(36, 127, 200);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        let before = buf[..200 * 2].iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let after = buf[200 * 2..].iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(
            before == 0.0,
            "nothing should sound before the offset, got peak {before}"
        );
        assert!(
            after > 0.1,
            "the pad should sound from the offset on, got peak {after}"
        );
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn glue_and_warmth_never_produce_non_finite_output() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slim Drum Kit not found by scan_plugins (build plugins/slimphonic_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let wav = temp_wav("glue_warmth", 48_000, 4800);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(0, &wav.display().to_string()));
        }
        controls
            .iter()
            .find(|c| c.name == "Glue")
            .unwrap()
            .value
            .set(100.0);
        controls
            .iter()
            .find(|c| c.name == "Warmth")
            .unwrap()
            .value
            .set(100.0);

        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        instrument.note_on(36, 127);
        for _ in 0..10 {
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            assert!(
                buf.iter().all(|s| s.is_finite()),
                "Glue+Warmth at 100% should never produce non-finite output"
            );
        }

        std::fs::remove_file(&wav).ok();
    }
}

/// Hosts the bundled Wummsgeber through the real path.
#[cfg(test)]
mod wummsgeber_hosting_tests {
    use super::*;

    fn find_wummsgeber() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Wummsgeber")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slim Wummsgeber not found by scan_plugins (build plugins/slimphonic_wummsgeber first)");
            return;
        };
        assert!(
            !info.is_instrument,
            "Wummsgeber is an effect, not an instrument"
        );
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let names: Vec<&String> = controls.iter().map(|c| &c.name).collect();
        assert_eq!(
            controls.len(),
            11,
            "expected 11 parameters, got {}: {:?}",
            controls.len(),
            names
        );
        for name in [
            "Rate",
            "Depth",
            "Attack",
            "Hold",
            "Release",
            "Curve",
            "Output Gain",
            "Trigger Mode",
            "Sensitivity",
            "Smooth",
            "Retrigger Guard",
        ] {
            assert!(
                controls.iter().any(|c| c.name == name),
                "expected a {name:?} parameter among {:?}",
                names
            );
        }
    }

    /// The ducking envelope must follow song position: Rate index 2 (one
    /// beat per cycle), Curve 0 (linear release).
    #[test]
    fn envelope_follows_song_position_and_repeats_every_cycle() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slim Wummsgeber not found by scan_plugins (build plugins/slimphonic_wummsgeber first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Rate", 2.0); // 1/4 note -> 1 beat per cycle
        set("Depth", -12.0);
        set("Attack", 2.0);
        set("Hold", 0.0);
        set("Release", 70.0);
        set("Curve", 0.0);
        set("Output Gain", 0.0);

        // Frame 350 (~7ms): past the plugin's ~1ms gain smoother, still
        // inside the attack plateau.
        let gain_at = |effect: &mut Box<dyn Effect>, song_pos_beats: f64| -> f32 {
            let transport = crate::instrument::TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                song_pos_beats,
            };
            effect.set_transport(&transport, 0);
            let mut block = vec![1.0f32; 512 * 2]; // constant, loud input — output IS the applied gain
            effect.process(&mut block, 2, sample_rate);
            block[350 * 2]
        };

        // Cycle start (the trigger moment): full -12dB reduction.
        let at_start = gain_at(&mut effect, 0.0);
        let expected_full = 10f32.powf(-12.0 / 20.0);
        assert!((at_start - expected_full).abs() < 0.02, "expected full -12dB reduction at the cycle's own start, got {at_start} (expected ~{expected_full})");

        // Midpoint of the linear release: partway back to unity.
        let at_mid = gain_at(&mut effect, 0.5);
        assert!(at_mid > at_start + 0.1 && at_mid < 0.9, "expected the midpoint to have recovered partway toward unity, got {at_mid} (was {at_start} at the start)");

        // Past the release window (0.72 of the cycle): fully recovered.
        let at_recovered = gain_at(&mut effect, 0.9);
        assert!(
            (at_recovered - 1.0).abs() < 0.02,
            "expected full recovery well before the cycle wraps, got {at_recovered}"
        );

        // One cycle later: full reduction again — a repeating envelope.
        let at_next_cycle = gain_at(&mut effect, 1.0);
        assert!((at_next_cycle - expected_full).abs() < 0.02, "expected the envelope to repeat every cycle, got {at_next_cycle} (expected ~{expected_full})");

        // The envelope-phase readout the panel's cycle view follows: the
        // last block started at beat 1.0, so a one-beat cycle (24,000
        // samples at 120 bpm) is one 512-frame block past its start.
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a hosted CLAP effect must downcast back to ClapEffect");
        let (phase, cycle_samples) = clap_effect
            .readouts()
            .envelope_phase()
            .expect("Slim Wummsgeber must implement com.slimphonic.envelope.phase");
        assert!(
            (cycle_samples - 24_000.0).abs() < 1.0,
            "cycle length {cycle_samples}"
        );
        let block_beats = 512.0 / sample_rate as f32 * 2.0;
        assert!(
            (phase - block_beats).abs() < 1e-3,
            "phase {phase}, expected ~{block_beats}"
        );
    }

    /// Audio trigger mode must follow the sidechain input, not song
    /// position (set to an arbitrary non-zero value to catch a regression).
    #[test]
    fn audio_trigger_mode_ducks_off_the_sidechain_input_not_song_position() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slim Wummsgeber not found by scan_plugins (build plugins/slimphonic_wummsgeber first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slim Wummsgeber declares a second input port — the host must see it"
        );
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Trigger Mode", 1.0); // Audio
        set("Rate", 2.0);
        set("Depth", -12.0);
        set("Attack", 2.0);
        set("Hold", 0.0);
        set("Release", 70.0);
        set("Curve", 0.0);
        set("Output Gain", 0.0);
        set("Sensitivity", -20.0);
        set("Smooth", 1.0);
        set("Retrigger Guard", 10.0);

        // Arbitrary, deliberately non-zero and never varied — Audio
        // mode must ignore this entirely.
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 37.5,
        };
        effect.set_transport(&transport, 0);

        let frame_count = 64;
        let quiet_sidechain = vec![0.0f32; frame_count * 2];
        let loud_sidechain = vec![0.9f32; frame_count * 2];

        // No transient yet: unity gain.
        let mut main = vec![0.6f32; frame_count * 2];
        effect.process_with_sidechain(&mut main, Some(&quiet_sidechain), 2, sample_rate);
        assert!(
            (main[0] - 0.6).abs() < 0.02,
            "expected unity gain before any sidechain transient, got {}",
            main[0]
        );

        // Feed a loud sidechain burst until the detector fires and the
        // duck actually kicks in on the main signal.
        let mut ducked = false;
        for _ in 0..200 {
            main.fill(0.6);
            effect.process_with_sidechain(&mut main, Some(&loud_sidechain), 2, sample_rate);
            if main[0] < 0.6 * 0.9 {
                ducked = true;
                break;
            }
        }
        assert!(
            ducked,
            "expected a loud sidechain burst to eventually trigger and duck the main signal"
        );
    }
}

/// Hosts the bundled Saturation through the real path.
#[cfg(test)]
mod saturation_hosting_tests {
    use super::*;

    fn find_saturation() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Saturation")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slim Saturation not found by scan_plugins (build plugins/slimphonic_saturation first)");
            return;
        };
        assert!(
            !info.is_instrument,
            "Saturation is an effect, not an instrument"
        );
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let names: Vec<&String> = controls.iter().map(|c| &c.name).collect();
        assert_eq!(
            controls.len(),
            22,
            "expected 22 parameters, got {}: {:?}",
            controls.len(),
            names
        );
        for name in [
            "Character",
            "Drive",
            "Tone",
            "Mix",
            "Output",
            "Auto-Gain",
            "Punish",
            "Oversampling",
            "Custom Curve",
            "Curve Tension",
        ] {
            assert!(
                controls.iter().any(|c| c.name == name),
                "expected a {name:?} parameter among {:?}",
                names
            );
        }
        for point in 1..=6 {
            let value_name = format!("Curve Point {point} Value");
            let kind_name = format!("Curve Point {point} Kind");
            assert!(
                controls.iter().any(|c| c.name == value_name),
                "expected a {value_name:?} parameter among {:?}",
                names
            );
            assert!(
                controls.iter().any(|c| c.name == kind_name),
                "expected a {kind_name:?} parameter among {:?}",
                names
            );
        }
    }

    /// High Drive on Digital Clip must change the signal and stay finite.
    #[test]
    fn hosted_plugin_processes_audio_without_producing_non_finite_output() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slim Saturation not found by scan_plugins (build plugins/slimphonic_saturation first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Character", 4.0); // Digital Clip
        set("Drive", 20.0);
        set("Mix", 100.0);

        let mut block: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let original = block.clone();
        effect.process(&mut block, 2, sample_rate);
        assert!(
            block.iter().all(|s| s.is_finite()),
            "hosted plugin produced non-finite output"
        );
        let changed = block
            .iter()
            .zip(original.iter())
            .any(|(a, b)| (a - b).abs() > 1e-4);
        assert!(
            changed,
            "expected high-drive Digital Clip at 100% mix to audibly change the signal"
        );
    }

    /// `clap.latency` end to end: Off reports zero, Heavy nonzero.
    #[test]
    fn hosted_plugin_reports_latency_through_the_real_host_path() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slim Saturation not found by scan_plugins (build plugins/slimphonic_saturation first)");
            return;
        };
        let sample_rate = 48_000u32;

        let latency_for = |oversampling_value: f32| -> u32 {
            let (mut effect, controls) = instantiate(&info, sample_rate, 512)
                .expect("hosting our own plugin through our own host must succeed");
            controls
                .iter()
                .find(|c| c.name == "Oversampling")
                .unwrap()
                .value
                .set(oversampling_value);
            let mut dummy = vec![0.0f32; 256];
            effect.process(&mut dummy, 2, sample_rate);
            let clap_effect = effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .expect("Saturation is a real ClapEffect");
            crate::plugin_gui::NativeGui::query_latency(
                clap_effect
                    .main_thread_mut()
                    .expect("not taken in this test"),
            )
        };

        assert_eq!(
            latency_for(0.0),
            0,
            "Oversampling Off should report zero latency"
        );
        assert!(
            latency_for(2.0) > 0,
            "Oversampling Heavy should report nonzero latency"
        );
    }
}

#[cfg(test)]
mod plugin_param_drift_tests {
    use super::*;

    fn eq_effect() -> Option<(Box<dyn Effect>, Vec<EffectControl>)> {
        let info = scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Parametric EQ")?;
        Some(instantiate(&info, 48_000, 512).expect("hosting the bundled EQ"))
    }

    fn as_clap(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
    }

    #[test]
    fn a_plugin_side_change_is_adopted_once_and_survives_the_next_block() {
        let Some((mut effect, controls)) = eq_effect() else {
            eprintln!("skipping: Slim Parametric EQ not found");
            return;
        };
        let clap = as_clap(&mut effect);
        let before = controls[1].value.get();
        let target = if before > 1000.0 { 440.0 } else { 2000.0 };
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None,
            "nothing changed yet"
        );

        clap.inject_param_value_for_test(1, target);
        let live = clap
            .main_thread_mut()
            .unwrap()
            .live_param_value(1)
            .expect("get_value");
        assert!(
            (live - target).abs() < 1.0,
            "plugin should hold {target}, reads {live}"
        );
        let adopted = clap
            .main_thread_mut()
            .unwrap()
            .adopt_plugin_param_value(1, 0.1, &controls[1])
            .expect("the change should be adopted");
        assert!((adopted - target).abs() < 1.0);
        assert!(
            (controls[1].value.get() - target).abs() < 1.0,
            "the shared control follows"
        );
        assert!(
            controls[1].is_automation_overridden(),
            "latched, like a knob edit"
        );
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None,
            "adopted only once"
        );

        let mut block = vec![0.0f32; 512 * 2];
        effect.process(&mut block, 2, 48_000);
        let clap = as_clap(&mut effect);
        let after = clap.main_thread_mut().unwrap().live_param_value(1).unwrap();
        assert!(
            (after - target).abs() < 1.0,
            "the next block must not send the old value back, plugin now reads {after}"
        );
    }

    #[test]
    fn a_pending_host_write_blocks_adoption() {
        let Some((mut effect, controls)) = eq_effect() else {
            return;
        };
        let clap = as_clap(&mut effect);
        clap.inject_param_value_for_test(1, 2000.0);
        controls[1].value.set(3000.0);
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None
        );
        assert_eq!(controls[1].value.get(), 3000.0);
        assert!(
            !controls[1].is_automation_overridden(),
            "a declined adoption takes its latch back"
        );
    }

    #[test]
    fn a_param_event_the_plugin_pushes_marks_the_instance_dirty() {
        let readouts = Arc::new(crate::plugin_readouts::PluginReadouts::default());
        let list = ClapOutputEvents {
            ctx: Arc::as_ptr(&readouts) as *mut c_void,
            try_push: out_events_try_push,
        };
        let mut event = ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: 0,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 0.5,
        };
        assert!(unsafe { out_events_try_push(&list, &event.header) });
        assert!(readouts.take_params_dirty());

        event.header.event_type = CLAP_EVENT_NOTE_END;
        assert!(unsafe { out_events_try_push(&list, &event.header) });
        assert!(!readouts.take_params_dirty(), "only parameter events count");

        let null_ctx = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: out_events_try_push,
        };
        event.header.event_type = CLAP_EVENT_PARAM_VALUE;
        assert!(unsafe { out_events_try_push(&null_ctx, &event.header) });
    }
}

#[cfg(test)]
mod request_callback_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    /// What the fake plugin's `on_main_thread` saw.
    #[derive(Default)]
    struct Calls {
        count: AtomicUsize,
        threads: Mutex<Vec<std::thread::ThreadId>>,
    }

    unsafe extern "C" fn fake_on_main_thread(plugin: *const ClapPlugin) {
        let calls = &*((*plugin).plugin_data as *const Calls);
        calls.count.fetch_add(1, Ordering::Relaxed);
        calls
            .threads
            .lock_ignore_poison()
            .push(std::thread::current().id());
    }
    unsafe extern "C" fn fake_bool(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn fake_void(_: *const ClapPlugin) {}
    unsafe extern "C" fn fake_activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn fake_process(_: *const ClapPlugin, _: *const ClapProcess) -> i32 {
        CLAP_PROCESS_CONTINUE
    }
    unsafe extern "C" fn fake_extension(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    /// `request_callback`, `latency_changed` and `request_restart` come from
    /// `process()`, i.e. the audio thread: each only stores a flag, with no
    /// allocation or free. They take no lock by construction: `ClapHostData`
    /// holds no `egui::Context` (whose `request_repaint` locks and
    /// allocates), and the callbacks touch only atomics.
    #[test]
    fn audio_thread_host_callbacks_only_set_flags() {
        let host_data = ClapHostData::new(std::ptr::null_mut());
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &host_data as *const ClapHostData as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        };
        let latency = unsafe {
            &*(clap_host_get_extension(&host, c"clap.latency".as_ptr()) as *const ClapHostLatency)
        };
        let counts = || {
            (
                crate::alloc_tracking::thread_alloc_count(),
                crate::alloc_tracking::thread_dealloc_count(),
            )
        };
        let before = counts();
        unsafe {
            (host.request_callback)(&host);
            (latency.changed)(&host);
        }
        assert_eq!(counts(), before, "no allocation or free");
        assert!(host_data.readouts.main_thread_callback_pending());
        assert!(host_data.latency_dirty.swap(false, Ordering::Relaxed));

        let before = counts();
        unsafe { (host.request_restart)(&host) };
        assert_eq!(counts(), before, "no allocation or free");
        assert!(
            host_data.latency_dirty.load(Ordering::Relaxed),
            "a restart request marks the latency for re-query"
        );
    }

    /// A plugin that asks for a callback (from another thread, as a real one
    /// may from `process`) gets `on_main_thread` exactly once per request,
    /// on the thread that services it.
    #[test]
    fn each_request_gets_exactly_one_on_main_thread_call() {
        let calls = Calls::default();
        let plugin = ClapPlugin {
            desc: std::ptr::null(),
            plugin_data: &calls as *const Calls as *mut c_void,
            init: fake_bool,
            destroy: fake_void,
            activate: fake_activate,
            deactivate: fake_void,
            start_processing: fake_bool,
            stop_processing: fake_void,
            reset: fake_void,
            process: fake_process,
            get_extension: fake_extension,
            on_main_thread: fake_on_main_thread,
        };
        let host_data = ClapHostData::new(std::ptr::null_mut());
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &host_data as *const ClapHostData as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        };
        struct HostPtr(*const ClapHost);
        unsafe impl Send for HostPtr {}
        let request_from_another_thread = |host: HostPtr| {
            std::thread::spawn(move || {
                let host = host;
                unsafe { ((*host.0).request_callback)(host.0) }
            })
            .join()
            .unwrap()
        };
        let service =
            || unsafe { run_requested_main_thread_callback(&host_data.readouts, &plugin) };

        assert!(!service(), "nothing requested yet");
        request_from_another_thread(HostPtr(&host));
        request_from_another_thread(HostPtr(&host));
        assert!(
            service(),
            "two requests before servicing fold into one call"
        );
        assert!(!service());
        assert_eq!(calls.count.load(Ordering::Relaxed), 1);

        request_from_another_thread(HostPtr(&host));
        assert!(service());
        assert_eq!(calls.count.load(Ordering::Relaxed), 2);
        let me = std::thread::current().id();
        assert!(calls.threads.lock_ignore_poison().iter().all(|t| *t == me));
    }
}

#[cfg(test)]
mod gui_host_callback_tests {
    use super::*;

    /// `request_resize` and `closed` are `[thread-safe]`: called from
    /// another thread, they land in the atomics the main thread takes.
    #[test]
    fn thread_safe_gui_callbacks_reach_the_main_thread() {
        let host_data = ClapHostData::new(std::ptr::null_mut());
        struct DataPtr(*const ClapHostData);
        unsafe impl Send for DataPtr {}
        let ptr = DataPtr(&host_data);
        std::thread::spawn(move || {
            let ptr = ptr;
            let host = ClapHost {
                clap_version: CLAP_VERSION,
                host_data: ptr.0 as *mut c_void,
                name: std::ptr::null(),
                vendor: std::ptr::null(),
                url: std::ptr::null(),
                version: std::ptr::null(),
                get_extension: clap_host_get_extension,
                request_restart: host_request_restart,
                request_process: clap_host_noop,
                request_callback: host_request_callback,
            };
            unsafe {
                (HOST_GUI.request_resize)(&host, 640, 480);
                (HOST_GUI.request_resize)(&host, 800, 600);
                (HOST_GUI.closed)(&host, false);
            }
        })
        .join()
        .unwrap();

        let take_resize = || {
            unpack_size(
                host_data
                    .pending_resize
                    .swap(NO_PENDING_RESIZE, Ordering::AcqRel),
            )
        };
        assert_eq!(take_resize(), Some((800, 600)), "the latest request wins");
        assert_eq!(take_resize(), None, "taken once");
        assert!(host_data.gui_closed.swap(false, Ordering::AcqRel));
    }

    #[test]
    fn packed_sizes_round_trip() {
        for (w, h) in [(0, 0), (1, u32::MAX), (u32::MAX, 0), (1920, 1080)] {
            assert_eq!(unpack_size(pack_size(w, h)), Some((w, h)));
        }
        assert_eq!(unpack_size(NO_PENDING_RESIZE), None);
    }
}

#[cfg(test)]
mod save_flush_tests {
    use super::*;
    use crate::effects::{EffectChain, EffectSlot, EffectSource};
    use std::sync::atomic::AtomicBool;

    fn gate() -> ClapPluginInfo {
        let file =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_gate/gate.clap");
        plugins_in_file(&file)
            .into_iter()
            .next()
            .expect("the bundled Gate")
    }

    /// A Gate slot, as `EffectSlot::new` builds one for the app, and the
    /// index of its Threshold param.
    fn gate_slot() -> (Arc<EffectSlot>, usize) {
        let info = gate();
        let (effect, controls) = instantiate(&info, 48_000, 256).expect("Gate loads");
        let threshold = controls
            .iter()
            .position(|c| c.name == "Threshold")
            .expect("a Threshold param");
        let source = EffectSource::Clap {
            path: info.path.clone(),
            plugin_id: info.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Gate".into(), source, controls, effect, None);
        (slot, threshold)
    }

    /// Threshold as a fresh Gate reads it back from `state`.
    fn threshold_in(state: &[u8], threshold: usize) -> f32 {
        let (mut effect, _) = instantiate(&gate(), 48_000, 256).expect("Gate loads");
        let clap = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect");
        let main = clap.main_thread_mut().expect("not taken in this test");
        assert!(main.load_state(state), "state loads");
        main.live_param_value(threshold).expect("Threshold reads")
    }

    /// Sets Threshold on the host side and saves right away, with a
    /// callback thread rendering the chain (`bypassed` or not) or with no
    /// callback at all; returns what the saved state holds.
    fn save_right_after_a_change(callback: Option<bool>) -> (f32, f32) {
        let (slot, threshold) = gate_slot();
        let control = &slot.controls[threshold];
        let wanted = control.min() + (control.max() - control.min()) * 0.25;
        assert!((control.value.get() - wanted).abs() > 1e-3, "a real change");
        let Some(bypassed) = callback else {
            control.value.set(wanted);
            let state = slot.save_clap_state(None).expect("Gate has clap.state");
            return (threshold_in(&state, threshold), wanted);
        };
        slot.bypassed.store(bypassed, Ordering::Relaxed);
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let heartbeat = AtomicU64::new(0);
        let stop = AtomicBool::new(false);
        let state = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut buffer = vec![0.0f32; 256 * 2];
                let mut scratch = Vec::new();
                let transport = crate::instrument::TransportInfo {
                    tempo_bpm: 120.0,
                    time_sig_num: 4,
                    time_sig_den: 4,
                    playing: false,
                    song_pos_beats: 0.0,
                };
                while !stop.load(Ordering::Relaxed) {
                    chain.process(
                        &mut buffer,
                        2,
                        48_000,
                        &transport,
                        0,
                        &mut scratch,
                        &mut |_, _| false,
                    );
                    heartbeat.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            });
            while heartbeat.load(Ordering::Relaxed) < 3 {
                std::thread::yield_now();
            }
            control.value.set(wanted);
            let state = slot.save_clap_state(Some(&heartbeat));
            stop.store(true, Ordering::Relaxed);
            state
        });
        drop(chain);
        let state = state.expect("Gate has clap.state");
        (threshold_in(&state, threshold), wanted)
    }

    /// Step 5.1: a chain's slots re-activate at a new rate (the full
    /// stop/deactivate/activate/start cycle) and keep processing.
    #[test]
    fn a_chain_reactivates_its_clap_effects_at_a_new_rate() {
        let (slot, _) = gate_slot();
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        assert_eq!(chain.reactivate_all(44_100), 0, "no slot refused");
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        let mut buffer = vec![0.25f32; 256 * 2];
        let mut scratch = Vec::new();
        let missed = crate::lock::as_audio_thread(|| {
            chain.process(
                &mut buffer,
                2,
                44_100,
                &transport,
                0,
                &mut scratch,
                &mut |_, _| false,
            )
        });
        assert_eq!(missed, 0);
        assert!(buffer.iter().all(|s| s.is_finite()));
    }

    /// With nothing pending, a save doesn't wait at all, even with a
    /// heartbeat that never moves.
    #[test]
    fn a_save_with_nothing_pending_does_not_wait() {
        let (slot, _) = gate_slot();
        let heartbeat = AtomicU64::new(0);
        let start = std::time::Instant::now();
        assert!(slot
            .with_clap_main_thread(|main| main.await_param_delivery(&heartbeat))
            .unwrap());
        assert!(start.elapsed() < std::time::Duration::from_millis(10));
    }

    /// A dirty pass reads every param once, starting where the previous
    /// frame's budget stopped; a change reported mid-pass starts one more
    /// pass after it.
    #[test]
    fn a_dirty_pass_covers_every_param_once_across_frames() {
        let (mut effect, controls) = instantiate(&gate(), 48_000, 256).expect("Gate loads");
        let count = controls.len();
        let clap = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect");
        let readouts = clap.readouts();
        let main = clap.main_thread_mut().expect("not taken in this test");
        assert_eq!(main.next_dirty_param(), None, "nothing dirty");

        readouts.mark_params_dirty();
        let mut pass: Vec<usize> = (0..5).map(|_| main.next_dirty_param().unwrap()).collect();
        readouts.mark_params_dirty();
        pass.extend((5..count).map(|_| main.next_dirty_param().unwrap()));
        pass.sort_unstable();
        assert_eq!(pass, (0..count).collect::<Vec<_>>(), "each param once");

        let second: Vec<usize> = (0..count)
            .map(|_| main.next_dirty_param().unwrap())
            .collect();
        assert_eq!(second.len(), count, "the mid-pass change got its own pass");
        assert_eq!(main.next_dirty_param(), None, "then nothing");
    }

    #[test]
    fn a_save_right_after_a_param_change_holds_it_with_no_callback() {
        let (saved, wanted) = save_right_after_a_change(None);
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }

    #[test]
    fn a_save_right_after_a_param_change_holds_it_with_a_running_callback() {
        let (saved, wanted) = save_right_after_a_change(Some(false));
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }

    /// A bypassed slot isn't processed; the callback still delivers the
    /// change for the save (`Effect::deliver_requested_params`).
    #[test]
    fn a_save_right_after_a_param_change_holds_it_on_a_bypassed_slot() {
        let (saved, wanted) = save_right_after_a_change(Some(true));
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }
}

#[cfg(test)]
mod latency_refresh_tests {
    use super::*;
    use crate::effects::{EffectSlot, EffectSource};

    /// The Saturation changes latency with its Oversampling param without
    /// calling `latency.changed`, so the slot's atomic follows through the
    /// main-thread half: right away when the plugin announces a change,
    /// otherwise on the next poll. The processor is never locked.
    #[test]
    fn a_slot_latency_follows_announced_and_silent_changes() {
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_saturation/saturation.clap");
        let info = plugins_in_file(&file)
            .into_iter()
            .next()
            .expect("the bundled Saturation");
        let (mut effect, controls) = instantiate(&info, 48_000, 256).expect("loads");
        let oversampling = controls
            .iter()
            .position(|c| c.name == "Oversampling")
            .expect("an Oversampling param");
        let heavy = |effect: &mut Box<dyn Effect>, value: f32| {
            controls[oversampling].value.set(value);
            let mut block = vec![0.0f32; 256 * 2];
            effect.process(&mut block, 2, 48_000);
        };
        heavy(&mut effect, 0.0);
        let source = EffectSource::Clap {
            path: info.path.clone(),
            plugin_id: info.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Saturation".into(), source, controls.clone(), effect, None);
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            0,
            "Off: queried at creation"
        );

        // Held throughout, as the audio thread would.
        let mut processor = slot.processor.lock_for_test();
        heavy(&mut processor, 2.0);
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            0,
            "a silent change waits for the next poll"
        );
        slot.with_clap_main_thread(|main| {
            main.core
                .host_data
                .latency_dirty
                .store(true, Ordering::Relaxed)
        });
        slot.refresh_latency();
        let announced = slot.latency.load(Ordering::Relaxed);
        assert!(announced > 0, "an announced change is re-queried at once");

        heavy(&mut processor, 0.0);
        std::thread::sleep(LATENCY_POLL_INTERVAL);
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            0,
            "polled after the interval"
        );
    }
}

#[cfg(test)]
mod bench;

/// Step 4.2 for the CLAP host: an instrument's event lists are sized at
/// instantiation, so its first block (every param moved plus a chord and
/// the transport) doesn't grow them on the audio thread.
#[cfg(test)]
mod first_block_alloc_tests {
    use super::*;

    #[test]
    fn a_clap_instrument_s_first_busy_block_does_not_allocate_or_free() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_triadic_synth/triadic_synth.clap");
        let info = plugins_in_file(&path).into_iter().next().expect("synth");
        let (mut synth, controls) =
            instantiate_instrument(&info, 48_000, 256).expect("synth loads");
        for c in &controls {
            c.value.set(c.min() + (c.max() - c.min()) * 0.37);
        }
        for note in [48, 55, 60, 64, 67, 72] {
            synth.note_on_at(note, 100, 3);
        }
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 0.0,
        };
        let mut buffer = vec![0.0f32; 256 * 2];
        let counts = || {
            (
                crate::alloc_tracking::thread_alloc_count(),
                crate::alloc_tracking::thread_dealloc_count(),
            )
        };
        let before = counts();
        synth.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
        assert_eq!(counts(), before, "(allocations, frees) in the first block");
    }
}

#[cfg(test)]
mod warm_up_tests {
    use super::*;

    /// The bundled Wummsgeber: stopped, its envelope free-runs by exactly
    /// the frames it processes from where `reset` puts it (beat 0), and it
    /// reports the phase and cycle length at the end of its last block.
    fn wummsgeber() -> ClapPluginInfo {
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
        plugins_in_file(&file)
            .into_iter()
            .next()
            .expect("the bundled Wummsgeber")
    }

    fn clap_effect(effect: &mut dyn Effect) -> &mut ClapEffect {
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
    }

    /// (phase, cycle samples, warm-ups so far).
    fn observe(effect: &mut dyn Effect) -> (f32, f32, u32) {
        let core = &clap_effect(effect).core;
        let ext = core.envelope_phase_ext.expect("envelope phase");
        let mut reading = ClapEnvelopePhase::default();
        assert!(unsafe { ((*ext).get)(core.plugin_ptr, &mut reading) });
        let warm_ups = core.warm_ups.load(Ordering::Relaxed);
        (reading.phase, reading.cycle_samples, warm_ups)
    }

    fn assert_phase(actual: f32, expected: f64, what: &str) {
        let expected = expected.fract() as f32;
        assert!(
            (actual - expected).abs() < 1e-4,
            "{what}: phase {actual}, expected {expected}"
        );
    }

    /// One silent block, then `reset`, on every (re)activation, before the
    /// instance is handed out: `instantiate` returns a plugin that has
    /// processed one `max_block` block from beat 0; a reactivation runs
    /// one more at the new rate, again from beat 0; and the first real
    /// block starts from beat 0 too, so neither warm-up moved it on.
    #[test]
    fn every_activation_warms_up_once_and_resets_before_publication() {
        const BLOCK: usize = 256;
        let (mut effect, _controls) = instantiate(&wummsgeber(), 48_000, BLOCK).expect("loads");
        let (phase, cycle_48k, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 1, "one warm-up per activation");
        assert!(cycle_48k > 0.0, "a block ran before instantiate returned");
        assert_phase(phase, BLOCK as f64 / cycle_48k as f64, "after instantiate");

        assert!(effect.reactivate(44_100));
        let (phase, cycle_44k, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 2, "one more for the reactivation");
        assert!(
            (cycle_44k / cycle_48k - 44_100.0 / 48_000.0).abs() < 1e-4,
            "the warm-up ran at the new rate"
        );
        let one_block = BLOCK as f64 / cycle_44k as f64;
        assert_phase(phase, one_block, "after reactivate (reset back to 0)");

        let mut buffer = vec![0.0f32; BLOCK * 2];
        crate::lock::as_audio_thread(|| effect.process(&mut buffer, 2, 44_100));
        let (phase, _, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 2);
        assert_phase(phase, one_block, "the first real block starts at 0");
    }
}
