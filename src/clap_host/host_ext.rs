//! Every `clap_host` callback and host extension this host exposes, and
//! the host-side state they read and write.

use super::*;
use crate::plugin_run_loop::Refused;

/// Host-callback state reachable from inside `process()`
/// (`clap.thread-check`, `clap.thread-pool`). Written only while loading,
/// before `start_processing`; read-only from then on, from any thread.
pub(super) struct ClapThreadCheckState {
    /// The thread that loaded the plugin, the only one `clap.thread-check`
    /// calls the main thread. Every `[audio-thread]` call this host makes
    /// runs elsewhere: on the callback, a pool worker, or a
    /// `run_as_audio_role` helper. Vital aborts the process on a wrong
    /// answer.
    pub(super) main_thread_id: std::thread::ThreadId,
    /// This instance's `plugin_ptr`, so `clap.thread-pool`'s
    /// `request_exec` can call back into the plugin. Null until
    /// instantiation sets it.
    pub(super) plugin_ptr: *const ClapPlugin,
    /// The plugin's `clap.thread-pool` `exec`, if it implements it.
    pub(super) thread_pool_exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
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
    #[allow(dead_code)]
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
    /// The instance's lock-free GUI state; `request_callback` sets its
    /// `callback_requested` flag, which the GUI reads without any lock.
    pub(super) readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// Set by `latency_changed` and `request_restart` (`[thread-safe]`
    /// enough to be called from anywhere); `ClapMainThread::latency_if_due`
    /// re-queries right away instead of waiting for its next poll.
    pub(super) latency_dirty: std::sync::atomic::AtomicBool,
    /// `clap.gui`'s `request_resize` (`[thread-safe]`): the latest size
    /// packed by `pack_size`, or `NO_PENDING_RESIZE`; taken by
    /// `ClapMainThread::gui_take_pending_resize`.
    pub(super) pending_resize: AtomicU64,
    /// `clap.gui`'s `closed` (`[thread-safe]`); taken by
    /// `ClapMainThread::gui_was_closed`.
    pub(super) gui_closed: AtomicBool,
    /// Where `clap.log` (`[thread-safe]`, called from `process()` too)
    /// copies messages, tagged with `log_name`; drained by the GUI
    /// (`SlimphonicApp::drain_plugin_log`).
    pub(super) log_queue: &'static crate::plugin_log::LogQueue,
    pub(super) log_name: crate::plugin_log::LogName,
    /// `clap_host_params.request_flush` (`[thread-safe, !audio-thread]`):
    /// the audio half calls the plugin's `flush` (or `process`, which
    /// serves the same purpose) once, even with nothing to send, so the
    /// plugin can emit output events.
    pub(super) flush_forced: AtomicBool,
    /// Host extension ids the plugin asked for and got null, so each is
    /// logged once (`note_unoffered`).
    pub(super) unoffered: UnofferedAsks,
    /// Set while the host itself loads the plugin's state (a project open,
    /// an undo restore, a preset, a sample: `ClapPluginCore::
    /// while_host_loads_state`): `clap_host_state.mark_dirty` is then the
    /// host's own doing, not an unsaved change. Main thread only; atomic
    /// for `Sync`.
    pub(super) host_loading_state: AtomicBool,
    /// `clap.mini-curve-display`'s `set_dynamic`: the plugin's curve keeps
    /// changing and is re-rendered on a clock (`ClapMainThread::mini_curve`).
    /// Main thread only; atomic for `Sync`.
    pub(super) curve_dynamic: AtomicBool,
}

impl ClapHostData {
    pub(super) fn new(gui: *mut ClapGuiHostState) -> Self {
        Self {
            thread_check: ClapThreadCheckState::new(),
            gui,
            readouts: Arc::new(Default::default()),
            latency_dirty: AtomicBool::new(false),
            pending_resize: AtomicU64::new(NO_PENDING_RESIZE),
            gui_closed: AtomicBool::new(false),
            log_queue: &crate::plugin_log::GLOBAL_LOG,
            log_name: crate::plugin_log::LogName::new(""),
            flush_forced: AtomicBool::new(false),
            unoffered: UnofferedAsks::new(),
            host_loading_state: AtomicBool::new(false),
            curve_dynamic: AtomicBool::new(false),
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
    if host.is_null() || (*host).host_data.is_null() {
        return None;
    }
    let data = ClapHostData::of(host);
    if std::thread::current().id() != data.thread_check.main_thread_id {
        warn_off_main_thread(data, what);
        return None;
    }
    Some(data)
}

/// Queues "<what> is [main-thread] but was called from another thread"
/// for the plugin.
fn warn_off_main_thread(data: &ClapHostData, what: &'static str) {
    data.log_queue.warn_off_main_thread(&data.log_name, what);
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
pub(super) static HOST_GUI: ClapHostGui = ClapHostGui {
    resize_hints_changed: host_gui_resize_hints_changed,
    request_resize: host_gui_request_resize,
    request_show: host_gui_request_show,
    request_hide: host_gui_request_hide,
    closed: host_gui_closed,
};

// clap.timer-support (`[main-thread]`): the run loop clamps the period
// (`plugin_run_loop::MIN_TIMER_PERIOD`). Guarded: a panic here must not
// unwind into the plugin.
unsafe extern "C" fn host_register_timer(
    host: *const ClapHost,
    period_ms: u32,
    timer_id_out: *mut u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_timer_support.register_timer") else {
            return false;
        };
        if timer_id_out.is_null() {
            return false;
        }
        let period = std::time::Duration::from_millis(u64::from(period_ms));
        let id = state.next_timer_id;
        if state.run_loop.add_timer(id, period).is_err() {
            return false;
        }
        state.next_timer_id = state.next_timer_id.wrapping_add(1).max(1);
        *timer_id_out = id;
        if crate::embedded_gui::debug_enabled() {
            let name = ClapHostData::of(host).log_name.as_str();
            stderr_line(format_args!(
                "[gui] {name}: registered timer {id} every {period_ms} ms"
            ));
        }
        true
    })
}
unsafe extern "C" fn host_unregister_timer(host: *const ClapHost, timer_id: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_timer_support.unregister_timer")
        else {
            return false;
        };
        state.run_loop.remove_timers(timer_id) > 0
    })
}

/// One line to stderr from inside a host callback: unlike `eprintln!`, a
/// closed stderr (EPIPE) is ignored instead of panicking.
fn stderr_line(line: std::fmt::Arguments) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}
static HOST_TIMER_SUPPORT: ClapHostTimerSupport = ClapHostTimerSupport {
    register_timer: host_register_timer,
    unregister_timer: host_unregister_timer,
};

// clap.posix-fd-support (`[main-thread]`): the fds join the instance's run
// loop (`plugin_run_loop.rs`), which the fd waker watches; the GUI's
// per-frame pass then calls the plugin's `on_fd`
// (`ClapMainThread::service_fds`). Guarded: a panic here must not unwind
// into the plugin.

/// Logs a refused fd registration (main thread: may print).
unsafe fn log_fd_refusal(host: *const ClapHost, call: &str, fd: i32, why: Refused) {
    let data = ClapHostData::of(host);
    stderr_line(format_args!(
        "[clap] {}: posix-fd-support {call}(fd {fd}) refused: {why:?}",
        data.log_name.as_str()
    ));
}

unsafe extern "C" fn host_register_fd(host: *const ClapHost, fd: i32, flags: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.register_fd") else {
            return false;
        };
        match state.run_loop.add_fd((), fd, flags) {
            Ok(()) => {
                if crate::embedded_gui::debug_enabled() {
                    let name = ClapHostData::of(host).log_name.as_str();
                    stderr_line(format_args!(
                        "[gui] {name}: registered fd {fd} (flags {flags:#x})"
                    ));
                }
                true
            }
            Err(why) => {
                log_fd_refusal(host, "register_fd", fd, why);
                false
            }
        }
    })
}
unsafe extern "C" fn host_modify_fd(host: *const ClapHost, fd: i32, flags: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.modify_fd") else {
            return false;
        };
        match state.run_loop.modify_fd((), fd, flags) {
            Ok(()) => true,
            Err(why) => {
                log_fd_refusal(host, "modify_fd", fd, why);
                false
            }
        }
    })
}
unsafe extern "C" fn host_unregister_fd(host: *const ClapHost, fd: i32) -> bool {
    clap_abi::ffi_guard(false, || {
        let Some(state) = main_thread_state(host, "clap_host_posix_fd_support.unregister_fd")
        else {
            return false;
        };
        state.run_loop.remove_fd((), fd)
    })
}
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
        if !data.host_loading_state.load(Ordering::Relaxed) {
            data.readouts.mark_state_dirty();
        }
    })
}
static HOST_STATE: ClapHostState = ClapHostState {
    mark_dirty: host_state_mark_dirty,
};

static HOST_POSIX_FD_SUPPORT: ClapHostPosixFdSupport = ClapHostPosixFdSupport {
    register_fd: host_register_fd,
    modify_fd: host_modify_fd,
    unregister_fd: host_unregister_fd,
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

// clap.params: `rescan` and `clear` are `[main-thread]`; they only record
// what was asked, and the GUI's next poll acts on it
// (`ClapMainThread::apply_param_rescan`). A `rescan` from another thread is
// logged as the plugin's bug and still handled, since it touches atomics
// only; a `clear` from another thread is logged and ignored (its ids live
// in the main-thread state).

unsafe extern "C" fn host_params_rescan(host: *const ClapHost, flags: u32) {
    let data = ClapHostData::of(host);
    if std::thread::current().id() != data.thread_check.main_thread_id {
        warn_off_main_thread(data, "clap_host_params.rescan");
    }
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
    ClapHostData::of(host)
        .readouts
        .request_param_rescan(crate::plugin_readouts::RESCAN_CLEAR_PENDING);
}
unsafe extern "C" fn host_params_request_flush(host: *const ClapHost) {
    ClapHostData::of(host)
        .flush_forced
        .store(true, Ordering::Release);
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
    if host.is_null() || msg.is_null() {
        return;
    }
    let data = ClapHostData::of(host);
    let bytes = crate::plugin_log::bounded_c_bytes(msg);
    data.log_queue.push(severity, &data.log_name, bytes);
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
    if host.is_null() || (*host).host_data.is_null() {
        return;
    }
    let data = ClapHostData::of(host);
    if std::thread::current().id() != data.thread_check.main_thread_id {
        warn_off_main_thread(data, what);
    }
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
pub(super) fn global_thread_pool() -> &'static crate::thread_pool::ThreadPool {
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

/// How many distinct unoffered ids one instance logs; a plugin asking
/// for more is not logged further.
const UNOFFERED_SLOTS: usize = 32;
/// How many of those may go through the shared log queue (asks made off
/// the main thread), so one plugin can't crowd out others' warnings.
const MAX_QUEUED_UNOFFERED: u32 = 4;

/// The ids a plugin asked for that this host doesn't offer, as nonzero
/// 64-bit hashes in a fixed table of atomics. `get_extension` is
/// `[thread-safe]` and plugins call it from `process()`, so recording an
/// ask neither allocates nor locks. A hash collision only costs a line.
pub(super) struct UnofferedAsks {
    seen: [AtomicU64; UNOFFERED_SLOTS],
    queued: std::sync::atomic::AtomicU32,
}

impl UnofferedAsks {
    pub(super) fn new() -> Self {
        Self {
            seen: std::array::from_fn(|_| AtomicU64::new(0)),
            queued: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Records `id`; `true` the first time it is asked for (and the table
    /// had room).
    fn first_ask(&self, id: &[u8]) -> bool {
        let hash = id_hash(id);
        for slot in &self.seen {
            match slot.compare_exchange(0, hash, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(existing) if existing == hash => return false,
                Err(_) => {}
            }
        }
        false
    }
}

/// FNV-1a, never 0 (an empty slot).
fn id_hash(id: &[u8]) -> u64 {
    let hash = id.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    hash.max(1)
}

#[cfg(test)]
thread_local! {
    /// Lines `note_unoffered` printed on this thread, for the tests.
    pub(super) static UNOFFERED_LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Logs, once per instance and id, that the plugin asked for a host
/// extension this host doesn't offer. On the main thread the line is
/// printed directly; elsewhere (possibly the audio thread) it is copied
/// into the lock-free log queue at debug severity (stderr only), from a
/// stack buffer.
unsafe fn note_unoffered(host: *const ClapHost, id: &[u8]) {
    if host.is_null() || (*host).host_data.is_null() {
        return;
    }
    let data = ClapHostData::of(host);
    if !data.unoffered.first_ask(id) {
        return;
    }
    if std::thread::current().id() == data.thread_check.main_thread_id {
        stderr_line(format_args!(
            "[clap] {} asked for host extension {}, not offered",
            data.log_name.as_str(),
            String::from_utf8_lossy(id)
        ));
        #[cfg(test)]
        UNOFFERED_LINES.with(|n| n.set(n.get() + 1));
        return;
    }
    if data.unoffered.queued.fetch_add(1, Ordering::Relaxed) >= MAX_QUEUED_UNOFFERED {
        return;
    }
    const PREFIX: &[u8] = b"asked for host extension ";
    const SUFFIX: &[u8] = b", not offered";
    let mut msg = [0u8; 320];
    let id = &id[..id.len().min(msg.len() - PREFIX.len() - SUFFIX.len())];
    let mut len = 0;
    for part in [PREFIX, id, SUFFIX] {
        msg[len..len + part.len()].copy_from_slice(part);
        len += part.len();
    }
    data.log_queue
        .push(CLAP_LOG_DEBUG, &data.log_name, &msg[..len]);
}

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
pub(super) unsafe extern "C" fn clap_host_noop(_host: *const ClapHost) {}

/// `request_callback` (`[thread-safe]`): the plugin wants `on_main_thread`
/// called. Only flagged, since plugins call this from `process()`; the
/// GUI's next frame services it (see `PLUGIN_SERVICE_INTERVAL`).
pub(super) unsafe extern "C" fn host_request_callback(host: *const ClapHost) {
    let data = &*((*host).host_data as *const ClapHostData);
    data.readouts
        .request_attention(crate::plugin_readouts::ATTENTION_CALLBACK);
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
    let data = &*((*host).host_data as *const ClapHostData);
    data.latency_dirty.store(true, Ordering::Release);
    data.readouts
        .request_attention(crate::plugin_readouts::ATTENTION_RESTART);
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

#[cfg(test)]
mod unoffered_tests {
    use super::*;

    fn host_for(data: *const ClapHostData) -> ClapHost {
        ClapHost {
            clap_version: CLAP_VERSION,
            host_data: data as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        }
    }

    fn lines() -> usize {
        UNOFFERED_LINES.with(|n| n.get())
    }

    /// A plugin asking for the same missing extension again (every frame,
    /// say) is logged once; another id gets its own line, an offered one
    /// none, and a null id is answered null.
    #[test]
    fn each_unoffered_id_is_logged_once_per_instance() {
        let data = ClapHostData::new(std::ptr::null_mut());
        let host = host_for(&data);
        let before = lines();
        unsafe {
            for _ in 0..2 {
                assert!(clap_host_get_extension(&host, c"clap.nope/1".as_ptr()).is_null());
            }
            assert_eq!(lines(), before + 1, "two asks, one line");
            assert!(!clap_host_get_extension(&host, c"clap.log".as_ptr()).is_null());
            assert_eq!(lines(), before + 1, "an offered id logs nothing");
            clap_host_get_extension(&host, c"clap.nope/2".as_ptr());
            assert_eq!(lines(), before + 2);
            assert!(clap_host_get_extension(&host, std::ptr::null()).is_null());
        }
        // A second instance logs its own asks.
        let other = ClapHostData::new(std::ptr::null_mut());
        unsafe { clap_host_get_extension(&host_for(&other), c"clap.nope/1".as_ptr()) };
        assert_eq!(lines(), before + 3);
    }

    /// Off the main thread (where `process()` may ask) an unoffered id is
    /// recorded and queued without allocating or freeing; asked twice it
    /// is queued once, and the queue carries at most
    /// `MAX_QUEUED_UNOFFERED` such lines per instance.
    #[test]
    fn an_ask_off_the_main_thread_is_queued_once_without_allocating() {
        let queue: &'static crate::plugin_log::LogQueue =
            Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
        let mut data = ClapHostData::new(std::ptr::null_mut());
        data.log_queue = queue;
        data.log_name = crate::plugin_log::LogName::new("Fake Synth");
        struct DataPtr(*const ClapHostData);
        unsafe impl Send for DataPtr {}
        let ptr = DataPtr(&data);
        let (allocations, frees) = crate::audio_role::run_as_audio_role(move || {
            let ptr = ptr;
            let host = host_for(ptr.0);
            let ids = [
                c"clap.nope/a",
                c"clap.nope/a",
                c"clap.nope/b",
                c"clap.nope/c",
                c"clap.nope/d",
                c"clap.nope/e",
            ];
            let allocs = alloc_counter::thread_alloc_count();
            let frees = alloc_counter::thread_free_count();
            for id in ids {
                unsafe { clap_host_get_extension(&host, id.as_ptr()) };
            }
            (
                alloc_counter::thread_alloc_count() - allocs,
                alloc_counter::thread_free_count() - frees,
            )
        });
        assert_eq!((allocations, frees), (0, 0), "no allocation or free");
        let mut texts = Vec::new();
        while let Some(message) = queue.pop() {
            assert_eq!(message.severity, CLAP_LOG_DEBUG, "stderr only");
            assert_eq!(message.plugin, "Fake Synth");
            texts.push(message.text);
        }
        assert_eq!(
            texts,
            ["a", "b", "c", "d"]
                .map(|x| format!("asked for host extension clap.nope/{x}, not offered")),
            "each id once, capped at {MAX_QUEUED_UNOFFERED}"
        );
    }

    /// End to end: a plugin asking twice during `init` gets one line.
    #[test]
    fn a_loaded_plugin_asking_twice_logs_one_line() {
        use super::super::fake_plugin::{FakeFactory, FakeState};
        let state = Arc::new(FakeState::default());
        *state.asks_in_init.lock_ignore_poison() = vec![c"clap.nope/x", c"clap.nope/x"];
        let before = lines();
        let core = FakeFactory::new(state).load("Fake").expect("loads");
        assert_eq!(lines(), before + 1);
        drop(core);
    }
}
