//! The raw CLAP (CLever Audio Plugin — https://cleveraudio.org) C ABI:
//! every `#[repr(C)]` struct/vtable layout this project's hand-rolled
//! CLAP host (`src/clap_host.rs`) and both Rust-authored bundled
//! plugins (`plugins/slimphony_parametric_eq`, `plugins/
//! slimphony_sampler`) need to talk to each other and to third-party
//! plugins, plus the small set of extension-id/event-type constants
//! that go with them.
//!
//! This crate exists so that wire format is written down exactly once.
//! Before it existed, the host and each Rust plugin each hand-
//! transcribed their own copy of these same structs — three
//! independent chances for a wrong field order or size to quietly
//! diverge, which for a `#[repr(C)]` struct crossing an FFI boundary is
//! a memory-safety bug, not just a logic bug. Field layouts here are
//! transcribed field-for-field from the authoritative headers at
//! github.com/free-audio/clap (`include/clap/{plugin,host,process,
//! events,audio-buffer,entry}.h` and `ext/{audio-ports,note-ports,
//! params,state,latency,voice-info,gui,timer-support}.h`, version
//! 1.2.10), not from memory.
//!
//! Standalone workspace root (see this crate's own `Cargo.toml`
//! comment), following the same pattern as `crates/biquad`/`crates/
//! fft`/`crates/resampling`: referenced by path from the main
//! `slimphony` binary and both plugin `cdylib` crates without pulling
//! any of their dependency trees into each other.
//!
//! Two extensions here are Slimphony-specific, not real CLAP spec —
//! `com.slimphony.sampler.playhead` (`ClapPluginSamplerPlayhead`) —
//! called out at their own definition below.

use std::ffi::c_char;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

// ============================================================
// Entry point -> factory -> plugin descriptor
// ============================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapVersion {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}

pub const CLAP_VERSION: ClapVersion = ClapVersion { major: 1, minor: 2, revision: 10 };

pub const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";

#[repr(C)]
pub struct ClapPluginEntry {
    pub clap_version: ClapVersion,
    pub init: unsafe extern "C" fn(*const c_char) -> bool,
    pub deinit: unsafe extern "C" fn(),
    pub get_factory: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

#[repr(C)]
pub struct ClapPluginFactory {
    pub get_plugin_count: unsafe extern "C" fn(*const ClapPluginFactory) -> u32,
    pub get_plugin_descriptor: unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    pub create_plugin: unsafe extern "C" fn(*const ClapPluginFactory, *const ClapHost, *const c_char) -> *const ClapPlugin,
}

#[repr(C)]
pub struct ClapPluginDescriptor {
    pub clap_version: ClapVersion,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

// Safety: every `ClapPluginDescriptor` either side of this ABI ever
// constructs holds pointers at `'static` data (`CStr` literals, or a
// leaked, never-freed features array) that's never mutated after
// construction. Read-only, immutable-for-the-process'-lifetime C-ABI
// data is exactly the case `unsafe impl Sync`/`Send` exists for; the
// raw pointers themselves are what makes the compiler unable to verify
// that on its own. Centralized here rather than repeated per consumer,
// since the safety argument is about the type itself, not about how
// any one consumer happens to use it.
unsafe impl Sync for ClapPluginDescriptor {}
unsafe impl Send for ClapPluginDescriptor {}

#[repr(C)]
pub struct ClapHost {
    pub clap_version: ClapVersion,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: unsafe extern "C" fn(*const ClapHost, *const c_char) -> *const c_void,
    pub request_restart: unsafe extern "C" fn(*const ClapHost),
    pub request_process: unsafe extern "C" fn(*const ClapHost),
    pub request_callback: unsafe extern "C" fn(*const ClapHost),
}

#[repr(C)]
pub struct ClapPlugin {
    pub desc: *const ClapPluginDescriptor,
    pub plugin_data: *mut c_void,
    pub init: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub destroy: unsafe extern "C" fn(*const ClapPlugin),
    pub activate: unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool,
    pub deactivate: unsafe extern "C" fn(*const ClapPlugin),
    pub start_processing: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub stop_processing: unsafe extern "C" fn(*const ClapPlugin),
    pub reset: unsafe extern "C" fn(*const ClapPlugin),
    pub process: unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32,
    pub get_extension: unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void,
    pub on_main_thread: unsafe extern "C" fn(*const ClapPlugin),
}

// ============================================================
// Audio buffers / process block
// ============================================================

#[repr(C)]
pub struct ClapAudioBuffer {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[repr(C)]
pub struct ClapProcess {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const c_void,
    pub audio_inputs: *const ClapAudioBuffer,
    pub audio_outputs: *mut ClapAudioBuffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const ClapInputEvents,
    pub out_events: *const ClapOutputEvents,
}

// ============================================================
// Events
// ============================================================

#[repr(C)]
pub struct ClapEventHeader {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub event_type: u16,
    pub flags: u32,
}

pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
pub const CLAP_EVENT_NOTE_ON: u16 = 0;
pub const CLAP_EVENT_NOTE_OFF: u16 = 1;
// "NOTE_CHOKE is meant to choke the voice(s) ... the user double-clicks
// the DAW's stop button in the transport which then stops the sound on
// every track" — verbatim the CLAP spec's own example for this.
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
/// Sent *from* a plugin back to the host once a voice's envelope fully
/// finishes — CLAP's cooperative voice-lifetime model. `src/
/// clap_host.rs` doesn't read this back yet (see its own doc comment).
pub const CLAP_EVENT_NOTE_END: u16 = 3;
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
// Raw MIDI passthrough — this host's own vehicle for clip-bound
// automation's CC/pitch-bend emission (plans/D.Automation.md section
// 4.2): a plain 3-byte MIDI message (status + 2 data bytes), exactly
// like `clap_event_midi` in the real CLAP SDK.
pub const CLAP_EVENT_MIDI: u16 = 10;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;

#[repr(C)]
pub struct ClapEventNote {
    pub header: ClapEventHeader,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub velocity: f64,
}

#[repr(C)]
pub struct ClapEventMidi {
    pub header: ClapEventHeader,
    pub port_index: u16,
    pub data: [u8; 3],
}

#[repr(C)]
pub struct ClapEventParamValue {
    pub header: ClapEventHeader,
    pub param_id: u32,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

// Field-for-field from `clap/events.h` and `clap/fixedpoint.h`:
// `clap_beattime`/`clap_sectime` are both a 1<<31 fixed-point `int64_t`
// (whole units = raw value / CLAP_BEATTIME_FACTOR).
pub const CLAP_BEATTIME_FACTOR: f64 = (1i64 << 31) as f64;
pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;

#[repr(C)]
pub struct ClapEventTransport {
    pub header: ClapEventHeader,
    pub flags: u32,
    pub song_pos_beats: i64,
    pub song_pos_seconds: i64,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: i64,
    pub loop_end_beats: i64,
    pub loop_start_seconds: i64,
    pub loop_end_seconds: i64,
    pub bar_start: i64,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

#[repr(C)]
pub struct ClapInputEvents {
    pub ctx: *mut c_void,
    pub size: unsafe extern "C" fn(*const ClapInputEvents) -> u32,
    pub get: unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader,
}

#[repr(C)]
pub struct ClapOutputEvents {
    pub ctx: *mut c_void,
    pub try_push: unsafe extern "C" fn(*const ClapOutputEvents, *const ClapEventHeader) -> bool,
}

// ============================================================
// clap.audio-ports
// ============================================================

pub const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
pub const CLAP_AUDIO_PORT_IS_MAIN: u32 = 1 << 0;

#[repr(C)]
pub struct ClapAudioPortInfo {
    pub id: u32,
    pub name: [c_char; 256],
    pub flags: u32,
    pub channel_count: u32,
    pub port_type: *const c_char,
    pub in_place_pair: u32,
}

#[repr(C)]
pub struct ClapPluginAudioPorts {
    pub count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    pub get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapAudioPortInfo) -> bool,
}

// ============================================================
// clap.note-ports (an instrument's note-input ports; not queried by
// `src/clap_host.rs` today — see its own doc comment — but implemented
// honestly by `plugins/slimphony_sampler` for any host that does ask)
// ============================================================

pub const CLAP_EXT_NOTE_PORTS: &[u8] = b"clap.note-ports\0";
pub const CLAP_NOTE_DIALECT_CLAP: u32 = 1 << 0;
pub const CLAP_NOTE_DIALECT_MIDI: u32 = 1 << 1;

#[repr(C)]
pub struct ClapNotePortInfo {
    pub id: u32,
    pub supported_dialects: u32,
    pub preferred_dialect: u32,
    pub name: [c_char; 256],
}

#[repr(C)]
pub struct ClapPluginNotePorts {
    pub count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    pub get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapNotePortInfo) -> bool,
}

// ============================================================
// clap.voice-info
// ============================================================

pub const CLAP_EXT_VOICE_INFO: &[u8] = b"clap.voice-info\0";

#[repr(C)]
pub struct ClapVoiceInfo {
    pub voice_count: u32,
    pub voice_capacity: u32,
    pub flags: u64,
}

#[repr(C)]
pub struct ClapPluginVoiceInfo {
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapVoiceInfo) -> bool,
}

// ============================================================
// clap.params
// ============================================================

pub const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";
pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;

#[repr(C)]
pub struct ClapParamInfo {
    pub id: u32,
    pub flags: u32,
    pub cookie: *mut c_void,
    pub name: [c_char; 256],
    pub module: [c_char; 1024],
    pub min_value: f64,
    pub max_value: f64,
    pub default_value: f64,
}

#[repr(C)]
pub struct ClapPluginParams {
    pub count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    pub get_info: unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapParamInfo) -> bool,
    pub get_value: unsafe extern "C" fn(*const ClapPlugin, u32, *mut f64) -> bool,
    pub value_to_text: unsafe extern "C" fn(*const ClapPlugin, u32, f64, *mut c_char, u32) -> bool,
    pub text_to_value: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *mut f64) -> bool,
    pub flush: unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const ClapOutputEvents),
}

// ============================================================
// clap.state (loading/saving plugin-private state — e.g. the bundled
// Sampler persisting which sample it's playing)
// ============================================================

pub const CLAP_EXT_STATE: &[u8] = b"clap.state\0";

#[repr(C)]
pub struct ClapIStream {
    pub ctx: *mut c_void,
    pub read: unsafe extern "C" fn(*const ClapIStream, *mut c_void, u64) -> i64,
}

#[repr(C)]
pub struct ClapOStream {
    pub ctx: *mut c_void,
    pub write: unsafe extern "C" fn(*const ClapOStream, *const c_void, u64) -> i64,
}

#[repr(C)]
pub struct ClapPluginState {
    pub save: unsafe extern "C" fn(*const ClapPlugin, *const ClapOStream) -> bool,
    pub load: unsafe extern "C" fn(*const ClapPlugin, *const ClapIStream) -> bool,
}

// ============================================================
// clap.latency
// ============================================================

pub const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";

#[repr(C)]
pub struct ClapPluginLatency {
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

// ============================================================
// com.slimphony.sampler.playhead — a small custom (non-CLAP-spec)
// extension only the bundled Sampler implements, in the same spirit as
// `clap.state`'s own private loading convention: lets the host's
// waveform editor (`ui/sampler_ui.rs`) draw a live playhead marker
// without a generic "plugin reports a meter value" CLAP extension for
// a need this specific.
// ============================================================

pub const CLAP_EXT_SAMPLER_PLAYHEAD: &[u8] = b"com.slimphony.sampler.playhead\0";

#[repr(C)]
pub struct ClapPluginSamplerPlayhead {
    /// Writes the active voice's position (`0.0..=1.0`, a fraction of
    /// the loaded sample's own length, already resolved through
    /// whatever loop wrapping is active) into `*out_position` and
    /// returns `true` — or leaves `*out_position` untouched and returns
    /// `false` if no voice is currently active/audible.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut f32) -> bool,
}

// ============================================================
// com.slimphony.recorder.* — two small custom (non-CLAP-spec)
// extensions only the bundled Recorder implements, same spirit as
// `com.slimphony.sampler.playhead` above: a need specific enough to one
// first-party plugin that a generic CLAP extension for it doesn't
// exist. `status` (plugin -> host) lets the host's own editor panel
// (`ui/recorder_ui.rs`) show live arm/record state, a level meter, and
// an overrun counter without polling the audio thread directly;
// `control` (host -> plugin) is how the host tells the plugin *where*
// to write, since a CLAP effect has no notion of "the project folder"
// on its own.
// ============================================================

pub const CLAP_EXT_RECORDER_STATUS: &[u8] = b"com.slimphony.recorder.status\0";

/// `state`: `0` = Idle (not armed), `1` = Armed (waiting for playback —
/// or already recording if playback was already running when armed),
/// `2` = Recording. `peak_level` is a decaying `0.0..=1.0` peak of
/// whatever's currently flowing through this effect, meaningful whether
/// or not it's actively recording (a live input-monitoring meter).
/// `overrun_count` should stay `0` in ordinary operation — see
/// `plans/G.BetterSampler.md` section 8's own "visibly reports it if
/// the impossible happens" framing, which this plugin's own capture
/// pipeline follows.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClapRecorderStatus {
    pub state: u32,
    pub frames_captured: u64,
    pub peak_level: f32,
    pub overrun_count: u32,
    /// How many seconds the always-rolling "Capture" pre-roll buffer
    /// holds — surfaced so the host's own "Capture last Ns" button can
    /// show the plugin's *actual* configured window instead of a
    /// hand-copied magic number that could quietly drift out of sync
    /// with it.
    pub pre_roll_seconds: f32,
}

#[repr(C)]
pub struct ClapPluginRecorderStatus {
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapRecorderStatus) -> bool,
    /// Writes the most recently *finished* take's file path (UTF-8, not
    /// nul-terminated) into `out_buf` (`out_size` bytes) and returns how
    /// many bytes it needs — same truncate-and-report-needed-length
    /// convention as `clap.params`' own `value_to_text`. `0` if no take
    /// has finished yet this session. The host calls this once, right
    /// after `status.state` transitions from Recording back to Idle, to
    /// learn what to add to the project's sample library.
    pub get_last_take_path: unsafe extern "C" fn(*const ClapPlugin, *mut u8, u32) -> u32,
}

pub const CLAP_EXT_RECORDER_CONTROL: &[u8] = b"com.slimphony.recorder.control\0";

#[repr(C)]
pub struct ClapPluginRecorderControl {
    /// Tells the plugin which directory to write future takes into
    /// (UTF-8, `len` bytes, not necessarily nul-terminated) — the host's
    /// own project `samples/` folder once a project exists, a system
    /// temp directory otherwise (see `ui/recorder_ui.rs`). The plugin
    /// picks its own filename inside it per take (a timestamp), off the
    /// audio thread, so the host never needs to hand over a specific
    /// path up front.
    pub set_output_dir: unsafe extern "C" fn(*const ClapPlugin, *const u8, u32) -> bool,
    /// Ableton's "Capture MIDI" idea, applied to audio (`plans/
    /// I.RecorderAndWaveEditor.md` decision 3): the plugin always keeps
    /// a rolling pre-roll buffer of the last several seconds flowing
    /// through it, regardless of arm state. Calling this asks the
    /// plugin to finalize whatever's currently in that buffer as a
    /// brand-new take, retroactively — no need to have armed before the
    /// moment actually happened. Returns `false` if a normal take is
    /// already in progress (arm + playing) — capture and an ordinary
    /// take can't both own the writer thread's one output file at once.
    pub capture_now: unsafe extern "C" fn(*const ClapPlugin) -> bool,
}

// ============================================================
// clap.gui (embedding a third-party plugin's own native GUI — see
// `src/embedded_gui.rs`, which drives these through a safe wrapper
// rather than touching this raw FFI directly). Field layout verified
// end-to-end against Vital's own CLAP build before being carried over
// here — see `tools/clap_gui_probe`'s own doc comment. Host-side only:
// none of this project's own bundled plugins implement a GUI, so only
// `src/clap_host.rs` (loading *third-party* plugins) ever touches
// these.
// ============================================================

pub const CLAP_EXT_GUI: &[u8] = b"clap.gui\0";
pub const CLAP_WINDOW_API_X11: &[u8] = b"x11\0";

#[repr(C)]
pub struct ClapWindow {
    pub api: *const c_char,
    // The union's widest member (a pointer, or `clap_xwnd` = `unsigned
    // long`) is 8 bytes on every 64-bit platform CLAP targets; only the
    // x11 variant is ever populated, so a raw u64 here is bit-compatible
    // with the C union's layout.
    pub handle: u64,
}

#[repr(C)]
pub struct ClapGuiResizeHints {
    pub can_resize_horizontally: bool,
    pub can_resize_vertically: bool,
    pub preserve_aspect_ratio: bool,
    pub aspect_ratio_width: u32,
    pub aspect_ratio_height: u32,
}

#[repr(C)]
pub struct ClapPluginGui {
    pub is_api_supported: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    pub get_preferred_api: unsafe extern "C" fn(*const ClapPlugin, *mut *const c_char, *mut bool) -> bool,
    pub create: unsafe extern "C" fn(*const ClapPlugin, *const c_char, bool) -> bool,
    pub destroy: unsafe extern "C" fn(*const ClapPlugin),
    pub set_scale: unsafe extern "C" fn(*const ClapPlugin, f64) -> bool,
    pub get_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    pub can_resize: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub get_resize_hints: unsafe extern "C" fn(*const ClapPlugin, *mut ClapGuiResizeHints) -> bool,
    pub adjust_size: unsafe extern "C" fn(*const ClapPlugin, *mut u32, *mut u32) -> bool,
    pub set_size: unsafe extern "C" fn(*const ClapPlugin, u32, u32) -> bool,
    pub set_parent: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    pub set_transient: unsafe extern "C" fn(*const ClapPlugin, *const ClapWindow) -> bool,
    pub suggest_title: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
    pub show: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub hide: unsafe extern "C" fn(*const ClapPlugin) -> bool,
}

#[repr(C)]
pub struct ClapHostGui {
    pub resize_hints_changed: unsafe extern "C" fn(*const ClapHost),
    pub request_resize: unsafe extern "C" fn(*const ClapHost, u32, u32) -> bool,
    pub request_show: unsafe extern "C" fn(*const ClapHost) -> bool,
    pub request_hide: unsafe extern "C" fn(*const ClapHost) -> bool,
    pub closed: unsafe extern "C" fn(*const ClapHost, bool),
}

// ============================================================
// clap.timer-support (a plugin's GUI toolkit — Vital's JUCE, for
// instance — typically needs a periodic main-thread callback to
// animate). Host-side only, same reasoning as clap.gui above.
// ============================================================

pub const CLAP_EXT_TIMER_SUPPORT: &[u8] = b"clap.timer-support\0";

#[repr(C)]
pub struct ClapPluginTimerSupport {
    pub on_timer: unsafe extern "C" fn(*const ClapPlugin, u32),
}

#[repr(C)]
pub struct ClapHostTimerSupport {
    pub register_timer: unsafe extern "C" fn(*const ClapHost, u32, *mut u32) -> bool,
    pub unregister_timer: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
}

// ============================================================
// clap.thread-check (host-only — there's no plugin-side
// `clap_plugin_thread_check` to look up, just the host's own answers to
// a plugin's `is_main_thread`/`is_audio_thread` queries)
// ============================================================

#[repr(C)]
pub struct ClapHostThreadCheck {
    pub is_main_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
    pub is_audio_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
}

// ============================================================
// A tiny lock-free f32 cell — GUI/host thread writes, audio thread
// reads, no locking either side. Deliberately a separate type from
// this project's own host-side `src/atomic_value.rs::AtomicF32` (identical
// in shape, but that one is the host's own parameter-automation
// primitive, not part of the CLAP wire format — keeping them distinct
// types avoids conflating "the ABI" with "how the host happens to
// implement its own parameters").
// ============================================================

pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}
