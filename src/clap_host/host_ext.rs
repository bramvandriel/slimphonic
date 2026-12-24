//! Every `clap_host` callback and host extension this host exposes, and
//! the host-side state they read and write.

use super::*;

mod run_loop;
mod unoffered;

use crate::plugin_readouts::HostCall;
use run_loop::{stderr_line, HOST_POSIX_FD_SUPPORT, HOST_TIMER_SUPPORT};
use unoffered::{note_unoffered, UnofferedAsks};

/// Host-callback state reachable from inside `process()`
/// (`clap.thread-pool`). Written only while loading, before
/// `start_processing`; read-only from then on, from any thread.
pub(super) struct ClapThreadCheckState {
    /// This instance's `plugin_ptr`, so `clap.thread-pool`'s
    /// `request_exec` can call back into the plugin. Null until
    /// instantiation sets it.
    pub(super) plugin_ptr: *const ClapPlugin,
    /// The plugin's `clap.thread-pool` `exec`, if it implements it.
    pub(super) thread_pool_exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
}

/// Loaded instances that offer `clap.thread-pool`'s `exec`: while any is
/// loaded the mixer keeps one pool worker real-time for them.
static PLUGIN_POOL_USERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn plugin_pool_users() -> usize {
    PLUGIN_POOL_USERS.load(std::sync::atomic::Ordering::Relaxed)
}

impl Drop for ClapThreadCheckState {
    fn drop(&mut self) {
        if self.thread_pool_exec.is_some() {
            PLUGIN_POOL_USERS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl ClapThreadCheckState {
    /// Records the plugin's `exec` (load time only, once).
    pub(super) fn offer_exec(
        &mut self,
        exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
    ) {
        debug_assert!(self.thread_pool_exec.is_none());
        if exec.is_some() {
            PLUGIN_POOL_USERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.thread_pool_exec = exec;
    }

    fn new() -> Self {
        Self {
            plugin_ptr: std::ptr::null(),
            thread_pool_exec: None,
        }
    }
}

/// A hosted CLAP instance's run loop: `clap.timer-support` timers by id,
/// `clap.posix-fd-support` fds by fd alone.
pub(super) type ClapRunLoop = crate::plugin_run_loop::RunLoop<u32, ()>;

/// Host-callback state for the `[main-thread]` callbacks of
/// `clap.timer-support`/`clap.posix-fd-support`/`clap.undo`/
/// `clap.preset-load`/`clap.note-name`/..., reached only through
/// `main_thread_state`, which refuses a call from another thread.
/// `clap.gui`'s callbacks are `[thread-safe]`, so what they record lives in
/// `ClapHostData`'s atomics instead. Lives in `ClapPluginCore::gui_host`;
/// see its SAFETY comment.
pub(super) struct ClapGuiHostState {
    /// Timers and fds. Fds are the plugin's, not its GUI's: they stay
    /// registered until the plugin unregisters them or is destroyed.
    pub(super) run_loop: ClapRunLoop,
    next_timer_id: u32,
    /// `clap.undo` callbacks since the last per-frame drain.
    pub(super) pending_undo_events: Vec<PendingUndoEvent>,
    /// Stored so the call succeeds; nothing pushes can-undo/redo updates
    /// back into the plugin yet (see `host_undo_set_wants_context_updates`).
    wants_undo_context_updates: bool,
    /// Result of the last `load_preset`, polled by the UI.
    pub(super) pending_preset_result: Option<Result<(), String>>,
    /// `clap.note-name`'s `changed`: `ClapMainThread::note_names` re-reads.
    pub(super) note_names_changed: bool,
    /// What `clap.track-info`'s `get` answers; `None` (and `get` fails)
    /// until the GUI's first per-frame sync, right after load
    /// (`ClapMainThread::set_track_info`).
    pub(super) track_info: Option<crate::plugin_gui::OwnedTrackInfo>,
    /// `clap.voice-info`'s `changed`: `ClapMainThread::voice_info`
    /// re-reads.
    pub(super) voice_info_changed: bool,
    /// Param ids the plugin passed to `clap_host_params.clear` (with
    /// automation in the flags), for the next poll to act on.
    pub(super) cleared_params: Vec<u32>,
    /// The audio ports' names as last read, `None` until read or after a
    /// `NAMES` rescan or a restart (`ClapMainThread::audio_port_names`).
    pub(super) audio_port_names: Option<Vec<String>>,
}

impl ClapGuiHostState {
    pub(super) fn new() -> Self {
        Self {
            run_loop: ClapRunLoop::new(),
            next_timer_id: 1,
            pending_undo_events: Vec::new(),
            wants_undo_context_updates: false,
            pending_preset_result: None,
            note_names_changed: false,
            track_info: None,
            voice_info_changed: false,
            cleared_params: Vec::new(),
            audio_port_names: None,
        }
    }
}

/// What `ClapHost::host_data` points to (a stable `Box` in
/// `ClapPluginCore`, which outlives the plugin).
pub(super) struct ClapHostData {
    pub(super) thread_check: ClapThreadCheckState,
    /// `ClapPluginCore::gui_host`'s contents. Never null after
    /// `load_and_activate`.
    gui: *mut ClapGuiHostState,
    /// The instance's lock-free GUI state: every `[thread-safe]` request
    /// (`request_callback`, `latency_changed`, `request_restart`) is an
    /// `ATTENTION_*` bit there, which the GUI takes without any lock.
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// `clap.gui`'s `request_resize` (`[thread-safe]`): the latest size
    /// packed by `pack_size`, or `NO_PENDING_RESIZE`; taken by
    /// `ClapMainThread::gui_take_pending_resize`.
    pub(super) pending_resize: AtomicU64,
    /// `clap.gui`'s `closed` (`[thread-safe]`): `GUI_CLOSED`, or
    /// `GUI_DESTROYED` once the plugin said its GUI is gone; taken by
    /// `ClapMainThread::gui_take_closed`.
    pub(super) gui_closed: std::sync::atomic::AtomicU8,
    /// The main-thread rule every callback checks, and where it and
    /// `clap.log` (`[thread-safe]`, called from `process()` too) report:
    /// `main` is the thread that loaded the plugin, the only one
    /// `clap.thread-check` calls the main thread (every `[audio-thread]`
    /// call this host makes runs elsewhere: on the callback, a pool
    /// worker, or a `run_as_audio_role` helper; Vital aborts the process
    /// on a wrong answer); messages go to `log` under `name`, drained by
    /// the GUI (`SlimphonicApp::drain_plugin_log`); `warned` holds the
    /// `[main-thread]` callbacks that already drew an off-thread warning.
    pub(super) guard: crate::plugin_callback_guard::CallbackGuard,
    /// `clap_host_params.request_flush` (`[thread-safe, !audio-thread]`):
    /// the audio half calls the plugin's `flush` (or `process`, which
    /// serves the same purpose) once, even with nothing to send, so the
    /// plugin can emit output events.
    pub(super) flush_forced: AtomicBool,
    /// `clap_host.request_process` (`[thread-safe]`): the plugin wants
    /// processing (external input, say); wakes it if it sleeps
    /// (`plugin_sleep.rs`). A state load sets it too. Taken by the audio half every block.
    pub(super) process_requested: AtomicBool,
    /// Host extension ids the plugin asked for and got null, so each is
    /// logged once (`note_unoffered`).
    unoffered: UnofferedAsks,
    /// `clap.mini-curve-display`'s `set_dynamic`: the plugin's curve keeps
    /// changing and is re-rendered on a clock (`ClapMainThread::mini_curve`).
    /// Main thread only; atomic for `Sync`.
    pub(super) curve_dynamic: AtomicBool,
    /// Between activation and deactivation, and start and stop of processing; shared
    /// with `ClapPluginCore` so host callbacks can tell.
    pub(super) lifecycle: crate::plugin_lifecycle::PluginLifecycle,
}

impl ClapHostData {
    pub(super) fn new(gui: *mut ClapGuiHostState) -> Self {
        Self {
            thread_check: ClapThreadCheckState::new(),
            gui,
            readouts: Arc::new(Default::default()),
            pending_resize: AtomicU64::new(NO_PENDING_RESIZE),
            gui_closed: std::sync::atomic::AtomicU8::new(GUI_OPEN),
            // Named once loaded (`create_and_activate`).
            guard: crate::plugin_callback_guard::CallbackGuard::new(""),
            flush_forced: AtomicBool::new(false),
            process_requested: AtomicBool::new(false),
            unoffered: UnofferedAsks::new(),
            curve_dynamic: AtomicBool::new(false),
            lifecycle: Default::default(),
        }
    }

    /// `[thread-safe]` callbacks may use only this shared part of the host
    /// data, never `gui`.
    /// `None` for a null host or one without host data: a plugin may pass either.
    pub(super) unsafe fn try_of<'a>(host: *const ClapHost) -> Option<&'a ClapHostData> {
        if host.is_null() || (*host).host_data.is_null() {
            return None;
        }
        Some(&*((*host).host_data as *const ClapHostData))
    }
}

/// `ClapHostData::pending_resize` when no resize is pending; no plugin
/// asks for a 4-billion-pixel square.
pub(super) const NO_PENDING_RESIZE: u64 = u64::MAX;

pub(super) fn pack_size(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

pub(super) fn unpack_size(packed: u64) -> Option<(u32, u32)> {
    (packed != NO_PENDING_RESIZE).then_some(((packed >> 32) as u32, packed as u32))
}

/// The main-thread host state for a `[main-thread]` callback named `what`
/// ("clap_host_timer_support.register_timer"), or `None` when the plugin
/// calls it from another thread (a warning is queued, without allocating:
/// that thread may be the audio thread) or the state doesn't exist (a
/// test host). Every `[main-thread]` callback goes through this, deriving
/// its `&mut` for just its own body, never across a call into the plugin
/// (see `ClapPluginCore::gui_host`).
pub(super) unsafe fn main_thread_state<'a>(
    host: *const ClapHost,
    what: &'static str,
) -> Option<&'a mut ClapGuiHostState> {
    main_thread_data(host, what)?.gui.as_mut()
}

/// The host data for a `[main-thread]` callback that needs only its
/// atomics, or `None` (with the same queued warning) off the main thread.
pub(super) unsafe fn main_thread_data<'a>(
    host: *const ClapHost,
    what: &'static str,
) -> Option<&'a ClapHostData> {
    let data = ClapHostData::try_of(host)?;
    if !data.guard.gate().check(what) {
        return None;
    }
    Some(data)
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

unsafe extern "C" fn host_gui_resize_hints_changed(_host: *const ClapHost) {}

unsafe extern "C" fn host_gui_request_resize(
    host: *const ClapHost,
    width: u32,
    height: u32,
) -> bool {
    let Some(data) = ClapHostData::try_of(host) else {
        return false;
    };
    data.pending_resize
        .store(pack_size(width, height), Ordering::Release);
    true
}
// The host shows and hides the window itself; there is nothing to do, so say so.
unsafe extern "C" fn host_gui_request_show(_host: *const ClapHost) -> bool {
    false
}
unsafe extern "C" fn host_gui_request_hide(_host: *const ClapHost) -> bool {
    false
}
/// `ClapHostData::gui_closed`: nothing reported since the last take.
pub(super) const GUI_OPEN: u8 = 0;
/// The plugin closed its window (`closed(was_destroyed: false)`); a `show`
/// reopens it.
pub(super) const GUI_CLOSED: u8 = 1;
/// The plugin's GUI is gone (`closed(was_destroyed: true)`): the host must
/// `destroy` it.
pub(super) const GUI_DESTROYED: u8 = 2;

unsafe extern "C" fn host_gui_closed(host: *const ClapHost, was_destroyed: bool) {
    let closed = if was_destroyed {
        GUI_DESTROYED
    } else {
        GUI_CLOSED
    };
    // A destroy reported first is not undone by a later plain close.
    if let Some(data) = ClapHostData::try_of(host) {
        data.gui_closed.fetch_max(closed, Ordering::AcqRel);
    }
}
pub(super) static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: host_gui_resize_hints_changed,
    request_resize: host_gui_request_resize,
    request_show: host_gui_request_show,
    request_hide: host_gui_request_hide,
    closed: host_gui_closed,
};

// clap.state (`[main-thread]`): the plugin's state changed in a way its
// params don't show (a wavetable edited in its own window, a sample
// loaded). Counted in the instance's dirty epoch, which the unsaved-
// changes fingerprint reads; not an undo point (`clap.undo` is the
// plugin's own history). Off the main thread it is refused with a
// warning, like every `[main-thread]` callback, and changes nothing;
// during a host-initiated state load it is the host's doing and ignored.
unsafe extern "C" fn host_state_mark_dirty(host: *const ClapHost) {
    clap_abi::ffi_guard((), || {
        let Some(data) = main_thread_data(host, "clap_host_state.mark_dirty") else {
            return;
        };
        data.readouts.mark_state_dirty_from_plugin();
    })
}
static HOST_STATE: ClapHostState = ClapHostState {
    mark_dirty: host_state_mark_dirty,
};

// com.slimphonic.state-paths (`[main-thread]`, this host's own): a plugin
// whose state names files maps them through `plugin_files` from inside its
// state save and load, so a project save copies them in and names the copy
// relative to the project. Outside a project save or open, 0 (as is).

/// The longest path a plugin may pass: far above any real one.
const MAX_STATE_PATH: u32 = 1 << 20;

unsafe fn host_map_state_path(
    host: *const ClapHost,
    what: &'static str,
    path: *const u8,
    path_len: u32,
    out: *mut u8,
    capacity: u32,
    map: fn(&str) -> Option<String>,
) -> u32 {
    clap_abi::ffi_guard(0, || {
        if main_thread_data(host, what).is_none() || path.is_null() || path_len > MAX_STATE_PATH {
            return 0;
        }
        let bytes = std::slice::from_raw_parts(path, path_len as usize);
        let Some(mapped) = std::str::from_utf8(bytes).ok().and_then(map) else {
            return 0;
        };
        let Ok(len) = u32::try_from(mapped.len()) else {
            return 0;
        };
        if !out.is_null() {
            let n = mapped.len().min(capacity as usize);
            std::ptr::copy_nonoverlapping(mapped.as_ptr(), out, n);
        }
        len
    })
}
unsafe extern "C" fn host_state_paths_abstract(
    host: *const ClapHost,
    path: *const u8,
    path_len: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    host_map_state_path(
        host,
        "slimphonic_host_state_paths.abstract_path",
        path,
        path_len,
        out,
        capacity,
        crate::plugin_files::abstract_path,
    )
}
unsafe extern "C" fn host_state_paths_absolute(
    host: *const ClapHost,
    path: *const u8,
    path_len: u32,
    out: *mut u8,
    capacity: u32,
) -> u32 {
    host_map_state_path(
        host,
        "slimphonic_host_state_paths.absolute_path",
        path,
        path_len,
        out,
        capacity,
        crate::plugin_files::absolute_path,
    )
}
static HOST_STATE_PATHS: ClapHostStatePaths = ClapHostStatePaths {
    abstract_path: host_state_paths_abstract,
    absolute_path: host_state_paths_absolute,
};

unsafe extern "C" fn host_is_main_thread(host: *const ClapHost) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    ClapHostData::try_of(host).is_some_and(|data| std::thread::current().id() == data.guard.main)
}
unsafe extern "C" fn host_is_audio_thread(_host: *const ClapHost) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    // Only threads that run audio (the callback, graph workers, the audio-role
    // thread, a thread-pool task) count; a plugin's own threads do not. A GUI-thread
    // stand-in for a restart cycle is inside `as_audio_thread` too, so there both
    // this and `is_main_thread` answer true, as the stand-in intends.
    crate::lock::is_audio_thread()
}
static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck {
    is_main_thread: host_is_main_thread,
    is_audio_thread: host_is_audio_thread,
};

// clap.params: `rescan` and `clear` are `[main-thread]`; they only record
// what was asked, and the GUI's next poll acts on it
// (`ClapMainThread::apply_param_rescan`). A `rescan` from another thread is
// logged as the plugin's bug and still handled, since it touches atomics
// only; a `clear` from another thread is logged and ignored (its ids live
// in the main-thread state).

unsafe extern "C" fn host_params_rescan(host: *const ClapHost, flags: u32) {
    let Some(data) = ClapHostData::try_of(host) else {
        return;
    };
    data.guard.gate().check("clap_host_params.rescan");
    data.readouts.host_calls.note(HostCall::Rescan);
    data.readouts
        .request_param_rescan(flags & !crate::plugin_readouts::RESCAN_CLEAR_PENDING);
}
unsafe extern "C" fn host_params_clear(host: *const ClapHost, param_id: u32, flags: u32) {
    // Modulation isn't something this host holds, so only automation
    // clears matter.
    if flags & (CLAP_PARAM_CLEAR_ALL | CLAP_PARAM_CLEAR_AUTOMATIONS) == 0 {
        return;
    }
    let Some(state) = main_thread_state(host, "clap_host_params.clear") else {
        return;
    };
    state.cleared_params.push(param_id);
    if let Some(data) = ClapHostData::try_of(host) {
        data.readouts
            .request_param_rescan(crate::plugin_readouts::RESCAN_CLEAR_PENDING);
    }
}
unsafe extern "C" fn host_params_request_flush(host: *const ClapHost) {
    let Some(data) = ClapHostData::try_of(host) else {
        return;
    };
    data.readouts.host_calls.note(HostCall::Flush);
    data.flush_forced.store(true, Ordering::Release);
}
static HOST_PARAMS: ClapHostParams = ClapHostParams {
    rescan: host_params_rescan,
    clear: host_params_clear,
    request_flush: host_params_request_flush,
};

// clap.latency / clap.tail. `latency.get()` is `[main-thread]`, and the
// audio thread reads the result from an atomic on the slot or track
// (`EffectSlot::latency`, `TrackHandle::instrument_latency`), which the GUI
// refreshes through `ClapMainThread::latency_if_due`. This callback marks
// it due; the GUI's next frame (a `gui_wake::wake` rings for it) re-queries.
// Plugins call this from `process()`, so it only stores a flag and rings the
// wake bell: no repaint request, which would lock and allocate.

unsafe extern "C" fn host_latency_changed(host: *const ClapHost) {
    clap_abi::ffi_guard((), || {
        if let Some(data) = ClapHostData::try_of(host) {
            data.readouts
                .request_attention(crate::plugin_readouts::ATTENTION_LATENCY);
        }
    })
}
static HOST_LATENCY: ClapHostLatency = ClapHostLatency {
    changed: host_latency_changed,
};

// clap.voice-info (host side, `[main-thread]`): the cached answer is
// re-read on the next `ClapMainThread::voice_info`.

unsafe extern "C" fn host_voice_info_changed(host: *const ClapHost) {
    if let Some(state) = main_thread_state(host, "clap_host_voice_info.changed") {
        state.voice_info_changed = true;
    }
}
pub(super) static HOST_VOICE_INFO: ClapHostVoiceInfo = ClapHostVoiceInfo {
    changed: host_voice_info_changed,
};

// clap.track-info: `get` is `[main-thread]` and answers from the snapshot
// the GUI keeps in `ClapGuiHostState::track_info`.

unsafe extern "C" fn host_track_info_get(host: *const ClapHost, info: *mut ClapTrackInfo) -> bool {
    let Some(state) = main_thread_state(host, "clap_host_track_info.get") else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    match &state.track_info {
        Some(track) => {
            *info = clap_track_info(track);
            true
        }
        None => false,
    }
}
static HOST_TRACK_INFO: ClapHostTrackInfo = ClapHostTrackInfo {
    get: host_track_info_get,
};

fn clap_color(color: egui::Color32) -> ClapColor {
    let [red, green, blue, alpha] = color.to_srgba_unmultiplied();
    ClapColor {
        alpha,
        red,
        green,
        blue,
    }
}

// clap.param-indication (plugin side only; `set_mapping` is never called,
// this host has no controller mapping). `ClapMainThread::
// sync_automation_indications` diffs against what it last sent.

/// One parameter's automation indication: a
/// `CLAP_PARAM_INDICATION_AUTOMATION_*` state and the automating track's
/// color, if it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AutomationIndication {
    pub state: u32,
    pub color: Option<egui::Color32>,
}

impl AutomationIndication {
    const NONE: Self = Self {
        state: CLAP_PARAM_INDICATION_AUTOMATION_NONE,
        color: None,
    };
}

/// The `set_automation` calls that take `sent` to `wanted` (by param
/// index): every changed or new entry, and `NONE` for one no longer
/// wanted. Updates `sent`; allocates nothing when nothing changed.
pub(super) fn indication_updates(
    sent: &mut std::collections::HashMap<usize, AutomationIndication>,
    wanted: &[(usize, AutomationIndication)],
) -> Vec<(usize, AutomationIndication)> {
    let mut updates = Vec::new();
    for &(index, indication) in wanted {
        if sent.get(&index) != Some(&indication) {
            sent.insert(index, indication);
            updates.push((index, indication));
        }
    }
    sent.retain(|index, _| {
        let keep = wanted.iter().any(|(w, _)| w == index);
        if !keep {
            updates.push((*index, AutomationIndication::NONE));
        }
        keep
    });
    updates
}

/// Sends `updates` through the plugin's `set_automation`, addressing each
/// param index by its CLAP id. `[main-thread]`.
pub(super) unsafe fn send_indications(
    ext: &ClapPluginParamIndication,
    plugin_ptr: *const ClapPlugin,
    param_ids: &[u32],
    updates: &[(usize, AutomationIndication)],
) {
    for (index, indication) in updates {
        let Some(&id) = param_ids.get(*index) else {
            continue;
        };
        let color = indication.color.map(clap_color);
        let color_ptr = color.as_ref().map_or(std::ptr::null(), |c| c as *const _);
        (ext.set_automation)(plugin_ptr, id, indication.state, color_ptr);
    }
}

/// Stores `info` as what `get` answers; `true` if it differs from before
/// (the plugin is then told through its `changed`).
pub(super) fn store_track_info(
    stored: &mut Option<crate::plugin_gui::OwnedTrackInfo>,
    info: &crate::plugin_gui::PluginTrackInfo,
) -> bool {
    if stored.as_ref().is_some_and(|t| t.matches(info)) {
        return false;
    }
    *stored = Some(info.into());
    true
}

/// `track` as `clap_track_info`: its name, its color if it has one, one
/// stereo channel (the only layout this host routes), and the Bus/Master
/// flag.
pub(super) fn clap_track_info(track: &crate::plugin_gui::OwnedTrackInfo) -> ClapTrackInfo {
    use crate::plugin_gui::TrackRole;
    let mut name = [0 as c_char; CLAP_NAME_SIZE];
    let mut len = track.name.len().min(CLAP_NAME_SIZE - 1);
    while !track.name.is_char_boundary(len) {
        len -= 1;
    }
    for (dst, &src) in name.iter_mut().zip(&track.name.as_bytes()[..len]) {
        *dst = src as c_char;
    }
    let mut flags = CLAP_TRACK_INFO_HAS_TRACK_NAME | CLAP_TRACK_INFO_HAS_AUDIO_CHANNEL;
    let mut color = ClapColor::default();
    if let Some(c) = track.color {
        color = clap_color(c);
        flags |= CLAP_TRACK_INFO_HAS_TRACK_COLOR;
    }
    flags |= match track.role {
        TrackRole::Track => 0,
        TrackRole::Bus => CLAP_TRACK_INFO_IS_FOR_BUS,
        TrackRole::Master => CLAP_TRACK_INFO_IS_FOR_MASTER,
    };
    ClapTrackInfo {
        flags,
        name,
        color,
        audio_channel_count: 2,
        audio_port_type: CLAP_PORT_STEREO.as_ptr() as *const c_char,
    }
}

// clap.log: `[thread-safe]` and called from `process()`, so the message
// is only copied into the preallocated queue (`plugin_log`), never
// printed or allocated here.

unsafe extern "C" fn host_log(host: *const ClapHost, severity: i32, msg: *const c_char) {
    let Some(data) = ClapHostData::try_of(host).filter(|_| !msg.is_null()) else {
        return;
    };
    let bytes = crate::plugin_log::bounded_c_bytes(msg);
    data.guard.log.push(severity, &data.guard.name, bytes);
}
static HOST_LOG: ClapHostLog = ClapHostLog { log: host_log };

unsafe extern "C" fn host_tail_changed(_host: *const ClapHost) {}
static HOST_TAIL: ClapHostTail = ClapHostTail {
    changed: host_tail_changed,
};

// clap.note-name: `ClapMainThread` caches the names and re-reads them
// after its own pad edits or state loads, or when the plugin says so here
// (`[main-thread]`).

unsafe extern "C" fn host_note_name_changed(host: *const ClapHost) {
    if let Some(state) = main_thread_state(host, "clap_host_note_name.changed") {
        state.note_names_changed = true;
    }
}
static HOST_NOTE_NAME: ClapHostNoteName = ClapHostNoteName {
    changed: host_note_name_changed,
};

// clap.note-ports (host side): this host sends CLAP or MIDI dialect. A
// `RESCAN_ALL` is `[!active]`, so it goes through the restart path, which
// re-reads the note ports (`clap_host::restart`); this host shows no note
// port names, so `RESCAN_NAMES` needs nothing.

unsafe extern "C" fn host_note_ports_supported_dialects(_host: *const ClapHost) -> u32 {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}
unsafe extern "C" fn host_note_ports_rescan(host: *const ClapHost, flags: u32) {
    clap_abi::ffi_guard((), || {
        if flags & CLAP_NOTE_PORTS_RESCAN_ALL != 0 {
            request_restart_for_rescan(host, "clap_host_note_ports.rescan");
        }
    })
}
static HOST_NOTE_PORTS: ClapHostNotePorts = ClapHostNotePorts {
    supported_dialects: host_note_ports_supported_dialects,
    rescan: host_note_ports_rescan,
};

// clap.audio-ports / clap.audio-ports-config (host side, `[main-thread]`).
// A plugin may change any aspect of its ports: every port's buffers are
// rebuilt from what it declares (`PortBuffers::from_specs`), and the slot's
// sidechain follows the list. `NAMES` is allowed while active and only
// marks the cached names stale; every other flag is `[!active]`, so the
// plugin should have asked for a restart first. Either way it goes through
// the restart path, which re-reads the ports after `activate`
// (`clap_host::restart`). A rescan from another thread is the plugin's bug:
// logged, and the restart still requested (an atomic).

/// The `clap_host_audio_ports.rescan` flags this host follows: all of them.
pub(super) const SUPPORTED_AUDIO_PORTS_RESCAN: u32 = CLAP_AUDIO_PORTS_RESCAN_NAMES
    | CLAP_AUDIO_PORTS_RESCAN_FLAGS
    | CLAP_AUDIO_PORTS_RESCAN_CHANNEL_COUNT
    | CLAP_AUDIO_PORTS_RESCAN_PORT_TYPE
    | CLAP_AUDIO_PORTS_RESCAN_IN_PLACE_PAIR
    | CLAP_AUDIO_PORTS_RESCAN_LIST;

/// A rescan that needs the plugin inactive: a restart request, like
/// `request_restart`.
unsafe fn request_restart_for_rescan(host: *const ClapHost, what: &'static str) {
    let Some(data) = ClapHostData::try_of(host) else {
        return;
    };
    data.guard.gate().check(what);
    data.readouts
        .request_attention(crate::plugin_readouts::ATTENTION_RESTART);
}

unsafe extern "C" fn host_audio_ports_is_rescan_flag_supported(
    _host: *const ClapHost,
    flag: u32,
) -> bool {
    flag != 0 && flag & !SUPPORTED_AUDIO_PORTS_RESCAN == 0
}
unsafe extern "C" fn host_audio_ports_rescan(host: *const ClapHost, flags: u32) {
    clap_abi::ffi_guard((), || {
        if flags & CLAP_AUDIO_PORTS_RESCAN_NAMES != 0 {
            if let Some(state) = main_thread_state(host, "clap_host_audio_ports.rescan") {
                state.audio_port_names = None;
            }
        }
        if flags & !CLAP_AUDIO_PORTS_RESCAN_NAMES != 0 {
            request_restart_for_rescan(host, "clap_host_audio_ports.rescan");
        }
    })
}
static HOST_AUDIO_PORTS: ClapHostAudioPorts = ClapHostAudioPorts {
    is_rescan_flag_supported: host_audio_ports_is_rescan_flag_supported,
    rescan: host_audio_ports_rescan,
};

/// The list of configurations changed. This host never selects one, so
/// its ports are unaffected: nothing to do beyond the thread check.
unsafe extern "C" fn host_audio_ports_config_rescan(host: *const ClapHost) {
    clap_abi::ffi_guard((), || {
        main_thread_data(host, "clap_host_audio_ports_config.rescan");
    })
}
static HOST_AUDIO_PORTS_CONFIG: ClapHostAudioPortsConfig = ClapHostAudioPortsConfig {
    rescan: host_audio_ports_config_rescan,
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
pub(crate) fn global_thread_pool() -> &'static crate::thread_pool::ThreadPool {
    GLOBAL_POOL.get_or_init(crate::thread_pool::ThreadPool::new)
}

static GLOBAL_POOL: std::sync::OnceLock<crate::thread_pool::ThreadPool> =
    std::sync::OnceLock::new();

/// The pool if something already built it. Never builds it: the audio
/// callback asks, and spawning threads there is not allowed.
pub(crate) fn global_thread_pool_if_built() -> Option<&'static crate::thread_pool::ThreadPool> {
    GLOBAL_POOL.get()
}

/// Hands the engine's newly opened stream's context to the pool's workers
/// (GUI thread, outside a graph run).
pub(crate) fn publish_worker_context(context: crate::audio_backend::worker_context::WorkerContext) {
    global_thread_pool().set_worker_context(context);
}

#[cfg(test)]
pub(crate) fn global_thread_pool_context_generation() -> u64 {
    global_thread_pool().worker_context_generation()
}

/// While the mixer's task graph runs (`ThreadPool::run_dag`), the pool is
/// busy, so the plugin's tasks run inline on this thread: allowed by CLAP,
/// only slower.
unsafe extern "C" fn host_thread_pool_request_exec(host: *const ClapHost, num_tasks: u32) -> bool {
    let Some(data) = ClapHostData::try_of(host) else {
        return false;
    };
    let state = &data.thread_check;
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
    if let Some(state) = main_thread_state(host, "clap_host_undo.begin_change") {
        state
            .pending_undo_events
            .push(PendingUndoEvent::BeginChange);
    }
}
unsafe extern "C" fn host_undo_cancel_change(host: *const ClapHost) {
    if let Some(state) = main_thread_state(host, "clap_host_undo.cancel_change") {
        state
            .pending_undo_events
            .push(PendingUndoEvent::CancelChange);
    }
}
unsafe extern "C" fn host_undo_change_made(
    host: *const ClapHost,
    _name: *const c_char,
    _delta: *const c_void,
    _delta_size: usize,
    _delta_can_undo: bool,
) {
    if let Some(state) = main_thread_state(host, "clap_host_undo.change_made") {
        state.pending_undo_events.push(PendingUndoEvent::ChangeMade);
    }
}
unsafe extern "C" fn host_undo_request_undo(host: *const ClapHost) {
    if let Some(state) = main_thread_state(host, "clap_host_undo.request_undo") {
        state
            .pending_undo_events
            .push(PendingUndoEvent::RequestUndo);
    }
}
unsafe extern "C" fn host_undo_request_redo(host: *const ClapHost) {
    if let Some(state) = main_thread_state(host, "clap_host_undo.request_redo") {
        state
            .pending_undo_events
            .push(PendingUndoEvent::RequestRedo);
    }
}
/// Stored, not acted on: pushing can-undo/can-redo state back into a
/// subscribed plugin would need this module to observe every app-level
/// undo/redo. A subscribed plugin works; its own undo button may not
/// reflect host state.
unsafe extern "C" fn host_undo_set_wants_context_updates(
    host: *const ClapHost,
    is_subscribed: bool,
) {
    if let Some(state) = main_thread_state(host, "clap_host_undo.set_wants_context_updates") {
        state.wants_undo_context_updates = is_subscribed;
    }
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
    let Some(state) = main_thread_state(host, "clap_host_preset_load.on_error") else {
        return;
    };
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
    if let Some(state) = main_thread_state(host, "clap_host_preset_load.loaded") {
        state.pending_preset_result = Some(Ok(()));
    }
}
static HOST_PRESET_LOAD: ClapHostPresetLoad = ClapHostPresetLoad {
    on_error: host_preset_load_on_error,
    loaded: host_preset_load_loaded,
};

/// `com.slimphonic.swing`: the song's swing (`crate::song_swing`), which a bundled note effect
/// may read from `process`.
unsafe extern "C" fn host_swing_get(_host: *const ClapHost, out: *mut ClapSwing) -> bool {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    clap_abi::ffi_guard(false, || {
        if out.is_null() {
            return false;
        }
        let swing = crate::song_swing::current();
        *out = ClapSwing {
            amount: swing.amount,
            feel_ms: swing.feel_ms,
        };
        true
    })
}
static HOST_SWING: ClapHostSwing = ClapHostSwing {
    get: host_swing_get,
};

pub(super) unsafe extern "C" fn clap_host_get_extension(
    host: *const ClapHost,
    id: *const c_char,
) -> *const c_void {
    #[cfg(test)]
    crate::lock::test_counters::note_plugin_code();
    if id.is_null() {
        return std::ptr::null();
    }
    clap_abi::ffi_guard(std::ptr::null(), || {
        // Bounded: no id this host offers is anywhere near that long.
        let id = crate::plugin_log::bounded_c_bytes(id);
        let ext = offered_extension(id);
        if ext.is_null() {
            note_unoffered(host, id);
        }
        ext
    })
}

/// The host extension answering `id`, null if this host doesn't offer it.
pub(super) fn offered_extension(id: &[u8]) -> *const c_void {
    match id {
        b"clap.gui" => &HOST_GUI as *const ClapHostGui as *const c_void,
        b"clap.timer-support" => {
            &HOST_TIMER_SUPPORT as *const ClapHostTimerSupport as *const c_void
        }
        b"clap.posix-fd-support" => {
            &HOST_POSIX_FD_SUPPORT as *const ClapHostPosixFdSupport as *const c_void
        }
        b"clap.thread-check" => &HOST_THREAD_CHECK as *const ClapHostThreadCheck as *const c_void,
        b"clap.params" => &HOST_PARAMS as *const ClapHostParams as *const c_void,
        b"clap.latency" => &HOST_LATENCY as *const ClapHostLatency as *const c_void,
        b"clap.tail" => &HOST_TAIL as *const ClapHostTail as *const c_void,
        b"clap.note-ports" => &HOST_NOTE_PORTS as *const ClapHostNotePorts as *const c_void,
        b"clap.audio-ports" => &HOST_AUDIO_PORTS as *const ClapHostAudioPorts as *const c_void,
        b"clap.audio-ports-config" => {
            &HOST_AUDIO_PORTS_CONFIG as *const ClapHostAudioPortsConfig as *const c_void
        }
        b"clap.thread-pool" => &HOST_THREAD_POOL as *const ClapHostThreadPool as *const c_void,
        b"clap.undo/4" => &HOST_UNDO as *const ClapHostUndo as *const c_void,
        // A draft id is answered only where its structs are identical to
        // the stable id's (here and voice-info below). Not
        // `clap.track-info.draft/0`: its `clap_track_info` has other
        // fields (`id`, `index`, `path`, ...), so a plugin asking for it
        // would misread ours.
        b"clap.preset-load/2" | b"clap.preset-load.draft/2" => {
            &HOST_PRESET_LOAD as *const ClapHostPresetLoad as *const c_void
        }
        b"clap.note-name" => &HOST_NOTE_NAME as *const ClapHostNoteName as *const c_void,
        b"clap.log" => &HOST_LOG as *const ClapHostLog as *const c_void,
        b"clap.state" => &HOST_STATE as *const ClapHostState as *const c_void,
        b"com.slimphonic.state-paths" => {
            &HOST_STATE_PATHS as *const ClapHostStatePaths as *const c_void
        }
        // Null in a sandbox child, which has no song.
        b"com.slimphonic.swing" if crate::song_swing::withheld() => std::ptr::null(),
        b"com.slimphonic.swing" => &HOST_SWING as *const ClapHostSwing as *const c_void,
        b"clap.voice-info" | b"clap.voice-info.draft/0" => {
            &HOST_VOICE_INFO as *const ClapHostVoiceInfo as *const c_void
        }
        b"clap.track-info/1" | b"clap.track-info.draft/1" => {
            &HOST_TRACK_INFO as *const ClapHostTrackInfo as *const c_void
        }
        // Only `/3`: the earlier drafts' structs differ.
        b"clap.mini-curve-display/3" => {
            &super::mini_curve::HOST_MINI_CURVE_DISPLAY as *const ClapHostMiniCurveDisplay
                as *const c_void
        }
        _ => std::ptr::null(),
    }
}
#[cfg(test)]
pub(super) unsafe extern "C" fn clap_host_noop(_host: *const ClapHost) {}

/// `request_process` (`[thread-safe]`): only flagged; the audio half takes
/// it on its next block and wakes a sleeping plugin
/// (`ClapHostData::process_requested`).
pub(super) unsafe extern "C" fn host_request_process(host: *const ClapHost) {
    clap_abi::ffi_guard((), || {
        if let Some(data) = ClapHostData::try_of(host) {
            data.readouts.host_calls.note(HostCall::Process);
            data.process_requested.store(true, Ordering::Release);
        }
    })
}

/// `request_callback` (`[thread-safe]`): the plugin wants `on_main_thread`
/// called. Only flagged, since plugins call this from `process()`; the
/// GUI's next frame services it (`request_attention` rings `gui_wake::wake`).
pub(super) unsafe extern "C" fn host_request_callback(host: *const ClapHost) {
    clap_abi::ffi_guard((), || {
        if let Some(data) = ClapHostData::try_of(host) {
            data.readouts.host_calls.note(HostCall::Callback);
            data.readouts
                .request_attention(crate::plugin_readouts::ATTENTION_CALLBACK);
        }
    })
}

/// Calls `on_main_thread` if `readouts` holds a request, clearing just that
/// request. `[main-thread]`; returns whether it called. The app takes every
/// bit at once instead (`NativeGui::service_attention`).
#[cfg(test)]
pub(super) unsafe fn run_requested_main_thread_callback(
    readouts: &crate::plugin_readouts::PluginReadouts,
    plugin_ptr: *const ClapPlugin,
) -> bool {
    if !readouts.take_attention_bit(crate::plugin_readouts::ATTENTION_CALLBACK) {
        return false;
    }
    ((*plugin_ptr).on_main_thread)(plugin_ptr);
    true
}

/// `request_restart` (`[thread-safe]`, often called from `process()`): the
/// plugin wants a deactivate/activate cycle (a latency or port change).
/// Only flagged; the GUI's per-frame pass runs the cycle
/// (`clap_host::restart`). The latency is marked for re-query too, as
/// `latency_changed` does, so a restart the host declines (a storm) still
/// picks up a new latency.
pub(super) unsafe extern "C" fn host_request_restart(host: *const ClapHost) {
    if let Some(data) = ClapHostData::try_of(host) {
        data.readouts.host_calls.note(HostCall::Restart);
        data.readouts.request_attention(
            crate::plugin_readouts::ATTENTION_RESTART | crate::plugin_readouts::ATTENTION_LATENCY,
        );
    }
}

/// Owns the C strings `ClapHost` points to; must outlive the host struct.
pub(super) struct ClapHostStrings {
    pub(super) name: CString,
    pub(super) vendor: CString,
    pub(super) url: CString,
    pub(super) version: CString,
}
impl ClapHostStrings {
    pub(super) fn new() -> Self {
        Self {
            name: CString::new("Slimphonic").unwrap(),
            vendor: CString::new("Slimphonic").unwrap(),
            url: CString::new("").unwrap(),
            version: CString::new(env!("CARGO_PKG_VERSION")).unwrap(),
        }
    }
}

/// Per-thread counts of the per-frame host services' calls into plugins,
/// so a test can prove an idle frame makes none.
#[cfg(test)]
pub(crate) mod plugin_calls {
    use std::cell::Cell;

    thread_local! {
        static GET_VALUE: Cell<usize> = const { Cell::new(0) };
        static TRACK_INFO_CHANGED: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note_get_value() {
        GET_VALUE.with(|c| c.set(c.get() + 1));
    }
    pub(crate) fn note_track_info_changed() {
        TRACK_INFO_CHANGED.with(|c| c.set(c.get() + 1));
    }
    /// (`params.get_value`, `track-info.changed`) calls on this thread.
    pub(crate) fn counts() -> (usize, usize) {
        (
            GET_VALUE.with(|c| c.get()),
            TRACK_INFO_CHANGED.with(|c| c.get()),
        )
    }
}

#[cfg(test)]
mod host_strings_tests {
    use super::*;

    /// A plugin's log or bug report names the host build it ran under.
    #[test]
    fn the_host_reports_the_crate_version() {
        let strings = ClapHostStrings::new();
        assert_eq!(strings.version.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
    }
}
