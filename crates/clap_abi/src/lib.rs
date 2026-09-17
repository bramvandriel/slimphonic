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

pub const CLAP_VERSION: ClapVersion = ClapVersion {
    major: 1,
    minor: 2,
    revision: 10,
};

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
    pub get_plugin_descriptor:
        unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    pub create_plugin: unsafe extern "C" fn(
        *const ClapPluginFactory,
        *const ClapHost,
        *const c_char,
    ) -> *const ClapPlugin,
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

/// `clap_plugin::process`'s own return status — every bundled plugin
/// already defines its own private copy of just `CLAP_PROCESS_CONTINUE`
/// (the only one any of them ever actually returns); these are the
/// shared, complete set for the *host* side (`src/clap_host.rs`), which
/// needs to be able to tell all five apart on a plugin it doesn't
/// control the source of.
pub const CLAP_PROCESS_ERROR: i32 = 0;
pub const CLAP_PROCESS_CONTINUE: i32 = 1;
pub const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
pub const CLAP_PROCESS_TAIL: i32 = 3;
pub const CLAP_PROCESS_SLEEP: i32 = 4;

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
    pub text_to_value:
        unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *mut f64) -> bool,
    pub flush:
        unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const ClapOutputEvents),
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
// com.slimphony.dynamics.meter — a small custom (non-CLAP-spec)
// extension the three Dynamics plugins implement (`plugins/
// slimphony_gate`/`_compressor`/`_limiter`), same spirit as `com.
// slimphony.sampler.playhead`/`recorder.status` above: CLAP has no
// standard "expose a live meter reading" extension, and the plan's own
// explicit requirement (`plans/O.Dynamics.md` section 4's "make sure
// the gain-reduction meter... [is] driven from the *actual* per-block
// computed gain value, not a separately-approximated display
// calculation") rules out reconstructing it host-side from the
// `SpectrumTap` pre/post audio (an amplitude-ratio approximation would
// be exactly the kind of drift that requirement calls out). One
// instance of this extension, one shared `ClapDynamicsMeter` reading —
// unlike `com.slimphony.recorder.status`, none of the three plugins
// needs anything else in this struct (no arm state, no take path), so
// there's no reason for three separate one-field extensions.
// ============================================================

pub const CLAP_EXT_DYNAMICS_METER: &[u8] = b"com.slimphony.dynamics.meter\0";

/// `gain_reduction_db`: the current, smoothed gain reduction in dB,
/// averaged across channels — always `<= 0.0` for these three plugins'
/// own downward-only gain computers (`0.0` = no reduction happening
/// right now, whether because the signal is under threshold or nothing
/// is playing).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClapDynamicsMeter {
    pub gain_reduction_db: f32,
}

#[repr(C)]
pub struct ClapPluginDynamicsMeter {
    /// Writes this instance's current reading into `*out` and returns
    /// `true` — or leaves `*out` untouched and returns `false` if this
    /// plugin doesn't have a reading yet (nothing has ever been
    /// processed). `[main-thread]`; called once per frame from the
    /// plugin's own dedicated GUI panel (`ui/gate_ui.rs`/`compressor_
    /// ui.rs`/`limiter_ui.rs`) to drive its gain-reduction meter and
    /// transfer-curve graph, same cost class as `ClapPluginSamplerPlayhead`.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapDynamicsMeter) -> bool,
}

// ============================================================
// com.slimphony.drumkit.pad — a small custom (non-CLAP-spec) extension
// only `plugins/slimphony_drumkit` implements, same spirit as `com.
// slimphony.sampler.playhead`/`recorder.*` above: `clap.state` covers
// the *whole* plugin's state, but the host also needs to target one
// specific pad directly (a WAV dropped onto pad 7, say) without
// resending every other pad's own state — a need specific enough to
// this one bundled plugin that no generic CLAP extension for it exists.
// What a pad is *named*/currently holds is read back through the
// standard `clap.note-name` extension instead of a second bespoke
// query here — this plugin reports each pad's own loaded sample's file
// stem as its note name, so the host's existing `ClapInstrument::
// note_names` already doubles as "what's loaded on this pad" display.
// ============================================================

pub const CLAP_EXT_DRUMKIT_PAD: &[u8] = b"com.slimphony.drumkit.pad\0";

#[repr(C)]
pub struct ClapPluginDrumkitPad {
    /// Loads the audio file at `path` (UTF-8, `path_len` bytes, not
    /// necessarily nul-terminated) onto pad `pad_index` (`0..16`).
    /// `false` for an out-of-range pad index or a file that fails to
    /// decode. Main-thread only (real file I/O) — same convention as
    /// `clap.state`'s own `load`.
    pub load_pad: unsafe extern "C" fn(*const ClapPlugin, u32, *const u8, u32) -> bool,
    /// Overrides pad `pad_index`'s own display name (what `clap.
    /// note-name` reports for it), replacing the "derive from the
    /// loaded sample's own file stem" default `load_pad` otherwise
    /// falls back to. UTF-8, `name_len` bytes, not necessarily nul-
    /// terminated. Used when a nicer name is available from elsewhere
    /// — a co-located MusE `.idf` file's own human-readable drum names
    /// (`crates/idf`), for the "Import SFZ Kit" flow. `false` for an
    /// out-of-range pad index. Main-thread only, same as `load_pad`.
    pub set_pad_name: unsafe extern "C" fn(*const ClapPlugin, u32, *const u8, u32) -> bool,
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
    pub get_preferred_api:
        unsafe extern "C" fn(*const ClapPlugin, *mut *const c_char, *mut bool) -> bool,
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
// clap.latency (host-side half) — `ClapPluginLatency` above already
// existed (queried by nothing until now); this is the companion a
// plugin's own `changed()` call needs to actually reach anything. Both
// halves now wired up by `src/clap_host.rs` for real plugin-delay
// compensation — see that file's own doc comment.
// ============================================================

#[repr(C)]
pub struct ClapHostLatency {
    pub changed: unsafe extern "C" fn(*const ClapHost),
}

// ============================================================
// clap.tail — how long a plugin keeps producing sound after its input
// goes silent (a reverb/delay's own decay tail, or `>= INT32_MAX` for a
// genuinely infinite one). Queried the same way `clap.latency` is.
// ============================================================

pub const CLAP_EXT_TAIL: &[u8] = b"clap.tail\0";
/// Any reported tail `>= ` this counts as "infinite" per the spec's own
/// convention (`INT32_MAX`, not `UINT32_MAX` — the field is `uint32_t`
/// but the spec still reserves the top half of that range as "may as
/// well be infinite").
pub const CLAP_TAIL_INFINITE: u32 = i32::MAX as u32;

#[repr(C)]
pub struct ClapPluginTail {
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

#[repr(C)]
pub struct ClapHostTail {
    pub changed: unsafe extern "C" fn(*const ClapHost),
}

// ============================================================
// clap.note-ports (host-side half) — `ClapPluginNotePorts`/
// `ClapNotePortInfo`/`CLAP_NOTE_DIALECT_*` above already existed
// (defined for `plugins/slimphony_sampler`'s own plugin-side use); this
// is the host-side companion, now actually queried by `src/clap_host.rs`
// so note events go to a real port index with a dialect the plugin
// actually declared support for, instead of an assumed `port_index: 0`
// CLAP-dialect guess.
// ============================================================

pub const CLAP_NOTE_PORTS_RESCAN_ALL: u32 = 1 << 0;
pub const CLAP_NOTE_PORTS_RESCAN_NAMES: u32 = 1 << 1;

#[repr(C)]
pub struct ClapHostNotePorts {
    pub supported_dialects: unsafe extern "C" fn(*const ClapHost) -> u32,
    pub rescan: unsafe extern "C" fn(*const ClapHost, u32),
}

// ============================================================
// clap.thread-pool — lets a plugin fan its own heavy per-block work
// (typically per-voice synthesis) across worker threads for one
// `process()` call, via `request_exec(num_tasks)` blocking until every
// `exec(task_index)` callback has run. Host-side: `src/thread_pool.rs`
// owns the actual worker threads; this is just the wire format.
// ============================================================

pub const CLAP_EXT_THREAD_POOL: &[u8] = b"clap.thread-pool\0";

#[repr(C)]
pub struct ClapPluginThreadPool {
    pub exec: unsafe extern "C" fn(*const ClapPlugin, u32),
}

#[repr(C)]
pub struct ClapHostThreadPool {
    pub request_exec: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
}

// ============================================================
// clap.context-menu — lets the host ask a plugin to describe (and then
// perform) its own context-menu items for a given target (a specific
// parameter, or the plugin globally), rather than the host guessing
// what's relevant. Plugin-side only: this project has no need for the
// opposite direction (`clap_host_context_menu`, a plugin's own native
// GUI asking the host to pop up something) — see `src/clap_host.rs`'s
// own doc comment on this extension for why that half is deliberately
// not implemented.
// ============================================================

pub const CLAP_EXT_CONTEXT_MENU: &[u8] = b"clap.context-menu/1\0";
pub const CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL: u32 = 0;
pub const CLAP_CONTEXT_MENU_TARGET_KIND_PARAM: u32 = 1;

pub const CLAP_CONTEXT_MENU_ITEM_ENTRY: u32 = 0;
pub const CLAP_CONTEXT_MENU_ITEM_CHECK_ENTRY: u32 = 1;
pub const CLAP_CONTEXT_MENU_ITEM_SEPARATOR: u32 = 2;
pub const CLAP_CONTEXT_MENU_ITEM_BEGIN_SUBMENU: u32 = 3;
pub const CLAP_CONTEXT_MENU_ITEM_END_SUBMENU: u32 = 4;
pub const CLAP_CONTEXT_MENU_ITEM_TITLE: u32 = 5;

#[repr(C)]
pub struct ClapContextMenuTarget {
    pub kind: u32,
    pub id: u32,
}

#[repr(C)]
pub struct ClapContextMenuEntry {
    pub label: *const c_char,
    pub is_enabled: bool,
    pub action_id: u32,
}

#[repr(C)]
pub struct ClapContextMenuCheckEntry {
    pub label: *const c_char,
    pub is_enabled: bool,
    pub is_checked: bool,
    pub action_id: u32,
}

#[repr(C)]
pub struct ClapContextMenuItemTitle {
    pub title: *const c_char,
    pub is_enabled: bool,
}

#[repr(C)]
pub struct ClapContextMenuSubmenu {
    pub label: *const c_char,
    pub is_enabled: bool,
}

/// `ctx` is opaque to the plugin — it just passes it straight back into
/// `add_item`/`supports` — so this is the natural place for our own
/// host-side collector (a `*mut Vec<...>` cast through `c_void`) to
/// ride along; see `src/clap_host.rs::context_menu_populate`.
#[repr(C)]
pub struct ClapContextMenuBuilder {
    pub ctx: *mut c_void,
    pub add_item: unsafe extern "C" fn(*const ClapContextMenuBuilder, u32, *const c_void) -> bool,
    pub supports: unsafe extern "C" fn(*const ClapContextMenuBuilder, u32) -> bool,
}

#[repr(C)]
pub struct ClapPluginContextMenu {
    pub populate: unsafe extern "C" fn(
        *const ClapPlugin,
        *const ClapContextMenuTarget,
        *const ClapContextMenuBuilder,
    ) -> bool,
    pub perform: unsafe extern "C" fn(*const ClapPlugin, *const ClapContextMenuTarget, u32) -> bool,
}

// ============================================================
// clap.preset-load + clap.state-context — lets the host tell a plugin
// to load one of its own presets by location (a plain file path, in
// this host's own case — see `src/clap_host.rs`'s own doc comment for
// why full preset-discovery-factory browsing is out of scope), and lets
// `clap.state`'s save/load distinguish "for a project" from "for a
// preset" when a plugin cares about the difference.
// ============================================================

pub const CLAP_EXT_PRESET_LOAD: &[u8] = b"clap.preset-load/2\0";
/// A plain path on disk — the only location kind this host ever
/// actually uses (see this section's own doc comment); `PLUGIN` (an
/// index into the plugin's own bundled preset list) exists in the spec
/// but nothing here ever constructs one.
pub const CLAP_PRESET_DISCOVERY_LOCATION_FILE: u32 = 0;

#[repr(C)]
pub struct ClapPluginPresetLoad {
    pub from_location:
        unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *const c_char) -> bool,
}

#[repr(C)]
pub struct ClapHostPresetLoad {
    pub on_error: unsafe extern "C" fn(
        *const ClapHost,
        u32,
        *const c_char,
        *const c_char,
        i32,
        *const c_char,
    ),
    pub loaded: unsafe extern "C" fn(*const ClapHost, u32, *const c_char, *const c_char),
}

pub const CLAP_EXT_STATE_CONTEXT: &[u8] = b"clap.state-context/2\0";
pub const CLAP_STATE_CONTEXT_FOR_PRESET: u32 = 1;
#[allow(dead_code)] // named for completeness with the spec; this host never actually requests a FOR_DUPLICATE save
pub const CLAP_STATE_CONTEXT_FOR_DUPLICATE: u32 = 2;
pub const CLAP_STATE_CONTEXT_FOR_PROJECT: u32 = 3;

#[repr(C)]
pub struct ClapPluginStateContext {
    pub save: unsafe extern "C" fn(*const ClapPlugin, *const ClapOStream, u32) -> bool,
    pub load: unsafe extern "C" fn(*const ClapPlugin, *const ClapIStream, u32) -> bool,
}

// ============================================================
// clap.undo (draft — `/4` suffix, ABI may still shift upstream) — lets
// a plugin's own internal edits (twiddling a knob in its native GUI)
// join the *host's* undo history instead of keeping a separate one, so
// one Ctrl+Z in Slimphony covers both. See `src/clap_host.rs`'s own
// doc comment for how this maps onto Slimphony's own snapshot-based
// undo stack (`main.rs::push_app_undo`).
// ============================================================

pub const CLAP_EXT_UNDO: &[u8] = b"clap.undo/4\0";
pub const CLAP_EXT_UNDO_CONTEXT: &[u8] = b"clap.undo_context/4\0";
pub const CLAP_EXT_UNDO_DELTA: &[u8] = b"clap.undo_delta/4\0";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClapUndoDeltaProperties {
    pub has_delta: bool,
    pub are_deltas_persistent: bool,
    pub format_version: u32,
}

#[repr(C)]
pub struct ClapPluginUndoDelta {
    pub get_delta_properties: unsafe extern "C" fn(*const ClapPlugin, *mut ClapUndoDeltaProperties),
    pub can_use_delta_format_version: unsafe extern "C" fn(*const ClapPlugin, u32) -> bool,
    pub undo: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_void, usize) -> bool,
    pub redo: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_void, usize) -> bool,
}

#[repr(C)]
pub struct ClapPluginUndoContext {
    pub set_can_undo: unsafe extern "C" fn(*const ClapPlugin, bool),
    pub set_can_redo: unsafe extern "C" fn(*const ClapPlugin, bool),
    pub set_undo_name: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
    pub set_redo_name: unsafe extern "C" fn(*const ClapPlugin, *const c_char),
}

#[repr(C)]
pub struct ClapHostUndo {
    pub begin_change: unsafe extern "C" fn(*const ClapHost),
    pub cancel_change: unsafe extern "C" fn(*const ClapHost),
    pub change_made:
        unsafe extern "C" fn(*const ClapHost, *const c_char, *const c_void, usize, bool),
    pub request_undo: unsafe extern "C" fn(*const ClapHost),
    pub request_redo: unsafe extern "C" fn(*const ClapHost),
    pub set_wants_context_updates: unsafe extern "C" fn(*const ClapHost, bool),
}

// ============================================================
// clap.note-name — lets a plugin (typically a drum machine/sampler)
// label specific keys with a human-readable name ("Kick", "Snare")
// instead of this host's own generic pitch-name formatting
// (`piano_roll`'s own note-name helper). `port`/`key`/`channel` on
// `ClapNoteName` are each independently `-1` for "every port/key/
// channel" — a plugin can name one specific key, or a whole range at
// once, the same wildcard convention `clap.note-ports` uses for ports.
// ============================================================

pub const CLAP_EXT_NOTE_NAME: &[u8] = b"clap.note-name\0";

#[repr(C)]
pub struct ClapNoteName {
    pub name: [c_char; 256],
    pub port: i16,
    pub key: i16,
    pub channel: i16,
}

#[repr(C)]
pub struct ClapPluginNoteName {
    pub count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    pub get: unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapNoteName) -> bool,
}

#[repr(C)]
pub struct ClapHostNoteName {
    pub changed: unsafe extern "C" fn(*const ClapHost),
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
