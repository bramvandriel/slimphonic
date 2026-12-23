//! A CLAP plugin written in the test itself, for host behaviour no real
//! plugin can be told to show: refusing `init` or `activate` on cue, and
//! counting every lifecycle call and `params.flush`, registering fds
//! through `clap.posix-fd-support`, reporting its state dirty through
//! the host's `clap.state`, offering a `clap.mini-curve-display/3`
//! curve that can misbehave on cue, asking for a restart and changing its
//! audio ports. It is created through a fake factory and the host's real
//! `create_and_activate`, so the host structs it is handed are the ones a
//! real load builds. One parameter, the audio ports a test sets (none by
//! default), and stub extensions under whichever ids a test picks.
//!
//! Its `process` writes, per output channel, twice the main input's
//! channel plus the sidechain input's (the first non-main input), plus
//! `tone`, plus the held note's level (a note-on's velocity from its own
//! frame until its note-off): a block it processed is told apart from one
//! the host passed through dry. It returns `status` (`CONTINUE` by
//! default) and answers `clap.tail` with `tail`, for the sleep rules.

use super::*;
use crate::platform::os::Os;
use std::sync::atomic::{AtomicI32, AtomicUsize};

/// One note event the fake plugin's `process` was handed (`FakeState::events_seen`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeenNoteEvent {
    pub event_type: u16,
    pub time: u32,
    pub note_id: i32,
    pub channel: i16,
    pub key: i16,
    /// A note-on/off's velocity, or a note expression's value.
    pub value: f64,
    /// A note expression's id, else -1.
    pub expression_id: i32,
    /// The event header's flags (`CLAP_EVENT_IS_LIVE`).
    pub flags: u32,
}

/// What the fake's preset-discovery provider declares: `(name, extension)` per file type, a
/// `None` for a null pointer.
#[derive(Clone, Default)]
pub(crate) struct FakeDiscovery {
    pub types: Vec<(Option<String>, Option<String>)>,
}

/// The fake's own id, which `get_metadata` names for `FAKE_PRESET`.
pub(crate) const FAKE_PLUGIN_ID: &str = "com.slimphonic.fake";
/// A file starting with this is one preset for the fake (no load key); `OTHER_PRESET` one for
/// another plugin; `CONTAINER_PRESET` two presets, the first (key `k1`) for another plugin and
/// the second (key `k2`) for the fake. Any other file holds no preset.
pub(crate) const FAKE_PRESET: &[u8] = b"FAKE";
pub(crate) const OTHER_PRESET: &[u8] = b"OTHER";
pub(crate) const CONTAINER_PRESET: &[u8] = b"BOTH";

/// What the fake plugin does and what it saw. Shared with the test.
#[derive(Default)]
pub(crate) struct FakeState {
    pub fail_init: AtomicBool,
    pub fail_activate: AtomicBool,
    pub inits: AtomicUsize,
    pub activates: AtomicUsize,
    pub deactivates: AtomicUsize,
    pub destroys: AtomicUsize,
    pub flushes: AtomicUsize,
    /// `destroy` asked the host, through `clap.thread-check`, whether it
    /// runs on the main thread, and the host answered yes: the host data
    /// was still alive then.
    pub host_alive_at_destroy: AtomicBool,
    /// Extension ids the plugin asks the host for during `init`.
    pub asks_in_init: std::sync::Mutex<Vec<&'static CStr>>,
    /// Extension ids the plugin answers besides `clap.params`, among
    /// `clap.context-menu`, `clap.preset-load` and `clap.voice-info` under
    /// any of their ids (inert stubs).
    pub answers: std::sync::Mutex<Vec<&'static CStr>>,
    /// An fd and flags the plugin registers during `init` (needs
    /// `clap.posix-fd-support` in `answers` for `on_fd` to be found).
    pub fd_in_init: std::sync::Mutex<Option<(i32, u32)>>,
    /// Every `on_fd` call, as (fd, flags). A readable fd is drained.
    pub on_fd_calls: std::sync::Mutex<Vec<(i32, u32)>>,
    /// `on_fd` unregisters the fd it is called for.
    pub unregister_in_on_fd: AtomicBool,
    /// `clap.state.load` (answered with `clap.state` in `answers`) calls
    /// the host's `mark_dirty` before it returns, as JUCE plugins do.
    pub mark_dirty_in_load: AtomicBool,
    /// `clap.state.load` calls.
    pub state_loads: AtomicUsize,
    /// The preset a `clap.preset-load` put in (0: none), kept in the state's second byte, so
    /// a state load puts back the one it saved.
    pub preset: std::sync::atomic::AtomicU8,
    /// `clap.preset-load.from_location` (answered with `clap.preset-load` in `answers`) loads
    /// a file with this extension as preset 7 and calls the host's `loaded`; any other file
    /// it refuses without a word.
    pub preset_extension: std::sync::Mutex<Option<&'static str>>,
    /// `from_location` calls the host's `on_error` with this message and returns false.
    pub preset_error: std::sync::Mutex<Option<&'static CStr>>,
    /// Every `from_location` call: the location kind, the location, and whether the load
    /// key was null.
    pub preset_calls: std::sync::Mutex<Vec<(u32, String, bool)>>,
    /// The preset-discovery factory the fake offers (`None`: it has none). One provider that
    /// declares these file types.
    pub discovery: std::sync::Mutex<Option<FakeDiscovery>>,
    /// Providers the host created and destroyed, and the paths it asked `get_metadata` about.
    pub discovery_creates: AtomicUsize,
    pub discovery_destroys: AtomicUsize,
    pub metadata_calls: std::sync::Mutex<Vec<String>>,
    /// What `clap.mini-curve-display`'s `get_curve_count` answers.
    pub curve_count: std::sync::atomic::AtomicU32,
    /// `render` calls, and those made while not observed (a host bug).
    pub curve_renders: AtomicUsize,
    pub renders_while_unobserved: AtomicUsize,
    /// What the host last passed to `set_observed`, and every call.
    pub curve_observed: AtomicBool,
    pub set_observed_calls: std::sync::Mutex<Vec<bool>>,
    /// `values_count` the last `render` was handed for curve 0.
    pub curve_width_seen: std::sync::atomic::AtomicU32,
    /// `render` scribbles over the structs it is handed (kind 99, a null
    /// `values`, a huge `values_count`) and claims `u32::MAX` curves.
    pub curve_garbage: AtomicBool,
    /// `start_processing` returns false.
    pub fail_start: AtomicBool,
    /// Param value events `process` got, and the cookie the last one carried
    /// (`FAKE_PARAM_COOKIE`'s address if the host sent it back).
    pub param_value_events: AtomicUsize,
    pub last_param_cookie: AtomicUsize,
    pub starts: AtomicUsize,
    pub stops: AtomicUsize,
    /// `stop_processing` calls made on the thread that loaded the plugin
    /// (the host's main thread): a spec violation.
    pub stops_on_main_thread: AtomicUsize,
    pub processes: AtomicUsize,
    pub resets: AtomicUsize,
    /// Calls the spec forbids in the plugin's current state: `process` or
    /// `reset` while not processing, `flush` off the main thread while
    /// inactive, `activate` while active, `deactivate` while inactive or
    /// processing, `start_processing` while inactive or processing.
    pub bad_calls: AtomicUsize,
    /// Between `activate` and `deactivate`, between `start_processing` and
    /// `stop_processing`.
    pub active: AtomicBool,
    pub processing: AtomicBool,
    /// Every `activate` calls the host's `request_restart`.
    pub restart_in_activate: AtomicBool,
    /// The next this many `process` calls each call `request_restart`.
    pub restarts_in_process: AtomicUsize,
    /// The audio ports, as (channels, flags) per port, answered with
    /// `clap.audio-ports` in `answers`.
    pub ports_in: std::sync::Mutex<Vec<(u32, u32)>>,
    pub ports_out: std::sync::Mutex<Vec<(u32, u32)>>,
    /// Prefixes every port name ("<prefix>in0", "<prefix>out0").
    pub port_name_prefix: std::sync::Mutex<String>,
    /// `clap.audio-ports.count` calls.
    pub port_queries: AtomicUsize,
    /// `supported_dialects` of the one note input port, answered with
    /// `clap.note-ports` in `answers`.
    pub note_dialects: std::sync::atomic::AtomicU32,
    /// The note-ports extension, when answered, declares no input port.
    pub no_note_input: AtomicBool,
    /// The note-ports extension, when answered, also declares one note
    /// output port (CLAP dialect): a MIDI effect, with `echo_notes` its output.
    pub note_output: AtomicBool,
    /// Added to every output sample, as `f32` bits.
    pub tone: std::sync::atomic::AtomicU32,
    /// Records into `events_seen` (off by default: pushing allocates, which
    /// the allocation-counting tests must not see).
    pub record_events: AtomicBool,
    /// Every note on/off and note expression `process` was handed, in order.
    pub events_seen: std::sync::Mutex<Vec<SeenNoteEvent>>,
    /// Sends every note on/off it is handed back out (`out_events`), on the same frame: a
    /// plugin with a note output.
    pub echo_notes: AtomicBool,
    /// Semitones added to the key of every note `echo_notes` sends back, so a test can tell
    /// a MIDI chain's output from its input.
    pub echo_transpose: AtomicI32,
    /// Every this many `process` calls (0: never), sends a note-on of key 60 at frame 0 on
    /// its own, with no note handed in: a free-running arpeggiator.
    pub emit_every: AtomicUsize,
    /// Every `clap.gui` call, answered with `clap.gui` in `answers`: a GUI
    /// that only floats (its own window, never embedded). Logged as
    /// "create floating", "scale", "title <t>", "show", "hide", "destroy".
    pub gui_calls: std::sync::Mutex<Vec<String>>,
    /// The system whose window API the GUI speaks, refusing every other; `None` is this one.
    pub gui_os: std::sync::Mutex<Option<Os>>,
    /// Every `clap.gui` `set_scale` factor, in order.
    pub gui_scales: std::sync::Mutex<Vec<f64>>,
    /// `set_scale` answers false (a plugin that ignores the host's scale).
    pub gui_declines_scale: AtomicBool,
    /// `can_resize` answers true, and `set_size`/`adjust_size` accept the
    /// request as asked.
    pub gui_resizable: AtomicBool,
    /// The sizing calls in order: "scale", "can_resize", "get_size",
    /// "adjust_size WxH", "set_size WxH".
    pub gui_size_calls: std::sync::Mutex<Vec<String>>,
    /// The size a resizable GUI last accepted, which `get_size` then reports.
    gui_applied_size: std::sync::Mutex<Option<(u32, u32)>>,
    /// The GUI embeds too (`create(.., false)`, a 400x300 `get_size`,
    /// `set_parent` logged as "set_parent"), like a plugin docked in the
    /// wrapper.
    pub gui_embeddable: AtomicBool,
    /// The window `set_parent` was last given.
    pub gui_parent: std::sync::atomic::AtomicU64,
    /// What `process` returns; 0 (the default) is `CLAP_PROCESS_CONTINUE`.
    pub status: AtomicI32,
    /// What `clap.tail.get` answers (with `clap.tail` in `answers`).
    pub tail: std::sync::atomic::AtomicU32,
    /// The held note's level, as `f32` bits: a note-on's velocity until
    /// its note-off, added to the output from the event's own frame.
    pub note_level: std::sync::atomic::AtomicU32,
    /// `steady_time` of the last `process`, and how many blocks went
    /// backwards or advanced by less than the previous block's length.
    pub last_steady_time: std::sync::atomic::AtomicI64,
    last_frames: std::sync::atomic::AtomicI64,
    pub steady_time_regressions: AtomicUsize,
    host: std::sync::atomic::AtomicPtr<ClapHost>,
}

impl FakeState {
    pub(super) fn host(&self) -> *const ClapHost {
        self.host.load(Ordering::Acquire)
    }

    /// Sets `tone`.
    pub(crate) fn set_tone(&self, tone: f32) {
        self.tone.store(tone.to_bits(), Ordering::Relaxed);
    }

    /// Sets what `process` returns.
    pub(crate) fn set_status(&self, status: i32) {
        self.status.store(status, Ordering::Relaxed);
    }

    /// Calls the host's `request_process`, from whatever thread calls this.
    pub(crate) fn request_process(&self) {
        let host = self.host();
        unsafe { ((*host).request_process)(host) };
    }

    /// Calls the host's `request_restart`, from whatever thread calls this.
    pub(crate) fn request_restart(&self) {
        let host = self.host();
        unsafe { ((*host).request_restart)(host) };
    }

    /// The host's `clap.audio-ports`, as the plugin sees it.
    pub(crate) fn host_audio_ports(&self) -> &'static ClapHostAudioPorts {
        let host = self.host();
        let ext = unsafe { ((*host).get_extension)(host, c"clap.audio-ports".as_ptr()) };
        assert!(!ext.is_null(), "the host offers clap.audio-ports");
        unsafe { &*(ext as *const ClapHostAudioPorts) }
    }

    /// Calls the host's `clap_host_audio_ports.rescan(flags)`.
    pub(crate) fn rescan_audio_ports(&self, flags: u32) {
        unsafe { (self.host_audio_ports().rescan)(self.host(), flags) }
    }

    fn on_main_thread(&self) -> bool {
        let host = self.host();
        unsafe {
            let ext = ((*host).get_extension)(host, c"clap.thread-check".as_ptr());
            !ext.is_null() && ((*(ext as *const ClapHostThreadCheck)).is_main_thread)(host)
        }
    }

    fn bad(&self) {
        self.bad_calls.fetch_add(1, Ordering::Relaxed);
    }

    /// Calls the host's `clap_host_state.mark_dirty`, as the plugin would
    /// after an edit in its own window.
    pub(crate) fn mark_dirty(&self) {
        let host = self.host();
        unsafe {
            let ext = ((*host).get_extension)(host, c"clap.state".as_ptr());
            assert!(!ext.is_null(), "the host offers clap.state");
            ((*(ext as *const ClapHostState)).mark_dirty)(host);
        }
    }

    /// The host's `clap.mini-curve-display/3`, as the plugin sees it.
    pub(crate) fn host_mini_curve(&self) -> &'static ClapHostMiniCurveDisplay {
        let host = self.host();
        let ext = unsafe { ((*host).get_extension)(host, c"clap.mini-curve-display/3".as_ptr()) };
        assert!(!ext.is_null(), "the host offers clap.mini-curve-display/3");
        unsafe { &*(ext as *const ClapHostMiniCurveDisplay) }
    }

    /// Calls the host's `changed(CURVE_CHANGED)`.
    pub(crate) fn curve_changed(&self) {
        unsafe {
            (self.host_mini_curve().changed)(self.host(), CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED)
        }
    }

    /// Calls the host's `set_dynamic`.
    pub(crate) fn set_curve_dynamic(&self, dynamic: bool) {
        unsafe { (self.host_mini_curve().set_dynamic)(self.host(), dynamic) }
    }

    /// Calls the host's `clap_host_gui.closed`, as the plugin does when the
    /// user closes its own window.
    pub(crate) fn close_gui(&self, was_destroyed: bool) {
        let host = self.host();
        unsafe {
            let ext = ((*host).get_extension)(host, c"clap.gui".as_ptr());
            assert!(!ext.is_null(), "the host offers clap.gui");
            ((*(ext as *const ClapHostGui)).closed)(host, was_destroyed);
        }
    }

    /// Calls the host's `clap_host_gui.request_resize`, as the plugin does when its window
    /// wants another size.
    pub(crate) fn request_gui_resize(&self, width: u32, height: u32) {
        let host = self.host();
        unsafe {
            let ext = ((*host).get_extension)(host, c"clap.gui".as_ptr());
            assert!(!ext.is_null(), "the host offers clap.gui");
            ((*(ext as *const ClapHostGui)).request_resize)(host, width, height);
        }
    }

    /// The `clap.gui` calls so far, taken.
    pub(crate) fn take_gui_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.gui_calls.lock_ignore_poison())
    }

    /// The host's `clap.posix-fd-support`, as the plugin sees it.
    pub(super) fn host_fd_support(&self) -> &'static ClapHostPosixFdSupport {
        let host = self.host();
        let ext = unsafe { ((*host).get_extension)(host, c"clap.posix-fd-support".as_ptr()) };
        assert!(!ext.is_null(), "the host offers clap.posix-fd-support");
        unsafe { &*(ext as *const ClapHostPosixFdSupport) }
    }
}

/// Every fake's `create_plugin` and `destroy` in this process, while it
/// runs, and how often one started while another was still running: the
/// host's module entry lock (`plugin_library::lock_module_entry`) must
/// keep that at zero whichever threads load and drop fakes.
static IN_LIFECYCLE: AtomicUsize = AtomicUsize::new(0);
pub(crate) static LIFECYCLE_OVERLAPS: AtomicUsize = AtomicUsize::new(0);

/// Marks a lifecycle call as running for `IN_LIFECYCLE`, long enough for
/// a call on another thread to land inside it if nothing orders them.
fn in_lifecycle(call: impl FnOnce()) {
    if IN_LIFECYCLE.fetch_add(1, Ordering::SeqCst) != 0 {
        LIFECYCLE_OVERLAPS.fetch_add(1, Ordering::SeqCst);
    }
    std::thread::sleep(std::time::Duration::from_micros(100));
    call();
    IN_LIFECYCLE.fetch_sub(1, Ordering::SeqCst);
}

fn state<'a>(plugin: *const ClapPlugin) -> &'a FakeState {
    unsafe { &*((*plugin).plugin_data as *const FakeState) }
}

unsafe extern "C" fn init(plugin: *const ClapPlugin) -> bool {
    let s = state(plugin);
    s.inits.fetch_add(1, Ordering::Relaxed);
    let host = s.host();
    for id in s.asks_in_init.lock_ignore_poison().iter() {
        ((*host).get_extension)(host, id.as_ptr());
    }
    if let Some((fd, flags)) = *s.fd_in_init.lock_ignore_poison() {
        let fds = s.host_fd_support();
        assert!((fds.register_fd)(host, fd, flags), "registered in init");
    }
    !s.fail_init.load(Ordering::Relaxed)
}
unsafe extern "C" fn destroy(plugin: *const ClapPlugin) {
    in_lifecycle(|| destroy_inner(plugin));
}
unsafe fn destroy_inner(plugin: *const ClapPlugin) {
    let s = state(plugin);
    s.destroys.fetch_add(1, Ordering::Relaxed);
    let host = s.host();
    let ext = ((*host).get_extension)(host, c"clap.thread-check".as_ptr());
    if !ext.is_null() {
        let check = &*(ext as *const ClapHostThreadCheck);
        s.host_alive_at_destroy
            .store((check.is_main_thread)(host), Ordering::Relaxed);
    }
    // The plugin's own reference, taken in `create_plugin`; `s` is not
    // used past this.
    drop(Arc::from_raw((*plugin).plugin_data as *const FakeState));
}
unsafe extern "C" fn activate(plugin: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
    let s = state(plugin);
    s.activates.fetch_add(1, Ordering::Relaxed);
    if s.active.load(Ordering::Relaxed) {
        s.bad();
    }
    if s.restart_in_activate.load(Ordering::Relaxed) {
        s.request_restart();
    }
    let ok = !s.fail_activate.load(Ordering::Relaxed);
    s.active.store(ok, Ordering::Relaxed);
    ok
}
unsafe extern "C" fn deactivate(plugin: *const ClapPlugin) {
    let s = state(plugin);
    s.deactivates.fetch_add(1, Ordering::Relaxed);
    if !s.active.swap(false, Ordering::Relaxed) || s.processing.load(Ordering::Relaxed) {
        s.bad();
    }
}
unsafe extern "C" fn start_processing(plugin: *const ClapPlugin) -> bool {
    let s = state(plugin);
    s.starts.fetch_add(1, Ordering::Relaxed);
    if !s.active.load(Ordering::Relaxed) || s.processing.load(Ordering::Relaxed) {
        s.bad();
    }
    let ok = !s.fail_start.load(Ordering::Relaxed);
    s.processing.store(ok, Ordering::Relaxed);
    ok
}
unsafe extern "C" fn stop_processing(plugin: *const ClapPlugin) {
    let s = state(plugin);
    s.stops.fetch_add(1, Ordering::Relaxed);
    if s.on_main_thread() {
        s.stops_on_main_thread.fetch_add(1, Ordering::Relaxed);
    }
    if !s.processing.swap(false, Ordering::Relaxed) {
        s.bad();
    }
}
unsafe extern "C" fn reset(plugin: *const ClapPlugin) {
    let s = state(plugin);
    s.resets.fetch_add(1, Ordering::Relaxed);
    if !s.processing.load(Ordering::Relaxed) {
        s.bad();
    }
}
unsafe extern "C" fn does_nothing(_: *const ClapPlugin) {}
unsafe extern "C" fn process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    let s = state(plugin);
    let processed = s.processes.fetch_add(1, Ordering::Relaxed) + 1;
    if !s.processing.load(Ordering::Relaxed) {
        s.bad();
    }
    // A compare-exchange loop rather than `fetch_update`, which Rust 1.99
    // deprecates for `try_update` (absent before 1.99).
    let mut left = s.restarts_in_process.load(Ordering::Relaxed);
    let take_one = loop {
        if left == 0 {
            break false;
        }
        match s.restarts_in_process.compare_exchange_weak(
            left,
            left - 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break true,
            Err(now) => left = now,
        }
    };
    if take_one {
        s.request_restart();
    }
    let p = &*process;
    let frames = p.frames_count as usize;
    if p.steady_time >= 0 {
        let last = s.last_steady_time.swap(p.steady_time, Ordering::Relaxed);
        let last_frames = s.last_frames.swap(frames as i64, Ordering::Relaxed);
        if last_frames > 0 && p.steady_time < last + last_frames {
            s.steady_time_regressions.fetch_add(1, Ordering::Relaxed);
        }
    }
    let tone = f32::from_bits(s.tone.load(Ordering::Relaxed));
    // The held note's level per frame, from each note event's own frame.
    let mut level = [0.0f32; 1024];
    let mut held = f32::from_bits(s.note_level.load(Ordering::Relaxed));
    let mut from = 0;
    let events = &*p.in_events;
    for i in 0..(events.size)(events) {
        let header = &*(events.get)(events, i);
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID
            && header.event_type == CLAP_EVENT_PARAM_VALUE
        {
            let e = &*(header as *const ClapEventHeader as *const ClapEventParamValue);
            s.param_value_events.fetch_add(1, Ordering::Relaxed);
            s.last_param_cookie
                .store(e.cookie as usize, Ordering::Relaxed);
        }
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID && s.record_events.load(Ordering::Relaxed) {
            let seen = match header.event_type {
                CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF => {
                    let n = &*(header as *const ClapEventHeader as *const ClapEventNote);
                    Some(SeenNoteEvent {
                        event_type: header.event_type,
                        time: header.time,
                        note_id: n.note_id,
                        channel: n.channel,
                        key: n.key,
                        value: n.velocity,
                        expression_id: -1,
                        flags: header.flags,
                    })
                }
                CLAP_EVENT_NOTE_EXPRESSION => {
                    let n = &*(header as *const ClapEventHeader as *const ClapEventNoteExpression);
                    Some(SeenNoteEvent {
                        event_type: header.event_type,
                        time: header.time,
                        note_id: n.note_id,
                        channel: n.channel,
                        key: n.key,
                        value: n.value,
                        expression_id: n.expression_id,
                        flags: header.flags,
                    })
                }
                _ => None,
            };
            if let Some(seen) = seen {
                s.events_seen.lock_ignore_poison().push(seen);
            }
        }
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID
            || !matches!(header.event_type, CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF)
        {
            continue;
        }
        let at = (header.time as usize).clamp(from, frames.min(level.len()));
        level[from..at].fill(held);
        from = at;
        if s.echo_notes.load(Ordering::Relaxed) {
            let out = &*p.out_events;
            let mut echoed =
                std::ptr::read(header as *const ClapEventHeader as *const ClapEventNote);
            echoed.key += s.echo_transpose.load(Ordering::Relaxed) as i16;
            (out.try_push)(out, &echoed.header);
        }
        let note = &*(header as *const ClapEventHeader as *const ClapEventNote);
        held = if header.event_type == CLAP_EVENT_NOTE_ON {
            note.velocity as f32
        } else {
            0.0
        };
    }
    let every = s.emit_every.load(Ordering::Relaxed);
    if every > 0 && processed % every == 0 {
        let out = &*p.out_events;
        let note = ClapEventNote {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventNote>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_NOTE_ON,
                flags: 0,
            },
            note_id: -1,
            port_index: 0,
            channel: 0,
            key: 60,
            velocity: 1.0,
        };
        (out.try_push)(out, &note.header);
    }
    let end = frames.min(level.len());
    level[from..end].fill(held);
    s.note_level.store(held.to_bits(), Ordering::Relaxed);
    let channel = |buffers: *const ClapAudioBuffer, count: u32, port: usize, ch: usize| {
        if buffers.is_null() || port >= count as usize {
            return None;
        }
        let buffer = &*buffers.add(port);
        if buffer.channel_count == 0 {
            return None;
        }
        let ch = ch.min(buffer.channel_count as usize - 1);
        Some(std::slice::from_raw_parts(*buffer.data32.add(ch), frames))
    };
    for port in 0..p.audio_outputs_count as usize {
        let out = &*p.audio_outputs.add(port);
        for ch in 0..out.channel_count as usize {
            let samples = std::slice::from_raw_parts_mut(*out.data32.add(ch), frames);
            let main = channel(p.audio_inputs, p.audio_inputs_count, 0, ch);
            let side = channel(p.audio_inputs, p.audio_inputs_count, 1, ch);
            for (i, sample) in samples.iter_mut().enumerate() {
                *sample = 2.0 * main.map_or(0.0, |m| m[i])
                    + side.map_or(0.0, |sc| sc[i])
                    + tone
                    + level.get(i).copied().unwrap_or(0.0);
            }
        }
    }
    match s.status.load(Ordering::Relaxed) {
        0 => CLAP_PROCESS_CONTINUE,
        status => status,
    }
}

unsafe extern "C" fn tail_get(plugin: *const ClapPlugin) -> u32 {
    state(plugin).tail.load(Ordering::Relaxed)
}
static TAIL: ClapPluginTail = ClapPluginTail { get: tail_get };

/// What the fake's one param hands out as its cookie: any stable address.
static FAKE_PARAM_COOKIE: u8 = 0;

pub(crate) fn fake_param_cookie() -> *mut c_void {
    &FAKE_PARAM_COOKIE as *const u8 as *mut c_void
}

unsafe extern "C" fn params_count(_: *const ClapPlugin) -> u32 {
    1
}
unsafe extern "C" fn params_get_info(
    _: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    if index != 0 {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    info.flags = CLAP_PARAM_IS_AUTOMATABLE;
    info.cookie = fake_param_cookie();
    info.name[0] = b'P' as c_char;
    info.name[1] = 0;
    info.module[0] = 0;
    info.min_value = 0.0;
    info.max_value = 1.0;
    info.default_value = 0.0;
    true
}
unsafe extern "C" fn params_get_value(_: *const ClapPlugin, id: u32, out: *mut f64) -> bool {
    *out = 0.0;
    id == 0
}
unsafe extern "C" fn params_value_to_text(
    _: *const ClapPlugin,
    _: u32,
    _: f64,
    _: *mut c_char,
    _: u32,
) -> bool {
    false
}
unsafe extern "C" fn params_text_to_value(
    _: *const ClapPlugin,
    _: u32,
    _: *const c_char,
    _: *mut f64,
) -> bool {
    false
}
unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    _: *const ClapInputEvents,
    _: *const ClapOutputEvents,
) {
    let s = state(plugin);
    s.flushes.fetch_add(1, Ordering::Relaxed);
    if !s.active.load(Ordering::Relaxed) && !s.on_main_thread() {
        s.bad();
    }
}
static PARAMS: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

unsafe extern "C" fn menu_populate(
    _: *const ClapPlugin,
    _: *const ClapContextMenuTarget,
    _: *const ClapContextMenuBuilder,
) -> bool {
    false
}
unsafe extern "C" fn menu_perform(
    _: *const ClapPlugin,
    _: *const ClapContextMenuTarget,
    _: u32,
) -> bool {
    false
}
static CONTEXT_MENU: ClapPluginContextMenu = ClapPluginContextMenu {
    populate: menu_populate,
    perform: menu_perform,
};
unsafe extern "C" fn preset_from_location(
    plugin: *const ClapPlugin,
    kind: u32,
    location: *const c_char,
    load_key: *const c_char,
) -> bool {
    let s = state(plugin);
    let path = CStr::from_ptr(location).to_string_lossy().into_owned();
    s.preset_calls
        .lock_ignore_poison()
        .push((kind, path.clone(), load_key.is_null()));
    let host = s.host();
    let host_ext =
        ((*host).get_extension)(host, c"clap.preset-load/2".as_ptr()) as *const ClapHostPresetLoad;
    if let Some(message) = *s.preset_error.lock_ignore_poison() {
        ((*host_ext).on_error)(host, kind, location, load_key, 0, message.as_ptr());
        return false;
    }
    let wanted = *s.preset_extension.lock_ignore_poison();
    if !wanted.is_some_and(|ext| path.ends_with(&format!(".{ext}"))) {
        return false;
    }
    s.preset.store(7, Ordering::Relaxed);
    ((*host_ext).loaded)(host, kind, location, load_key);
    true
}
static PRESET_LOAD: ClapPluginPresetLoad = ClapPluginPresetLoad {
    from_location: preset_from_location,
};
unsafe extern "C" fn voice_info_get(_: *const ClapPlugin, _: *mut ClapVoiceInfo) -> bool {
    false
}
static VOICE_INFO: ClapPluginVoiceInfo = ClapPluginVoiceInfo {
    get: voice_info_get,
};
unsafe extern "C" fn on_fd(plugin: *const ClapPlugin, fd: i32, flags: u32) {
    let s = state(plugin);
    s.on_fd_calls.lock_ignore_poison().push((fd, flags));
    #[cfg(target_os = "linux")]
    if flags & CLAP_POSIX_FD_READ != 0 {
        let mut buf = [0u8; 64];
        while libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) > 0 {}
    }
    if s.unregister_in_on_fd.load(Ordering::Relaxed) {
        let host = s.host();
        (s.host_fd_support().unregister_fd)(host, fd);
    }
}
static POSIX_FD: ClapPluginPosixFdSupport = ClapPluginPosixFdSupport { on_fd };

unsafe extern "C" fn curve_count(plugin: *const ClapPlugin) -> u32 {
    state(plugin).curve_count.load(Ordering::Relaxed)
}
/// Curve `i`'s value `j` of `n`: a ramp from the bottom (1) to the top
/// (65534), each curve offset a little.
pub(crate) fn fake_curve_value(i: usize, j: usize, n: usize) -> u16 {
    let t = j as f64 / (n.max(2) - 1) as f64;
    (1.0 + t * 65533.0 - i as f64 * 100.0).clamp(1.0, 65534.0) as u16
}
unsafe extern "C" fn curve_render(
    plugin: *const ClapPlugin,
    curves: *mut ClapMiniCurveDisplayCurveData,
    size: u32,
) -> u32 {
    let s = state(plugin);
    s.curve_renders.fetch_add(1, Ordering::Relaxed);
    if !s.curve_observed.load(Ordering::Relaxed) {
        s.renders_while_unobserved.fetch_add(1, Ordering::Relaxed);
    }
    let curves = std::slice::from_raw_parts_mut(curves, size as usize);
    if let Some(first) = curves.first() {
        s.curve_width_seen
            .store(first.values_count, Ordering::Relaxed);
    }
    for (i, curve) in curves.iter_mut().enumerate() {
        let n = curve.values_count as usize;
        let values = std::slice::from_raw_parts_mut(curve.values, n);
        for (j, v) in values.iter_mut().enumerate() {
            *v = fake_curve_value(i, j, n);
        }
        curve.curve_kind = if i == 0 {
            CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE
        } else {
            CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE
        };
        if s.curve_garbage.load(Ordering::Relaxed) {
            curve.curve_kind = 99;
            curve.values = std::ptr::null_mut();
            curve.values_count = u32::MAX;
        }
    }
    if s.curve_garbage.load(Ordering::Relaxed) {
        u32::MAX
    } else {
        size
    }
}
unsafe extern "C" fn curve_set_observed(plugin: *const ClapPlugin, observed: bool) {
    let s = state(plugin);
    s.curve_observed.store(observed, Ordering::Relaxed);
    s.set_observed_calls.lock_ignore_poison().push(observed);
}
unsafe extern "C" fn curve_axis_name(
    _: *const ClapPlugin,
    _: u32,
    _: *mut c_char,
    _: *mut c_char,
    _: u32,
) -> bool {
    false
}
static MINI_CURVE: ClapPluginMiniCurveDisplay = ClapPluginMiniCurveDisplay {
    get_curve_count: curve_count,
    render: curve_render,
    set_observed: curve_set_observed,
    get_axis_name: curve_axis_name,
};

unsafe extern "C" fn audio_ports_count(plugin: *const ClapPlugin, is_input: bool) -> u32 {
    let s = state(plugin);
    s.port_queries.fetch_add(1, Ordering::Relaxed);
    let ports = if is_input { &s.ports_in } else { &s.ports_out };
    ports.lock_ignore_poison().len() as u32
}
unsafe extern "C" fn audio_ports_get(
    plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    let s = state(plugin);
    let ports = if is_input { &s.ports_in } else { &s.ports_out };
    let Some(&(channels, flags)) = ports.lock_ignore_poison().get(index as usize) else {
        return false;
    };
    let info = &mut *info;
    info.id = index;
    info.flags = flags;
    info.channel_count = channels;
    info.port_type = std::ptr::null();
    info.in_place_pair = u32::MAX;
    let name = format!(
        "{}{}{index}",
        s.port_name_prefix.lock_ignore_poison(),
        if is_input { "in" } else { "out" }
    );
    for (dst, src) in info.name.iter_mut().zip(name.bytes().chain([0])) {
        *dst = src as c_char;
    }
    true
}
static AUDIO_PORTS: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};
unsafe extern "C" fn note_ports_count(plugin: *const ClapPlugin, is_input: bool) -> u32 {
    let s = state(plugin);
    u32::from(if is_input {
        !s.no_note_input.load(Ordering::Relaxed)
    } else {
        s.note_output.load(Ordering::Relaxed)
    })
}
unsafe extern "C" fn note_ports_get(
    plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    if index != 0 {
        return false;
    }
    if !is_input {
        if !state(plugin).note_output.load(Ordering::Relaxed) {
            return false;
        }
        let info = &mut *info;
        info.id = 1;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        info.name[0] = 0;
        return true;
    }
    let dialects = state(plugin).note_dialects.load(Ordering::Relaxed);
    let info = &mut *info;
    info.id = 0;
    info.supported_dialects = dialects;
    info.preferred_dialect = dialects.isolate_lowest_one();
    info.name[0] = 0;
    true
}
static NOTE_PORTS: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

/// A two-byte state, a version and `preset`, so `save` gives the host something to keep.
unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    let bytes = [1u8, state(plugin).preset.load(Ordering::Relaxed)];
    ((*stream).write)(stream, bytes.as_ptr().cast(), 2) == 2
}
unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let s = state(plugin);
    s.state_loads.fetch_add(1, Ordering::Relaxed);
    let mut bytes = [0u8; 2];
    let read = ((*stream).read)(stream, bytes.as_mut_ptr().cast(), 2);
    s.preset
        .store(if read == 2 { bytes[1] } else { 0 }, Ordering::Relaxed);
    if s.mark_dirty_in_load.load(Ordering::Relaxed) {
        s.mark_dirty();
    }
    true
}
static STATE: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

fn log_gui(plugin: *const ClapPlugin, call: impl Into<String>) {
    state(plugin)
        .gui_calls
        .lock_ignore_poison()
        .push(call.into());
}
fn log_size(plugin: *const ClapPlugin, call: impl Into<String>) {
    state(plugin)
        .gui_size_calls
        .lock_ignore_poison()
        .push(call.into());
}
fn embeddable(plugin: *const ClapPlugin) -> bool {
    state(plugin).gui_embeddable.load(Ordering::Relaxed)
}
/// Whether `api` is the window API the fake's GUI speaks (`gui_os`).
unsafe fn speaks(plugin: *const ClapPlugin, api: *const c_char) -> bool {
    let name = match state(plugin)
        .gui_os
        .lock_ignore_poison()
        .unwrap_or(Os::CURRENT)
    {
        Os::Linux => c"x11",
        Os::Windows => c"win32",
        Os::MacOs => c"cocoa",
    };
    CStr::from_ptr(api) == name
}
unsafe extern "C" fn gui_is_api_supported(
    plugin: *const ClapPlugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    speaks(plugin, api) && (floating || embeddable(plugin))
}
unsafe extern "C" fn gui_preferred_api(
    _: *const ClapPlugin,
    _: *mut *const c_char,
    _: *mut bool,
) -> bool {
    false
}
unsafe extern "C" fn gui_create(
    plugin: *const ClapPlugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    if !speaks(plugin, api) {
        return false;
    }
    log_gui(
        plugin,
        if floating {
            "create floating"
        } else {
            "create embedded"
        },
    );
    floating || embeddable(plugin)
}
unsafe extern "C" fn gui_destroy(plugin: *const ClapPlugin) {
    log_gui(plugin, "destroy");
}
unsafe extern "C" fn gui_set_scale(plugin: *const ClapPlugin, scale: f64) -> bool {
    log_gui(plugin, "scale");
    log_size(plugin, "scale");
    state(plugin).gui_scales.lock_ignore_poison().push(scale);
    !state(plugin).gui_declines_scale.load(Ordering::Relaxed)
}
unsafe extern "C" fn gui_size(
    plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    log_size(plugin, "get_size");
    if !embeddable(plugin) {
        return false;
    }
    let (w, h) = (*state(plugin).gui_applied_size.lock_ignore_poison()).unwrap_or((400, 300));
    *width = w;
    *height = h;
    true
}
unsafe extern "C" fn gui_hints(_: *const ClapPlugin, _: *mut ClapGuiResizeHints) -> bool {
    false
}
unsafe extern "C" fn gui_can_resize(plugin: *const ClapPlugin) -> bool {
    log_size(plugin, "can_resize");
    state(plugin).gui_resizable.load(Ordering::Relaxed)
}
unsafe extern "C" fn gui_adjust_size(
    plugin: *const ClapPlugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    log_size(plugin, format!("adjust_size {}x{}", *width, *height));
    state(plugin).gui_resizable.load(Ordering::Relaxed)
}
unsafe extern "C" fn gui_set_size(plugin: *const ClapPlugin, width: u32, height: u32) -> bool {
    log_size(plugin, format!("set_size {width}x{height}"));
    let resizable = state(plugin).gui_resizable.load(Ordering::Relaxed);
    if resizable {
        *state(plugin).gui_applied_size.lock_ignore_poison() = Some((width, height));
    }
    resizable
}
unsafe extern "C" fn gui_window(_: *const ClapPlugin, _: *const ClapWindow) -> bool {
    false
}
unsafe extern "C" fn gui_set_parent(plugin: *const ClapPlugin, window: *const ClapWindow) -> bool {
    if !embeddable(plugin) || !speaks(plugin, (*window).api) {
        return false;
    }
    log_gui(plugin, "set_parent");
    state(plugin)
        .gui_parent
        .store((*window).handle, Ordering::Relaxed);
    true
}
unsafe extern "C" fn gui_title(plugin: *const ClapPlugin, title: *const c_char) {
    log_gui(
        plugin,
        format!("title {}", CStr::from_ptr(title).to_string_lossy()),
    );
}
unsafe extern "C" fn gui_show(plugin: *const ClapPlugin) -> bool {
    log_gui(plugin, "show");
    true
}
unsafe extern "C" fn gui_hide(plugin: *const ClapPlugin) -> bool {
    log_gui(plugin, "hide");
    true
}
static GUI: ClapPluginGui = ClapPluginGui {
    is_api_supported: gui_is_api_supported,
    get_preferred_api: gui_preferred_api,
    create: gui_create,
    destroy: gui_destroy,
    set_scale: gui_set_scale,
    get_size: gui_size,
    can_resize: gui_can_resize,
    get_resize_hints: gui_hints,
    adjust_size: gui_adjust_size,
    set_size: gui_set_size,
    set_parent: gui_set_parent,
    set_transient: gui_window,
    suggest_title: gui_title,
    show: gui_show,
    hide: gui_hide,
};

unsafe extern "C" fn get_extension(plugin: *const ClapPlugin, id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(id);
    if id.to_bytes_with_nul() == CLAP_EXT_PARAMS {
        return &PARAMS as *const ClapPluginParams as *const c_void;
    }
    if !state(plugin).answers.lock_ignore_poison().contains(&id) {
        return std::ptr::null();
    }
    let name = id.to_bytes();
    if name.starts_with(b"clap.context-menu") {
        &CONTEXT_MENU as *const ClapPluginContextMenu as *const c_void
    } else if name.starts_with(b"clap.preset-load") {
        &PRESET_LOAD as *const ClapPluginPresetLoad as *const c_void
    } else if name.starts_with(b"clap.voice-info") {
        &VOICE_INFO as *const ClapPluginVoiceInfo as *const c_void
    } else if name == b"clap.posix-fd-support" {
        &POSIX_FD as *const ClapPluginPosixFdSupport as *const c_void
    } else if name == b"clap.state" {
        &STATE as *const ClapPluginState as *const c_void
    } else if name == b"clap.audio-ports" {
        &AUDIO_PORTS as *const ClapPluginAudioPorts as *const c_void
    } else if name == b"clap.note-ports" {
        &NOTE_PORTS as *const ClapPluginNotePorts as *const c_void
    } else if name == b"clap.mini-curve-display/3" {
        &MINI_CURVE as *const ClapPluginMiniCurveDisplay as *const c_void
    } else if name == b"clap.gui" {
        &GUI as *const ClapPluginGui as *const c_void
    } else if name == b"clap.tail" {
        &TAIL as *const ClapPluginTail as *const c_void
    } else {
        std::ptr::null()
    }
}

/// The factory the host is handed; `create_plugin` reads `state` back
/// from the factory pointer.
#[repr(C)]
pub(super) struct FakeFactory {
    factory: ClapPluginFactory,
    state: Arc<FakeState>,
    /// Leaked: the host keeps the factory pointer past the `FakeFactory` (a real plugin's
    /// factory lives as long as its library).
    discovery: &'static FakeDiscoveryFactory,
}

#[repr(C)]
struct FakeDiscoveryFactory {
    factory: ClapPresetDiscoveryFactory,
    state: Arc<FakeState>,
}

#[repr(C)]
struct FakeProvider {
    provider: ClapPresetDiscoveryProvider,
    state: Arc<FakeState>,
    indexer: *const ClapPresetDiscoveryIndexer,
}

static PROVIDER_ID: &CStr = c"com.slimphonic.fake.presets";
// Raw pointers into static strings.
struct SyncDescriptor(ClapPresetDiscoveryProviderDescriptor);
unsafe impl Sync for SyncDescriptor {}
static PROVIDER_DESC: SyncDescriptor = SyncDescriptor(ClapPresetDiscoveryProviderDescriptor {
    clap_version: CLAP_VERSION,
    id: PROVIDER_ID.as_ptr(),
    name: c"Fake presets".as_ptr(),
    vendor: std::ptr::null(),
});

unsafe extern "C" fn discovery_count(_: *const ClapPresetDiscoveryFactory) -> u32 {
    1
}
unsafe extern "C" fn discovery_descriptor(
    _: *const ClapPresetDiscoveryFactory,
    index: u32,
) -> *const ClapPresetDiscoveryProviderDescriptor {
    if index == 0 {
        &PROVIDER_DESC.0
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn discovery_create(
    factory: *const ClapPresetDiscoveryFactory,
    indexer: *const ClapPresetDiscoveryIndexer,
    _: *const c_char,
) -> *const ClapPresetDiscoveryProvider {
    let state = (*(factory as *const FakeDiscoveryFactory)).state.clone();
    state.discovery_creates.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(FakeProvider {
        provider: ClapPresetDiscoveryProvider {
            desc: &PROVIDER_DESC.0,
            provider_data: std::ptr::null_mut(),
            init: Some(provider_init),
            destroy: Some(provider_destroy),
            get_metadata: Some(provider_get_metadata),
            get_extension: None,
        },
        state,
        indexer,
    })) as *const ClapPresetDiscoveryProvider
}
unsafe extern "C" fn provider_init(provider: *const ClapPresetDiscoveryProvider) -> bool {
    let me = &*(provider as *const FakeProvider);
    let config = me.state.discovery.lock_ignore_poison().clone();
    for (name, extension) in config.unwrap_or_default().types {
        let name = name.map(|n| CString::new(n).unwrap());
        let extension = extension.map(|e| CString::new(e).unwrap());
        let filetype = ClapPresetDiscoveryFiletype {
            name: name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            description: std::ptr::null(),
            file_extension: extension.as_ref().map_or(std::ptr::null(), |e| e.as_ptr()),
        };
        ((*me.indexer).declare_filetype)(me.indexer, &filetype);
    }
    true
}
unsafe extern "C" fn provider_destroy(provider: *const ClapPresetDiscoveryProvider) {
    let me = Box::from_raw(provider as *mut FakeProvider);
    me.state.discovery_destroys.fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn provider_get_metadata(
    provider: *const ClapPresetDiscoveryProvider,
    kind: u32,
    location: *const c_char,
    receiver: *const ClapPresetDiscoveryMetadataReceiver,
) -> bool {
    let me = &*(provider as *const FakeProvider);
    let path = CStr::from_ptr(location).to_string_lossy().into_owned();
    me.state
        .metadata_calls
        .lock_ignore_poison()
        .push(path.clone());
    if kind != CLAP_PRESET_DISCOVERY_LOCATION_FILE {
        return false;
    }
    let Ok(bytes) = std::fs::read(&path) else {
        ((*receiver).on_error)(receiver, 2, c"cannot read the file".as_ptr());
        return false;
    };
    let r = &*receiver;
    let add = |abi: &CStr, id: &CStr| {
        let id = ClapUniversalPluginId {
            abi: abi.as_ptr(),
            id: id.as_ptr(),
        };
        (r.add_plugin_id)(receiver, &id);
    };
    let mine = CString::new(FAKE_PLUGIN_ID).unwrap();
    if bytes.starts_with(FAKE_PRESET) {
        (r.begin_preset)(receiver, c"Mine".as_ptr(), std::ptr::null());
        add(c"clap", &mine);
    } else if bytes.starts_with(OTHER_PRESET) {
        (r.begin_preset)(receiver, c"Theirs".as_ptr(), std::ptr::null());
        add(c"clap", c"com.other.plugin");
    } else if bytes.starts_with(CONTAINER_PRESET) {
        (r.begin_preset)(receiver, c"First".as_ptr(), c"k1".as_ptr());
        add(c"clap", c"com.other.plugin");
        (r.begin_preset)(receiver, c"Second".as_ptr(), c"k2".as_ptr());
        add(c"vst3", &mine);
        add(c"clap", &mine);
    }
    true
}

unsafe extern "C" fn get_plugin_count(_: *const ClapPluginFactory) -> u32 {
    1
}
unsafe extern "C" fn get_plugin_descriptor(
    _: *const ClapPluginFactory,
    _: u32,
) -> *const ClapPluginDescriptor {
    std::ptr::null()
}
unsafe extern "C" fn create_plugin(
    factory: *const ClapPluginFactory,
    host: *const ClapHost,
    _: *const c_char,
) -> *const ClapPlugin {
    let state = &(*(factory as *const FakeFactory)).state;
    in_lifecycle(|| state.host.store(host as *mut ClapHost, Ordering::Release));
    // The plugin holds its own strong reference to the state until
    // `destroy`, as a real plugin owns its data: a test that drops its
    // `Arc` (or the factory) before the core must not leave `destroy`
    // writing into freed memory. The struct itself is leaked: the host may
    // call into it until `destroy`.
    Box::leak(Box::new(ClapPlugin {
        desc: std::ptr::null(),
        plugin_data: Arc::into_raw(state.clone()) as *mut c_void,
        init,
        destroy,
        activate,
        deactivate,
        start_processing,
        stop_processing,
        reset,
        process,
        get_extension,
        on_main_thread: does_nothing,
    }))
}

/// The fake, loaded through the host's real path as an effect named
/// `name`, for a test above this module (an `EffectSlot` in the app).
pub(crate) fn fake_effect(
    state: Arc<FakeState>,
    name: &str,
) -> (Box<dyn Effect>, Vec<EffectControl>) {
    fake_effect_sized(state, name, 64)
}

/// `fake_effect`, activated for blocks of up to `max_block` frames (an
/// engine render needs its block size).
pub(crate) fn fake_effect_sized(
    state: Arc<FakeState>,
    name: &str,
    max_block: usize,
) -> (Box<dyn Effect>, Vec<EffectControl>) {
    let core = FakeFactory::new(state)
        .load_sized(name, max_block)
        .expect("the fake loads");
    unsafe { super::effect::effect_from_core(core, max_block) }
}

/// The fake, loaded through the host's real path as an instrument named
/// `name`, for blocks of up to `max_block` frames.
pub(crate) fn fake_instrument(
    state: Arc<FakeState>,
    name: &str,
    max_block: usize,
) -> (Box<dyn crate::instrument::Instrument>, Vec<EffectControl>) {
    let core = FakeFactory::new(state)
        .load_sized(name, max_block)
        .expect("the fake loads");
    unsafe { super::instrument::instrument_from_core(core, max_block) }
}

impl FakeFactory {
    pub(super) fn new(state: Arc<FakeState>) -> Box<Self> {
        Box::new(Self {
            factory: ClapPluginFactory {
                get_plugin_count,
                get_plugin_descriptor,
                create_plugin,
            },
            discovery: Box::leak(Box::new(FakeDiscoveryFactory {
                factory: ClapPresetDiscoveryFactory {
                    count: Some(discovery_count),
                    get_descriptor: Some(discovery_descriptor),
                    create: Some(discovery_create),
                },
                state: state.clone(),
            })),
            state,
        })
    }

    /// The fake's preset-discovery factory; null while `FakeState::discovery` is `None`.
    pub(super) fn discovery_factory(&self) -> *const ClapPresetDiscoveryFactory {
        if self.state.discovery.lock_ignore_poison().is_some() {
            &self.discovery.factory
        } else {
            std::ptr::null()
        }
    }

    /// Creates, inits and activates the fake through the host's real path
    /// (`create_and_activate`), as a plugin named `name`.
    pub(super) fn load(&self, name: &str) -> Result<ClapPluginCore, String> {
        self.load_sized(name, 64)
    }

    /// `load`, activated for blocks of up to `max_block` frames.
    pub(super) fn load_sized(
        &self,
        name: &str,
        max_block: usize,
    ) -> Result<ClapPluginCore, String> {
        // Any library keeps the core's `_library` field honest; the fake
        // lives in this binary.
        let library =
            crate::plugin_library::bundled_clap("slimphonic_test_probe", "test_probe.clap");
        unsafe {
            let library = open_library(&library).map_err(|e| e.message(None))?;
            create_and_activate(
                library.lib.clone(),
                &self.factory,
                PresetDiscovery::with_factory(self.discovery_factory()),
                c"com.slimphonic.fake",
                name,
                48_000,
                max_block,
            )
        }
    }
}
