//! A CLAP plugin that exists only for the app's host tests: it declares
//! the awkward parts of the spec (a second input and output audio port,
//! one parameter per `CLAP_PARAM_IS_*` flag, `module` paths, text
//! conversions, a parameter that renames another) and records what the
//! host sends it, so a test reads the host's behaviour back through
//! `clap.state`. It is not offered to users: it is not in
//! `tools/install_clap_plugins.sh`, and the app scans fixed directories
//! that do not include this one.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap test_probe
//!
//! What it declares: audio in 0 "Main" (stereo, main) and 1 "Sidechain",
//! audio out 0 "Main" and 1 "Aux" (stereo each); one note input port; the
//! parameters in [`PARAM_SPECS`]; `clap.tail` of [`TAIL_SAMPLES`];
//! `clap.render` (hard real-time while the Hard Realtime parameter is on)
//! and `clap.state`.
//!
//! What `process` does: out 0 is the main input (silence without one);
//! out 1, when the host gave an output buffer for it, is the ramp
//! `i / frames` on every channel, so a test sees that the aux port reached
//! the plugin as its own buffer. A host that passes fewer ports than
//! declared is tolerated, never written past.
//!
//! The event log (also written by `params.flush`): every input event of a
//! block becomes one [`Record`] in a fixed-capacity log ([`LOG_CAPACITY`]
//! entries, allocated once). A full log, or one the main thread holds
//! while saving, drops the record and counts it. Besides the events:
//! - a [`RECORD_BLOCK`] record first in every `process` block that has
//!   events: `time` is the frame count, `note_id` the audio input count,
//!   `key` the output count, `value` the sidechain input's peak;
//! - a [`RECORD_TRANSPORT`] record after it, when the host gave a
//!   transport event: `flags` the transport flags, `velocity` the song
//!   position and `value` the bar start (both raw `clap_beattime`),
//!   `note_id` the bar number, `loop_range` the loop start and end (raw);
//! - a [`RECORD_FLUSH`] record first in every `params.flush`.
//!
//! The lifecycle log: every `activate`, `deactivate`, `start_processing`,
//! `stop_processing` and `clap.render.set` appends its [`CALL_ACTIVATE`]..
//! [`CALL_RENDER_OFFLINE`] code, and the first `process` after a render
//! `set` appends [`CALL_PROCESS`], to a second fixed-capacity log ([`CALL_CAPACITY`] codes, atomics, so
//! the audio-thread calls neither lock nor allocate); later ones are
//! dropped. `reset` is not logged: hosts call it at any time, and the
//! shared concurrency test checks that a state round-trips across it.
//!
//! `clap.state`: the f64-per-parameter format, then `dropped: u32`,
//! `count: u32` and `count` records of [`RECORD_BYTES`] bytes, then
//! `calls: u32` and that many lifecycle codes of one byte each, all
//! little-endian (`Record::to_bytes` is the layout). Loading restores the
//! parameters and leaves both logs alone: they record the host, and a
//! state that overwrote them could not say what the host did.
//!
//! The "Rename Trigger" parameter at or above 0.5 renames "Shape" to
//! "Shape (renamed)" and the other way back. Like a real plugin it does
//! that on the main thread (`request_callback`, then `on_main_thread`),
//! and calls `clap_host_params.rescan(INFO)` if the host offers it.
//!
//! `clap.render` is the support crate's helper: a mode change while active
//! asks the host to restart the probe, and the activation after it (asked for only when that parameter is above 0) reports
//! the "Render Latency" parameter's samples through `clap.latency` while
//! the mode is offline (0 otherwise).
//!
//! The "Silent Latency" parameter's samples are added to `clap.latency` at
//! once, never announced: only a host that polls sees the change.
//!
//! The "Restart Trigger" parameter going from below 0.5 to at or above it
//! in `process` or `params.flush` calls `host.request_restart` (thread-
//! safe), once per rising edge; a state load moves the edge without asking.
//!
//! The "Self Edit" parameter moving to a value above 0 in `process` or
//! `params.flush` makes the probe edit "Plain" itself, as a user dragging
//! its GUI would: Plain takes the value, reported through the output events
//! as a gesture begin, the value and a gesture end. A state load moves it
//! without editing.
//!
//! The fault triggers, for the app's sandbox tests (`plugin_sandbox`): in
//! `process`, "Crash" at or above 0.5 writes through a null pointer, "Hang"
//! at or above 0.5 never returns, and "Stall" moving to a value above 0
//! sleeps that many milliseconds, once, and "NaN" at or above 0.5 writes a NaN into the
//! first sample of the main output (the host's audio guard is the test). They act only
//! inside a plugin host child (the process has [`HOST_CHILD_ENV`] set): a test that hosts
//! the probe in-process, or sweeps every parameter, never takes itself down.

use clap_abi::*;
use clap_plugin_support::{
    apply_f64_values, does_nothing, ext, ext_lookup, parse_leading_number, read_f64_values,
    returns_true, save_f64_params, stream_read_exact, stream_write_all, write_c_string, Instance,
    LatencyCell, ParamSpec, PluginInfo, PluginLatency, PluginParams, PluginRender, RenderMode,
};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

// Parameters: ids are the dense indices.

pub const PARAM_PLAIN: u32 = 0;
pub const PARAM_HIDDEN: u32 = 1;
pub const PARAM_READ_ONLY: u32 = 2;
pub const PARAM_BYPASS: u32 = 3;
pub const PARAM_PERIODIC: u32 = 4;
pub const PARAM_STEPPED: u32 = 5;
pub const PARAM_SHAPE: u32 = 6;
pub const PARAM_RENAME_TRIGGER: u32 = 7;
pub const PARAM_RESTART_TRIGGER: u32 = 8;
/// At or above 0.5, `clap.render` reports a hard real-time requirement.
pub const PARAM_HARD_REALTIME: u32 = 9;
/// Samples of latency the probe reports while the host renders offline
/// (`clap.render`), from the activation after the switch.
pub const PARAM_RENDER_LATENCY: u32 = 10;
/// The largest Render Latency.
pub const MAX_RENDER_LATENCY: f64 = 48_000.0;
/// Samples added to the reported latency the moment the value changes, with
/// no `request_restart` and no `latency.changed`: the host only finds out
/// by polling.
pub const PARAM_SILENT_LATENCY: u32 = 11;
/// Moved above 0, edits Plain to its value from the plugin's side (see the top of the file).
pub const PARAM_SELF_EDIT: u32 = 12;
/// At or above 0.5, `process` writes through a null pointer (see the top of the file).
pub const PARAM_CRASH: u32 = 13;
/// At or above 0.5, `process` never returns.
pub const PARAM_HANG: u32 = 14;
/// Moved to a value above 0, `process` sleeps that many milliseconds once.
pub const PARAM_STALL: u32 = 15;
/// The longest Stall, in milliseconds.
pub const MAX_STALL_MS: f64 = 10_000.0;
/// At or above 0.5, `process` writes a NaN into the main output's first sample.
pub const PARAM_NAN: u32 = 16;
const PARAM_COUNT: u32 = 17;

/// Set in a plugin host child's environment by the app (`plugin_sandbox::HOST_ENV`): the
/// fault triggers act only there.
pub const HOST_CHILD_ENV: &str = "SLIMPHONIC_PLUGIN_HOST";

const SHAPE_NAME: &str = "Shape";
const SHAPE_NAME_RENAMED: &str = "Shape (renamed)";
const SHAPE_TEXTS: [&str; 3] = ["Sine", "Saw", "Square"];

/// One entry per parameter in id order.
static PARAM_SPECS: [ParamSpec; PARAM_COUNT as usize] = [
    ParamSpec::in_module("Probe/Flags", "Plain", 0.0, 1.0, 0.5),
    ParamSpec::in_module("Probe/Flags", "Hidden", 0.0, 1.0, 0.0)
        .with_flags(CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN),
    ParamSpec::in_module("Probe/Flags", "Read Only", 0.0, 1.0, 0.25)
        .with_flags(CLAP_PARAM_IS_READONLY),
    ParamSpec::in_module("Probe/Flags", "Bypass", 0.0, 1.0, 0.0)
        .with_flags(CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_BYPASS),
    ParamSpec::in_module("Probe/Flags", "Periodic", 0.0, 1.0, 0.0)
        .with_flags(CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_PERIODIC),
    ParamSpec::in_module("Probe/Flags", "Steps", 0.0, 8.0, 4.0).stepped(),
    ParamSpec::in_module("Probe/Enum", SHAPE_NAME, 0.0, 2.0, 0.0)
        .with_flags(CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM),
    ParamSpec::in_module("Probe/Control", "Rename Trigger", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Probe/Control", "Restart Trigger", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Probe/Control", "Hard Realtime", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module(
        "Probe/Control",
        "Render Latency",
        0.0,
        MAX_RENDER_LATENCY,
        0.0,
    )
    .stepped(),
    ParamSpec::in_module(
        "Probe/Control",
        "Silent Latency",
        0.0,
        MAX_RENDER_LATENCY,
        0.0,
    )
    .stepped(),
    ParamSpec::in_module("Probe/Control", "Self Edit", 0.0, 1.0, 0.0),
    ParamSpec::in_module("Probe/Fault", "Crash", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Probe/Fault", "Hang", 0.0, 1.0, 0.0).stepped(),
    ParamSpec::in_module("Probe/Fault", "Stall", 0.0, MAX_STALL_MS, 0.0).stepped(),
    ParamSpec::in_module("Probe/Fault", "NaN", 0.0, 1.0, 0.0).stepped(),
];

/// What `clap.tail` reports.
pub const TAIL_SAMPLES: u32 = 24_000;

// The event log

/// Marks a block's audio port counts and sidechain peak (see the top of
/// the file); outside the CLAP event type range.
pub const RECORD_BLOCK: u16 = 0xF001;
/// Marks a block's transport event (see the top of the file).
pub const RECORD_TRANSPORT: u16 = 0xF003;
/// Marks a `params.flush` call.
pub const RECORD_FLUSH: u16 = 0xF002;

/// The most records the log holds; later ones are dropped and counted.
pub const LOG_CAPACITY: usize = 256;
/// A [`Record`] serialised.
pub const RECORD_BYTES: usize = 60;

/// Lifecycle codes (see the top of the file).
pub const CALL_ACTIVATE: u8 = 1;
pub const CALL_DEACTIVATE: u8 = 2;
pub const CALL_START: u8 = 3;
pub const CALL_STOP: u8 = 4;
/// `clap.render.set(REALTIME)` and `set(OFFLINE)`.
pub const CALL_RENDER_REALTIME: u8 = 5;
pub const CALL_RENDER_OFFLINE: u8 = 6;
/// The first `process` after a `clap.render.set`, so a test reads the order.
pub const CALL_PROCESS: u8 = 7;
/// The most lifecycle codes kept; later ones are dropped.
pub const CALL_CAPACITY: usize = 64;

/// One input event, with the fields the host is expected to fill; a field
/// the event type has no use for is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Record {
    /// The CLAP event type, or [`RECORD_BLOCK`]/[`RECORD_FLUSH`].
    pub event_type: u16,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub time: u32,
    /// The header flags (`CLAP_EVENT_IS_LIVE`, ...).
    pub flags: u32,
    pub note_id: i32,
    /// A parameter value or gesture event's parameter.
    pub param_id: u32,
    /// A raw MIDI event's three bytes.
    pub midi: [u8; 3],
    /// A note's velocity.
    pub velocity: f64,
    /// A parameter value.
    pub value: f64,
    /// A transport record's loop start and end.
    pub loop_range: [i64; 2],
}

impl Record {
    pub fn to_bytes(&self) -> [u8; RECORD_BYTES] {
        let mut out = [0u8; RECORD_BYTES];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&self.event_type.to_le_bytes());
        put(&self.port_index.to_le_bytes());
        put(&self.channel.to_le_bytes());
        put(&self.key.to_le_bytes());
        put(&self.time.to_le_bytes());
        put(&self.flags.to_le_bytes());
        put(&self.note_id.to_le_bytes());
        put(&self.param_id.to_le_bytes());
        put(&[self.midi[0], self.midi[1], self.midi[2], 0]);
        put(&self.velocity.to_le_bytes());
        put(&self.value.to_le_bytes());
        put(&self.loop_range[0].to_le_bytes());
        put(&self.loop_range[1].to_le_bytes());
        out
    }

    #[cfg(test)]
    fn from_bytes(b: &[u8]) -> Self {
        let u16_at = |i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap());
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let f64_at = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let i64_at = |i: usize| i64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        Self {
            event_type: u16_at(0),
            port_index: u16_at(2) as i16,
            channel: u16_at(4) as i16,
            key: u16_at(6) as i16,
            time: u32_at(8),
            flags: u32_at(12),
            note_id: u32_at(16) as i32,
            param_id: u32_at(20),
            midi: [b[24], b[25], b[26]],
            velocity: f64_at(28),
            value: f64_at(36),
            loop_range: [i64_at(44), i64_at(52)],
        }
    }

    fn header(event_type: u16, header: &ClapEventHeader) -> Self {
        Self {
            event_type,
            time: header.time,
            flags: header.flags,
            ..Self::default()
        }
    }
}

/// What both threads touch.
struct Shared {
    /// Each parameter as `f64` bits.
    values: [AtomicU64; PARAM_COUNT as usize],
    /// The Rename Trigger is on (written wherever a value is applied).
    rename_requested: AtomicBool,
    /// What `get_info` reports: the rename has been applied (main thread).
    renamed: AtomicBool,
    /// The audio thread only `try_lock`s it; the vector's capacity is
    /// reserved up front.
    log: Mutex<Vec<Record>>,
    dropped: AtomicU32,
    /// The Restart Trigger is on (its last seen side).
    restart_latched: AtomicBool,
    /// The Self Edit value last acted on, as `f64` bits.
    self_edit_seen: AtomicU64,
    /// The lifecycle log: `calls[..call_count]`, capped at the capacity.
    calls: [AtomicU8; CALL_CAPACITY],
    call_count: AtomicU32,
    /// A `process` has been logged since the last `clap.render.set`.
    process_logged: AtomicBool,
    /// The host's render mode and whether the probe is activated.
    render: RenderMode,
    /// The render latency set at each activation.
    rendered_latency: AtomicU32,
    /// What `clap.latency` reports: the render latency plus the Silent Latency parameter.
    latency: LatencyCell,
    /// The fault triggers act: this process is a plugin host child.
    faults_armed: bool,
    /// The Stall value last acted on, as `f64` bits.
    stall_seen: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Self {
            values: std::array::from_fn(|i| AtomicU64::new(PARAM_SPECS[i].default.to_bits())),
            rename_requested: AtomicBool::new(false),
            renamed: AtomicBool::new(false),
            log: Mutex::new(Vec::with_capacity(LOG_CAPACITY)),
            dropped: AtomicU32::new(0),
            restart_latched: AtomicBool::new(false),
            self_edit_seen: AtomicU64::new(0.0f64.to_bits()),
            calls: std::array::from_fn(|_| AtomicU8::new(0)),
            call_count: AtomicU32::new(0),
            process_logged: AtomicBool::new(true),
            render: RenderMode::default(),
            rendered_latency: AtomicU32::new(0),
            latency: LatencyCell::new(0),
            faults_armed: std::env::var_os(HOST_CHILD_ENV).is_some(),
            stall_seen: AtomicU64::new(0.0f64.to_bits()),
        }
    }

    /// The fault triggers' effect in `process` (see the top of the file), in a host child only.
    fn follow_faults(&self) {
        if !self.faults_armed {
            return;
        }
        if self.value(PARAM_CRASH).unwrap_or(0.0) >= 0.5 {
            // SAFETY: none; the crash is the point. Volatile, so the write is not optimised out.
            unsafe {
                std::ptr::write_volatile(std::hint::black_box(std::ptr::null_mut::<u32>()), 1)
            };
        }
        while self.value(PARAM_HANG).unwrap_or(0.0) >= 0.5 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let stall = self.value(PARAM_STALL).unwrap_or(0.0);
        if self.stall_seen.swap(stall.to_bits(), Ordering::Relaxed) != stall.to_bits()
            && stall > 0.0
        {
            std::thread::sleep(std::time::Duration::from_secs_f64(stall / 1000.0));
        }
    }

    /// "NaN" is on, in a host child only.
    fn nan_armed(&self) -> bool {
        self.faults_armed && self.value(PARAM_NAN).unwrap_or(0.0) >= 0.5
    }

    fn update_latency(&self) {
        let silent = self.value(PARAM_SILENT_LATENCY).unwrap_or(0.0) as u32;
        self.latency
            .set(self.rendered_latency.load(Ordering::Relaxed) + silent);
    }

    /// Appends without allocating or waiting; a full or busy log counts a
    /// drop instead.
    fn record(&self, record: Record) {
        match self.log.try_lock() {
            Ok(mut log) if log.len() < LOG_CAPACITY => log.push(record),
            _ => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Asks the host for a main-thread callback when the Rename Trigger
    /// has changed side (any thread: `request_callback` is thread-safe).
    fn request_rename_callback(&self, host: *const ClapHost) {
        let wanted = self.value(PARAM_RENAME_TRIGGER).unwrap_or(0.0) >= 0.5;
        if self.rename_requested.swap(wanted, Ordering::Relaxed) != wanted && !host.is_null() {
            // SAFETY: a host pointer the host gave us stays valid.
            unsafe { clap_plugin_support::request_callback(host) };
        }
    }

    /// On the Restart Trigger's rising edge, asks the host to restart if
    /// `ask` (any thread: `request_restart` is thread-safe).
    fn follow_restart_trigger(&self, host: *const ClapHost, ask: bool) {
        let on = self.value(PARAM_RESTART_TRIGGER).unwrap_or(0.0) >= 0.5;
        if !self.restart_latched.swap(on, Ordering::Relaxed) && on && ask && !host.is_null() {
            // SAFETY: a host pointer the host gave us stays valid.
            unsafe { ((*host).request_restart)(host) };
        }
    }

    /// When Self Edit moved to a value above 0 since it was last seen and `out_events` is
    /// given (audio thread: the value events of `process` or `params.flush`), edits Plain to
    /// it and reports the edit, inside a gesture, as a user dragging the GUI would.
    fn follow_self_edit(&self, out_events: *const ClapOutputEvents) {
        let value = self.value(PARAM_SELF_EDIT).unwrap_or(0.0);
        if self.self_edit_seen.swap(value.to_bits(), Ordering::Relaxed) == value.to_bits()
            || value <= 0.0
            || out_events.is_null()
        {
            return;
        }
        self.set_value(PARAM_PLAIN, value);
        let header = |size: usize, event_type: u16| ClapEventHeader {
            size: size as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            event_type,
            flags: 0,
        };
        let gesture = |event_type| ClapEventParamGesture {
            header: header(size_of::<ClapEventParamGesture>(), event_type),
            param_id: PARAM_PLAIN,
        };
        let edit = ClapEventParamValue {
            header: header(size_of::<ClapEventParamValue>(), CLAP_EVENT_PARAM_VALUE),
            param_id: PARAM_PLAIN,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        };
        // SAFETY: a non-null output list the host handed this call.
        unsafe {
            let push = (*out_events).try_push;
            push(out_events, &gesture(CLAP_EVENT_PARAM_GESTURE_BEGIN).header);
            push(out_events, &edit.header);
            push(out_events, &gesture(CLAP_EVENT_PARAM_GESTURE_END).header);
        }
    }

    /// Appends a lifecycle code; past the capacity it is dropped. The
    /// host never makes two lifecycle calls at once.
    fn note_call(&self, code: u8) {
        let at = self.call_count.load(Ordering::Relaxed) as usize;
        if at < CALL_CAPACITY {
            self.calls[at].store(code, Ordering::Relaxed);
            self.call_count.store(at as u32 + 1, Ordering::Release);
        }
    }

    fn param_name(&self, id: u32) -> String {
        if id == PARAM_SHAPE && self.renamed.load(Ordering::Relaxed) {
            return SHAPE_NAME_RENAMED.to_string();
        }
        PARAM_SPECS[id as usize].name.to_string()
    }
}

impl PluginRender for Shared {
    fn render_mode(&self) -> &RenderMode {
        &self.render
    }

    fn has_hard_realtime_requirement(&self) -> bool {
        self.value(PARAM_HARD_REALTIME).unwrap_or(0.0) >= 0.5
    }

    fn render_mode_needs_restart(&self) -> bool {
        self.value(PARAM_RENDER_LATENCY).unwrap_or(0.0) >= 1.0
    }

    fn render_mode_set(&self, offline: bool) {
        self.note_call(if offline {
            CALL_RENDER_OFFLINE
        } else {
            CALL_RENDER_REALTIME
        });
        self.process_logged.store(false, Ordering::Relaxed);
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

impl PluginParams for Shared {
    const COUNT: u32 = PARAM_COUNT;

    fn spec(id: u32) -> Option<ParamSpec> {
        PARAM_SPECS.get(id as usize).cloned()
    }

    fn value(&self, id: u32) -> Option<f64> {
        self.values
            .get(id as usize)
            .map(|v| f64::from_bits(v.load(Ordering::Relaxed)))
    }

    fn set_value(&self, id: u32, value: f64) {
        if let Some(v) = self.values.get(id as usize) {
            v.store(value.to_bits(), Ordering::Relaxed);
        }
        if id == PARAM_SILENT_LATENCY {
            self.update_latency();
        }
    }

    fn value_to_text(id: u32, value: f64) -> Option<String> {
        match id {
            PARAM_SHAPE => {
                let index = value.round().clamp(0.0, 2.0) as usize;
                Some(SHAPE_TEXTS[index].to_string())
            }
            PARAM_STEPPED
            | PARAM_BYPASS
            | PARAM_RENAME_TRIGGER
            | PARAM_RESTART_TRIGGER
            | PARAM_CRASH
            | PARAM_HANG
            | PARAM_STALL
            | PARAM_NAN => Some(format!("{}", value.round() as i64)),
            _ => Self::spec(id).map(|_| format!("{value:.2}")),
        }
    }

    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        if id == PARAM_SHAPE {
            let wanted = text.trim();
            if let Some(i) = SHAPE_TEXTS
                .iter()
                .position(|t| t.eq_ignore_ascii_case(wanted))
            {
                return Some(i as f64);
            }
        }
        parse_leading_number(text)
    }
}

type Plugin = Instance<Shared, ()>;

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: Plugin::new(host, Shared::new(), ()).into_plugin_data(),
        init: returns_true,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: plugin_start_processing,
        stop_processing: plugin_stop_processing,
        reset: does_nothing,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

unsafe extern "C" fn plugin_activate(plugin: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        shared.note_call(CALL_ACTIVATE);
        let extra = if shared.render.is_offline() {
            shared.value(PARAM_RENDER_LATENCY).unwrap_or(0.0)
        } else {
            0.0
        };
        shared
            .rendered_latency
            .store(extra as u32, Ordering::Relaxed);
        shared.update_latency();
        shared.render.set_active(true);
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        shared.render.set_active(false);
        shared.note_call(CALL_DEACTIVATE)
    })
}

unsafe extern "C" fn plugin_start_processing(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        Plugin::shared_of(plugin).note_call(CALL_START);
        true
    })
}

unsafe extern "C" fn plugin_stop_processing(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || Plugin::shared_of(plugin).note_call(CALL_STOP))
}

/// Applies the Rename Trigger's change (`request_callback`'s answer) and
/// tells the host, if it offers `clap_host_params`.
unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        let wanted = shared.rename_requested.load(Ordering::Relaxed);
        if shared.renamed.swap(wanted, Ordering::Relaxed) == wanted {
            return;
        }
        let host = Plugin::host_of(plugin);
        if host.is_null() {
            return;
        }
        let ext = ((*host).get_extension)(host, CLAP_EXT_PARAMS.as_ptr() as *const c_char);
        if !ext.is_null() {
            let ext = &*(ext as *const ClapHostParams);
            (ext.rescan)(host, CLAP_PARAM_RESCAN_INFO);
        }
    })
}

// Events

/// Reads `event` as `T` if its header says it is that big.
unsafe fn event_as<T>(header: *const ClapEventHeader) -> Option<&'static T> {
    ((*header).size as usize >= std::mem::size_of::<T>()).then(|| &*(header as *const T))
}

/// Logs one input event and applies a parameter value.
unsafe fn handle_event(shared: &Shared, header: *const ClapEventHeader) {
    let h = &*header;
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return;
    }
    let mut record = Record::header(h.event_type, h);
    match h.event_type {
        CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE | CLAP_EVENT_NOTE_END => {
            if let Some(n) = event_as::<ClapEventNote>(header) {
                record.note_id = n.note_id;
                record.port_index = n.port_index;
                record.channel = n.channel;
                record.key = n.key;
                record.velocity = n.velocity;
            }
        }
        CLAP_EVENT_PARAM_VALUE => {
            if let Some(p) = event_as::<ClapEventParamValue>(header) {
                record.param_id = p.param_id;
                record.note_id = p.note_id;
                record.port_index = p.port_index;
                record.channel = p.channel;
                record.key = p.key;
                record.value = p.value;
                if p.value.is_finite() {
                    shared.apply_value(p.param_id, p.value);
                }
            }
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END => {
            if let Some(g) = event_as::<ClapEventParamGesture>(header) {
                record.param_id = g.param_id;
            }
        }
        CLAP_EVENT_MIDI => {
            if let Some(m) = event_as::<ClapEventMidi>(header) {
                record.port_index = m.port_index as i16;
                record.midi = m.data;
            }
        }
        _ => {}
    }
    shared.record(record);
}

/// Handles every event of `events`; returns how many there were.
unsafe fn handle_events(shared: &Shared, events: *const ClapInputEvents) -> u32 {
    if events.is_null() {
        return 0;
    }
    let list = &*events;
    let n = (list.size)(events);
    for i in 0..n {
        let header = (list.get)(events, i);
        if !header.is_null() {
            handle_event(shared, header);
        }
    }
    n
}

// Audio

/// The buffer's channel pointers, if it is usable.
unsafe fn channels(buffer: &ClapAudioBuffer) -> Option<&[*mut f32]> {
    (!buffer.data32.is_null())
        .then(|| std::slice::from_raw_parts(buffer.data32, buffer.channel_count as usize))
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let shared = Plugin::shared_of(plugin);
        let proc = &*process;
        let frames = proc.frames_count as usize;
        if !shared.process_logged.swap(true, Ordering::Relaxed) {
            shared.note_call(CALL_PROCESS);
        }

        // Main output: the main input, in place or copied.
        let main_in = (proc.audio_inputs_count >= 1 && !proc.audio_inputs.is_null())
            .then(|| channels(&*proc.audio_inputs))
            .flatten();
        if proc.audio_outputs_count >= 1 && !proc.audio_outputs.is_null() {
            if let Some(out) = channels(&*proc.audio_outputs) {
                for (c, &dst) in out.iter().enumerate() {
                    match main_in.and_then(|inputs| inputs.get(c)) {
                        Some(&src) if src != dst => std::ptr::copy_nonoverlapping(src, dst, frames),
                        Some(_) => {}
                        None => std::ptr::write_bytes(dst, 0, frames),
                    }
                }
            }
        }
        if shared.nan_armed() && frames > 0 && proc.audio_outputs_count >= 1 {
            if let Some(&dst) = channels(&*proc.audio_outputs).and_then(|out| out.first()) {
                *dst = f32::NAN;
            }
        }
        // Aux output: the ramp, only into a buffer the host gave us.
        if proc.audio_outputs_count >= 2 {
            if let Some(aux) = channels(&*proc.audio_outputs.add(1)) {
                for &dst in aux {
                    for i in 0..frames {
                        *dst.add(i) = i as f32 / frames as f32;
                    }
                }
            }
        }
        // The sidechain's peak, for the block record.
        let mut sidechain_peak = 0.0f32;
        if proc.audio_inputs_count >= 2 {
            if let Some(sc) = channels(&*proc.audio_inputs.add(1)) {
                for &src in sc {
                    for i in 0..frames {
                        sidechain_peak = sidechain_peak.max((*src.add(i)).abs());
                    }
                }
            }
        }

        let has_events = !proc.in_events.is_null() && ((*proc.in_events).size)(proc.in_events) > 0;
        if has_events {
            shared.record(Record {
                event_type: RECORD_BLOCK,
                time: proc.frames_count,
                note_id: proc.audio_inputs_count as i32,
                key: proc.audio_outputs_count as i16,
                value: sidechain_peak as f64,
                ..Record::default()
            });
        }
        if has_events && !proc.transport.is_null() {
            let t = &*(proc.transport as *const ClapEventTransport);
            shared.record(Record {
                event_type: RECORD_TRANSPORT,
                flags: t.flags,
                note_id: t.bar_number,
                velocity: t.song_pos_beats as f64,
                value: t.bar_start as f64,
                loop_range: [t.loop_start_beats, t.loop_end_beats],
                ..Record::default()
            });
        }
        handle_events(shared, proc.in_events);
        shared.request_rename_callback(Plugin::host_of(plugin));
        shared.follow_restart_trigger(Plugin::host_of(plugin), true);
        shared.follow_self_edit(proc.out_events);
        shared.follow_faults();
        CLAP_PROCESS_CONTINUE
    })
}

// clap.params: the shared implementation, except that `get_info` reports
// the current name and `flush` logs.

unsafe extern "C" fn params_get_info(
    plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() || index >= PARAM_COUNT {
            return false;
        }
        let spec = &PARAM_SPECS[index as usize];
        let info = &mut *info;
        info.id = index;
        info.cookie = std::ptr::null_mut();
        write_c_string(&mut info.name, &Plugin::shared_of(plugin).param_name(index));
        write_c_string(&mut info.module, spec.module);
        info.flags = spec.flags;
        info.min_value = spec.min;
        info.max_value = spec.max;
        info.default_value = spec.default;
        true
    })
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
) {
    clap_abi::ffi_guard((), || {
        let shared = Plugin::shared_of(plugin);
        shared.record(Record {
            event_type: RECORD_FLUSH,
            ..Record::default()
        });
        handle_events(shared, in_events);
        shared.request_rename_callback(Plugin::host_of(plugin));
        shared.follow_restart_trigger(Plugin::host_of(plugin), true);
        shared.follow_self_edit(out_events);
    })
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    get_info: params_get_info,
    flush: params_flush,
    ..Plugin::params_ext()
};

// clap.state

const STATE_MAGIC: u32 = 0x424F_5250; // "PROB"
const STATE_VERSION: u32 = 2;

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        if !save_f64_params(shared, STATE_MAGIC, STATE_VERSION, stream) {
            return false;
        }
        // Copied out so the audio thread's `try_lock` is held off only for
        // the copy, not for the host's stream.
        let log = shared
            .log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let mut bytes = Vec::with_capacity(8 + log.len() * RECORD_BYTES);
        bytes.extend_from_slice(&shared.dropped.load(Ordering::Relaxed).to_le_bytes());
        bytes.extend_from_slice(&(log.len() as u32).to_le_bytes());
        for record in &log {
            bytes.extend_from_slice(&record.to_bytes());
        }
        let calls = (shared.call_count.load(Ordering::Acquire) as usize).min(CALL_CAPACITY);
        bytes.extend_from_slice(&(calls as u32).to_le_bytes());
        bytes.extend(
            shared.calls[..calls]
                .iter()
                .map(|c| c.load(Ordering::Relaxed)),
        );
        stream_write_all(stream, &bytes)
    })
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let mut word = [0u8; 4];
        if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != STATE_MAGIC {
            return false;
        }
        if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != STATE_VERSION {
            return false;
        }
        if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != Shared::COUNT {
            return false;
        }
        let Some(values) = read_f64_values::<Shared>(stream) else {
            return false;
        };
        apply_f64_values(shared, &values);
        shared.request_rename_callback(Plugin::host_of(plugin));
        shared.follow_restart_trigger(Plugin::host_of(plugin), false);
        shared.follow_self_edit(std::ptr::null());
        true
    })
}

static STATE_EXT: ClapPluginState = ClapPluginState {
    save: state_save,
    load: state_load,
};

// clap.render, clap.latency

static RENDER_EXT: ClapPluginRender = Plugin::render_ext();

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

// clap.tail

unsafe extern "C" fn tail_get(_: *const ClapPlugin) -> u32 {
    clap_abi::ffi_guard(0, || TAIL_SAMPLES)
}

static TAIL_EXT: ClapPluginTail = ClapPluginTail { get: tail_get };

// clap.audio-ports: Main + Sidechain in, Main + Aux out

unsafe extern "C" fn audio_ports_count(_: *const ClapPlugin, _is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || 2)
}

unsafe extern "C" fn audio_ports_get(
    _: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() || index > 1 {
            return false;
        }
        let info = &mut *info;
        info.id = index + if is_input { 0 } else { 2 };
        let name = match (is_input, index) {
            (true, 0) | (false, 0) => "Main",
            (true, _) => "Sidechain",
            (false, _) => "Aux",
        };
        write_c_string(&mut info.name, name);
        info.flags = if index == 0 {
            CLAP_AUDIO_PORT_IS_MAIN
        } else {
            0
        };
        info.channel_count = 2;
        info.port_type = c"stereo".as_ptr();
        info.in_place_pair = u32::MAX;
        true
    })
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.note-ports: one input

/// The note port's id (its index is 0).
pub const NOTE_PORT_ID: u32 = 7;

unsafe extern "C" fn note_ports_count(_: *const ClapPlugin, is_input: bool) -> u32 {
    clap_abi::ffi_guard(0, || is_input as u32)
}

unsafe extern "C" fn note_ports_get(
    _: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapNotePortInfo,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if info.is_null() || !is_input || index != 0 {
            return false;
        }
        let info = &mut *info;
        // Not 0, so a host that sends the id where the index belongs shows.
        info.id = NOTE_PORT_ID;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_c_string(&mut info.name, "Notes");
        true
    })
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts {
    count: note_ports_count,
    get: note_ports_get,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_NOTE_PORTS, ext(&NOTE_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_RENDER, ext(&RENDER_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (CLAP_EXT_TAIL, ext(&TAIL_EXT)),
        ],
    )
}

// Descriptor, factory, entry point

pub const PLUGIN_ID: &CStr = c"com.slimphonic.test-probe";

// An effect, not an instrument: the app's scan would otherwise offer it as
// one, and the shared concurrency test would send it notes, which the log
// (part of the state) records.
static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Test Probe",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A test fixture for the host: records what it is sent",
    features: &[c"audio-effect", c"utility"],
};

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod tests;
