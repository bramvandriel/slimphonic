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
//! Sampler and TriadicSynth are implemented today, as real bundled CLAP
//! plugins rather than special-cased Rust modules; see
//! `plugins/slimphony_sampler`/`plugins/slimphony_triadic_synth`).
//! `ClapInstrument` implements the same `instrument::Instrument` trait any
//! instrument slot expects, so the rest of the DAW never needs to know a
//! channel's instrument is plugin-hosted.
//!
//! Both shapes can embed a plugin's own native `clap.gui` (`ClapGui`,
//! shared between them — a Surge XT filter's own GUI is exactly as real
//! a `clap.gui` implementation as a hosted instrument's), driven from
//! `ui/effects_ui.rs`'s `draw_native_gui_or_fallback` via
//! `embedded_gui.rs`'s companion-window technique; a plugin with no
//! native GUI (or a LADSPA effect, which has no such concept at all)
//! falls back to the same generic slider panel either way. The host-
//! callback vtable is otherwise intentionally minimal —
//! `request_callback` is a no-op, so a plugin that depends on a
//! scheduled main-thread callback to finish initializing may not fully
//! come up. Good enough to host straightforward effect and instrument
//! plugins; one that needs more host cooperation than that is out of
//! scope for now.

use crate::lock::LockIgnorePoison;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::audio;
use crate::effects::{Effect, EffectControl};
use eframe::egui;

// Raw FFI struct/vtable layout lives in `crates/clap_abi` — see that
// crate's own doc comment for why it's a separate crate rather than
// a module here (shared, byte-for-byte, with both Rust-authored
// bundled plugins).
use clap_abi::*;

/// The `clap.thread-check`/`clap.thread-pool` bookkeeping a plugin's host
/// callbacks touch *while its `process()` is actually running* — the only
/// piece of the old, single `ClapHostState` genuinely reachable from the
/// audio thread (indirectly: the plugin calls back into these from inside
/// the `process()` call the audio thread itself made). Stays inline on
/// whichever struct (`ClapEffect`/`ClapInstrument`) owns the real-time
/// `render()`/`process()` call, protected by that struct's own existing
/// mutex exactly as before the `ClapGuiHostState` split below — see
/// `ClapHostData`'s own doc comment for why that split exists at all.
struct ClapThreadCheckState {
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
    /// GUI thread's own locking on the same `TrackHandle.instrument`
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
    /// This instance's own `plugin_ptr` — duplicated from the owning
    /// `ClapEffect`/`ClapInstrument`'s own field specifically so host
    /// callbacks (which only ever see `ClapHost::host_data`, not the
    /// outer Rust struct) can still call back *into* this same plugin.
    /// `clap.thread-pool`'s own `request_exec` is the one callback here
    /// that genuinely needs it, to invoke the plugin's own `exec`. Null
    /// until `instantiate`/`instantiate_instrument` sets it once the
    /// real pointer is known.
    plugin_ptr: *const ClapPlugin,
    /// Queried once, right after `clap.thread-pool` is found on the
    /// plugin (`instantiate`/`instantiate_instrument`) — `host_thread_
    /// pool_request_exec` needs this to call back into the plugin.
    /// `None` if the plugin doesn't implement `clap.thread-pool`, in
    /// which case `clap_host_get_extension` never hands out `HOST_
    /// THREAD_POOL` in the first place, so `request_exec` is never
    /// actually reachable either way.
    thread_pool_exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
}

impl ClapThreadCheckState {
    fn new() -> Self {
        Self {
            main_thread_id: std::thread::current().id(),
            pretend_audio_thread: false,
            plugin_ptr: std::ptr::null(),
            thread_pool_exec: None,
        }
    }
}

/// Everything a plugin's `clap.gui`/`clap.timer-support`/`clap.undo`/
/// `clap.preset-load` host callbacks touch — every one of those is
/// `[main-thread]`-only per spec, so unlike `ClapThreadCheckState` above,
/// nothing here is ever genuinely reachable from the audio thread.
///
/// Split out from the old combined `ClapHostState` specifically so
/// `ClapInstrument` can hand this half off to its own, separate mutex
/// (`TrackHandle::clap_gui`, via `ClapGuiState`) — before this split,
/// every single `gui_*` call (driven ~60x/sec from `ui/effects_ui.rs`
/// while a `clap.gui` window is open) needed the *same* lock the audio
/// thread holds for the whole duration of that plugin's own `process()`
/// call, not just a quick read. For a CPU-heavy plugin (Vital) that
/// lock is held long enough, often enough, that the GUI thread's own
/// `try_lock()` on it lost the race constantly — every failure degraded
/// gracefully on its own, but "constantly" is what read visually as
/// Vital's own native window flickering/rebuilding, confirmed by diffing
/// this exact code against its state from before the speed-optimization
/// pass that first introduced these `try_lock()`s (to fix a *different*,
/// audible stutter bug — see `TrackHandle::try_with_clap_instrument_mut`'s
/// own doc comment). With this split, `ClapInstrument`'s own gui_* calls
/// never touch the audio thread's lock at all, so they can go back to
/// plain blocking locks — on a mutex the audio thread never contends for
/// — without reintroducing that stutter. `ClapEffect` keeps this inline
/// (protected by its own single existing mutex, unchanged) rather than
/// also splitting it out: its own hosted-effect GUI flicker traced back
/// to an unrelated mutex (`EffectChain::slots`, already fixed) and
/// effects haven't shown this particular symptom.
struct ClapGuiHostState {
    timers: Vec<ClapHostTimer>,
    next_timer_id: u32,
    pending_resize: Option<(u32, u32)>,
    gui_closed: bool,
    /// One entry per `clap.undo` host callback the plugin has made
    /// since the last time `take_pending_undo_events` drained it —
    /// polled once per frame by `ui/effects_ui.rs`, the same "poll a
    /// pending flag/queue a host callback filled" pattern `pending_
    /// resize`/`gui_closed` above already use, extended to a `Vec`
    /// since more than one of these can genuinely arrive in one frame
    /// (a drag-driven `begin_change` immediately followed by
    /// `change_made` on mouse-up, say).
    pending_undo_events: Vec<PendingUndoEvent>,
    /// Whether this plugin subscribed to `set_can_undo`/`set_can_redo`/
    /// `set_undo_name`/`set_redo_name` push-updates via `clap_host_undo
    /// ::set_wants_context_updates`. Accepted and stored so the call
    /// itself never fails a plugin that makes it, but nothing currently
    /// *pushes* those updates back into the plugin's own `clap.undo_
    /// context` — see `host_undo_set_wants_context_updates`'s own doc
    /// comment for why that half is a deliberate, named scope cut
    /// rather than a silent gap.
    #[allow(dead_code)]
    // stored for honesty/future use; not yet read anywhere — see this field's own doc comment
    wants_undo_context_updates: bool,
    /// Set by `host_preset_load_on_error`/`host_preset_load_loaded`,
    /// polled the same way as `pending_undo_events` — `Ok(())` on
    /// success, `Err(message)` on failure, surfaced via `status_
    /// message` by whichever UI code just asked this plugin to load a
    /// preset.
    pending_preset_result: Option<Result<(), String>>,
}

impl ClapGuiHostState {
    fn new() -> Self {
        Self {
            timers: Vec::new(),
            next_timer_id: 1,
            pending_resize: None,
            gui_closed: false,
            pending_undo_events: Vec::new(),
            wants_undo_context_updates: false,
            pending_preset_result: None,
        }
    }
}

/// What `ClapHost::host_data` actually points to (a stable-address `Box`,
/// exactly as `ClapHostState` alone used to be) — bridges a plugin's host
/// callbacks to both halves of this host's own per-instance state,
/// regardless of which outer Rust lock (if any) currently guards
/// concurrent access to each half. Every `host_*` callback dispatch
/// function below reaches its own half through here, unsafely, trusting
/// that it's only ever invoked synchronously from within a call this host
/// itself made while already holding whichever lock actually owns that
/// half's memory right now — the exact same "raw pointer, implicitly
/// protected by the caller's own lock" contract the single combined
/// `ClapHostState` this replaces already relied on.
struct ClapHostData {
    thread_check: ClapThreadCheckState,
    /// Raw pointer to the gui-side state's own memory. For
    /// `ClapInstrument`, this points into a separately-`Box`-owned
    /// `ClapGuiState` reachable via `TrackHandle::clap_gui`'s own
    /// independent mutex; for `ClapEffect`, it points at an inline field
    /// on the very struct `thread_check` above lives on too, still
    /// behind that struct's own single existing mutex — see
    /// `ClapGuiHostState`'s own doc comment. Never null once
    /// `load_and_activate` finishes constructing it, since both halves
    /// are always allocated together, before `create_plugin` is ever
    /// called.
    gui: *mut ClapGuiHostState,
    /// A clone of the app's own `egui::Context`, if the caller supplied
    /// one (every real caller does — `None` only in tests that have no
    /// GUI to wake at all) — so `host_latency_changed`/`host_request_
    /// restart` can wake this app's next frame directly the moment a
    /// plugin tells the host something changed, rather than the change
    /// silently waiting for whatever unrelated reason the GUI next
    /// happens to repaint on its own. `egui::Context::request_repaint`
    /// is documented `Send`/`Sync`-safe to call from any thread, so this
    /// needs no coordination with `thread_check` above even though
    /// these two specific callbacks aren't spec'd `[main-thread]`-only
    /// the way the rest of `ClapGuiHostState`'s own callbacks are. See
    /// `plans/V.LatencyTempoMidStreamChanges.md` part 1.
    ctx: Option<egui::Context>,
}

/// Reaches the gui-side half of whichever plugin instance `host` belongs
/// to. `[main-thread]` only — every one of this pointer's callers below
/// is a `clap.gui`/`clap.timer-support`/`clap.undo`/`clap.preset-load`
/// host callback, none of which the CLAP spec ever allows off the main
/// thread, so this never races the audio thread's own access to
/// `ClapThreadCheckState`. Safety: only valid to call synchronously from
/// within a call this host itself made while already holding whichever
/// lock currently owns the target `ClapGuiHostState`'s memory — see
/// `ClapHostData`'s own doc comment.
unsafe fn gui_state_ptr(host: *const ClapHost) -> *mut ClapGuiHostState {
    (*((*host).host_data as *const ClapHostData)).gui
}

/// One `clap.undo`/`clap.undo_delta` host callback a plugin has made,
/// queued for `ui/effects_ui.rs`'s own per-frame poll (see `ClapHostState
/// ::pending_undo_events`'s own doc comment) rather than acted on
/// directly from inside the callback — these callbacks are `[main-
/// thread]` per spec, same thread this host's own UI code runs on, but
/// acting on them requires reaching `SlimphonyApp` itself (`push_app_
/// undo`/`undo`/`redo`), which `clap_host.rs` has no access to and
/// shouldn't need to.
pub(crate) enum PendingUndoEvent {
    /// A plugin's own edit just started (`begin_change`) — the host's
    /// own undo entry needs to capture state *before* this edit lands,
    /// so this is handled by pushing a snapshot immediately, not
    /// deferred to `ChangeMade`.
    BeginChange,
    /// The edit that a preceding `BeginChange` opened turned out to be
    /// abandoned — pop whatever snapshot `BeginChange` just pushed back
    /// off, the same "push then pop if it turned out to be a no-op"
    /// convention `main.rs`'s own `push_app_undo` call sites already
    /// use elsewhere.
    CancelChange,
    /// `name`/`delta`/`delta_can_undo` (the callback's own real
    /// arguments — see `host_undo_change_made`) are accepted but not
    /// stored: this host's own undo is snapshot-based (`main.rs::
    /// push_app_undo`, capturing/restoring `clap.params` values, not
    /// raw `clap.state`/delta bytes), so there's nothing here that
    /// would ever replay a delta byte-for-byte even if one were kept —
    /// see `ClapGuiHostState::pending_undo_events`'s own doc comment for
    /// the real, named limitation that implies for a plugin edit that
    /// isn't visible through its own params.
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
    let state = &mut *gui_state_ptr(host);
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
    let state = &mut *gui_state_ptr(host);
    state.gui_closed = true;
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
    // "30 Hz should be allowed" per the spec — clamp anything shorter
    // than that up to our own polling granularity rather than rejecting
    // it outright.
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
    let state = &(*((*host).host_data as *const ClapHostData)).thread_check;
    !state.pretend_audio_thread && std::thread::current().id() == state.main_thread_id
}
unsafe extern "C" fn host_is_audio_thread(host: *const ClapHost) -> bool {
    let state = &(*((*host).host_data as *const ClapHostData)).thread_check;
    state.pretend_audio_thread || std::thread::current().id() != state.main_thread_id
}
static HOST_THREAD_CHECK: ClapHostThreadCheck = ClapHostThreadCheck {
    is_main_thread: host_is_main_thread,
    is_audio_thread: host_is_audio_thread,
};

// ============================================================
// clap.latency / clap.tail — asymmetric, despite being grouped under
// one extension pair here. `clap.tail.get()` is genuinely safe to call
// fresh from either thread per spec, so `ClapEffect::tail_samples`/its
// `ClapInstrument` twin just re-query it every time they're asked — no
// bookkeeping needed. `clap.latency.get()` is not: it's `[main-thread]`
// only, but `latency_samples()` is read from the audio thread every
// block (`audio.rs::mix_callback`'s own PDC pass), so `ClapEffect`/
// `ClapInstrument` instead cache it (`latency_cache`, refreshed once
// per GUI frame by `SlimphonyApp::refresh_latency_caches` — see
// `refresh_latency_cache`'s own doc comment). That cache *does* need
// this callback to stay reliably fresh: without it, a plugin that
// changes its own latency asynchronously (not in direct response to
// something the user just clicked in that plugin's own open editor —
// see `ui/effects_ui.rs`'s own `request_repaint_after` for why the
// common case is already covered another way) while the transport is
// stopped and its editor closed could sit on a stale compensation
// value until the GUI next happens to repaint for an unrelated reason.
// `request_restart` gets the identical treatment for the same reason —
// see `plans/V.LatencyTempoMidStreamChanges.md` part 1.
// ============================================================

unsafe extern "C" fn host_latency_changed(host: *const ClapHost) {
    if let Some(ctx) = (*((*host).host_data as *const ClapHostData)).ctx.as_ref() {
        ctx.request_repaint();
    }
}
static HOST_LATENCY: ClapHostLatency = ClapHostLatency {
    changed: host_latency_changed,
};

unsafe extern "C" fn host_tail_changed(_host: *const ClapHost) {}
static HOST_TAIL: ClapHostTail = ClapHostTail {
    changed: host_tail_changed,
};

// ============================================================
// clap.note-name — `note_names` (below, on `ClapInstrument`) always
// re-queries `count`/`get` fresh on demand rather than caching a
// snapshot (same "cheap enough to just re-ask" reasoning as `clap.
// latency`/`clap.tail`'s own `changed` no-ops above), so this callback
// doesn't need to track a dirty flag either — a well-behaved plugin is
// allowed to call it (e.g. after switching drum kits), this host just
// doesn't need the notification to stay correct.
// ============================================================

unsafe extern "C" fn host_note_name_changed(_host: *const ClapHost) {}
static HOST_NOTE_NAME: ClapHostNoteName = ClapHostNoteName {
    changed: host_note_name_changed,
};

// ============================================================
// clap.note-ports (host-side half) — `supported_dialects` answers "which
// dialects can this host actually send," `rescan` means "my own port
// layout changed, re-query me." This host always sends plain CLAP note
// events (never MIDI2, never MPE) and never changes its own port setup
// at runtime, so both are simple, honest constants/no-ops.
// ============================================================

unsafe extern "C" fn host_note_ports_supported_dialects(_host: *const ClapHost) -> u32 {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}
unsafe extern "C" fn host_note_ports_rescan(_host: *const ClapHost, _flags: u32) {}
static HOST_NOTE_PORTS: ClapHostNotePorts = ClapHostNotePorts {
    supported_dialects: host_note_ports_supported_dialects,
    rescan: host_note_ports_rescan,
};

// ============================================================
// clap.thread-pool — `request_exec` is the one host callback that
// genuinely needs to call back *into* the plugin (its own `exec`), so
// unlike every other host callback here it reaches for `state.plugin_
// ptr`/`state.thread_pool_exec` rather than just flipping a flag. See
// `thread_pool.rs`'s own doc comment for the worker pool itself, and
// `instantiate`/`instantiate_instrument` for where `thread_pool_exec`
// gets populated.
// ============================================================

/// Builds the pool (spawning its worker threads — a blocking syscall
/// each) the *first* time this is called. `instantiate`/`instantiate_
/// instrument` below call this unconditionally and eagerly, on the
/// `[main-thread]`-only plugin-load path — regardless of whether the
/// plugin being loaded actually implements `clap.thread-pool` — so by
/// the time any hosted plugin's `process()` first calls `request_exec`,
/// on the real-time audio thread, the pool already exists. Without that,
/// `OnceLock::get_or_init` would run this same initializer on whichever
/// thread calls it first — which, per the CLAP spec, `request_exec` can
/// only ever be the audio thread itself, making the one-time worker-
/// thread-spawn cost land squarely on a real-time deadline instead.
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

// ============================================================
// clap.undo (draft) — every callback here just queues a `PendingUndoEvent`
// (see that enum's own doc comment) for `ui/effects_ui.rs`'s per-frame
// poll to act on; none of them touch `SlimphonyApp` directly, since
// `clap_host.rs` has no access to it (nor should it — see this module's
// own doc comment on keeping the audio/plugin-hosting layer separate
// from the session model).
// ============================================================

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
/// Accepted and stored, not acted on — see `ClapGuiHostState::wants_undo_
/// context_updates`'s own doc comment. A named scope cut: pushing this
/// host's own can-undo/can-redo/names *back* into a subscribed plugin's
/// `clap.undo_context` whenever `SlimphonyApp::app_undo_stack`/`app_
/// redo_stack` change would need `clap_host.rs` to observe every app-
/// level undo/redo action across every loaded plugin instance at once —
/// a real, larger piece of cross-module plumbing than this pass's own
/// scope (a plugin's edits joining the host's own undo history, and
/// host-requested undo/redo reaching a plugin) covers. A plugin that
/// subscribes still works correctly either way; it just never receives
/// these particular push-updates, so its own native UI's undo/redo
/// button (if it draws one from this data) may not reflect the host's
/// own state.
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

// ============================================================
// clap.preset-load (host-side half) — a plugin reports the outcome of
// an `from_location` call this host made (see `ClapEffect::load_preset`/
// `ClapInstrument::load_preset`) through these; queued the same "flag
// for the next frame's poll" way as everything else here.
// ============================================================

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

/// Queries one CLAP extension pointer on an already-instantiated
/// plugin, returning `None` for a null result — the one-liner `(plugin.
/// get_extension)(...) as *const T` null-check every extension query in
/// this file already repeats by hand; pulled out once new queries
/// (`clap.latency`/`clap.tail`/`clap.context-menu`/`clap.preset-load`/
/// `clap.thread-pool`) needed it more than twice. Existing call sites
/// (`recorder_status_ext` and friends) are left as their own hand-
/// written version rather than migrated — no functional reason to
/// touch code that already works, just to use a helper that didn't
/// exist yet when they were written.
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
        // The bundled Sampler/TriadicSynth/Parametric EQ live here, not in a
        // system CLAP dir — scanning it too means they (and any other
        // plugin dropped alongside them) show up in the generic Plugins
        // browser, not just via their special-cased "Basic" entries.
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_sampler"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_triadic_synth"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_parametric_eq"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_recorder"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_delay"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_reverb"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_drumkit"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_gate"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_compressor"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_limiter"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_wummsgeber"
        )),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/plugins/slimphony_saturation"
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
    /// Whether the descriptor's `features` list includes
    /// `CLAP_PLUGIN_FEATURE_INSTRUMENT` ("instrument") — an instrument
    /// plugin is droppable onto a channel row like the bundled Sampler/
    /// TriadicSynth, never onto an effect chain (it has no audio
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

/// Cached across the whole process — see `ladspa::scan_plugins`'s own
/// doc comment (same reasoning, same fix, same motivating "many short-
/// lived `SlimphonyApp` instances in the test suite" cost).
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
            // A bundled plugin's own `plugins/slimphony_*` directory and
            // `~/.clap` (`tools/install_clap_plugins.sh` symlinks the
            // former into the latter, so third-party hosts can find them
            // too) both appear in `default_search_paths()` above, so the
            // loop can dlopen the exact same plugin twice — same
            // `plugin_id`, just reached via two different paths. A CLAP
            // plugin's own `id` is spec'd globally unique, so that's the
            // right key to dedupe on (not `path`, which would treat the
            // symlink and its target as different plugins and keep both).
            // Keeps whichever copy was found first — the explicit
            // `plugins/slimphony_*` entry, since `default_search_paths()`
            // lists those before `~/.clap`.
            let mut seen_ids = std::collections::HashSet::new();
            found.retain(|p| seen_ids.insert(p.plugin_id.clone()));
            found.sort_by_key(|a| a.name.to_lowercase());
            found
        })
        .clone()
}

/// Every plugin exported by one specific `.clap` file — inits the entry
/// point and reads each descriptor. Goes through `load_library_cached`
/// (not a fresh, function-scoped `libloading::Library`) and never calls
/// `entry.deinit()` — this used to load its own separate copy and let
/// it `dlclose()` when the function returned, on the theory that the
/// CLAP spec's own "quickly load and unload a DSO for scanning its
/// plugins" language (`clap_plugin_entry::init`'s own upstream comment)
/// endorsed that. It doesn't: that comment is about the CLAP-level
/// init/deinit protocol allowing a re-init later, not about whether
/// actually `dlclose()`-ing the underlying shared object is safe on
/// Linux — it isn't, for a plugin whose GUI toolkit pulled in a
/// proprietary GPU driver mid-process (see `LeakedLibrary`'s own doc
/// comment, which already documents a real, confirmed crash from
/// exactly this while `dlclose`-ing Vital). This scan path hit the
/// exact same crash class — confirmed via `coredumpctl`: an
/// intermittent test-suite segfault, always inside Vital's own code, at
/// the same instruction every time, only ever under the default
/// multi-threaded test runner where this scan (every test that touches
/// `scan_plugins`/`SlimphonyApp::new` runs it) races other concurrent
/// work. Per spec, calling `entry.init()` again later when a plugin is
/// actually instantiated (`load_and_activate`) is always safe and a
/// no-op if already initialized — so leaving it initialized forever,
/// same as the library mapping itself, costs nothing.
pub fn plugins_in_file(path: &std::path::Path) -> Vec<ClapPluginInfo> {
    if path.extension().and_then(|e| e.to_str()) != Some("clap") {
        return Vec::new();
    }
    let mut found = Vec::new();
    // See `CLAP_ENTRY_LOCK`'s own doc comment — held for this whole
    // scan, same as `load_and_activate`'s own hold for a real load.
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
        // No `entry.deinit()` — see this function's own doc comment.
    }
    found
}

unsafe extern "C" fn clap_host_get_extension(
    _host: *const ClapHost,
    id: *const c_char,
) -> *const c_void {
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

/// `host.request_restart()` — a plugin's general-purpose "please
/// deactivate then reactivate me, something changed that needs it" ask
/// (a latency change that needs the deactivate/setupProcessing/activate
/// bracket to actually finish applying internally is the canonical
/// example, but the spec allows it for any reason). This host doesn't
/// actually perform that cycle — doing so safely needs to happen from
/// the main thread, outside of a plugin's own callback, the same
/// "post a flag, act on it next frame" shape `ClapGuiHostState`'s
/// `pending_resize`/`gui_closed` already use for other plugin-initiated
/// requests, and no such flag/consumer exists yet. What this *does* do:
/// wake the GUI's own next frame (same mechanism as `host_latency_
/// changed`, same reasoning), so a plugin whose latency changed for a
/// reason that doesn't need the full bracket — the common case, since
/// `latency_samples()` itself is re-queried fresh every GUI frame
/// regardless — gets its compensation corrected promptly rather than
/// only on whatever unrelated repaint happens to come next. See `plans/
/// V.LatencyTempoMidStreamChanges.md` part 1 and part 3 for why this
/// narrower fix was the one actually built, not the full restart cycle.
unsafe extern "C" fn host_request_restart(host: *const ClapHost) {
    if let Some(ctx) = (*((*host).host_data as *const ClapHostData)).ctx.as_ref() {
        ctx.request_repaint();
    }
}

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
        let bytes = unsafe {
            std::slice::from_raw_parts(&event as *const T as *const u8, std::mem::size_of::<T>())
        };
        self.arena.extend_from_slice(bytes);
        self.offsets.push(offset);
    }

    /// Empties both buffers for reuse without releasing their allocated
    /// capacity — `ClapEffect`/`ClapInstrument` each keep one `EventList`
    /// as a struct field and call this at the top of every `process`/
    /// `render` instead of building a fresh `EventList::default()` (a
    /// zero-capacity `Vec` pair that would otherwise reallocate on the
    /// very first event of every single block).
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
unsafe extern "C" fn out_events_try_push(
    _list: *const ClapOutputEvents,
    _event: *const ClapEventHeader,
) -> bool {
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
    host_data: Box<ClapHostData>,
    plugin_ptr: *const ClapPlugin,
    in_bufs: Vec<Vec<f32>>,
    out_bufs: Vec<Vec<f32>>,
    /// The plugin's own declared second input port (`clap.audio-ports`
    /// index 1) — empty when it declares none. Same per-channel `Vec<
    /// Vec<f32>>` shape as `in_bufs` (which stays index-0-only, exactly
    /// as before), filled from `process_with_sidechain`'s own
    /// `sidechain: Option<&[f32]>` argument instead of from `buffer` —
    /// see that method's own doc comment. `plans/P.Sidechain.md`.
    sidechain_in_bufs: Vec<Vec<f32>>,
    /// Raw pointers into `sidechain_in_bufs`, same "sized once, just
    /// overwritten every `process()`" reasoning as `in_ptrs` below.
    sidechain_in_ptrs: Vec<*mut f32>,
    /// Raw pointers into `in_bufs`/`out_bufs`'s own per-channel buffers —
    /// sized once here at construction (same length as `in_bufs`/
    /// `out_bufs`) and just overwritten in place at the top of every
    /// `process()` call, rather than a fresh `.collect()` into a new
    /// `Vec` every block (a real per-block heap allocation on the audio
    /// thread — see `AUDIO_REVIEW.md` finding #3).
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
    /// Reused across every `process()` call (`.clear()`d at the top of
    /// each, keeping its allocated capacity) instead of a fresh
    /// `EventList::default()` per block — see `EventList::clear`'s own
    /// doc comment.
    pending_events: EventList,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    last_values: Vec<f32>,
    steady_time: i64,
    max_block: usize,
    /// The engine's own transport state, refreshed once per block by
    /// `Effect::set_transport` (`EffectChain::process` calls it
    /// immediately before `process` below) — `None` until the first
    /// call, which only ever happens before this effect has processed
    /// any real audio. Forwarded into the real CLAP `transport` field
    /// exactly like `ClapInstrument::render` already does for
    /// instruments, so any hosted CLAP effect (not just a first-party
    /// one) can use the standard mechanism to sync to the transport —
    /// the bundled Recorder is the first consumer, arming itself to
    /// start capturing exactly when playback starts.
    transport: Option<(crate::instrument::TransportInfo, u64)>,
    /// Cached once at construction, same "two extension-pointer lookups
    /// up front rather than per-call" convention `ClapInstrument`'s own
    /// `sampler_playhead_ext`/`gui_ext` already use — `None` for every
    /// hosted effect except the bundled Recorder. See `recorder_status`/
    /// `set_recorder_output_dir`/`recorder_last_take_path`.
    recorder_status_ext: Option<*const ClapPluginRecorderStatus>,
    recorder_control_ext: Option<*const ClapPluginRecorderControl>,
    /// Cached `com.slimphony.dynamics.meter` extension pointer — `None`
    /// for every hosted effect except the three bundled Dynamics
    /// plugins. See `dynamics_meter`.
    dynamics_meter_ext: Option<*const ClapPluginDynamicsMeter>,
    /// `clap.latency`/`clap.tail`/`clap.context-menu`/`clap.preset-load`
    /// — queried once at construction, same "cache the extension
    /// pointer, not just a bool" convention as `recorder_status_ext`
    /// above. See `latency_samples`/`tail_samples`/`context_menu_*`/
    /// `load_preset` for where each is actually used.
    latency_ext: Option<*const ClapPluginLatency>,
    /// Backs `latency_samples`'s cached read — see that method's own
    /// doc comment for why it's not just calling `latency_ext` fresh
    /// every time the way it used to.
    latency_cache: AtomicU32,
    #[allow(dead_code)]
    // queried and kept for parity with `latency_ext`; `tail_samples()` below has no UI consumer yet — see that method's own doc comment
    tail_ext: Option<*const ClapPluginTail>,
    context_menu_ext: Option<*const ClapPluginContextMenu>,
    preset_load_ext: Option<*const ClapPluginPresetLoad>,
    /// This effect's own most recent `process()` return status
    /// (`CLAP_PROCESS_*`) — written from the audio thread after every
    /// call, so a plain `AtomicI32` rather than a lock: real-time-safe
    /// to write, and cheap enough to read from the GUI thread too. Not
    /// currently read anywhere (see this field's own doc comment on
    /// why an unconditional `eprintln!` on `CLAP_PROCESS_ERROR` from
    /// inside the audio callback would itself be a real-time-safety
    /// hazard) — tracked correctly so a future consumer (a status-bar
    /// warning, a CPU-skip-when-quiet optimization keyed off `_SLEEP`/
    /// `_TAIL`) has real data to read instead of needing to add the
    /// tracking itself first.
    last_process_status: AtomicI32,
    /// `clap.gui`/`clap.timer-support` embedding state — see `ClapGui`'s
    /// own doc comment. A hosted *effect* (a Surge XT filter, say) can
    /// implement `clap.gui` exactly as validly as an instrument can;
    /// this is what actually lets `ui/effects_ui.rs` offer it a Native
    /// tab too, not just the bundled/third-party instruments.
    gui: ClapGui,
    /// `clap.gui`/`clap.timer-support`/`clap.undo`/`clap.preset-load`
    /// host-callback bookkeeping — see `ClapGuiHostState`'s own doc
    /// comment for why this stays inline here (rather than moving to a
    /// separate lock the way `ClapInstrument`'s own copy does): effects
    /// haven't shown the audio/GUI-thread lock-contention symptom that
    /// split was built to fix.
    gui_host_state: Box<ClapGuiHostState>,
    /// Meter/recorder values polled after every `process()` for the GUI
    /// to read without this instance's mutex — see `plugin_readouts`.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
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
            // Same safety net `ClapInstrument`'s own `Drop` has — see
            // its doc comment. Effects couldn't reach this state before
            // `ClapGui` existed (nothing ever created a GUI for one);
            // now that they can, dropping an effect slot whose Native
            // tab was open needs the same cleanup.
            if self.gui.created {
                self.gui_destroy();
            }
            let plugin = &*self.plugin_ptr;
            // See `ClapThreadCheckState::pretend_audio_thread` — `stop_processing`
            // is spec'd `[audio-thread]` but this always runs wherever the
            // effect chain's `Mutex<EffectChain>` last gets dropped from
            // — possibly the real audio callback thread itself, so this
            // deliberately does *not* take `CLAP_ENTRY_LOCK` (a genuine
            // blocking `Mutex`, unlike everything else the audio thread
            // touches, which only ever `try_lock()`s — see CLAUDE.md's
            // own real-time-safety rule). `destroy()` here operates on
            // this one instance only, never the shared entry (no
            // `entry.deinit()` below), so it doesn't need that lock's
            // protection the way loading a *new* instance does.
            self.host_data.thread_check.pretend_audio_thread = true;
            (plugin.stop_processing)(self.plugin_ptr);
            self.host_data.thread_check.pretend_audio_thread = false;
            (plugin.deactivate)(self.plugin_ptr);
            (plugin.destroy)(self.plugin_ptr);
            // No `entry.deinit()` (and no `entry_ptr` field left to call
            // it through) — the underlying `.clap`'s entry is a shared,
            // cached `LeakedLibrary` (`load_library_cached`), quite
            // possibly still backing *other*, still-live instances of
            // this same plugin (another track using the same effect,
            // say). Deinit-ing it here on just this one instance's own
            // drop would tear down state they still depend on — a real,
            // confirmed contributor (via `coredumpctl`) to intermittent
            // test-suite segfaults, always inside a plugin's own code,
            // only under the default multi-threaded test runner where a
            // drop on one thread could race a concurrent instantiation
            // of the same plugin on another. See `plugins_in_file`'s own
            // doc comment for the fuller "never deinit a shared, leaked
            // library" reasoning this now applies consistently to every
            // call site that used to deinit one.
        }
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

    fn latency_samples(&self) -> u32 {
        ClapEffect::latency_samples(self)
    }

    fn refresh_latency_cache(&self) {
        ClapEffect::refresh_latency_cache(self)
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

        // Same per-channel fill as the main port above, just sourced
        // from `sidechain` (another track's own interleaved output)
        // instead of `buffer` — silence when nothing's connected but
        // the plugin still declared the port, matching the plugins'
        // own "no signal here" fallback for a genuinely absent source.
        // A channel-count mismatch degrades the same way the main
        // port's own `n_in < 2` branch already does: mono-downmixed
        // from whatever `sidechain` actually carries.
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
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                self.pending_events.push(ClapEventParamValue {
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
        let in_events = ClapInputEvents {
            ctx: &mut self.pending_events as *mut EventList as *mut c_void,
            size: events_size,
            get: events_get,
        };
        let out_events = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: out_events_try_push,
        };

        // Same real `clap.transport` event `ClapInstrument::render`
        // already sends — see `Effect::set_transport`'s own doc comment
        // for why this exists. `None` only before the very first block
        // this instance ever processes (`EffectChain::process` always
        // calls `set_transport` first from then on).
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
            let plugin = &*self.plugin_ptr;
            self.last_process_status.store(
                (plugin.process)(self.plugin_ptr, &process),
                Ordering::Relaxed,
            );
        }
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

/// One `clap.context-menu` item, decoded from whatever raw `item_kind`/
/// `item_data` a plugin's own `populate` handed the builder callbacks
/// below into something `ui/effects_ui.rs` can draw directly with
/// `egui::Ui::menu_button`/`selectable_label`/`separator` without
/// touching the raw ABI itself.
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

/// One `clap.note-name` entry, decoded from the raw `ClapNoteName` —
/// see `ClapInstrument::note_names`. `port`/`key`/`channel` are each
/// independently `-1` for "every port/key/channel" (the same wildcard
/// convention `clap.note-ports` uses for ports), so a plugin can name
/// one specific key or a whole range with a single entry.
#[derive(Clone)]
pub struct ClapNoteNameEntry {
    pub name: String,
    #[allow(dead_code)]
    // faithfully kept from the raw extension entry even though this host's own single-port/single-channel piano roll has no use for it yet — see `piano_roll::draw_panel`'s own note on ignoring these
    pub port: i16,
    pub key: i16,
    #[allow(dead_code)] // see `port`'s own doc comment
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
/// `builder.ctx` is a `*mut Vec<ClapMenuItem>` for the whole `populate`
/// call's duration — see `ClapEffect::context_menu_populate`/`ClapInstrument
/// ::context_menu_populate`, the only two places that ever construct one.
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
    /// A cached read of `clap.latency` — `0` for a plugin that doesn't
    /// implement it. **Not** a live call into the plugin: `clap_plugin_
    /// latency::get()` is spec'd `[main-thread]`, but this is called
    /// from the audio thread every block (`audio.rs::mix_callback`'s own
    /// PDC pass), so calling the real thing here would violate that —
    /// observed live as a real bug (a genuinely thread-checked
    /// third-party plugin printing/asserting on it). See `refresh_
    /// latency_cache` for the one place the real value is fetched.
    pub fn latency_samples(&self) -> u32 {
        self.latency_cache.load(Ordering::Relaxed)
    }
    /// The real, main-thread-only `clap.latency.get()` call — refreshes
    /// `latency_cache`, which `latency_samples` then just reads. Called
    /// once per GUI frame, for every loaded slot, by `SlimphonyApp`
    /// (main thread) — never from the audio thread.
    pub fn refresh_latency_cache(&self) {
        let value = match self.latency_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        };
        self.latency_cache.store(value, Ordering::Relaxed);
    }
    /// Not read anywhere yet — a real, future consumer (an offline
    /// bounce/export feature's own "render this much extra tail past
    /// the last note" need, or a live CPU-skip-when-quiet optimization)
    /// would call this, but neither exists in this codebase today. See
    /// `plans/L.ClapExtensionsReview.md`'s own "Tier 1 #2" for the full
    /// reasoning on why this is tracked now anyway.
    #[allow(dead_code)]
    pub fn tail_samples(&self) -> u32 {
        match self.tail_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        }
    }
    /// This effect's own most recent `process()` return status
    /// (`CLAP_PROCESS_*`, `crates/clap_abi`) — not read anywhere yet;
    /// see `last_process_status` (the field)'s own doc comment for why
    /// an unconditional log-on-error from inside the audio callback
    /// would itself be a real-time-safety hazard, and what a real
    /// future consumer would look like.
    #[allow(dead_code)]
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }

    /// Whether this plugin declared a usable second (sidechain) input
    /// port — checked once at construction (`instantiate`), not
    /// re-queried per call. Gates the Routing tab
    /// (`ui/effects_ui.rs`) the same way `ClapGui::supported` gates the
    /// Native tab. `plans/P.Sidechain.md`.
    pub fn has_sidechain_port(&self) -> bool {
        !self.sidechain_in_bufs.is_empty()
    }

    /// Whether this effect implements `clap.context-menu` at all — `ui/
    /// effects_ui.rs` only bothers building a right-click menu when this
    /// is true.
    pub fn context_menu_supported(&self) -> bool {
        self.context_menu_ext.is_some()
    }
    /// Asks the plugin for its own menu items for `target_kind`/
    /// `target_id` (`CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL`/`_PARAM`,
    /// `target_id` meaningless for `GLOBAL`) — empty if unsupported or
    /// the plugin has nothing to offer for this particular target.
    pub fn context_menu_populate(&self, target_kind: u32, target_id: u32) -> Vec<ClapMenuItem> {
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
    /// Tells the plugin to actually carry out `action_id` (an id handed
    /// back from one of `context_menu_populate`'s own items) — called
    /// when the user clicks a menu entry this host drew from that list.
    pub fn context_menu_perform(&self, target_kind: u32, target_id: u32, action_id: u32) -> bool {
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

    /// Whether this effect implements `clap.preset-load` — `ui/
    /// effects_ui.rs`'s wrapper bar only shows a "Load preset" field
    /// when this is true.
    pub fn preset_load_supported(&self) -> bool {
        self.preset_load_ext.is_some()
    }
    /// Asks the plugin to load whatever preset lives at `path` on disk
    /// (`CLAP_PRESET_DISCOVERY_LOCATION_FILE`, this host's own only
    /// supported location kind — see that constant's own doc comment in
    /// `crates/clap_abi` for why full preset-discovery-factory browsing
    /// is out of scope). The return value is only whether the *call*
    /// itself was accepted; success/failure arrives asynchronously via
    /// `host_preset_load_loaded`/`_on_error`, polled through `take_
    /// preset_result`.
    pub fn load_preset(&self, path: &str) -> bool {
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
    /// Drains whatever `clap_host_preset_load` result arrived since the
    /// last poll — `Some(Ok(()))`/`Some(Err(message))` once, then `None`
    /// again until another `load_preset` call resolves.
    pub fn take_preset_result(&mut self) -> Option<Result<(), String>> {
        self.gui_host_state.pending_preset_result.take()
    }

    /// Drains whatever `clap.undo` host callbacks this plugin has made
    /// since the last poll — see `PendingUndoEvent`'s own doc comment
    /// for what each variant means and `ui/effects_ui.rs`'s own per-
    /// frame call site for how they turn into real `SlimphonyApp::
    /// push_app_undo`/`undo`/`redo` calls.
    pub fn drain_undo_events(&mut self) -> Vec<PendingUndoEvent> {
        std::mem::take(&mut self.gui_host_state.pending_undo_events)
    }

    /// This slot's own `clap.params` id for `slot.controls[index]` —
    /// `ui/effects_ui.rs`'s generic param panel needs the *real* CLAP
    /// id (not just this list's own position) to build a correct
    /// `CLAP_CONTEXT_MENU_TARGET_KIND_PARAM` target, since a plugin's
    /// own param ids aren't guaranteed to be sequential/positional.
    pub fn param_id_at_index(&self, index: usize) -> Option<u32> {
        self.param_ids.get(index).copied()
    }

    /// Polls the bundled Recorder's own `com.slimphony.recorder.status`
    /// extension — `None` for any other hosted effect (LADSPA, a
    /// third-party CLAP effect, or a CLAP effect that just doesn't
    /// implement this Slimphony-specific extension). `[main-thread]`;
    /// called once per frame from `ui/recorder_ui.rs` to draw its own
    /// arm/record state and level meter, same cost class as
    /// `ClapInstrument::sampler_playhead`.
    /// The GUI's lock-free view of this instance's meter/recorder values.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

    /// Polls this plugin's own meter/recorder extensions (cheap plugin-
    /// side reads) and stores the values for the GUI — called on the
    /// audio thread right after `process()`, so the GUI never needs the
    /// instance mutex for them.
    fn publish_readouts(&self) {
        if self.dynamics_meter_ext.is_some() {
            self.readouts
                .set_gain_reduction_db(self.dynamics_meter().map(|m| m.gain_reduction_db));
        }
        if self.recorder_status_ext.is_some() {
            self.readouts.set_recorder(self.recorder_status().map(|s| {
                crate::plugin_readouts::RecorderReadout {
                    state: s.state,
                    frames_captured: s.frames_captured,
                    peak_level: s.peak_level,
                    overrun_count: s.overrun_count,
                    pre_roll_seconds: s.pre_roll_seconds,
                }
            }));
        }
    }

    pub fn recorder_status(&self) -> Option<ClapRecorderStatus> {
        let ext = self.recorder_status_ext?;
        let mut status = ClapRecorderStatus::default();
        unsafe {
            let ext = &*ext;
            if (ext.get)(self.plugin_ptr, &mut status) {
                Some(status)
            } else {
                None
            }
        }
    }

    /// The most recently *finished* take's file path, if the plugin has
    /// one to report and implements this extension — called once right
    /// after `recorder_status().state` transitions from Recording back
    /// to Idle, so the host can add it to the project's sample library.
    pub fn recorder_last_take_path(&self) -> Option<std::path::PathBuf> {
        let ext = self.recorder_status_ext?;
        unsafe {
            let ext = &*ext;
            let needed = (ext.get_last_take_path)(self.plugin_ptr, std::ptr::null_mut(), 0);
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let written =
                (ext.get_last_take_path)(self.plugin_ptr, buf.as_mut_ptr(), buf.len() as u32);
            buf.truncate(written as usize);
            String::from_utf8(buf).ok().map(std::path::PathBuf::from)
        }
    }

    /// Polls a bundled Dynamics plugin's own `com.slimphony.dynamics.
    /// meter` extension — `None` for any other hosted effect (LADSPA, a
    /// third-party CLAP effect, or a CLAP effect that doesn't implement
    /// this Slimphony-specific extension). `[main-thread]`; called once
    /// per frame from `ui/gate_ui.rs`/`compressor_ui.rs`/`limiter_ui.rs`
    /// to drive their own gain-reduction meter and transfer-curve graph,
    /// same cost class as `recorder_status`.
    pub fn dynamics_meter(&self) -> Option<ClapDynamicsMeter> {
        let ext = self.dynamics_meter_ext?;
        let mut meter = ClapDynamicsMeter::default();
        unsafe {
            let ext = &*ext;
            if (ext.get)(self.plugin_ptr, &mut meter) {
                Some(meter)
            } else {
                None
            }
        }
    }

    /// Tells the bundled Recorder which directory to write its next
    /// take(s) into — a no-op for any hosted effect that doesn't
    /// implement `com.slimphony.recorder.control`. `[main-thread]`;
    /// called by `ui/recorder_ui.rs` once when its panel first sees a
    /// project directory available (a CLAP effect has no notion of "the
    /// project folder" on its own — see that extension's own doc
    /// comment in `crates/clap_abi`).
    pub fn set_recorder_output_dir(&self, dir: &std::path::Path) {
        let Some(ext) = self.recorder_control_ext else {
            return;
        };
        let text = dir.to_string_lossy();
        let bytes = text.as_bytes();
        unsafe {
            let ext = &*ext;
            (ext.set_output_dir)(self.plugin_ptr, bytes.as_ptr(), bytes.len() as u32);
        }
    }

    /// Asks the plugin to finalize its always-rolling pre-roll buffer as
    /// a brand-new take right now, retroactively — `ui/recorder_ui.rs`'s
    /// "Capture" button. Returns `false` (also if the extension isn't
    /// present at all) when a normal take is already in progress, or the
    /// plugin has nothing buffered yet.
    pub fn capture_now(&self) -> bool {
        let Some(ext) = self.recorder_control_ext else {
            return false;
        };
        unsafe { ((&*ext).capture_now)(self.plugin_ptr) }
    }

    // `clap.gui`/`clap.timer-support` — thin delegations to `self.gui`
    // (`ClapGui`, shared with `ClapInstrument` above); see that type's
    // own doc comments for what each of these actually does. Identical
    // in shape to `ClapInstrument`'s own — not shared as trait methods
    // between the two (see `ui/effects_ui.rs`'s `PluginGuiAccess` for
    // where that seam actually lives instead, on the UI side).
    pub fn gui_supported(&self) -> bool {
        self.gui.supported(self.plugin_ptr)
    }
    pub fn gui_create(&mut self) -> Option<(u32, u32)> {
        self.gui.create(self.plugin_ptr)
    }
    pub fn gui_embed(&mut self, x11_window: u64) -> bool {
        self.gui.embed(self.plugin_ptr, x11_window)
    }
    pub fn gui_show(&mut self) {
        self.gui.show(self.plugin_ptr)
    }
    pub fn gui_hide(&mut self) {
        self.gui.hide(self.plugin_ptr)
    }
    pub fn gui_set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui.set_size(self.plugin_ptr, width, height)
    }
    pub fn gui_pump(&mut self) {
        self.gui.pump(self.plugin_ptr, &mut self.gui_host_state)
    }
    pub fn gui_take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.gui.take_pending_resize(&mut self.gui_host_state)
    }
    pub fn gui_was_closed(&mut self) -> bool {
        self.gui.was_closed(&mut self.gui_host_state)
    }
    pub fn gui_destroy(&mut self) {
        self.gui.destroy(self.plugin_ptr, &mut self.gui_host_state)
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
    /// The audio-side half `ClapHost::host_data` points at — see
    /// `ClapHostData`'s own doc comment. Each final caller
    /// (`instantiate`/`instantiate_instrument`) embeds this directly on
    /// its own `ClapEffect`/`ClapInstrument`, unchanged from before this
    /// was split.
    host_data: Box<ClapHostData>,
    /// The gui-side half `host_data.gui` points into — see
    /// `ClapGuiHostState`'s own doc comment for why `ClapEffect` keeps
    /// this inline (as one more field on itself, still behind its own
    /// single mutex) while `ClapInstrument` hands it off to a separate,
    /// independently-locked `ClapGuiState` instead.
    gui_host_state: Box<ClapGuiHostState>,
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

/// Serializes every call into a loaded CLAP `.clap`'s own entry point,
/// factory, or plugin-lifecycle functions across the whole process —
/// scanning (`plugins_in_file`) and real instantiation
/// (`load_and_activate`) alike. The CLAP spec itself forbids calling
/// `entry.init()`/`deinit()` concurrently with each other or with *any*
/// other CLAP-related symbol from the same DSO (`clap/entry.h`'s own
/// doc comment) — a rule the real app trivially satisfies just by only
/// ever doing this from its one GUI thread, but the default `cargo
/// test` runner does not: many tests each construct their own
/// `SlimphonyApp`/load their own bundled or discovered instrument
/// concurrently. Removing the "never actually unload a plugin"
/// violations (`plugins_in_file` used to `dlclose` its own scan copy;
/// both `ClapEffect`/`ClapInstrument`'s own `Drop` used to `entry.
/// deinit()` a library other live instances could still be sharing)
/// reduced but did not eliminate a long-standing intermittent test-
/// suite segfault (confirmed via `coredumpctl`, always inside a real
/// third-party plugin's own code — Vital — at the identical
/// instruction every time, exactly the signature of two threads racing
/// inside the same DSO's own init/scan code). This lock closes the
/// rest of it: plugin *loading* is rare and cheap enough that
/// serializing it globally costs nothing real — it never touches the
/// audio thread's own per-block `process()` call, which still only
/// ever `try_lock()`s (see `effects::EffectChain::process`).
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

/// Every plugin `.so`/`.clap` file loaded so far this session, keyed by
/// the exact path it was loaded from — so opening several instances of
/// the same plugin (ten Vital instances, say) only ever `dlopen`s the
/// underlying file once instead of once per instance, each entry then
/// shared via a cloned `Arc`. Combined with `LeakedLibrary` never
/// actually unloading anything, this also means there's at most one
/// mapped copy of any given plugin file's code for the whole process,
/// however many instances of it get added/removed over the session.
fn library_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Arc<LeakedLibrary>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// `libloading::Library::new` (and `os::unix::Library::new`) both
/// `dlopen` with `RTLD_LAZY` by default — meaning a loaded plugin's own
/// external symbol references (into libc, libm, its own other shared
/// deps, ...) aren't actually resolved until the *first* call into
/// each one, whenever that happens to be. That first call runs through
/// the dynamic linker's own runtime resolver (`_dl_runtime_resolve`),
/// which takes the same process-wide lock `dlopen`/`dlsym` themselves
/// use — so if that first, lazy resolution happens to land on the
/// *audio* thread (an already-loaded plugin calling some external
/// function for the first time, mid-block) at the same moment the GUI
/// thread is `dlopen`/`dlsym`-ing a *different*, newly-added plugin,
/// both threads are inside the dynamic linker's own internal state at
/// once. Reported directly as a real, reproducible segfault inside
/// `dlsym` itself, loading a new instrument while the song was
/// playing. `RTLD_NOW` (eager binding) resolves every external symbol
/// once, right here, at load time — always on this same, already-
/// serialized (`CLAP_ENTRY_LOCK`) main-thread path — so a loaded
/// plugin's own code never touches the dynamic linker again for the
/// rest of the process, no matter which thread calls into it or when.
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

/// Loads `path` via `library_cache`, `dlopen`-ing it only the first time
/// any plugin instance asks for this exact path this session.
/// `[main-thread]` — same as every other plugin-instantiation entry
/// point that calls this.
unsafe fn load_library_cached(path: &std::path::Path) -> Result<Arc<LeakedLibrary>, String> {
    let mut cache = library_cache().lock_ignore_poison();
    if let Some(lib) = cache.get(path) {
        return Ok(lib.clone());
    }
    let lib = Arc::new(LeakedLibrary::new(open_library_eager(path)?));
    cache.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

unsafe fn load_and_activate(
    path: &std::path::Path,
    plugin_id: &str,
    name: &str,
    sample_rate: u32,
    max_block: usize,
    ctx: Option<egui::Context>,
) -> Result<LoadedClapPlugin, String> {
    // See `CLAP_ENTRY_LOCK`'s own doc comment — held for the whole load,
    // dropped automatically on every return path (including the early
    // `?`s below).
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
        // No `entry.deinit()` on any failure path below — `lib` is a
        // shared, cached `LeakedLibrary` (`load_library_cached`), quite
        // possibly already backing other, already-running instances of
        // this same plugin; deinit-ing it out from under them on THIS
        // one instance's own failure would tear down state they still
        // depend on. Leaving it initialized forever, same as the
        // library mapping itself, costs nothing — see `plugins_in_file`
        // 's own doc comment for the fuller "never deinit a shared,
        // leaked library" reasoning (this was a real, confirmed
        // contributor to `coredumpctl`-diagnosed test-suite segfaults).
        return Err(format!("{name} has no plugin factory"));
    }
    let factory = &*factory_ptr;

    let plugin_id_c = CString::new(plugin_id).map_err(|e| e.to_string())?;

    let host_strings = ClapHostStrings::new();
    // Both boxed so the plugin can hold pointers into them (via
    // `ClapHost::host_data`) for its whole lifetime and call back into
    // either any time (`clap.gui`'s request_resize/closed, `clap.timer-
    // support`'s register_timer, ...) — both must exist before
    // `create_plugin` in case the plugin queries host extensions
    // synchronously during creation. See `ClapHostData`'s own doc
    // comment for why this is two separate allocations rather than one.
    let mut gui_host_state = Box::new(ClapGuiHostState::new());
    let gui_host_state_ptr: *mut ClapGuiHostState = &mut *gui_host_state;
    let mut host_data = Box::new(ClapHostData {
        thread_check: ClapThreadCheckState::new(),
        gui: gui_host_state_ptr,
        ctx,
    });
    let host_data_ptr: *mut ClapHostData = &mut *host_data;

    // Boxed so its heap address stays stable for the plugin's whole
    // lifetime — the plugin captures this pointer in `create_plugin` and
    // may call back into it (via `get_extension` etc.) any time afterward.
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
        request_callback: clap_host_noop,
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
    // `start_processing` is spec'd `[audio-thread]` — see
    // `ClapThreadCheckState::pretend_audio_thread` for why answering
    // `clap.thread-check` this way here is safe despite `load_and_activate`
    // itself always running on the main/GUI thread.
    host_data.thread_check.pretend_audio_thread = true;
    let started = (plugin.start_processing)(plugin_ptr);
    host_data.thread_check.pretend_audio_thread = false;
    if !started {
        return Err(format!("{name} failed to start processing"));
    }

    Ok(LoadedClapPlugin {
        library: lib,
        host,
        host_strings,
        host_data,
        gui_host_state,
        plugin_ptr,
    })
}

/// Parameters: enumerate once at load time and mirror each into a shared
/// atomic the GUI writes directly — refreshed into `CLAP_EVENT_PARAM_
/// VALUE` events each block by whichever of `ClapEffect`/`ClapInstrument`
/// owns this plugin instance.
unsafe fn enumerate_params(
    plugin_ptr: *const ClapPlugin,
) -> (Vec<u32>, Vec<Arc<AtomicF32>>, Vec<f32>, Vec<EffectControl>) {
    let plugin = &*plugin_ptr;
    let mut controls = Vec::new();
    let mut param_ids = Vec::new();
    let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
    let mut last_values: Vec<f32> = Vec::new();
    let params_ext = (plugin.get_extension)(plugin_ptr, CLAP_EXT_PARAMS.as_ptr() as *const c_char)
        as *const ClapPluginParams;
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
            controls.push(EffectControl::new(
                name,
                atomic,
                param_info.min_value as f32,
                param_info.max_value as f32,
                default,
            ));
        }
    }
    (param_ids, param_atomics, last_values, controls)
}

/// Loads `info` for real: dlopens its `.clap`, creates the specific
/// plugin by id, activates and starts processing it, reads its main
/// audio ports' channel counts and its `params` extension (if any) for
/// the GUI-facing control list.
pub fn instantiate(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
    ctx: Option<egui::Context>,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Eager, off-audio-thread `clap.thread-pool` init — see `global_
    // thread_pool`'s own doc comment for why this must happen here
    // rather than being left lazy.
    let _ = global_thread_pool();
    unsafe {
        let loaded = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
            ctx,
        )?;
        let plugin_ptr = loaded.plugin_ptr;
        let plugin = &*plugin_ptr;

        // Assume a single main *output* port — true of essentially every
        // effect plugin — but the *input* side now looks for a second
        // (sidechain) port too: `clap.audio-ports` is already array-
        // based at the wire-format level (`ClapProcess::audio_inputs` +
        // count), the gap was only ever this host never asking past
        // index 0 — see `plans/P.Sidechain.md`. No audio-ports
        // extension means "no audio I/O", which for an effect plugin
        // would be unusual but not impossible.
        let mut in_channels = 0usize;
        let mut sidechain_channels = 0usize;
        let mut out_channels = 0usize;
        let ports_ext =
            (plugin.get_extension)(plugin_ptr, CLAP_EXT_AUDIO_PORTS.as_ptr() as *const c_char)
                as *const ClapPluginAudioPorts;
        if !ports_ext.is_null() {
            let ports = &*ports_ext;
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

        let (param_ids, param_atomics, last_values, controls) = enumerate_params(plugin_ptr);

        let recorder_status_ext = {
            let ptr = (plugin.get_extension)(
                plugin_ptr,
                CLAP_EXT_RECORDER_STATUS.as_ptr() as *const c_char,
            ) as *const ClapPluginRecorderStatus;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let recorder_control_ext = {
            let ptr = (plugin.get_extension)(
                plugin_ptr,
                CLAP_EXT_RECORDER_CONTROL.as_ptr() as *const c_char,
            ) as *const ClapPluginRecorderControl;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let latency_ext = query_ext::<ClapPluginLatency>(plugin, plugin_ptr, CLAP_EXT_LATENCY);
        let tail_ext = query_ext::<ClapPluginTail>(plugin, plugin_ptr, CLAP_EXT_TAIL);
        let context_menu_ext =
            query_ext::<ClapPluginContextMenu>(plugin, plugin_ptr, CLAP_EXT_CONTEXT_MENU);
        let preset_load_ext =
            query_ext::<ClapPluginPresetLoad>(plugin, plugin_ptr, CLAP_EXT_PRESET_LOAD);
        let dynamics_meter_ext =
            query_ext::<ClapPluginDynamicsMeter>(plugin, plugin_ptr, CLAP_EXT_DYNAMICS_METER);
        // `thread_check.plugin_ptr`/`thread_pool_exec` are what `host_
        // thread_pool_request_exec` (`ClapThreadCheckState`'s own doc
        // comment) needs to call back into this exact plugin instance —
        // set regardless of whether `clap.thread-pool` turns out to be
        // supported, cheap either way.
        let mut host_data = loaded.host_data;
        host_data.thread_check.plugin_ptr = plugin_ptr;
        if let Some(ext) =
            query_ext::<ClapPluginThreadPool>(plugin, plugin_ptr, CLAP_EXT_THREAD_POOL)
        {
            host_data.thread_check.thread_pool_exec = Some((*ext).exec);
        }

        let effect = ClapEffect {
            _library: loaded.library,
            _host: loaded.host,
            _host_strings: loaded.host_strings,
            host_data,
            gui_host_state: loaded.gui_host_state,
            plugin_ptr,
            in_bufs: vec![vec![0.0f32; max_block]; in_channels],
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            sidechain_in_bufs: vec![vec![0.0f32; max_block]; sidechain_channels],
            sidechain_in_ptrs: vec![std::ptr::null_mut(); sidechain_channels],
            in_ptrs: vec![std::ptr::null_mut(); in_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::default(),
            param_ids,
            param_atomics,
            last_values,
            steady_time: 0,
            max_block,
            transport: None,
            recorder_status_ext,
            recorder_control_ext,
            dynamics_meter_ext,
            latency_ext,
            latency_cache: AtomicU32::new(0),
            tail_ext,
            context_menu_ext,
            preset_load_ext,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            gui: ClapGui::lookup(plugin_ptr),
            readouts: Arc::new(Default::default()),
        };

        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}

/// The audio-thread side of one loaded CLAP **instrument** instance — no
/// audio input, one stereo output port, note-on/off delivered as
/// `CLAP_EVENT_NOTE_ON`/`_OFF` (or, for a plugin whose own `clap.note-
/// ports` declares it only accepts plain MIDI on its note-input port,
/// raw `CLAP_EVENT_MIDI` note bytes instead) on whichever port id that
/// same query found — see `note_port_id`/`note_dialect` and `render`'s
/// own note-dispatch loop. Falls back to `(port 0, CLAP-dialect)`, this
/// host's own original hardcoded assumption, for a plugin with no
/// `clap.note-ports` at all — every bundled instrument. Implements
/// `instrument::Instrument` directly, so a channel's instrument slot
/// never needs to know it's plugin-hosted.
/// `clap.gui`/`clap.timer-support` embedding state and logic — shared by
/// every hosted CLAP plugin type that can have a native GUI. Originally
/// written only on `ClapInstrument` (Vital, hosted as an instrument, was
/// the first real-world plugin this got tested against), then extracted
/// here once effects gained the exact same need (`ClapEffect`, below) —
/// `clap.gui` is a plain plugin-level extension with no notion of
/// "instrument" vs "effect" in the spec itself, so there was never a
/// real reason for only one host-side type to have it. Every method
/// takes the owning type's own `plugin_ptr`/`host_state` as parameters
/// rather than storing a second copy of either — this struct only ever
/// holds the *GUI-specific* state (which extensions the plugin
/// implements, whether its GUI is currently created, its own cached
/// native size). See `ui/effects_ui.rs`'s `draw_native_gui_or_fallback`
/// for the one place both `ClapInstrument`/`ClapEffect` funnel their
/// own per-frame embedding dance through.
struct ClapGui {
    gui_ext: Option<*const ClapPluginGui>,
    timer_ext: Option<*const ClapPluginTimerSupport>,
    /// Whether `create()` has been called (without a matching
    /// `destroy()` yet) — the CLAP spec requires `create()` before any
    /// other `clap.gui` method, so this guards against calling e.g.
    /// `embed` twice in a row without the plugin having asked for it.
    created: bool,
    /// The size `clap.gui`'s `get_size` reported right after `create()`
    /// — cached so `create` is safe (and cheap) to call every frame
    /// once the GUI already exists, instead of the caller having to
    /// track "did I already create this" itself.
    native_size: Option<(u32, u32)>,
    /// Set once `set_size` has actually been tried and returned
    /// `false` — after that, `set_size` stops calling into the plugin
    /// at all rather than retrying every single frame. Some plugins
    /// (Vital, observed directly) log their own warning/error every
    /// time `set_size()` is called while they consider themselves
    /// non-resizable, so calling it once per frame regardless spams
    /// that continuously; this remembers the answer instead. Reset on
    /// `create`/`destroy`, so a later re-embed gets a fresh try.
    resize_confirmed_unsupported: bool,
    /// The raw `(width, height)` last *requested* via `set_size()`, if
    /// any — matched against the next call's own raw request to skip
    /// the call entirely when asked for the exact same size again, same
    /// "cheap to call every frame: a no-op once the rect stops
    /// changing" convention `embedded_gui::EmbeddedPluginGui::sync_rect`
    /// already uses one layer down. Without this, `ui/effects_ui.rs`'s
    /// `draw_native_gui_or_fallback` called `set_size()` on every
    /// single frame (~60x/sec while a native GUI is open) even when the
    /// wrapper window's own size hadn't changed at all — a real,
    /// unconditional per-frame call into a plugin's own native resize/
    /// layout handling that a JUCE-toolkit plugin like Vital does not
    /// treat as free, and a direct contributor to the audio-thread
    /// lock-contention stutter `try_with_clap_instrument_mut`'s own doc
    /// comment describes. Deliberately the *requested* size, not
    /// `last_applied_size` below — those two can permanently differ
    /// (see `adjust_size`'s own doc comment on `set_size`), and this
    /// field's whole job is recognizing "we were asked for this exact
    /// same thing again," not "the plugin already sits at this size."
    /// Reset on `create`/`destroy`, same as `resize_confirmed_
    /// unsupported`.
    last_size: Option<(u32, u32)>,
    /// The `(width, height)` `set_size()` actually applied the last
    /// time it ran for real (post-`adjust_size`) — what the fast-path
    /// early return above hands back when `last_size` matches, so a
    /// repeated identical request still reports the plugin's true
    /// current size rather than the raw, pre-adjustment one. Reset
    /// alongside `last_size`.
    last_applied_size: Option<(u32, u32)>,
}

impl ClapGui {
    /// Looks up `clap.gui`/`clap.timer-support` on an already-created
    /// plugin instance — call once, right after `load_and_activate`,
    /// the same place every other cached extension pointer gets looked
    /// up (`instantiate`/`instantiate_instrument`, both below).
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

    /// Whether this plugin can embed its own GUI into a window we own,
    /// via `clap.gui`'s `x11` API — checked once by the wrapper to
    /// decide whether the "Native" tab is even offered (see
    /// `WrapperTab`). `[main-thread]`.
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

    /// Allocates the plugin's GUI resources and returns its initial
    /// size in physical pixels (the x11 API's own convention — see
    /// `embedded_gui`). Must be called before `embed`; `None` means
    /// either the plugin has no `clap.gui` extension or it declined.
    /// `[main-thread]`.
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

    /// Embeds into the given x11 window id (a plain container window we
    /// created and own — see `embedded_gui::EmbeddedPluginGui`) and
    /// shows it. Must be called after a successful `create`.
    /// `[main-thread]`.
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

    /// Re-shows a GUI previously hidden via `hide` (without having been
    /// destroyed) — the counterpart to it. Safe to call every frame
    /// regardless of whether it's already shown (CLAP's `show()` is
    /// spec'd idempotent, same trust `create`/`set_size` already place
    /// in `create()`/`set_size()`), or if the GUI was never created at
    /// all (a no-op then). `[main-thread]`.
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

    /// Hides the plugin's GUI *without* releasing its resources — the
    /// deliberately soft close used by every "get this out of the way
    /// for now" gesture (the editor window's own close button, opening
    /// a different slot's editor, the main window regaining focus):
    /// reopening is then just `show`, cheap and immediate, rather than
    /// a full destroy/recreate cycle. That distinction matters
    /// concretely, not just for speed — a fast close-then-reopen
    /// through `destroy` + `create` was observed crashing Vital's own
    /// EGL/BGFX surface setup outright ("Failed to create surface",
    /// `abort()`), almost certainly because its teardown from the
    /// previous `destroy()` hadn't actually finished settling yet. Safe
    /// to call even if the GUI was never created. `[main-thread]`.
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

    /// Tells the plugin its container window's size changed (we drive
    /// this, not drag-resize by the plugin itself — the embedded GUI
    /// tracks the wrapper viewport's own reserved rect, see
    /// `embedded_gui`). `[main-thread]`.
    ///
    /// Returns the size actually applied, which may differ from
    /// `(width, height)` — see `adjust_size`'s own doc comment for why
    /// that return value, not the requested one, is what the caller
    /// must feed back into the companion window and its own layout.
    fn set_size(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        if self.resize_confirmed_unsupported {
            return None;
        }
        // Already exactly this size — skip the call into the plugin
        // entirely, same "cheap to call every frame: a no-op once the
        // rect stops changing" convention `embedded_gui::
        // EmbeddedPluginGui::sync_rect` already uses. See `last_size`'s
        // own field doc comment for why this matters beyond a plain
        // micro-optimization.
        if self.last_size == Some((width, height)) {
            return self.last_applied_size;
        }
        let gui_ext = self.gui_ext?;
        // The spec requires `adjust_size()` first and `set_size()` to
        // then be called with *exactly* that adjusted size — skipping
        // straight to `set_size(width, height)` with our own raw
        // target (as this used to do) asks a size-constrained plugin
        // (fixed aspect ratio, integer scale steps, ...) for something
        // it was never going to honor as-is. A spec-compliant plugin
        // then silently applies its own adjusted size instead while
        // still returning `true` from `set_size` — Surge XT instead
        // logs a loud warning ("was not adjusted by adjust_size()") and
        // presumably does the same silent substitution — either way,
        // our companion window and content-rect math kept assuming the
        // size we *asked* for, not the one actually rendered, feeding a
        // continuous resize-fight-with-itself every frame (the reported
        // "plugin keeps resizing"/flicker/window-snaps-back symptoms).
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

    /// Services any `clap.timer-support` timers due since the last
    /// call — call this once per host frame while the GUI is open, so
    /// a JUCE-toolkit plugin like Vital keeps animating. `[main-thread]`.
    fn pump(&mut self, plugin_ptr: *const ClapPlugin, host_state: &mut ClapGuiHostState) {
        let Some(timer_ext) = self.timer_ext else {
            return;
        };
        let now = std::time::Instant::now();
        // Collect due ids first — `on_timer` could plausibly call back
        // into `register_timer`/`unregister_timer` (mutating
        // `host_state.timers`), so it can't run while we're still
        // borrowing that `Vec` to iterate it.
        let mut due = Vec::new();
        for t in &mut host_state.timers {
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
                (timer.on_timer)(plugin_ptr, id);
            }
        }
    }

    /// A size the plugin itself asked for via `clap_host_gui`'s
    /// `request_resize` since the last call, if any (draining it, so
    /// it's only ever handed back once). `[main-thread]`.
    fn take_pending_resize(&mut self, host_state: &mut ClapGuiHostState) -> Option<(u32, u32)> {
        host_state.pending_resize.take()
    }

    /// Whether the plugin reported its GUI closed since the last call —
    /// for an embedded (non-floating) GUI like ours this shouldn't
    /// normally fire (there's no plugin-owned window chrome to close),
    /// but it's handled so a plugin that does it anyway doesn't leave
    /// us pointing at a dead window. `[main-thread]`.
    fn was_closed(&mut self, host_state: &mut ClapGuiHostState) -> bool {
        std::mem::take(&mut host_state.gui_closed)
    }

    /// Frees the plugin's GUI resources — call when the "Native" tab is
    /// hidden or the editor window closes. Safe to call even if
    /// `create` was never called or already failed. `[main-thread]`.
    fn destroy(&mut self, plugin_ptr: *const ClapPlugin, host_state: &mut ClapGuiHostState) {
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
        host_state.timers.clear();
        host_state.pending_resize = None;
    }
}

/// `ClapInstrument`'s own `clap.gui` embedding state, plus the gui-side
/// host-callback bookkeeping (`ClapGuiHostState`) it needs — bundled into
/// one `Box`-owned, stable-address struct so it can be handed off to its
/// own independent lock (`TrackHandle::clap_gui`) the instant the
/// instrument that owns it is loaded, via `ClapInstrument::take_gui_
/// state`. See `ClapGuiHostState`'s own doc comment for why this exists
/// as a separate piece at all. `plugin_ptr` is a plain duplicate of
/// `ClapInstrument`'s own copy (a raw pointer, trivially `Copy`) — needed
/// here since every `gui_*` call below reaches the plugin directly,
/// without going through `ClapInstrument` at all once this has been
/// taken.
pub struct ClapGuiState {
    gui: ClapGui,
    host_state: Box<ClapGuiHostState>,
    plugin_ptr: *const ClapPlugin,
}

unsafe impl Send for ClapGuiState {}

impl Drop for ClapGuiState {
    fn drop(&mut self) {
        // Same safety net `ClapInstrument`'s own `Drop` keeps for the
        // (now rare — only a `clap_host.rs` test constructing one
        // directly and never calling `take_gui_state`) case where this
        // is still attached to its own `ClapInstrument` when *that*
        // drops: here, the normal case, `TrackHandle::set_instrument`
        // always drops the *old* `ClapGuiState` (via this same impl)
        // before it ever drops the *old* `ClapInstrument` — see that
        // method's own doc comment for why that order is load-bearing
        // (`self.plugin_ptr` below would otherwise be dangling by the
        // time this runs). A no-op if `ClapInstrument::drop` already
        // called `destroy_if_created` on this exact `ClapGuiState`
        // itself (it does, deliberately, before dropping it — see that
        // method's own doc comment): `gui.destroy()` clears `created`,
        // so a second call here finds it already `false`.
        self.destroy_if_created();
    }
}

impl ClapGuiState {
    /// Tears down the plugin's own `clap.gui` resources if it ever
    /// created one, *without* deallocating `self` — deliberately
    /// separate from `Drop::drop` (which does deallocate) because both
    /// `ClapInstrument::drop` and `TrackHandle::set_instrument`/`Drop`
    /// (audio.rs) need exactly this half, at a point where deallocating
    /// `self` yet would be a use-after-free from the *other* direction
    /// — see those call sites' own doc comments.
    pub(crate) fn destroy_if_created(&mut self) {
        if self.gui.created {
            self.gui.destroy(self.plugin_ptr, &mut self.host_state);
        }
    }
    // `clap.gui`/`clap.timer-support` — thin delegations to `self.gui`,
    // identical in shape to `ClapEffect`'s own copies of these (see that
    // struct's own doc comment on why they aren't shared as trait
    // methods between the two).
    pub fn gui_supported(&self) -> bool {
        self.gui.supported(self.plugin_ptr)
    }
    pub fn gui_create(&mut self) -> Option<(u32, u32)> {
        self.gui.create(self.plugin_ptr)
    }
    pub fn gui_embed(&mut self, x11_window: u64) -> bool {
        self.gui.embed(self.plugin_ptr, x11_window)
    }
    pub fn gui_show(&mut self) {
        self.gui.show(self.plugin_ptr)
    }
    pub fn gui_hide(&mut self) {
        self.gui.hide(self.plugin_ptr)
    }
    pub fn gui_set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.gui.set_size(self.plugin_ptr, width, height)
    }
    pub fn gui_pump(&mut self) {
        self.gui.pump(self.plugin_ptr, &mut self.host_state)
    }
    pub fn gui_take_pending_resize(&mut self) -> Option<(u32, u32)> {
        self.gui.take_pending_resize(&mut self.host_state)
    }
    pub fn gui_was_closed(&mut self) -> bool {
        self.gui.was_closed(&mut self.host_state)
    }
    pub fn gui_destroy(&mut self) {
        self.gui.destroy(self.plugin_ptr, &mut self.host_state)
    }
    /// Drains whatever `clap_host_preset_load` result arrived since the
    /// last poll — see `ClapInstrument::take_preset_result`'s own doc
    /// comment (unchanged besides which struct owns the state).
    pub fn take_preset_result(&mut self) -> Option<Result<(), String>> {
        self.host_state.pending_preset_result.take()
    }
    /// Drains whatever `clap.undo` host callbacks this plugin has made
    /// since the last poll — see `ClapInstrument::drain_undo_events`'s
    /// own doc comment.
    pub fn drain_undo_events(&mut self) -> Vec<PendingUndoEvent> {
        std::mem::take(&mut self.host_state.pending_undo_events)
    }
}

pub struct ClapInstrument {
    _library: Arc<LeakedLibrary>,
    _host: Box<ClapHost>,
    _host_strings: ClapHostStrings,
    /// `ClapHost::host_data` points into this — see `ClapThreadCheckState`
    /// and `ClapHostData`'s own doc comments for what's actually reached
    /// through it now that `clap.gui`/`clap.timer-support`/etc.'s own
    /// bookkeeping has moved to `gui_state` below.
    host_data: Box<ClapHostData>,
    plugin_ptr: *const ClapPlugin,
    /// Cached `clap.state` extension pointer, if the plugin implements it
    /// (only the Sampler does, for loading a `.wav`) — `None` otherwise.
    state_ext: Option<*const ClapPluginState>,
    /// Cached `com.slimphony.sampler.playhead` extension pointer — see
    /// that extension's own doc comment. `None` for any plugin besides
    /// the bundled Sampler.
    sampler_playhead_ext: Option<*const ClapPluginSamplerPlayhead>,
    /// `clap.latency`/`clap.tail`/`clap.context-menu`/`clap.preset-load`
    /// — same role as `ClapEffect`'s own identically-named fields; see
    /// that struct's own doc comment.
    latency_ext: Option<*const ClapPluginLatency>,
    /// See `ClapEffect`'s own identically-named field's doc comment.
    latency_cache: AtomicU32,
    #[allow(dead_code)] // see `ClapEffect`'s own identical field's doc comment
    tail_ext: Option<*const ClapPluginTail>,
    #[allow(dead_code)]
    // queried, but this host's generic instrument fallback panel doesn't offer a context-menu surface yet — `ClapEffect`'s own equivalent (the generic *effect* panel) does; see `ui/effects_ui.rs`'s own context-menu wiring for the reasoning, not extended here this pass
    context_menu_ext: Option<*const ClapPluginContextMenu>,
    preset_load_ext: Option<*const ClapPluginPresetLoad>,
    /// Cached `clap.note-name` extension pointer — see `note_names`'s
    /// own doc comment for what it's used for. `None` for a plugin that
    /// doesn't implement it (every bundled instrument except the Drum
    /// Kit, which reports each pad's own name).
    note_name_ext: Option<*const ClapPluginNoteName>,
    /// Cached `com.slimphony.drumkit.pad` extension pointer — see
    /// `load_drum_pad`'s own doc comment. `None` for any plugin besides
    /// the bundled Drum Kit.
    drumkit_pad_ext: Option<*const ClapPluginDrumkitPad>,
    /// This instrument's own note-input port 0 id and the dialect this
    /// host actually sends on it — queried once via `clap.note-ports`
    /// at construction (`instantiate_instrument`) rather than assumed,
    /// per `plans/L.ClapExtensionsReview.md`'s own finding. Falls back
    /// to `(0, CLAP_NOTE_DIALECT_CLAP)` (this host's own long-standing
    /// default) for a plugin with no `clap.note-ports` at all — the
    /// common case for every bundled instrument.
    note_port_id: u32,
    note_dialect: u32,
    /// Same role as `ClapEffect`'s own identically-named field — see
    /// that struct's own doc comment.
    last_process_status: AtomicI32,
    /// `clap.gui` embedding state plus its own gui-side host-callback
    /// bookkeeping, bundled — see `ClapGuiState`'s own doc comment.
    /// `Some` from construction until `take_gui_state` moves it out
    /// (`TrackHandle::set_instrument`, immediately on load — see that
    /// method's own doc comment); stays `None` for the rest of this
    /// instance's life afterward. A `clap_host.rs` test that constructs
    /// a `ClapInstrument` directly and never calls `take_gui_state`
    /// simply keeps it `Some` for its own lifetime instead — `Drop`
    /// below handles both cases identically.
    gui_state: Option<Box<ClapGuiState>>,
    out_bufs: Vec<Vec<f32>>,
    /// See `ClapEffect`'s own identically-named field's doc comment —
    /// same "sized once, overwritten in place" reasoning, just with no
    /// `in_ptrs` counterpart since an instrument has no audio input.
    out_ptrs: Vec<*mut f32>,
    /// See `ClapEffect`'s own identically-named field's doc comment.
    pending_events: EventList,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// Parallel to `param_ids`/`param_atomics`, one `effects::ParamCell`
    /// per param (the same `value`/`user_controlled` cells the GUI-facing
    /// `EffectControl` list holds) — see `instrument::Instrument::
    /// param_cells`'s own doc comment for why this exists on the audio-
    /// side struct too: `mix_callback`'s automation pass only ever has
    /// `&dyn Instrument`, never this concrete type, for a track's own
    /// instrument slot.
    param_cells: Vec<crate::effects::ParamCell>,
    /// Parallel to `param_ids`/`param_atomics` — kept on this (audio-side)
    /// struct too, not just the GUI-facing `EffectControl` list, so
    /// `set_param_by_name` can look a param up without needing any
    /// GUI-side state at all. Used today only by the sample-clip
    /// playback scheduler (`audio.rs`) to set the bundled Sampler's
    /// "Start Offset" param right before a note-on, from the audio
    /// thread — see `set_param_by_name`'s own doc comment.
    param_names: Vec<String>,
    last_values: Vec<f32>,
    /// Note and raw-MIDI events queued since the last `render` call,
    /// each with the intra-block sample offset it should land on (see
    /// `Instrument::note_on_at`). Plain unsynchronized state: every
    /// caller reaches it through the same outer `TrackHandle` mutex.
    /// Sorted by `(offset, seq)` at render time — CLAP requires the
    /// input event list to be time-ordered, and `seq` keeps two events
    /// at the same offset (a note-off then a retriggering note-on of the
    /// same key) in the order they were queued.
    pending: Vec<QueuedEvent>,
    /// Set by `reset` (transport Stop), consumed by the next `render` call
    /// — a `CLAP_EVENT_NOTE_CHOKE` delivered through the normal event
    /// queue, same as `pending`, rather than anything synchronous:
    /// `reset` itself only clears buffers/DSP state per spec, it doesn't
    /// guarantee silence the way an actual choke event does.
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

unsafe impl Send for ClapInstrument {}

impl Drop for ClapInstrument {
    fn drop(&mut self) {
        unsafe {
            // Safety net for a `ClapInstrument` whose `gui_state` was
            // never taken (a `clap_host.rs` test constructing one
            // directly, bypassing `TrackHandle::set_instrument`'s own
            // extraction). `destroy_if_created` (not a plain `drop`)
            // deliberately, and the `Box` itself is kept alive in the
            // `gui_state` local below, past `stop_processing`/
            // `deactivate`/`destroy` — freeing it any earlier leaves
            // `self.host_data.gui` (a raw pointer into its own memory)
            // dangling while the plugin can still legitimately reach it:
            // a well-behaved plugin's own shutdown routinely unregisters
            // its `clap.timer-support` timers (or makes some other
            // `clap.gui`/`clap.undo`/`clap.preset-load` host callback)
            // from inside `stop_processing`/`deactivate`/`destroy`, and
            // that callback resolves through `host_data.gui` exactly the
            // same as it would mid-render. Confirmed as a real,
            // reproducible use-after-free crash inside a real plugin's
            // own `destroy()` — not a theoretical concern — by bisecting
            // a hang/segfault regression down to this exact ordering.
            let mut gui_state = self.gui_state.take();
            if let Some(gui_state) = gui_state.as_mut() {
                gui_state.destroy_if_created();
            }
            let plugin = &*self.plugin_ptr;
            // See `ClapThreadCheckState::pretend_audio_thread` — `stop_processing`
            // is spec'd `[audio-thread]` but this always runs on whatever
            // thread drops the instrument (removing/replacing a channel is
            // a GUI-thread action).
            self.host_data.thread_check.pretend_audio_thread = true;
            (plugin.stop_processing)(self.plugin_ptr);
            self.host_data.thread_check.pretend_audio_thread = false;
            (plugin.deactivate)(self.plugin_ptr);
            (plugin.destroy)(self.plugin_ptr);
            // No `entry.deinit()` — see `ClapEffect::drop`'s own doc
            // comment (identical reasoning: the underlying library is
            // shared/cached and quite possibly still backing other
            // live instances).
            // Only now — plugin fully torn down, no further host
            // callback possible — safe to actually free `gui_state`'s
            // own memory (`host_data.gui`'s target).
            drop(gui_state);
        }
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
        // 0xB0 = Control Change, channel 0.
        self.queue(0, QueuedKind::Midi([0xB0, cc & 0x7F, value & 0x7F]));
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        // 0xE0 = Pitch Bend, channel 0 — 14-bit value split LSB-first
        // per the MIDI spec.
        let v = value_14bit.min(0x3FFF);
        self.queue(
            0,
            QueuedKind::Midi([0xE0, (v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8]),
        );
    }

    fn latency_samples(&self) -> u32 {
        ClapInstrument::latency_samples(self)
    }

    fn refresh_latency_cache(&self) {
        ClapInstrument::refresh_latency_cache(self)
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
        if out_channels == 0 {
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
        // sorted by their own sample offsets.
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                self.pending_events.push(ClapEventParamValue {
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
        // `self.note_port_id`/`note_dialect` — queried once via `clap.
        // note-ports` at construction (`instantiate_instrument`) rather
        // than the `port_index: 0`/always-CLAP-dialect assumption this
        // host used to make unconditionally — see `plans/L.
        // ClapExtensionsReview.md`'s own finding. A plugin that declared
        // it only accepts plain MIDI on this port gets raw `CLAP_EVENT_
        // MIDI` note-on/off bytes instead of a `ClapEventNote`, the same
        // wire shape `QueuedKind::Midi`'s own CC/pitch-bend passthrough
        // already uses just below.
        if self.pending_choke {
            self.pending_choke = false;
            // port/channel/key/note_id all -1: a wildcard per the spec's
            // own PCKN convention, matching every currently-sounding
            // voice regardless of which port/channel/key it's on.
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
            ctx: std::ptr::null_mut(),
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
            let plugin = &*self.plugin_ptr;
            self.last_process_status.store(
                (plugin.process)(self.plugin_ptr, &process),
                Ordering::Relaxed,
            );
        }
        if self.sampler_playhead_ext.is_some() {
            let playhead = self.sampler_playhead();
            self.readouts.set_sampler_playhead(playhead);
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
        unsafe {
            let plugin = &*self.plugin_ptr;
            // `reset` is spec'd `[audio-thread]` too, same reasoning as
            // `start_processing`/`stop_processing` — see
            // `ClapThreadCheckState::pretend_audio_thread`. Called from transport
            // Stop (`TrackHandle::reset_instrument`), always on the
            // GUI/main thread, never concurrently with a real `process()`
            // on this same instance (same mutex).
            self.host_data.thread_check.pretend_audio_thread = true;
            (plugin.reset)(self.plugin_ptr);
            self.host_data.thread_check.pretend_audio_thread = false;
        }
        self.pending.clear();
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
    /// `clap.latency`/`clap.tail`/`clap.context-menu`/`clap.preset-load`/
    /// `clap.undo` — thin delegations, identical in every respect to
    /// `ClapEffect`'s own copies of the same methods (see that impl
    /// block's own doc comments for the reasoning behind each).
    pub fn latency_samples(&self) -> u32 {
        self.latency_cache.load(Ordering::Relaxed)
    }
    /// See `ClapEffect::refresh_latency_cache`'s own doc comment.
    pub fn refresh_latency_cache(&self) {
        let value = match self.latency_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        };
        self.latency_cache.store(value, Ordering::Relaxed);
    }
    #[allow(dead_code)] // see `ClapEffect::tail_samples`'s own doc comment
    pub fn tail_samples(&self) -> u32 {
        match self.tail_ext {
            Some(ext) => unsafe { ((*ext).get)(self.plugin_ptr) },
            None => 0,
        }
    }
    #[allow(dead_code)] // see `ClapEffect::last_process_status`'s own doc comment
    pub fn last_process_status(&self) -> i32 {
        self.last_process_status.load(Ordering::Relaxed)
    }
    #[allow(dead_code)] // see `context_menu_ext`'s own doc comment
    pub fn context_menu_supported(&self) -> bool {
        self.context_menu_ext.is_some()
    }
    #[allow(dead_code)]
    pub fn context_menu_populate(&self, target_kind: u32, target_id: u32) -> Vec<ClapMenuItem> {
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
    #[allow(dead_code)]
    pub fn context_menu_perform(&self, target_kind: u32, target_id: u32, action_id: u32) -> bool {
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
    pub fn preset_load_supported(&self) -> bool {
        self.preset_load_ext.is_some()
    }
    pub fn load_preset(&self, path: &str) -> bool {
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
    /// This instrument's own `clap.note-name` list, if it implements the
    /// extension — re-queried fresh every call rather than cached (see
    /// `HOST_NOTE_NAME`'s own doc comment for why no dirty-flag tracking
    /// is needed: cheap enough, and explicitly allowed from either
    /// thread per spec, to just re-ask), so it's safe for `piano_roll`'s
    /// own key-label drawing to call this every frame the roll is open.
    /// Empty for the common case of a plugin with no note names at all
    /// (every bundled instrument included).
    pub fn note_names(&self) -> Vec<ClapNoteNameEntry> {
        let Some(ext) = self.note_name_ext else {
            return Vec::new();
        };
        unsafe {
            let count = ((*ext).count)(self.plugin_ptr);
            let mut names = Vec::with_capacity(count as usize);
            for i in 0..count {
                let mut raw: ClapNoteName = std::mem::zeroed();
                if ((*ext).get)(self.plugin_ptr, i, &mut raw) {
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

    /// Loads the audio file at `path` onto pad `pad_index` (`0..16`) of
    /// a hosted drum-kit plugin, via `com.slimphony.drumkit.pad` — see
    /// `crates/clap_abi`'s own doc comment for why this is a small
    /// custom extension rather than routing every pad assignment
    /// through `clap.state`. A no-op (`false`) for any plugin besides
    /// the bundled Drum Kit, which doesn't implement it. Main-thread
    /// only (real file I/O on the plugin's own side) — the GUI's own
    /// per-pad WAV-drop handler is the one real caller.
    pub fn load_drum_pad(&mut self, pad_index: u32, path: &str) -> bool {
        let Some(ext) = self.drumkit_pad_ext else {
            return false;
        };
        unsafe { ((*ext).load_pad)(self.plugin_ptr, pad_index, path.as_ptr(), path.len() as u32) }
    }

    /// Overrides `pad_index`'s own display name — see `crates/
    /// clap_abi`'s own `set_pad_name` doc comment. Used by the "Import
    /// SFZ Kit" flow when a co-located MusE `.idf` file supplies a
    /// nicer name than the loaded sample's own filename.
    pub fn set_drum_pad_name(&mut self, pad_index: u32, name: &str) -> bool {
        let Some(ext) = self.drumkit_pad_ext else {
            return false;
        };
        unsafe {
            ((*ext).set_pad_name)(self.plugin_ptr, pad_index, name.as_ptr(), name.len() as u32)
        }
    }

    /// Forces one synchronous `render` call (its audio output discarded)
    /// with `clap.thread-check` answering as if this were the real audio
    /// thread — see `ClapThreadCheckState::pretend_audio_thread`. Used by
    /// `TrackHandle::reset_instrument` to make sure a just-queued
    /// `note_off`/choke (from `reset`/`note_off` themselves, called just
    /// before this) actually reaches the plugin's `process()` right now,
    /// instead of staying queued for the real audio thread's next block
    /// — which might not come in time if the app is about to exit (see
    /// `SlimphonyApp::on_exit`).
    pub fn flush_pending_events(&mut self) {
        self.host_data.thread_check.pretend_audio_thread = true;
        let mut scratch = [0.0f32; 64];
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };
        crate::instrument::Instrument::render(self, &mut scratch, 2, 48000, 0.0, 0.0, &transport);
        self.host_data.thread_check.pretend_audio_thread = false;
    }

    /// Feeds `buffer` into the plugin via `clap.state.load()` — the
    /// spec-correct way to hand a CLAP plugin arbitrary state beyond what
    /// its numeric params can express, used here to load a `.wav` into
    /// the bundled Sampler plugin. `[main-thread]` per the CLAP spec, so
    /// this must only ever be called from the GUI/main thread (it is:
    /// from the WAV-drop handler and project-open code), never from the
    /// audio callback. Returns `false` if the plugin has no `clap.state`
    /// extension (the TriadicSynth doesn't) or declined to load it.
    pub fn load_sample(&mut self, buffer: &audio::AudioBuffer) -> bool {
        let Some(state_ext) = self.state_ext else {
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
        unsafe {
            let state = &*state_ext;
            (state.load)(self.plugin_ptr, &istream)
        }
    }

    /// Queries the bundled Sampler's own custom playhead extension
    /// (`com.slimphony.sampler.playhead`) for its currently active
    /// voice's position, `0.0..=1.0` — `None` if the loaded plugin
    /// doesn't implement it (TriadicSynth, any third-party plugin) or no
    /// voice is currently active/audible. `[main-thread]`; called once
    /// per frame from `ui/sampler_ui.rs` to animate its waveform's
    /// playhead marker, same cost class as `gui_supported`'s own
    /// per-frame extension-pointer check.
    /// The GUI's lock-free view of this instance's Sampler playhead.
    pub fn readouts(&self) -> Arc<crate::plugin_readouts::PluginReadouts> {
        self.readouts.clone()
    }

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

    /// Moves this instrument's own `clap.gui` embedding state (plus its
    /// gui-side host-callback bookkeeping) out into its own independent
    /// `ClapGuiState`, for the caller (`TrackHandle::set_instrument`) to
    /// store separately — see `gui_state`'s own field doc comment and
    /// `ClapGuiState`'s own doc comment for why. Returns `None` on a
    /// second call (already taken) — every real caller only ever calls
    /// this once, immediately after construction.
    pub fn take_gui_state(&mut self) -> Option<Box<ClapGuiState>> {
        self.gui_state.take()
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

/// Loads `info` as an instrument: same dlopen/create/activate dance as
/// `instantiate`, but with no audio input, note events instead of any
/// audio-in deinterleaving, and a cached `clap.state` pointer for sample
/// loading.
pub fn instantiate_instrument(
    info: &ClapPluginInfo,
    sample_rate: u32,
    max_block: usize,
    ctx: Option<egui::Context>,
) -> Result<(Box<dyn crate::instrument::Instrument>, Vec<EffectControl>), String> {
    // Eager, off-audio-thread `clap.thread-pool` init — see `global_
    // thread_pool`'s own doc comment for why this must happen here
    // rather than being left lazy.
    let _ = global_thread_pool();
    unsafe {
        let loaded = load_and_activate(
            &info.path,
            &info.plugin_id,
            &info.name,
            sample_rate,
            max_block,
            ctx,
        )?;
        let plugin_ptr = loaded.plugin_ptr;
        let plugin = &*plugin_ptr;

        // Assume a single main stereo output port — true of both bundled
        // instruments — defaulting to stereo if the extension is somehow
        // missing rather than silently producing no sound.
        let mut out_channels = 2usize;
        let ports_ext =
            (plugin.get_extension)(plugin_ptr, CLAP_EXT_AUDIO_PORTS.as_ptr() as *const c_char)
                as *const ClapPluginAudioPorts;
        if !ports_ext.is_null() {
            let ports = &*ports_ext;
            let mut port_info: ClapAudioPortInfo = std::mem::zeroed();
            if (ports.count)(plugin_ptr, false) > 0
                && (ports.get)(plugin_ptr, 0, false, &mut port_info)
            {
                out_channels = port_info.channel_count as usize;
            }
        }

        let (param_ids, param_atomics, last_values, controls) = enumerate_params(plugin_ptr);
        let param_names: Vec<String> = controls.iter().map(|c| c.name.clone()).collect();
        let param_cells: Vec<crate::effects::ParamCell> =
            controls.iter().map(|c| c.cell()).collect();

        let state_ext = {
            let ptr = (plugin.get_extension)(plugin_ptr, CLAP_EXT_STATE.as_ptr() as *const c_char)
                as *const ClapPluginState;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let sampler_playhead_ext = {
            let ptr = (plugin.get_extension)(
                plugin_ptr,
                CLAP_EXT_SAMPLER_PLAYHEAD.as_ptr() as *const c_char,
            ) as *const ClapPluginSamplerPlayhead;
            if ptr.is_null() {
                None
            } else {
                Some(ptr)
            }
        };
        let latency_ext = query_ext::<ClapPluginLatency>(plugin, plugin_ptr, CLAP_EXT_LATENCY);
        let tail_ext = query_ext::<ClapPluginTail>(plugin, plugin_ptr, CLAP_EXT_TAIL);
        let context_menu_ext =
            query_ext::<ClapPluginContextMenu>(plugin, plugin_ptr, CLAP_EXT_CONTEXT_MENU);
        let preset_load_ext =
            query_ext::<ClapPluginPresetLoad>(plugin, plugin_ptr, CLAP_EXT_PRESET_LOAD);
        let note_name_ext = query_ext::<ClapPluginNoteName>(plugin, plugin_ptr, CLAP_EXT_NOTE_NAME);
        let drumkit_pad_ext =
            query_ext::<ClapPluginDrumkitPad>(plugin, plugin_ptr, CLAP_EXT_DRUMKIT_PAD);
        // See `ClapEffect`'s own identical block for why `plugin_ptr`/
        // `thread_pool_exec` are set on `thread_check` regardless of
        // whether this particular plugin turns out to support it.
        let mut host_data = loaded.host_data;
        host_data.thread_check.plugin_ptr = plugin_ptr;
        if let Some(ext) =
            query_ext::<ClapPluginThreadPool>(plugin, plugin_ptr, CLAP_EXT_THREAD_POOL)
        {
            host_data.thread_check.thread_pool_exec = Some((*ext).exec);
        }
        // `clap.note-ports`: which port id note events should target,
        // and whether this host's own `CLAP_NOTE_DIALECT_CLAP` events
        // are even something the plugin declared it accepts on that
        // port — falls back to `(0, CLAP_NOTE_DIALECT_CLAP)` (this
        // host's own long-standing assumption) for a plugin with no
        // `clap.note-ports` at all, which every bundled instrument is.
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
                    // Prefer this host's own default dialect if the
                    // plugin accepts it at all (most real-world synths
                    // do) — only fall back to whatever the plugin's own
                    // `preferred_dialect` says if CLAP-dialect note
                    // events genuinely aren't in its supported set,
                    // since `preferred_dialect` is about the plugin's
                    // own *internal* preference, not a hard requirement.
                    dialect = if info.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0 {
                        CLAP_NOTE_DIALECT_CLAP
                    } else {
                        info.preferred_dialect
                    };
                }
            }
            (port_id, dialect)
        };
        let gui_state = Some(Box::new(ClapGuiState {
            gui: ClapGui::lookup(plugin_ptr),
            host_state: loaded.gui_host_state,
            plugin_ptr,
        }));

        let instrument = ClapInstrument {
            _library: loaded.library,
            _host: loaded.host,
            _host_strings: loaded.host_strings,
            host_data,
            plugin_ptr,
            state_ext,
            sampler_playhead_ext,
            latency_ext,
            latency_cache: AtomicU32::new(0),
            tail_ext,
            context_menu_ext,
            preset_load_ext,
            note_name_ext,
            drumkit_pad_ext,
            note_port_id,
            note_dialect,
            last_process_status: AtomicI32::new(CLAP_PROCESS_CONTINUE),
            gui_state,
            out_bufs: vec![vec![0.0f32; max_block]; out_channels],
            out_ptrs: vec![std::ptr::null_mut(); out_channels],
            pending_events: EventList::default(),
            param_ids,
            param_atomics,
            param_cells,
            param_names,
            last_values,
            pending: Vec::new(),
            pending_choke: false,
            steady_time: 0,
            max_block,
            readouts: Arc::new(Default::default()),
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

    /// End-to-end verification of `AUDIO_FIX_PLAN.md`'s fix #1 (`clap.
    /// thread-pool` priority inversion / audio-thread-side lazy init)
    /// against a *real* third-party plugin known to actually implement
    /// `clap.thread-pool` for per-voice fan-out — Vital, the same plugin
    /// the user reported stutter with. Same "skip rather than fail if
    /// not present on this machine" discipline as `parametric_eq_
    /// hosting_tests`/`vst3_host.rs`'s own `surge_xt_hosting_tests`.
    ///
    /// This can't directly assert the worker threads run at real-time
    /// priority (that's an OS-level property, not something the pool's
    /// own public surface exposes to a test) — what it *can* prove is
    /// the two concrete failure modes fix #1 targets don't happen: a
    /// panic/hang from the eager, off-audio-thread `global_thread_pool()`
    /// init this test's own call to `instantiate_instrument` now
    /// triggers, and non-finite/garbage output if that init or the
    /// pool's own `execute`/`wait_while` handshake were broken.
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
        let (mut instrument, _controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Vital should instantiate cleanly");
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        instrument.note_on(60, 100);
        // Enough blocks that if `request_exec` is ever going to run
        // (Vital fans oscillator/voice rendering across `clap.thread-
        // pool` workers whenever a voice is actually sounding), it runs
        // here — this is the exact code path fix #1 changes.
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

    /// Regression test for a real, reproducible use-after-free: dropping
    /// a `ClapInstrument` whose `gui_state` had already been extracted
    /// (the normal `TrackHandle::set_instrument` path) used to free the
    /// `ClapGuiHostState` a plugin's own host callbacks can still reach
    /// (`host_data.gui`) *before* calling `stop_processing`/`deactivate`/
    /// `destroy` on it — and a well-behaved plugin's own shutdown can
    /// make exactly one of those calls (Vital does; confirmed by
    /// bisecting a real segfault/hang down to this exact ordering). A
    /// bare instantiate-then-drop, no rendering needed, reproduced it
    /// every time before the fix.
    #[test]
    fn dropping_an_instrument_after_its_gui_state_was_already_taken_does_not_crash() {
        let Some(info) = find_vital() else {
            eprintln!("skipping: no Vital CLAP instrument found by scan_plugins (install it under ~/.clap or a system CLAP dir to exercise this test)");
            return;
        };
        let (mut instrument, _controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Vital should instantiate cleanly");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("instantiate_instrument returns a real ClapInstrument");
        let gui_state = clap_instrument.take_gui_state();
        assert!(
            gui_state.is_some(),
            "a freshly instantiated CLAP instrument should always have a gui_state to take"
        );
        drop(instrument);
        drop(gui_state);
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
    /// committed prebuilt binary, same as the Sampler/TriadicSynth, but a
    /// clean checkout before the first `cargo build --release` there
    /// wouldn't have it).
    fn find_parametric_eq() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Parametric EQ")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_parametric_eq() else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        assert!(!info.is_instrument, "a 7-band EQ is an effect, not an instrument — it must not offer to load onto a track's instrument slot");

        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
            .expect("hosting our own plugin through our own host must succeed");
        // 7 bands x (Type, Freq, Gain, Q, Slope) + Input Gain + Output
        // Gain + Mode + Precision (phase 6).
        assert_eq!(
            controls.len(),
            39,
            "expected 39 total parameters, got {}: {:?}",
            controls.len(),
            controls.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        assert!(
            controls.iter().any(|c| c.name == "Band 1 Freq"),
            "expected a \"Band 1 Freq\" parameter among {:?}",
            controls.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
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
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
            .expect("hosting our own plugin through our own host must succeed");
        // FILTER_KIND_ORDER (plugin's own file): LowPass=1, HighPass=2,
        // BandPass=3, Notch=4, Peaking=5, LowShelf=6, HighShelf=7 — see
        // BandType::to_param_value.
        let expected_type_param_value = [2.0, 5.0, 5.0, 5.0, 5.0, 7.0, 1.0];
        for (band, &expected) in expected_type_param_value.iter().enumerate() {
            let type_control = &controls[band * 5];
            assert_eq!(type_control.name, format!("Band {} Type", band + 1));
            assert_eq!(
                type_control.default,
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
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
            .expect("hosting our own plugin through our own host must succeed");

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
        let gain_control = controls
            .iter()
            .find(|c| c.name == "Band 1 Gain")
            .expect("Band 1 Gain must exist");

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
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
            .expect("hosting our own plugin through our own host must succeed");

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

        // First block: plain (below-threshold default) params — no
        // oversampling engaged yet.
        let mut warm_up = tone(1000.0, 0.0);
        effect.process(&mut warm_up, 2, sample_rate);
        assert!(warm_up.iter().all(|s| s.is_finite()));

        // Second block: the retargeted Band 7 now sits above fs/4 —
        // this call is exactly where the engage transition happens.
        let mut flat = tone(16_000.0, 0.0);
        effect.process(&mut flat, 2, sample_rate);
        assert!(
            flat.iter().all(|s| s.is_finite()),
            "expected finite output right through the oversampling engage transition"
        );
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // Third block: still oversampling, now with the shelf boosted —
        // exercises the steady-state oversampled path, not just the
        // transition.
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
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
            .expect("hosting our own plugin through our own host must succeed");

        controls
            .iter()
            .find(|c| c.name == "Mode")
            .expect("Mode must exist")
            .value
            .set(1.0); // Linear Phase
        if let Some(c) = controls.iter().find(|c| c.name == "Band 1 Type") {
            c.value.set(5.0); // Peaking — see FILTER_KIND_ORDER in the tests above
        }
        if let Some(c) = controls.iter().find(|c| c.name == "Band 1 Freq") {
            c.value.set(1000.0);
        }
        let gain_control = controls
            .iter()
            .find(|c| c.name == "Band 1 Gain")
            .expect("Band 1 Gain must exist");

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
            assert!(
                b.iter().all(|s| s.is_finite()),
                "expected finite output while Linear Phase mode settles in"
            );
        }
        let mut flat = tone(0.0);
        effect.process(&mut flat, 2, sample_rate);
        let flat_peak = flat.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // One block to let the +12dB change's own one-chunk crossfade
        // complete, then measure the next one.
        let mut settling = tone(12.0);
        effect.process(&mut settling, 2, sample_rate);
        assert!(
            settling.iter().all(|s| s.is_finite()),
            "expected finite output through the +12dB IR crossfade"
        );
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

/// End-to-end verification for `plans/O.Dynamics.md` phase 3 — run for
/// real through this same host's own `scan_plugins`/`instantiate`, the
/// exact path a dropped effect takes in the running app, not a
/// hand-rolled substitute. Skips itself (rather than failing) if the
/// plugin hasn't been built yet, same convention as `parametric_eq_
/// hosting_tests`'s own `find_parametric_eq`.
#[cfg(test)]
mod gate_hosting_tests {
    use super::*;

    fn find_gate() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Gate")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_gate() else {
            eprintln!("skipping: Slimphony Gate not found by scan_plugins (build plugins/slimphony_gate first)");
            return;
        };
        assert!(!info.is_instrument, "a gate is an effect, not an instrument — it must not offer to load onto a track's instrument slot");
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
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
            eprintln!("skipping: Slimphony Gate not found by scan_plugins (build plugins/slimphony_gate first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

        // `com.slimphony.dynamics.meter` — see `crates/clap_abi`'s own
        // doc comment. The gate just settled fully closed (Range: 80dB),
        // so its own last-reported reduction should reflect real,
        // substantial gain reduction, not the `0.0`dB "nothing happening
        // yet" default.
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a hosted CLAP effect must downcast back to ClapEffect");
        let meter = clap_effect
            .dynamics_meter()
            .expect("Slimphony Gate must implement com.slimphony.dynamics.meter");
        assert!(meter.gain_reduction_db < -20.0, "expected the meter to report substantial gain reduction once the gate settled closed, got {}", meter.gain_reduction_db);
    }

    /// End-to-end coverage of `plans/P.Sidechain.md`'s host-side gap:
    /// the plugin already declared a second (sidechain) input port and
    /// already contains the detection logic (see this plugin's own
    /// `lib.rs` `process` — the "external sidechain wanted, and the
    /// host connected a second port" check), but until `ClapEffect::
    /// process_with_sidechain` actually wired a real second port
    /// through, nothing on the host side ever put a signal there.
    /// Drives the gate with a quiet main signal and a loud sidechain,
    /// then the reverse, and checks the gate's own open/closed state
    /// follows the sidechain, not the main buffer it's actually
    /// processing — proof this is really reading the second port, not
    /// silently falling back to the main one the way an unconnected
    /// sidechain correctly does.
    #[test]
    fn external_sidechain_drives_gating_off_the_second_port_not_the_main_one() {
        let Some(info) = find_gate() else {
            eprintln!("skipping: Slimphony Gate not found by scan_plugins (build plugins/slimphony_gate first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
            .expect("hosting our own plugin through our own host must succeed");
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slimphony Gate declares a second input port — the host must see it"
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

        // Loud main, quiet sidechain: the detector still reads the
        // sidechain, so the gate should close and attenuate the loud
        // main down toward silence once it settles — if this instead
        // passed the loud main through, the host would be falling back
        // to the main signal instead of really routing the sidechain.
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

/// Same "real, through the host's own scan/instantiate path" coverage
/// as `gate_hosting_tests`, for `plans/O.Dynamics.md` phase 4.
#[cfg(test)]
mod compressor_hosting_tests {
    use super::*;

    fn find_compressor() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Compressor")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_compressor() else {
            eprintln!("skipping: Slimphony Compressor not found by scan_plugins (build plugins/slimphony_compressor first)");
            return;
        };
        assert!(!info.is_instrument);
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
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
            eprintln!("skipping: Slimphony Compressor not found by scan_plugins (build plugins/slimphony_compressor first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

        // A steady 0dBFS tone, once the envelope settles, should come
        // out attenuated — roughly 15dB of reduction for a 4:1 ratio
        // 20dB over a -20dB threshold (see the hand-calculated
        // dynamics_core test this mirrors).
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
            eprintln!("skipping: Slimphony Compressor not found by scan_plugins (build plugins/slimphony_compressor first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

/// Same "real, through the host's own scan/instantiate path" coverage
/// as `gate_hosting_tests`/`compressor_hosting_tests`, for `plans/
/// O.Dynamics.md` phase 5.
#[cfg(test)]
mod limiter_hosting_tests {
    use super::*;

    fn find_limiter() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Limiter")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_limiter() else {
            eprintln!("skipping: Slimphony Limiter not found by scan_plugins (build plugins/slimphony_limiter first)");
            return;
        };
        assert!(!info.is_instrument);
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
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
            eprintln!("skipping: Slimphony Limiter not found by scan_plugins (build plugins/slimphony_limiter first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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
        // Only the *last* (fully envelope-settled) block matters here —
        // the very first block's own opening samples are expected to
        // briefly exceed the ceiling while the envelope follower's own
        // (however fast) attack catches up to a signal that just
        // jumped from silence to 1.5 instantaneously; that transient is
        // correct limiter behavior, not something this test is about.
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
            eprintln!("skipping: Slimphony Limiter not found by scan_plugins (build plugins/slimphony_limiter first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

    /// Same "real plugin, skip rather than fail if it hasn't been built
    /// yet" discipline as `parametric_eq_hosting_tests`'s own
    /// `find_parametric_eq`.
    fn find_drum_kit() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Drum Kit")
    }

    fn temp_wav(name: &str, sample_rate: u32, frames: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "slimphony_drumkit_test_{name}_{}.wav",
            std::process::id()
        ));
        // A constant, always-audible tone (not silence, not decaying) —
        // still clearly playing many blocks later, so the choke test
        // below can tell "actually stopped" apart from "happened to
        // finish naturally" unambiguously.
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        assert!(
            info.is_instrument,
            "a drum kit is an instrument — it must offer to load onto a track's instrument slot"
        );

        let (_instrument, controls) = instantiate_instrument(&info, 48_000, 512, None)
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        let names = clap_instrument.note_names();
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");

        let wav = temp_wav("note_name", 48_000, 4800);
        let expected_stem = wav.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(
            clap_instrument.load_drum_pad(2, &wav.display().to_string()),
            "load_drum_pad should succeed for a real WAV file"
        );
        let names = clap_instrument.note_names();
        assert_eq!(names[2].name, expected_stem, "pad 3's own note name should reflect the loaded sample's own file stem, not stay \"Pad 3\"");

        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn a_choke_group_actually_stops_the_other_pad_not_just_a_graceful_fade() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");

        // A long, sustained, always-audible tone on pad 1 only — pad 2
        // stays empty. Both pads share choke group 1.
        let wav = temp_wav("choke", 48_000, 48_000);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument.load_drum_pad(0, &wav.display().to_string()));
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
        let wav = temp_wav("note_off", 48_000, 48_000);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument.load_drum_pad(0, &wav.display().to_string()));
        }
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        // Default (off): note-off is a no-op, the pad keeps sustaining
        // to its own natural end — same one-shot behavior every other
        // drum pad in this plugin already has.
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

    /// Was reported directly: "Samples always seem to sound with same
    /// loudness, even if I change velocity in midi." Root cause: the
    /// real CLAP `NOTE_ON` event's own `velocity` was read off the
    /// event and immediately discarded — never reached `VoicePool::
    /// note_on` at all. Fixed by threading it through as that call's
    /// own `gain`. Drives the real, hosted plugin (not `resampling`'s
    /// own unit tests, which only prove the crate-level math) through
    /// `Instrument::note_on`'s real MIDI `u8` velocity, confirming a
    /// soft hit is measurably quieter than a hard one.
    #[test]
    fn velocity_actually_scales_pad_loudness() {
        let Some(info) = find_drum_kit() else {
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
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

        // A fresh instrument instance per velocity, not two triggers on
        // the same one: pads are one-shot by default (note-off is a
        // no-op unless "Note-Off Stops Sample" is on, per this same
        // module's own `note_off_stops_a_pad_only_when_its_own_setting_
        // is_on`), so a second `note_on` on the same instance would
        // start a *second*, overlapping voice on top of the first
        // still-sustaining one rather than replacing it — summing both
        // together, which is exactly what produced this test's own
        // first, wrong failure (a "quiet" reading louder than "loud").
        let peak_at_velocity = |velocity: u8| -> f32 {
            let (mut instrument, _controls) =
                instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument.load_drum_pad(0, &wav.display().to_string()));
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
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
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        assert!(clap_instrument.load_drum_pad(0, &wav.display().to_string()));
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
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512, None).expect("hosting should succeed");
        let wav = temp_wav("glue_warmth", 48_000, 4800);
        {
            let clap_instrument = instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Drum Kit hosts through ClapInstrument");
            assert!(clap_instrument.load_drum_pad(0, &wav.display().to_string()));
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

/// End-to-end verification for `plans/Q.EnvelopeShaper.md`'s v1 —
/// run for real through this same host's own `scan_plugins`/
/// `instantiate`, same "skip, don't fail, if the plugin hasn't been
/// built yet" convention every other bundled-plugin hosting-test
/// module here already follows.
#[cfg(test)]
mod wummsgeber_hosting_tests {
    use super::*;

    fn find_wummsgeber() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Wummsgeber")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slimphony Wummsgeber not found by scan_plugins (build plugins/slimphony_wummsgeber first)");
            return;
        };
        assert!(
            !info.is_instrument,
            "Wummsgeber is an effect, not an instrument"
        );
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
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

    /// Drives the real, hosted plugin with a synced transport and
    /// checks the ducking envelope actually follows song position, not
    /// just that some processing happened — the same "real values, not
    /// just non-panicking" bar `gate_hosting_tests` holds itself to.
    /// Rate = index 2 (1/4 note = one beat per cycle), Curve = 0.0 (a
    /// straight-line release, so the expected value at the midpoint is
    /// hand-computable) — see `wummsgeber_core::build_shape_points`'s
    /// own doc comment for the shape this reproduces by hand here.
    #[test]
    fn envelope_follows_song_position_and_repeats_every_cycle() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slimphony Wummsgeber not found by scan_plugins (build plugins/slimphony_wummsgeber first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

        // Reads frame 350 (~7.3ms in at 48kHz), not frame 0 — the
        // plugin's own gain_smoother (~1ms time constant) needs a few
        // milliseconds to actually reach whatever the engine's raw
        // curve jumps straight to, by design, at a cycle boundary (see
        // that field's own doc comment for why the jump itself is
        // deliberate but must never reach the output raw). 350 samples
        // is comfortably past 5 time constants (>99.9% settled) while
        // still inside the 2%-of-a-beat (480-sample) attack plateau
        // Attack=2.0 sets up below, so it's still reading the *true*
        // held value, not a moving target.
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

        // Midpoint of the (linear, Curve=0.0) release segment: about a
        // third of the way back to unity — hand-computed in this test
        // module's own doc comment above.
        let at_mid = gain_at(&mut effect, 0.5);
        assert!(at_mid > at_start + 0.1 && at_mid < 0.9, "expected the midpoint to have recovered partway toward unity, got {at_mid} (was {at_start} at the start)");

        // Past the release window (0.72 of the cycle): fully recovered.
        let at_recovered = gain_at(&mut effect, 0.9);
        assert!(
            (at_recovered - 1.0).abs() < 0.02,
            "expected full recovery well before the cycle wraps, got {at_recovered}"
        );

        // One full cycle later: back to full reduction — proves this
        // is a real, repeating, song-position-driven envelope, not a
        // one-shot that only ever ducked once.
        let at_next_cycle = gain_at(&mut effect, 1.0);
        assert!((at_next_cycle - expected_full).abs() < 0.02, "expected the envelope to repeat every cycle, got {at_next_cycle} (expected ~{expected_full})");
    }

    /// End-to-end coverage of `plans/Q.EnvelopeShaper.md` step 6:
    /// declares its own second (sidechain) port, and — unlike Sync
    /// mode above — Audio mode's own gain must follow the *sidechain*
    /// input, not song position (an arbitrary, non-zero, never-varied
    /// `song_pos_beats` is set once up front specifically so a bug that
    /// accidentally kept reading transport-driven phase in Audio mode
    /// would still show *some* movement and fail this test's own
    /// "unity until triggered" assertion). Drives through `Effect::
    /// process_with_sidechain` directly — the exact call `EffectChain::
    /// process` makes in production once a Routing-tab connection
    /// resolves a real sidechain tap (`plans/P.Sidechain.md`).
    #[test]
    fn audio_trigger_mode_ducks_off_the_sidechain_input_not_song_position() {
        let Some(info) = find_wummsgeber() else {
            eprintln!("skipping: Slimphony Wummsgeber not found by scan_plugins (build plugins/slimphony_wummsgeber first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
            .expect("hosting our own plugin through our own host must succeed");
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slimphony Wummsgeber declares a second input port — the host must see it"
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

        // No sidechain transient yet — should still read full recovery
        // (unity gain), not whatever `song_pos_beats` would imply for
        // a Sync-mode cycle at `37.5` beats.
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

/// Hosting tests for `plugins/slimphony_saturation` (`plans/
/// R.Saturation.md`) — same "skip gracefully if the plugin hasn't been
/// built yet" convention every other bundled-plugin hosting-test
/// module here already follows.
#[cfg(test)]
mod saturation_hosting_tests {
    use super::*;

    fn find_saturation() -> Option<ClapPluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slimphony Saturation")
    }

    #[test]
    fn loads_and_exposes_every_declared_parameter() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slimphony Saturation not found by scan_plugins (build plugins/slimphony_saturation first)");
            return;
        };
        assert!(
            !info.is_instrument,
            "Saturation is an effect, not an instrument"
        );
        let (_effect, controls) = instantiate(&info, 48_000, 512, None)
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

    /// Drives the real, hosted plugin at high Drive on the Digital Clip
    /// character and confirms the output is both audibly different
    /// from a bit-exact copy of the input (the effect is actually
    /// doing something) and free of NaN/Infinity — an end-to-end
    /// sanity check exercising the real CLAP `params`/`process` path,
    /// not just `PluginInstance::process_block` directly the way
    /// `plugins/slimphony_saturation`'s own unit tests already do.
    #[test]
    fn hosted_plugin_processes_audio_without_producing_non_finite_output() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slimphony Saturation not found by scan_plugins (build plugins/slimphony_saturation first)");
            return;
        };
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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

    /// Confirms `clap.latency` is actually wired end-to-end through
    /// this project's own host (not just correct inside the plugin's
    /// own unit tests) — Off reports zero, Heavy reports nonzero.
    /// `ClapEffect::latency_samples` is a *cached* read (see its own
    /// doc comment — the real `[main-thread]` call is `refresh_
    /// latency_cache`, never called from the audio thread), so this
    /// drives the same sequence `SlimphonyApp` does: set the param,
    /// `process()` once so the plugin's own internal atomic actually
    /// picks up the flushed event, then refresh the cache before
    /// reading it back.
    #[test]
    fn hosted_plugin_reports_latency_through_the_real_host_path() {
        let Some(info) = find_saturation() else {
            eprintln!("skipping: Slimphony Saturation not found by scan_plugins (build plugins/slimphony_saturation first)");
            return;
        };
        let sample_rate = 48_000u32;

        let latency_for = |oversampling_value: f32| -> u32 {
            let (mut effect, controls) = instantiate(&info, sample_rate, 512, None)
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
            clap_effect.refresh_latency_cache();
            clap_effect.latency_samples()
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
