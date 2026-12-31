//! The raw CLAP (https://cleveraudio.org) C ABI: every `#[repr(C)]`
//! struct/vtable the host (`src/clap_host.rs`) and the bundled Rust
//! plugins need, plus the extension-id/event-type constants. Written
//! down exactly once (every hand-transcribed copy is another chance for
//! a memory-unsafe layout mismatch), field for field from
//! the headers at github.com/free-audio/clap, version 1.2.10 (MIT, notice
//! in `LICENSE-CLAP`). A
//! standalone workspace root referenced by path. The `com.slimphonic.*`
//! extensions are Slimphonic-specific, not CLAP spec.

use std::ffi::c_char;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

// Entry point -> factory -> plugin descriptor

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

// Safety: every descriptor either side constructs holds pointers to
// `'static`, never-mutated data, exactly what `unsafe impl Sync`/`Send`
// is for; the raw pointers are what stops the compiler verifying it.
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

// Audio buffers / process block

/// `clap_plugin::process`'s return statuses, the complete set for the
/// host side (a bundled plugin only ever returns `CONTINUE`).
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

// Events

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
// the DAW's stop button" (the spec's own example).
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
/// Sent from a plugin once a voice's envelope fully finishes; the host
/// doesn't read this back yet.
pub const CLAP_EVENT_NOTE_END: u16 = 3;
/// `clap_event_note_expression`: a per-note value (`ClapEventNoteExpression`).
pub const CLAP_EVENT_NOTE_EXPRESSION: u16 = 4;
/// `clap_note_expression` ids, `expression_id` of `ClapEventNoteExpression`.
/// Pan 0..1 (0.5 centre), tuning in semitones, pressure 0..1.
pub const CLAP_NOTE_EXPRESSION_PAN: i32 = 1;
pub const CLAP_NOTE_EXPRESSION_TUNING: i32 = 2;
pub const CLAP_NOTE_EXPRESSION_BRIGHTNESS: i32 = 5;
pub const CLAP_NOTE_EXPRESSION_PRESSURE: i32 = 6;
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
// Raw MIDI passthrough: a 3-byte message, the host's vehicle for
// clip-bound CC/pitch-bend automation.
pub const CLAP_EVENT_MIDI: u16 = 10;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;
pub const CLAP_EVENT_PARAM_MOD: u16 = 6;
/// The user started / finished adjusting a knob (`ClapEventParamGesture`).
pub const CLAP_EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
pub const CLAP_EVENT_PARAM_GESTURE_END: u16 = 8;

// `clap_event_header.flags`
/// The event comes from the user's real-time actions (a physical key, a
/// knob), not from a recorded sequence.
pub const CLAP_EVENT_IS_LIVE: u32 = 1 << 0;
/// The event should not be recorded (a param changed by a MIDI CC the host
/// records itself).
pub const CLAP_EVENT_DONT_RECORD: u32 = 1 << 1;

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
pub struct ClapEventNoteExpression {
    pub header: ClapEventHeader,
    pub expression_id: i32,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

#[repr(C)]
pub struct ClapEventMidi {
    pub header: ClapEventHeader,
    pub port_index: u16,
    pub data: [u8; 3],
}

/// `clap_event_param_gesture`: `CLAP_EVENT_PARAM_GESTURE_BEGIN`/`_END`.
#[repr(C)]
pub struct ClapEventParamGesture {
    pub header: ClapEventHeader,
    pub param_id: u32,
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

// From `clap/events.h` and `fixedpoint.h`: `clap_beattime`/`clap_sectime`
// are 1<<31 fixed-point `int64_t`.
pub const CLAP_BEATTIME_FACTOR: f64 = (1i64 << 31) as f64;
pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
pub const CLAP_TRANSPORT_HAS_SECONDS_TIMELINE: u32 = 1 << 2;
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;
pub const CLAP_TRANSPORT_IS_RECORDING: u32 = 1 << 5;
pub const CLAP_TRANSPORT_IS_LOOP_ACTIVE: u32 = 1 << 6;
pub const CLAP_TRANSPORT_IS_WITHIN_PRE_ROLL: u32 = 1 << 7;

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

// clap.audio-ports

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

/// `clap_host_audio_ports.rescan` flags. Only `NAMES` may be sent while
/// the plugin is active; the rest are `[!active]`.
pub const CLAP_AUDIO_PORTS_RESCAN_NAMES: u32 = 1 << 0;
pub const CLAP_AUDIO_PORTS_RESCAN_FLAGS: u32 = 1 << 1;
pub const CLAP_AUDIO_PORTS_RESCAN_CHANNEL_COUNT: u32 = 1 << 2;
pub const CLAP_AUDIO_PORTS_RESCAN_PORT_TYPE: u32 = 1 << 3;
pub const CLAP_AUDIO_PORTS_RESCAN_IN_PLACE_PAIR: u32 = 1 << 4;
pub const CLAP_AUDIO_PORTS_RESCAN_LIST: u32 = 1 << 5;

#[repr(C)]
pub struct ClapHostAudioPorts {
    pub is_rescan_flag_supported: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
    pub rescan: unsafe extern "C" fn(*const ClapHost, u32),
}

// clap.audio-ports-config (host side only: this host never selects a
// configuration, so the plugin side isn't bound).

pub const CLAP_EXT_AUDIO_PORTS_CONFIG: &[u8] = b"clap.audio-ports-config\0";

#[repr(C)]
pub struct ClapHostAudioPortsConfig {
    pub rescan: unsafe extern "C" fn(*const ClapHost),
}

// clap.note-ports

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

// clap.voice-info

pub const CLAP_EXT_VOICE_INFO: &[u8] = b"clap.voice-info\0";
/// The draft id (CLAP 1.0.3, `ext/draft/voice-info.h`): the same structs.
pub const CLAP_EXT_VOICE_INFO_COMPAT: &[u8] = b"clap.voice-info.draft/0\0";
pub const CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES: u64 = 1 << 0;

/// `voice_count` is how many voices the patch can use (`1` = mono),
/// `voice_capacity` how many are allocated; neither is a count of voices
/// currently sounding. The spec requires `1 <= count <= capacity`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClapVoiceInfo {
    pub voice_count: u32,
    pub voice_capacity: u32,
    pub flags: u64,
}

#[repr(C)]
pub struct ClapPluginVoiceInfo {
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapVoiceInfo) -> bool,
}

/// The plugin's voice info changed (`[main-thread]`).
#[repr(C)]
pub struct ClapHostVoiceInfo {
    pub changed: unsafe extern "C" fn(*const ClapHost),
}

// clap.params

pub const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";

// `clap_param_info_flags`, from `ext/params.h`.
pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
/// A cyclic value (a phase): 1.0 wraps to 0.0.
pub const CLAP_PARAM_IS_PERIODIC: u32 = 1 << 1;
/// Not to be shown to the user or offered for automation.
pub const CLAP_PARAM_IS_HIDDEN: u32 = 1 << 2;
pub const CLAP_PARAM_IS_READONLY: u32 = 1 << 3;
/// The host may use this param as the plugin's bypass switch.
pub const CLAP_PARAM_IS_BYPASS: u32 = 1 << 4;
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_NOTE_ID: u32 = 1 << 6;
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_KEY: u32 = 1 << 7;
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_CHANNEL: u32 = 1 << 8;
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_PORT: u32 = 1 << 9;
pub const CLAP_PARAM_IS_MODULATABLE: u32 = 1 << 10;
pub const CLAP_PARAM_IS_MODULATABLE_PER_NOTE_ID: u32 = 1 << 11;
pub const CLAP_PARAM_IS_MODULATABLE_PER_KEY: u32 = 1 << 12;
pub const CLAP_PARAM_IS_MODULATABLE_PER_CHANNEL: u32 = 1 << 13;
pub const CLAP_PARAM_IS_MODULATABLE_PER_PORT: u32 = 1 << 14;
pub const CLAP_PARAM_REQUIRES_PROCESS: u32 = 1 << 15;
/// Always together with `CLAP_PARAM_IS_STEPPED`: the values name entries.
pub const CLAP_PARAM_IS_ENUM: u32 = 1 << 16;

// `clap_param_rescan_flags`
pub const CLAP_PARAM_RESCAN_VALUES: u32 = 1 << 0;
pub const CLAP_PARAM_RESCAN_TEXT: u32 = 1 << 1;
pub const CLAP_PARAM_RESCAN_INFO: u32 = 1 << 2;
pub const CLAP_PARAM_RESCAN_ALL: u32 = 1 << 3;
// `clap_param_clear_flags`
pub const CLAP_PARAM_CLEAR_ALL: u32 = 1 << 0;
pub const CLAP_PARAM_CLEAR_AUTOMATIONS: u32 = 1 << 1;
pub const CLAP_PARAM_CLEAR_MODULATIONS: u32 = 1 << 2;

/// `clap_host_params`: the host side of `clap.params`, answered by
/// `clap_host.get_extension(CLAP_EXT_PARAMS)`.
#[repr(C)]
pub struct ClapHostParams {
    /// `[main-thread]`
    pub rescan: unsafe extern "C" fn(*const ClapHost, u32),
    /// `[main-thread]`
    pub clear: unsafe extern "C" fn(*const ClapHost, u32, u32),
    /// `[thread-safe, !audio-thread]`
    pub request_flush: unsafe extern "C" fn(*const ClapHost),
}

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

// clap.state (plugin-private state, e.g. the Sampler's loaded sample)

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

/// The host side of `clap.state`: the plugin's state changed in a way
/// the host can't see through its params (`[main-thread]`).
#[repr(C)]
pub struct ClapHostState {
    pub mark_dirty: unsafe extern "C" fn(*const ClapHost),
}

// clap.latency

pub const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";

#[repr(C)]
pub struct ClapPluginLatency {
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

// com.slimphonic.sampler.playhead: a custom extension only the bundled
// Sampler implements, so the waveform editor can draw a live playhead.

pub const CLAP_EXT_SAMPLER_PLAYHEAD: &[u8] = b"com.slimphonic.sampler.playhead\0";

#[repr(C)]
pub struct ClapPluginSamplerPlayhead {
    /// Writes the active voice's position (`0.0..=1.0` of the sample's
    /// length, loop wrapping resolved) into `*out_position` and returns
    /// `true`; `false` with no active voice.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut f32) -> bool,
}

// com.slimphonic.sampler.slices: a custom extension only the bundled
// Sampler implements, so the Slicer's panel reads and edits the slice
// table the plugin owns (and saves in its `clap.state`). Every buffer is
// the caller's; nothing crosses that the other side must free. A change
// of layout takes a new id.

pub const CLAP_EXT_SAMPLER_SLICES: &[u8] = b"com.slimphonic.sampler.slices\0";
/// The most slices a table plays (`sample_asset::MAX_SLICES`).
pub const CLAP_SAMPLER_MAX_SLICES: u32 = 64;
/// First word of the message the host sends the bundled Sampler through `clap.state.load` when
/// a sample is dropped: `[magic][frame_count: u32 LE][frame_count * 2 interleaved f32 LE]`.
/// Host and plugin read it from here, so they cannot disagree ("SMPD").
pub const CLAP_SAMPLER_SAMPLE_MAGIC: u32 = 0x534d_5044;
/// The most frames that message may claim: 30 minutes at 192 kHz (2.8 GB as stereo `f32`),
/// far above any sample worth loading, far below a corrupt count's 32 GiB. The host refuses
/// a longer sample, the plugin a longer claim.
pub const CLAP_SAMPLER_MAX_SAMPLE_FRAMES: u32 = 192_000 * 60 * 30;

/// One slice as the Sampler plays it. Positions are fractions of the
/// edit-applied, unstretched sample, as the marker params are.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapSamplerSlice {
    /// The stored or computed point: what an edit names.
    pub point: f32,
    /// Where it starts playing: `point` moved back to a zero crossing.
    pub start: f32,
    /// Where it stops: the next slice's start, or Play End.
    pub end: f32,
    /// The key that plays it; -1 for none (above 127, or switched off).
    pub key: i32,
    pub gain_db: f32,
    /// Semitones.
    pub pitch: f32,
    pub reverse: bool,
    /// The user placed or edited it.
    pub manual: bool,
    /// Switched on: only an active slice has a key.
    pub active: bool,
}

/// What a resolve gave besides the slices.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapSamplerSlicesInfo {
    /// Slices in all (at most `CLAP_SAMPLER_MAX_SLICES`).
    pub count: u32,
    /// Slices left out over the maximum.
    pub over_max: u32,
    /// Active slices with no key, above 127.
    pub keys_over_127: u32,
    /// The first active slice's key.
    pub base_key: u32,
    /// Resolved without the onsets its Onsets method needs (they are being
    /// found): Play Start only, until they arrive.
    pub provisional: bool,
}

/// One candidate onset of the sample, `onsets::detect_ranked`'s.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapSamplerOnset {
    /// A fraction of the sample, as a slice's `point`.
    pub position: f32,
    /// `0.0..=1.0`: 1 is the sample's clearest change.
    pub strength: f32,
}

#[repr(C)]
pub struct ClapPluginSamplerSlices {
    /// Copies the table's settings (the method and its knobs, the manual
    /// points, the deleted proposals, the key mapping) as
    /// `sample_asset::SliceTable::to_bytes` writes them into `out`, up to
    /// `capacity` bytes, and returns their full length. Main thread only.
    pub get_settings: unsafe extern "C" fn(*const ClapPlugin, *mut u8, u32) -> u32,
    /// Replaces the settings with `len` bytes in that format, then resolves
    /// the table again and asks the host to process, so a sleeping plugin
    /// installs it at once. `false`, nothing changed, unless every byte
    /// reads as valid. Main thread only.
    pub set_settings: unsafe extern "C" fn(*const ClapPlugin, *const u8, u32) -> bool,
    /// Writes the last resolve's counts into `*info` and copies up to
    /// `capacity` of its slices into `out`, ascending. `false` for a null
    /// `info`. Main thread only.
    pub get_slices: unsafe extern "C" fn(
        *const ClapPlugin,
        *mut ClapSamplerSlicesInfo,
        *mut ClapSamplerSlice,
        u32,
    ) -> bool,
    /// Copies up to `capacity` of the sample's ranked onsets into `out`,
    /// ascending, and returns how many there are; -1 while they are being
    /// found (asking starts that; ask again later). Main thread only.
    pub get_onsets: unsafe extern "C" fn(*const ClapPlugin, *mut ClapSamplerOnset, u32) -> i32,
}

// com.slimphonic.dynamics.meter: a custom extension the three Dynamics
// plugins implement. CLAP has no standard live-meter extension, and the
// meter must be driven from the real per-block gain, not reconstructed
// host-side from the tapped audio. One shared reading struct.

pub const CLAP_EXT_DYNAMICS_METER: &[u8] = b"com.slimphonic.dynamics.meter\0";

/// One meter reading. A plugin may write only `gain_reduction_db`: the
/// caller fills the struct with `Default` first, so the later fields read
/// as "not reported" from a plugin built before they existed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapDynamicsMeter {
    /// The current smoothed reduction in dB, always `<= 0.0`. Each plugin
    /// says what it reduces over: the Compressor averages its channels,
    /// the Limiter reports the block's deepest reduction.
    pub gain_reduction_db: f32,
    /// The detector's linked level in dB (before the gain curve), the
    /// block's highest; `f32::NEG_INFINITY` = not reported.
    pub input_level_db: f32,
    /// The automatic makeup gain in dB; `0.0` = none.
    pub makeup_db: f32,
}

impl Default for ClapDynamicsMeter {
    fn default() -> Self {
        Self {
            gain_reduction_db: 0.0,
            input_level_db: f32::NEG_INFINITY,
            makeup_db: 0.0,
        }
    }
}

#[repr(C)]
pub struct ClapPluginDynamicsMeter {
    /// Writes the current reading into `*out` and returns `true`; `false`
    /// if nothing has been processed yet. `[main-thread]`, once per frame
    /// from the plugin's panel.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapDynamicsMeter) -> bool,
}

// com.slimphonic.luthier.readouts: Slim Luthier's engine readouts (plan
// 12): voices sounding, the CPU budget in audio-thread nanoseconds per
// host sample, and the guards' counters. Read by the host right after
// each `process`, like the meters above.

pub const CLAP_EXT_LUTHIER_READOUTS: &[u8] = b"com.slimphonic.luthier.readouts\0";

/// The caller sets `size` to `size_of::<ClapLuthierReadouts>()` before
/// `get`; a plugin fills only a struct at least as large as its own, so
/// either side can grow the struct later without the other overrunning
/// it.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct ClapLuthierReadouts {
    pub size: u32,
    pub voices: u32,
    /// How many voices of the current patch the CPU budget holds at the
    /// host's rate (the "of n" the panel shows).
    pub voice_cap: u32,
    pub budget_used_ns: f32,
    pub budget_ns: f32,
    /// Voices reset by the per-voice energy guard since activation.
    pub runaway_voices: u32,
    /// Whole-network resets by the per-instance guard.
    pub network_resets: u32,
    /// Notes the FDTD grid could not resolve, played on the waveguide.
    pub fdtd_fallbacks: u32,
    /// Note/param events a block could not queue (more than its capacity).
    pub events_dropped: u32,
    /// Stolen voices cut short instead of faded (every spare slot busy).
    pub hard_cuts: u32,
    /// The Key/Vel sliders detached from their macro: bit `k` for the
    /// slider `k` places after the first (plugin param order).
    pub key_vel_detached: u32,
    /// Each Key/Vel slider's macro share: the value it reads while
    /// attached, and the one that reattaches it when set.
    pub key_vel_share: [f32; CLAP_LUTHIER_KEY_VEL_SLIDERS],
    /// Held voices the measured-time governor faded under a sustained
    /// overload.
    pub overload_steals: u32,
    /// Sympathetic strings re-placed at a new pitch (a jump past their
    /// glide's reach).
    pub sym_replacements: u32,
    /// Rattle strikes per second (a 1 s moving average).
    pub rattle_impacts_per_s: f32,
}

/// How many Key/Vel sliders Slim Luthier has (11 pairs).
pub const CLAP_LUTHIER_KEY_VEL_SLIDERS: usize = 22;

impl ClapLuthierReadouts {
    /// An empty reading with `size` set, ready for `get`.
    pub fn for_get() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            ..Self::default()
        }
    }
}

#[repr(C)]
pub struct ClapPluginLuthierReadouts {
    /// Writes the readings after the last `process` into `*out`; `false`
    /// before the first one, or when `(*out).size` is smaller than the
    /// plugin's struct. `[thread-safe]` (atomics plugin-side).
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapLuthierReadouts) -> bool,
}

// com.slimphonic.zuiver.readouts: what Zuiver's panel draws from the audio thread (the pitch
// heard and the one it is moved to, the MIDI sets), polled by the host after `process`.

pub const CLAP_EXT_ZUIVER_READOUTS: &[u8] = b"com.slimphonic.zuiver.readouts\0";

/// The caller sets `size` to `size_of::<ClapZuiverReadouts>()` before `get`; a plugin fills
/// only a struct at least as large as its own (the pattern of the Luthier's readouts).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct ClapZuiverReadouts {
    pub size: u32,
    /// 1 while the detector hears a voice.
    pub voiced: u32,
    /// Pitch classes held on the MIDI input, bit 0 = C.
    pub held: u32,
    /// Pitch classes latched as the target set.
    pub latched: u32,
    /// The pitch of the voice in Hz, 0 while unvoiced, and the pitch it is being moved to (the
    /// heard pitch x the ratio applied), 0 while there is no note to pull to. Both describe the
    /// audio heard now (the estimate the Mode's latency back), not the newest estimate.
    pub heard_hz: f32,
    pub output_hz: f32,
    /// How much of each pitch class's linger time is left, 0..=255, bit order of `held`.
    pub lingering: [u8; 12],
}

impl ClapZuiverReadouts {
    /// An empty reading with `size` set, ready for `get`.
    pub fn for_get() -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            ..Self::default()
        }
    }
}

#[repr(C)]
pub struct ClapPluginZuiverReadouts {
    /// Writes the readings after the last `process` into `*out`; `false` when `(*out).size`
    /// is smaller than the plugin's struct. `[thread-safe]`: atomics only.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapZuiverReadouts) -> bool,
}

// com.slimphonic.envelope.phase: a custom extension for a cyclic
// envelope effect (Wummsgeber) to report where its envelope is, so its
// panel can draw each cycle's audio from the left edge, in step with it.

pub const CLAP_EXT_ENVELOPE_PHASE: &[u8] = b"com.slimphonic.envelope.phase\0";

/// `phase`: the envelope's position at the end of the last block, `0.0..=
/// 1.0` (`1.0` holds after an audio-triggered cycle finishes, until the
/// next trigger). `cycle_samples`: one cycle's length in samples at the
/// current rate and tempo.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ClapEnvelopePhase {
    pub phase: f32,
    pub cycle_samples: f32,
}

#[repr(C)]
pub struct ClapPluginEnvelopePhase {
    /// Writes the current reading into `*out`; `false` if nothing has
    /// been processed yet. `[audio-thread]`, right after `process()`.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapEnvelopePhase) -> bool,
}

// com.slimphonic.sweep: where the sweep is now, for the panel's live response graph. Unit-free:
// the Flanger sends its delay in ms, the Phaser its centre in Hz.

pub const CLAP_EXT_SWEEP: &[u8] = b"com.slimphonic.sweep\0";

#[repr(C)]
pub struct ClapPluginSweep {
    /// The left channel's value after the last block. `[thread-safe]`: one atomic.
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> f32,
}

// com.slimphonic.soundfont: the SoundFont Player loads in the background; its host picks a
// file and follows the load through `status`. All `[main-thread]`.

pub const CLAP_EXT_SOUNDFONT: &[u8] = b"com.slimphonic.soundfont\0";

#[repr(C)]
pub struct ClapSoundfontStatus {
    /// The latest pick is still being read; after it, `process` takes the sounds.
    pub loading: bool,
    /// Bytes of the sound files read, of `total`.
    pub done: u64,
    pub total: u64,
    /// What the sounds of the latest pick take in memory, the one playing's once it failed.
    pub memory: u64,
    /// The file asked for is not the one `process` plays: its parameters are still the last
    /// file's.
    pub pending: bool,
    /// Why it did not load; empty otherwise.
    pub error: [c_char; CLAP_NAME_SIZE],
    /// Counts the changes of what `describe` says.
    pub revision: u32,
    /// The key switch in force, -1 for none.
    pub switch: i32,
}

#[repr(C)]
pub struct ClapPluginSoundfont {
    /// Loads the `.sfz` at this UTF-8 path, the empty path unloading; the old sound plays on
    /// until the new one is complete. The number picks a preset inside the file, 0 for SFZ.
    /// With `moved` it is the same instrument at another path: the knobs and controllers keep
    /// their values.
    pub load: unsafe extern "C" fn(*const ClapPlugin, *const c_char, u32, moved: bool) -> bool,
    pub status: unsafe extern "C" fn(*const ClapPlugin, *mut ClapSoundfontStatus) -> bool,
    /// The file asked for and what the instrument last taken in is, UTF-8, one fact a line:
    /// `p <path>`, `m <missing sound>`, `u <regions> <opcode>`, `s <switch key> <name>`,
    /// `c <controller used but not named>`, `k <keys 0 to 63> <keys 64 to 127>`. Returns the bytes it needs and writes them when
    /// `capacity` holds them all.
    pub describe: unsafe extern "C" fn(*const ClapPlugin, out: *mut u8, capacity: u32) -> u32,
}

// com.slimphonic.key-range: the keys an instrument sounds, so a keyboard can grey the rest. A
// plugin without it plays every key.

pub const CLAP_EXT_KEY_RANGE: &[u8] = b"com.slimphonic.key-range\0";

#[repr(C)]
pub struct ClapPluginKeyRange {
    /// Writes the playable keys into `out`: key `k` is bit `k % 64` of word `k / 64`.
    /// `[main-thread]`; the host asks again whenever it draws, so there is no `changed`.
    pub get: unsafe extern "C" fn(*const ClapPlugin, *mut [u64; 2]),
}

// com.slimphonic.drumkit.kit: what a Drum Kit's pads play. A kit is at most one `.sfz` plus
// single sound files; its sounds load in the background.

pub const CLAP_EXT_DRUMKIT: &[u8] = b"com.slimphonic.drumkit.kit\0";

/// `ClapDrumkitPadData::source`: nothing, the `.sfz`'s regions of the pad's key, or one file.
pub const CLAP_DRUMKIT_SOURCE_EMPTY: u32 = 0;
pub const CLAP_DRUMKIT_SOURCE_KIT: u32 = 1;
pub const CLAP_DRUMKIT_SOURCE_FILE: u32 = 2;

/// One pad as it is set. The pointers must stay valid for the call only.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapDrumkitPadData {
    /// 0 to 127, -1 for none. A key another pad had moves to this one. A pad that sounds and
    /// gets -1 keeps its key, and one without gets 36 + its index when no pad holds that,
    /// else the next free key above (the nearest free one below past the top).
    pub key: i32,
    /// `CLAP_DRUMKIT_SOURCE_*`.
    pub source: u32,
    /// UTF-8: the file of a `CLAP_DRUMKIT_SOURCE_FILE` pad.
    pub path: *const u8,
    pub path_len: u32,
    /// UTF-8: the pad's own name; empty shows its first sound's.
    pub name: *const u8,
    pub name_len: u32,
}

/// How far the latest load is.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapDrumkitStatus {
    /// The sounds are still being read; after it, `process` takes them.
    pub loading: bool,
    /// Bytes of the sound files read, of `total`.
    pub done: u64,
    pub total: u64,
    /// Why it did not load; empty otherwise.
    pub error: [c_char; CLAP_NAME_SIZE],
}

/// Every call is `[main-thread]`. A path copied out takes up to `capacity` bytes (UTF-8) into
/// `out` and returns its full length, 0 for none.
#[repr(C)]
pub struct ClapPluginDrumkit {
    /// Replaces the whole kit: the `.sfz` (length 0: none) and the first `count` pads, the
    /// rest empty and without a key.
    pub set_kit: unsafe extern "C" fn(
        *const ClapPlugin,
        sfz: *const u8,
        sfz_len: u32,
        pads: *const ClapDrumkitPadData,
        count: u32,
    ) -> bool,
    /// Sets one pad, or with `CLAP_DRUMKIT_SOURCE_EMPTY` clears it. The `.sfz` is dropped
    /// with its last pad.
    pub set_pad: unsafe extern "C" fn(*const ClapPlugin, u32, *const ClapDrumkitPadData) -> bool,
    /// Overrides a pad's name (what `clap.note-name` reports); empty goes back to its sound's.
    pub set_pad_name: unsafe extern "C" fn(*const ClapPlugin, u32, *const u8, u32) -> bool,
    /// The key the pad plays on, -1 for none or a bad index.
    pub get_pad_key: unsafe extern "C" fn(*const ClapPlugin, u32) -> i32,
    /// `CLAP_DRUMKIT_SOURCE_*`, empty for a bad index.
    pub get_pad_source: unsafe extern "C" fn(*const ClapPlugin, u32) -> u32,
    /// The sound file the pad plays first: a file pad's own, there or not.
    pub get_pad_path: unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32,
    /// The first of the pad's files that is not there or cannot be read; the `.sfz` itself
    /// when that is.
    pub get_unloaded_path: unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32,
    /// The kit's `.sfz`.
    pub get_kit_path: unsafe extern "C" fn(*const ClapPlugin, *mut u8, u32) -> u32,
    pub status: unsafe extern "C" fn(*const ClapPlugin, *mut ClapDrumkitStatus) -> bool,
}

// com.slimphonic.drumkit.pad: a custom extension only the Drum Kit
// implements, to target one pad (a WAV dropped onto pad 7) without
// resending the whole `clap.state`. What a pad holds is read back
// through the standard `clap.note-name` (the loaded sample's stem).

pub const CLAP_EXT_DRUMKIT_PAD: &[u8] = b"com.slimphonic.drumkit.pad\0";
/// The Drum Kit's pads with parameters of their own, the first ones; every call below takes
/// any `pad_index` in `0..CLAP_DRUMKIT_MAX_PADS`.
pub const CLAP_DRUMKIT_PAD_COUNT: u32 = 16;

#[repr(C)]
pub struct ClapPluginDrumkitPad {
    /// Loads the audio file at `path` (UTF-8, `path_len` bytes) onto pad
    /// `pad_index` (`0..CLAP_DRUMKIT_MAX_PADS`); `false` for a bad index or decode failure.
    /// A pad with no key gets one, so it plays: 36 + its index when no pad holds that key,
    /// else the next free key above (the nearest free one below past the top). Main thread
    /// only (real file I/O).
    pub load_pad: unsafe extern "C" fn(*const ClapPlugin, u32, *const u8, u32) -> bool,
    /// Overrides pad `pad_index`'s display name (what `clap.note-name`
    /// reports), replacing the file-stem default; used for a co-located
    /// `.idf`'s names. `false` for a bad index. Main thread only.
    pub set_pad_name: unsafe extern "C" fn(*const ClapPlugin, u32, *const u8, u32) -> bool,
    /// The sample path the last `clap.state` load named for pad
    /// `pad_index` but couldn't load (a missing or undecodable file), so
    /// the host can report it: copies up to `capacity` bytes of it (UTF-8)
    /// into `out` and returns its full length, or 0 when that pad loaded,
    /// was empty in the state, or was loaded or cleared since. Main thread
    /// only.
    pub get_unloaded_path: unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32,
    /// Returns pad `pad_index` to its fresh state: no sample, no name
    /// override (so `clap.note-name` drops it). `false` for a bad index.
    /// Main thread only.
    pub clear_pad: unsafe extern "C" fn(*const ClapPlugin, u32) -> bool,
    /// The path of the sample loaded on pad `pad_index`, as
    /// `get_unloaded_path` copies one: up to `capacity` bytes (UTF-8) into
    /// `out`, returning its full length, 0 for an empty pad. Main thread only.
    pub get_pad_path: unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32,
    /// Loads `count` layers onto pad `pad_index` (an SFZ kit's regions for
    /// one key), replacing what it held; the pad's name goes back to its
    /// first sample's. Every layer whose conditions a hit meets plays.
    /// A pad with no key gets one, as `load_pad` gives it.
    /// `false` for a bad index, no layers, or no layer that decodes (the
    /// pad is then untouched). Main thread only (real file I/O).
    pub load_pad_layers:
        unsafe extern "C" fn(*const ClapPlugin, u32, *const ClapDrumkitLayer, u32) -> bool,
    /// Sets controller `cc`'s starting value (an SFZ `set_ccN`): what a
    /// layer's controller range is checked against until the controller
    /// moves, and again after a reset. `false` for a controller past 127.
    /// Main thread only.
    pub set_cc_default: unsafe extern "C" fn(*const ClapPlugin, u32, u32) -> bool,
    /// Sets the MIDI key pad `pad_index` plays on (`0..=127`, `-1`: none);
    /// a key another pad had moves to this one. Pads `0..16` start on keys
    /// 36..=51, the rest on none. `false` for a bad index or key. Main
    /// thread only.
    pub set_pad_key: unsafe extern "C" fn(*const ClapPlugin, u32, i32) -> bool,
    /// The key pad `pad_index` plays on, `-1` for none or a bad index.
    /// Main thread only.
    pub get_pad_key: unsafe extern "C" fn(*const ClapPlugin, u32) -> i32,
}

// com.slimphonic.drumkit.layers: reads back what `load_pad_layers` took. A separate
// extension, so a host never calls through a pointer an older Drum Kit build lacks.

pub const CLAP_EXT_DRUMKIT_LAYERS: &[u8] = b"com.slimphonic.drumkit.layers\0";

#[repr(C)]
pub struct ClapPluginDrumkitLayers {
    /// Pad `pad_index`'s layers, the mirror of `load_pad_layers`: up to `capacity` of
    /// them into `out` (each with `path` null and `path_len` its path's length), their
    /// paths one after another into `paths` (`paths_capacity` bytes) when all fit, the
    /// bytes they need in `*paths_len`. Returns how many layers the pad holds (0: empty
    /// or a bad index), which may exceed `capacity`. Main thread only.
    pub get_pad_layers: unsafe extern "C" fn(
        *const ClapPlugin,
        u32,
        *mut ClapDrumkitLayer,
        u32,
        *mut u8,
        u32,
        *mut u32,
    ) -> u32,
}

/// Pads the Drum Kit holds in all: the first `CLAP_DRUMKIT_PAD_COUNT`
/// have their own parameters; the rest play at the defaults on their layers' own settings,
/// so a kit can use every key. The panel shows them 16 to a bank.
pub const CLAP_DRUMKIT_MAX_PADS: u32 = 128;

/// Layers a pad holds at most; `load_pad_layers` keeps the first ones.
pub const CLAP_DRUMKIT_MAX_LAYERS: u32 = 256;
/// Controller ranges a layer can need at once.
pub const CLAP_DRUMKIT_LAYER_CC_RANGES: usize = 4;

/// `ClapDrumkitFilter::kind`: none, then the biquad responses a layer's
/// filter can take (the 4- and 6-pole ones are two and three sections).
pub const CLAP_DRUMKIT_FILTER_NONE: u32 = 0;
pub const CLAP_DRUMKIT_FILTER_LP1: u32 = 1;
pub const CLAP_DRUMKIT_FILTER_HP1: u32 = 2;
pub const CLAP_DRUMKIT_FILTER_LP2: u32 = 3;
pub const CLAP_DRUMKIT_FILTER_HP2: u32 = 4;
pub const CLAP_DRUMKIT_FILTER_BP2: u32 = 5;
pub const CLAP_DRUMKIT_FILTER_BR2: u32 = 6;
pub const CLAP_DRUMKIT_FILTER_LP4: u32 = 7;
pub const CLAP_DRUMKIT_FILTER_HP4: u32 = 8;
pub const CLAP_DRUMKIT_FILTER_LP6: u32 = 9;
pub const CLAP_DRUMKIT_FILTER_HP6: u32 = 10;
pub const CLAP_DRUMKIT_FILTER_PEAK: u32 = 11;
pub const CLAP_DRUMKIT_FILTER_LOW_SHELF: u32 = 12;
pub const CLAP_DRUMKIT_FILTER_HIGH_SHELF: u32 = 13;

/// One of a layer's two filters (SFZ `fil_*`/`fil2_*`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapDrumkitFilter {
    /// `CLAP_DRUMKIT_FILTER_*`.
    pub kind: u32,
    /// The cutoff for this layer's key, before velocity tracking.
    pub cutoff_hz: f32,
    /// dB of peak at the cutoff; the peaking and shelving types' gain.
    pub resonance_db: f32,
    pub gain_db: f32,
    /// Cents the cutoff moves at full velocity.
    pub veltrack_cents: f32,
}

/// One of a layer's three EQ bands (SFZ `eqN_*`): a peak at `freq_hz`,
/// `bw_octaves` wide; off while the gain at every velocity is 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapDrumkitEq {
    pub freq_hz: f32,
    pub bw_octaves: f32,
    pub gain_db: f32,
    /// What full velocity adds to the gain and the frequency.
    pub vel2gain_db: f32,
    pub vel2freq_hz: f32,
}

/// A controller range a layer needs: CC `cc` in `lo..=hi`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapDrumkitCcRange {
    pub cc: u8,
    pub lo: u8,
    pub hi: u8,
    pub _reserved: u8,
}

/// One sample of a drum pad and the hits it plays on: an SFZ region
/// resolved for its key. `path` must stay valid for the call only.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClapDrumkitLayer {
    /// UTF-8, `path_len` bytes; empty is silence: a layer that plays
    /// nothing but still silences what its `group` turns off.
    pub path: *const u8,
    pub path_len: u32,
    /// The velocities it plays on, `0..=127` inclusive.
    pub lovel: u8,
    pub hivel: u8,
    /// 1: plays on the note-off, at the note-on's velocity.
    pub trigger_release: u8,
    /// How many of `cc` are used.
    pub cc_count: u8,
    pub cc: [ClapDrumkitCcRange; CLAP_DRUMKIT_LAYER_CC_RANGES],
    /// Round robin: of every `seq_length` hits whose other conditions it
    /// meets, it plays the `seq_position`th (both from 1).
    pub seq_length: u32,
    pub seq_position: u32,
    /// Plays when the hit's random number in `0..1` is in
    /// `lorand..hirand` (`hirand` 1 included).
    pub lorand: f32,
    pub hirand: f32,
    pub gain_db: f32,
    /// `-1..=1`.
    pub pan: f32,
    /// Stereo width, `-1..=1`: 1 as recorded, 0 mono, -1 swapped.
    pub width: f32,
    pub tune_cents: f32,
    /// The gain (`0..=1`) a hit at each velocity plays at; a negative
    /// first entry plays at the note's own velocity (`load_pad`'s).
    pub velocity_gain: [f32; 128],
    /// Sample frames: where a hit starts, plus up to `offset_random`
    /// more, and the last frame played (`u32::MAX`: the sample's end).
    pub offset: u32,
    pub offset_random: u32,
    pub end: u32,
    /// The exclusive group it belongs to and the one whose hits silence
    /// it (0: none).
    pub group: u32,
    pub off_by: u32,
    /// How an `off_by` silences it: `< 0` through its envelope's release,
    /// else a fade of that many seconds (0 cuts).
    pub off_fade_secs: f32,
    /// Its own envelope, seconds (sustain `0..=1`): attack, hold, decay,
    /// sustain, release; `envelope[0] < 0` keeps the pad's.
    pub envelope: [f32; 5],
    /// How many hits of its pad may sound at once once it plays (SFZ
    /// `note_polyphony`; 0: no limit): the oldest fade out, all the layers
    /// one hit started together.
    pub polyphony: u32,
    /// Seconds before a hit starts at all (SFZ `delay`), plus up to
    /// `start_delay_random_secs` more.
    pub start_delay_secs: f32,
    pub start_delay_random_secs: f32,
    /// Seconds of silence its own envelope waits before the Attack (SFZ
    /// `ampeg_delay`), the sample already running; with `envelope`.
    pub envelope_delay_secs: f32,
    /// The same limit counting only hits of this layer, or of every layer
    /// of its `group` on the pad when it has one (SFZ `polyphony`).
    pub region_polyphony: u32,
    /// How its own envelope (`envelope`) curves: 0 SFZ 1's (a linear attack,
    /// decay and release falling linearly in dB); 1 every stage linear,
    /// bent by `envelope_tensions` (attack, decay, release, the envelope
    /// crate's tension, an SFZ shape mapped onto it).
    pub envelope_shaped: u32,
    pub envelope_tensions: [f32; 3],
    /// Its filters and EQ bands, in that order on its sound; none of either
    /// runs no filter code at all.
    pub filters: [ClapDrumkitFilter; 2],
    pub eq: [ClapDrumkitEq; 3],
}

impl Default for ClapDrumkitLayer {
    /// A whole sample on every hit at the note's velocity: what
    /// `load_pad` loads.
    fn default() -> Self {
        Self {
            path: std::ptr::null(),
            path_len: 0,
            lovel: 0,
            hivel: 127,
            trigger_release: 0,
            cc_count: 0,
            cc: [ClapDrumkitCcRange::default(); CLAP_DRUMKIT_LAYER_CC_RANGES],
            seq_length: 1,
            seq_position: 1,
            lorand: 0.0,
            hirand: 1.0,
            gain_db: 0.0,
            pan: 0.0,
            width: 1.0,
            tune_cents: 0.0,
            velocity_gain: [-1.0; 128],
            offset: 0,
            offset_random: 0,
            end: u32::MAX,
            group: 0,
            off_by: 0,
            off_fade_secs: 0.0,
            envelope: [-1.0, 0.0, 0.0, 1.0, 0.0],
            polyphony: 0,
            start_delay_secs: 0.0,
            start_delay_random_secs: 0.0,
            envelope_delay_secs: 0.0,
            region_polyphony: 0,
            envelope_shaped: 0,
            envelope_tensions: [0.0; 3],
            filters: [ClapDrumkitFilter::default(); 2],
            eq: [ClapDrumkitEq::default(); 3],
        }
    }
}

// com.slimphonic.state-paths: a custom host extension (LV2's
// `state:mapPath` for CLAP) a plugin whose `clap.state` names files calls
// from inside its state save and load, so a project save can copy the files
// into the project and the state can name them relative to it.

pub const CLAP_EXT_STATE_PATHS: &[u8] = b"com.slimphonic.state-paths\0";

#[repr(C)]
pub struct ClapHostStatePaths {
    /// From inside `clap.state` `save`: the path to store for the file at
    /// `path` (UTF-8, `path_len` bytes). Copies up to `capacity` bytes of it
    /// (UTF-8) into `out` and returns its full length (call again with a
    /// buffer that large if it did not fit), or 0 to store `path` as it is.
    /// Main thread only.
    pub abstract_path: unsafe extern "C" fn(*const ClapHost, *const u8, u32, *mut u8, u32) -> u32,
    /// From inside `clap.state` `load`: the file a stored path names, in the
    /// same way; 0 to use the stored path as it is. Main thread only.
    pub absolute_path: unsafe extern "C" fn(*const ClapHost, *const u8, u32, *mut u8, u32) -> u32,
}

// com.slimphonic.swing: a custom host extension giving a bundled note effect
// the song's swing, so the steps it plays swing as the song's clips do
// (`crates/swing` warps them). Offered only by the app's own process; a
// plugin in a sandbox child, or in another host, finds it absent and plays
// straight.

pub const CLAP_EXT_SWING: &[u8] = b"com.slimphonic.swing\0";

/// The song's swing, as `crates/swing`'s `Swing` holds it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClapSwing {
    /// Where a pair's second sixteenth starts, in percent of the pair:
    /// 50 (straight) to 75.
    pub amount: f32,
    /// How much later (positive) or earlier that sixteenth plays besides,
    /// in milliseconds.
    pub feel_ms: f32,
}

impl ClapSwing {
    pub const STRAIGHT: Self = Self {
        amount: 50.0,
        feel_ms: 0.0,
    };
}

#[repr(C)]
pub struct ClapHostSwing {
    /// Writes the song's current swing into `*out` and returns `true`;
    /// `false` (leaving `*out` alone) when the host has none to give.
    /// `[thread-safe]` and real-time safe (two atomic loads): a plugin may
    /// call it from `process` every block.
    pub get: unsafe extern "C" fn(*const ClapHost, *mut ClapSwing) -> bool,
}

// clap.gui (embedding a third-party plugin's native GUI; see
// `src/embedded_gui.rs`). Layout verified against Vital's CLAP build via
// `tools/clap_gui_probe`. Host-side only.

pub const CLAP_EXT_GUI: &[u8] = b"clap.gui\0";
pub const CLAP_WINDOW_API_X11: &[u8] = b"x11\0";
pub const CLAP_WINDOW_API_WIN32: &[u8] = b"win32\0";
pub const CLAP_WINDOW_API_COCOA: &[u8] = b"cocoa\0";

#[repr(C)]
pub struct ClapWindow {
    pub api: *const c_char,
    // The union's widest member is 8 bytes on every 64-bit platform (an X11
    // window id, an HWND or an NSView pointer), so a raw u64 is bit-compatible.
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

// clap.timer-support (a plugin's GUI toolkit needs a periodic main-thread
// callback). Host-side only.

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

// clap.posix-fd-support (`ext/posix-fd-support.h`): a plugin hooks its
// fds (a GUI toolkit's X11 connection, async I/O) into the host's reactor.
// Every call `[main-thread]`; `on_fd` is level-triggered.

pub const CLAP_EXT_POSIX_FD_SUPPORT: &[u8] = b"clap.posix-fd-support\0";

/// `clap_posix_fd_flags_t` bits: interest (`register_fd`/`modify_fd`) and
/// what happened (`on_fd`).
pub const CLAP_POSIX_FD_READ: u32 = 1 << 0;
pub const CLAP_POSIX_FD_WRITE: u32 = 1 << 1;
pub const CLAP_POSIX_FD_ERROR: u32 = 1 << 2;

#[repr(C)]
pub struct ClapPluginPosixFdSupport {
    pub on_fd: unsafe extern "C" fn(*const ClapPlugin, i32, u32),
}

#[repr(C)]
pub struct ClapHostPosixFdSupport {
    pub register_fd: unsafe extern "C" fn(*const ClapHost, i32, u32) -> bool,
    pub modify_fd: unsafe extern "C" fn(*const ClapHost, i32, u32) -> bool,
    pub unregister_fd: unsafe extern "C" fn(*const ClapHost, i32) -> bool,
}

// clap.thread-check (host-only: the host's answers to a plugin's
// `is_main_thread`/`is_audio_thread`)

#[repr(C)]
pub struct ClapHostThreadCheck {
    pub is_main_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
    pub is_audio_thread: unsafe extern "C" fn(*const ClapHost) -> bool,
}

// clap.latency (host-side half): the companion a plugin's `changed()`
// call needs; both halves are wired up for plugin-delay compensation.

#[repr(C)]
pub struct ClapHostLatency {
    pub changed: unsafe extern "C" fn(*const ClapHost),
}

// clap.scratch-memory (draft in the vendored 1.2.10 headers, `ext/draft/scratch-memory.h`):
// the host lends the plugin a buffer, valid during `process`. Host side only.

pub const CLAP_EXT_SCRATCH_MEMORY: &[u8] = b"clap.scratch-memory/1\0";

#[repr(C)]
pub struct ClapHostScratchMemory {
    /// `[main-thread & being-activated]`; `max_concurrency_hint` 0 is unspecified.
    pub reserve: unsafe extern "C" fn(
        *const ClapHost,
        scratch_size_bytes: u32,
        max_concurrency_hint: u32,
    ) -> bool,
    /// `[audio-thread]`: null if nothing was reserved.
    pub access: unsafe extern "C" fn(*const ClapHost) -> *mut c_void,
}

// clap.tail: how long a plugin keeps producing sound after silence
// (`>= INT32_MAX` is infinite). Queried like `clap.latency`.

pub const CLAP_EXT_TAIL: &[u8] = b"clap.tail\0";
/// Any tail `>=` this is infinite per the spec (`INT32_MAX`, though the
/// field is `uint32_t`).
pub const CLAP_TAIL_INFINITE: u32 = i32::MAX as u32;

#[repr(C)]
pub struct ClapPluginTail {
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

#[repr(C)]
pub struct ClapHostTail {
    pub changed: unsafe extern "C" fn(*const ClapHost),
}

// clap.render: whether the host renders offline (no real-time pressure), so
// a plugin may use its more expensive, higher-quality algorithms.

pub const CLAP_EXT_RENDER: &[u8] = b"clap.render\0";
pub const CLAP_RENDER_REALTIME: i32 = 0;
pub const CLAP_RENDER_OFFLINE: i32 = 1;

#[repr(C)]
pub struct ClapPluginRender {
    /// `[main-thread]`: the plugin can only run in real time (a proxy for
    /// hardware).
    pub has_hard_realtime_requirement: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    /// `[main-thread]`: `false` if the mode could not be applied.
    pub set: unsafe extern "C" fn(*const ClapPlugin, i32) -> bool,
}

// clap.note-ports (host-side half), queried so note events go to a real
// port index with a dialect the plugin declared, not an assumed port 0.

pub const CLAP_NOTE_PORTS_RESCAN_ALL: u32 = 1 << 0;
pub const CLAP_NOTE_PORTS_RESCAN_NAMES: u32 = 1 << 1;

#[repr(C)]
pub struct ClapHostNotePorts {
    pub supported_dialects: unsafe extern "C" fn(*const ClapHost) -> u32,
    pub rescan: unsafe extern "C" fn(*const ClapHost, u32),
}

// clap.thread-pool: lets a plugin fan per-block work across worker
// threads via `request_exec(num_tasks)`, blocking until every
// `exec(task_index)` has run. `src/thread_pool.rs` owns the workers.

pub const CLAP_EXT_THREAD_POOL: &[u8] = b"clap.thread-pool\0";

#[repr(C)]
pub struct ClapPluginThreadPool {
    pub exec: unsafe extern "C" fn(*const ClapPlugin, u32),
}

#[repr(C)]
pub struct ClapHostThreadPool {
    pub request_exec: unsafe extern "C" fn(*const ClapHost, u32) -> bool,
}

// clap.context-menu: the host asks a plugin to describe and perform its
// own context-menu items for a target. Plugin-side only; the opposite
// direction (`clap_host_context_menu`) is deliberately not implemented.

pub const CLAP_EXT_CONTEXT_MENU: &[u8] = b"clap.context-menu/1\0";
/// "The latest draft is 100% compatible" (`context-menu.h`).
pub const CLAP_EXT_CONTEXT_MENU_COMPAT: &[u8] = b"clap.context-menu.draft/0\0";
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

/// `ctx` is opaque to the plugin and passed straight back into
/// `add_item`/`supports`, so the host's collector rides along in it.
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

// clap.preset-load + clap.state-context: load a preset by location (a
// plain file path here), and let `clap.state` distinguish project from
// preset saves.

pub const CLAP_EXT_PRESET_LOAD: &[u8] = b"clap.preset-load/2\0";
/// "The latest draft is 100% compatible" (`preset-load.h`).
pub const CLAP_EXT_PRESET_LOAD_COMPAT: &[u8] = b"clap.preset-load.draft/2\0";
/// A plain path on disk, the only location kind this host uses;
/// `PLUGIN` (an index into bundled presets) is never constructed.
pub const CLAP_PRESET_DISCOVERY_LOCATION_FILE: u32 = 0;

pub const CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN: u32 = 1;

pub const CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT: u32 = 1 << 0;
pub const CLAP_PRESET_DISCOVERY_IS_USER_CONTENT: u32 = 1 << 1;
pub const CLAP_PRESET_DISCOVERY_IS_DEMO_CONTENT: u32 = 1 << 2;
pub const CLAP_PRESET_DISCOVERY_IS_FAVORITE: u32 = 1 << 3;

// `factory/preset-discovery.h` + `universal-plugin-id.h`. The plugin's side
// (the factory and the provider) holds `Option` function pointers: a plugin
// is foreign code, and a null one must read as "absent", not as undefined
// behaviour.

pub const CLAP_PRESET_DISCOVERY_FACTORY_ID: &[u8] = b"clap.preset-discovery-factory/2\0";
/// "The latest draft is 100% compatible" (`preset-discovery.h`).
pub const CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT: &[u8] =
    b"clap.preset-discovery-factory/draft-2\0";

/// `clap_timestamp`: seconds since the Unix epoch, 0 = unknown.
pub type ClapTimestamp = u64;

#[repr(C)]
pub struct ClapUniversalPluginId {
    /// The plugin ABI name, lowercase: "clap", "vst3" ...
    pub abi: *const c_char,
    pub id: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryMetadataReceiver {
    pub receiver_data: *mut c_void,
    pub on_error:
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, i32, *const c_char),
    pub begin_preset: unsafe extern "C" fn(
        *const ClapPresetDiscoveryMetadataReceiver,
        *const c_char,
        *const c_char,
    ) -> bool,
    pub add_plugin_id: unsafe extern "C" fn(
        *const ClapPresetDiscoveryMetadataReceiver,
        *const ClapUniversalPluginId,
    ),
    pub set_soundpack_id:
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char),
    pub set_flags: unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, u32),
    pub add_creator:
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char),
    pub set_description:
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char),
    pub set_timestamps: unsafe extern "C" fn(
        *const ClapPresetDiscoveryMetadataReceiver,
        ClapTimestamp,
        ClapTimestamp,
    ),
    pub add_feature:
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char),
    pub add_extra_info: unsafe extern "C" fn(
        *const ClapPresetDiscoveryMetadataReceiver,
        *const c_char,
        *const c_char,
    ),
}

#[repr(C)]
pub struct ClapPresetDiscoveryFiletype {
    pub name: *const c_char,
    /// Optional.
    pub description: *const c_char,
    /// Without the dot; empty means every file.
    pub file_extension: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryLocation {
    pub flags: u32,
    pub name: *const c_char,
    pub kind: u32,
    pub location: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoverySoundpack {
    pub flags: u32,
    pub id: *const c_char,
    pub name: *const c_char,
    pub description: *const c_char,
    pub homepage_url: *const c_char,
    pub vendor: *const c_char,
    pub image_path: *const c_char,
    pub release_timestamp: ClapTimestamp,
}

#[repr(C)]
pub struct ClapPresetDiscoveryProviderDescriptor {
    pub clap_version: ClapVersion,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryProvider {
    pub desc: *const ClapPresetDiscoveryProviderDescriptor,
    pub provider_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryProvider) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryProvider)>,
    pub get_metadata: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryProvider,
            u32,
            *const c_char,
            *const ClapPresetDiscoveryMetadataReceiver,
        ) -> bool,
    >,
    pub get_extension: Option<
        unsafe extern "C" fn(*const ClapPresetDiscoveryProvider, *const c_char) -> *const c_void,
    >,
}

#[repr(C)]
pub struct ClapPresetDiscoveryIndexer {
    pub clap_version: ClapVersion,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub indexer_data: *mut c_void,
    pub declare_filetype: unsafe extern "C" fn(
        *const ClapPresetDiscoveryIndexer,
        *const ClapPresetDiscoveryFiletype,
    ) -> bool,
    pub declare_location: unsafe extern "C" fn(
        *const ClapPresetDiscoveryIndexer,
        *const ClapPresetDiscoveryLocation,
    ) -> bool,
    pub declare_soundpack: unsafe extern "C" fn(
        *const ClapPresetDiscoveryIndexer,
        *const ClapPresetDiscoverySoundpack,
    ) -> bool,
    pub get_extension:
        unsafe extern "C" fn(*const ClapPresetDiscoveryIndexer, *const c_char) -> *const c_void,
}

#[repr(C)]
pub struct ClapPresetDiscoveryFactory {
    pub count: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryFactory) -> u32>,
    pub get_descriptor: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryFactory,
            u32,
        ) -> *const ClapPresetDiscoveryProviderDescriptor,
    >,
    pub create: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryFactory,
            *const ClapPresetDiscoveryIndexer,
            *const c_char,
        ) -> *const ClapPresetDiscoveryProvider,
    >,
}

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
pub const CLAP_STATE_CONTEXT_FOR_DUPLICATE: u32 = 2;
pub const CLAP_STATE_CONTEXT_FOR_PROJECT: u32 = 3;

#[repr(C)]
pub struct ClapPluginStateContext {
    pub save: unsafe extern "C" fn(*const ClapPlugin, *const ClapOStream, u32) -> bool,
    pub load: unsafe extern "C" fn(*const ClapPlugin, *const ClapIStream, u32) -> bool,
}

// clap.undo (draft `/4`, ABI may shift upstream): a plugin's internal
// edits join the host's undo history, so one Ctrl+Z covers both.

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

// clap.note-name: a plugin labels specific keys ("Kick", "Snare").
// `port`/`key`/`channel` are each independently `-1` for "every".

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

// clap.log (host side): a plugin logs through the host. `[thread-safe]`,
// and plugins call it from `process()`.

pub const CLAP_EXT_LOG: &[u8] = b"clap.log\0";
pub const CLAP_LOG_DEBUG: i32 = 0;
pub const CLAP_LOG_INFO: i32 = 1;
pub const CLAP_LOG_WARNING: i32 = 2;
pub const CLAP_LOG_ERROR: i32 = 3;
pub const CLAP_LOG_FATAL: i32 = 4;
pub const CLAP_LOG_HOST_MISBEHAVING: i32 = 5;
pub const CLAP_LOG_PLUGIN_MISBEHAVING: i32 = 6;

#[repr(C)]
pub struct ClapHostLog {
    pub log: unsafe extern "C" fn(*const ClapHost, i32, *const c_char),
}

// clap.track-info (`ext/track-info.h`, `color.h`): the plugin asks which
// track it is on (`get`, `[main-thread]`); the host calls the plugin's
// `changed` (`[main-thread]`) when that changes. The draft id is still
// answered by some plugins built against older headers.

pub const CLAP_EXT_TRACK_INFO: &[u8] = b"clap.track-info/1\0";
pub const CLAP_EXT_TRACK_INFO_COMPAT: &[u8] = b"clap.track-info.draft/1\0";
pub const CLAP_TRACK_INFO_HAS_TRACK_NAME: u64 = 1 << 0;
pub const CLAP_TRACK_INFO_HAS_TRACK_COLOR: u64 = 1 << 1;
pub const CLAP_TRACK_INFO_HAS_AUDIO_CHANNEL: u64 = 1 << 2;
pub const CLAP_TRACK_INFO_IS_FOR_RETURN_TRACK: u64 = 1 << 3;
pub const CLAP_TRACK_INFO_IS_FOR_BUS: u64 = 1 << 4;
pub const CLAP_TRACK_INFO_IS_FOR_MASTER: u64 = 1 << 5;
/// `CLAP_NAME_SIZE` (`string-sizes.h`).
pub const CLAP_NAME_SIZE: usize = 256;
/// `CLAP_PORT_STEREO` (`ext/audio-ports.h`).
pub const CLAP_PORT_STEREO: &[u8] = b"stereo\0";

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClapColor {
    pub alpha: u8,
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

#[repr(C)]
pub struct ClapTrackInfo {
    pub flags: u64,
    pub name: [c_char; CLAP_NAME_SIZE],
    pub color: ClapColor,
    pub audio_channel_count: i32,
    pub audio_port_type: *const c_char,
}

#[repr(C)]
pub struct ClapPluginTrackInfo {
    pub changed: unsafe extern "C" fn(*const ClapPlugin),
}

#[repr(C)]
pub struct ClapHostTrackInfo {
    pub get: unsafe extern "C" fn(*const ClapHost, *mut ClapTrackInfo) -> bool,
}

// clap.param-indication (`ext/param-indication.h`): the host tells the
// plugin which params it automates (and which a controller is mapped to)
// so the plugin's own GUI can mark them. Both calls `[main-thread]`;
// indications are off by default and never saved by the plugin.

pub const CLAP_EXT_PARAM_INDICATION: &[u8] = b"clap.param-indication/4\0";
pub const CLAP_EXT_PARAM_INDICATION_COMPAT: &[u8] = b"clap.param-indication.draft/4\0";
pub const CLAP_PARAM_INDICATION_AUTOMATION_NONE: u32 = 0;
pub const CLAP_PARAM_INDICATION_AUTOMATION_PRESENT: u32 = 1;
pub const CLAP_PARAM_INDICATION_AUTOMATION_PLAYING: u32 = 2;
pub const CLAP_PARAM_INDICATION_AUTOMATION_RECORDING: u32 = 3;
pub const CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING: u32 = 4;

#[repr(C)]
pub struct ClapPluginParamIndication {
    /// `(plugin, param_id, has_mapping, color, label, description)`; the
    /// three pointers may each be null.
    pub set_mapping: unsafe extern "C" fn(
        *const ClapPlugin,
        u32,
        bool,
        *const ClapColor,
        *const c_char,
        *const c_char,
    ),
    /// `(plugin, param_id, automation_state, color)`; `color` may be null.
    pub set_automation: unsafe extern "C" fn(*const ClapPlugin, u32, u32, *const ClapColor),
}

// clap.mini-curve-display (draft, `ext/draft/mini-curve-display.h`): a
// small curve the host draws for the plugin (an EQ's response in the
// effect slot). The host owns the value buffers and picks the axis ranges
// per kind (`get_hints`); the plugin fills `uint16` values, 1 at the
// bottom to 65534 at the top, 0 and 65535 not drawn. Only `/3`: earlier
// draft versions differ.

pub const CLAP_EXT_MINI_CURVE_DISPLAY: &[u8] = b"clap.mini-curve-display/3\0";

/// `clap_mini_curve_display_curve_kind`.
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED: i32 = 0;
/// dB over Hz (logarithmic): an EQ's total response.
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE: i32 = 1;
/// Radians over Hz (logarithmic).
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE: i32 = 2;
/// dB over dB: a compressor's or a distortion's transfer curve.
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE: i32 = 3;
/// dB over the last `x_max` seconds (`x_min` always 0).
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION: i32 = 4;
/// Anything over the last `x_max` seconds; y is the plugin's.
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES: i32 = 5;

/// `clap_mini_curve_display_change_flags`.
pub const CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED: u32 = 1 << 0;
pub const CLAP_MINI_CURVE_DISPLAY_AXIS_NAME_CHANGED: u32 = 1 << 1;

/// `clap_mini_curve_display_curve_hints`: the axis ranges the host wants.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClapMiniCurveDisplayCurveHints {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
}

/// `clap_mini_curve_display_curve_data`: one host-allocated buffer of
/// `values_count` values for the plugin to fill.
#[repr(C)]
pub struct ClapMiniCurveDisplayCurveData {
    pub curve_kind: i32,
    pub values: *mut u16,
    pub values_count: u32,
}

#[repr(C)]
pub struct ClapPluginMiniCurveDisplay {
    pub get_curve_count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    /// `(plugin, curves, curves_size)`: fills up to `curves_size` curves,
    /// returns how many. `[main-thread]`, only while observed.
    pub render:
        unsafe extern "C" fn(*const ClapPlugin, *mut ClapMiniCurveDisplayCurveData, u32) -> u32,
    pub set_observed: unsafe extern "C" fn(*const ClapPlugin, bool),
    /// `(plugin, curve_index, x_name, y_name, name_capacity)`.
    pub get_axis_name:
        unsafe extern "C" fn(*const ClapPlugin, u32, *mut c_char, *mut c_char, u32) -> bool,
}

#[repr(C)]
pub struct ClapHostMiniCurveDisplay {
    /// `(host, kind, hints)`: fills `hints`, `false` for a kind the host
    /// has no ranges for. `[main-thread]`.
    pub get_hints:
        unsafe extern "C" fn(*const ClapHost, u32, *mut ClapMiniCurveDisplayCurveHints) -> bool,
    pub set_dynamic: unsafe extern "C" fn(*const ClapHost, bool),
    /// `(host, CLAP_MINI_CURVE_DISPLAY_*_CHANGED flags)`.
    pub changed: unsafe extern "C" fn(*const ClapHost, u32),
}

// A tiny lock-free f32 cell (GUI writes, audio reads). Deliberately a
// separate type from the host's `src/atomic_value.rs::AtomicF32`, which
// is not part of the wire format.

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

// Panic containment for the bundled plugins. Plain Rust, not wire format
// (like `AtomicF32` above): it lives here because this is the one crate
// every bundled plugin already depends on. An unwind out of an
// `extern "C"` function aborts the whole host process, so every entry
// point of every bundled plugin runs inside one of these.

/// Runs `f`, returning `fallback` instead if it panics.
pub fn ffi_guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// A bundled plugin's `clap_plugin`, with a flag the process guard sets
/// after a panic. `plugin` comes first, so the pointer the host holds is
/// a pointer to it.
#[repr(C)]
pub struct GuardedPlugin {
    pub plugin: ClapPlugin,
    poisoned: std::sync::atomic::AtomicBool,
}

/// Boxes `plugin` for the host (`factory.create_plugin`'s return value).
pub fn into_guarded_plugin(plugin: ClapPlugin) -> *const ClapPlugin {
    let boxed = Box::new(GuardedPlugin {
        plugin,
        poisoned: std::sync::atomic::AtomicBool::new(false),
    });
    Box::into_raw(boxed) as *const ClapPlugin
}

/// Frees what `into_guarded_plugin` returned (`destroy`'s last step).
///
/// # Safety
/// `plugin` must come from `into_guarded_plugin` and not be used again.
pub unsafe fn drop_guarded_plugin(plugin: *const ClapPlugin) {
    drop(Box::from_raw(plugin as *mut GuardedPlugin));
}

/// `process` inside the guard. After a panic the instance is poisoned
/// (its state may be inconsistent): from then on every block outputs
/// silence and returns `CLAP_PROCESS_ERROR` without running `f`.
///
/// # Safety
/// `plugin` must come from `into_guarded_plugin`; `process` must be the
/// host's valid `clap_process`.
pub unsafe fn guarded_process(
    plugin: *const ClapPlugin,
    process: *const ClapProcess,
    f: impl FnOnce() -> i32,
) -> i32 {
    let guarded = &*(plugin as *const GuardedPlugin);
    if !guarded.poisoned.load(std::sync::atomic::Ordering::Acquire) {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            Ok(status) => return status,
            Err(_) => guarded
                .poisoned
                .store(true, std::sync::atomic::Ordering::Release),
        }
    }
    silence_outputs(process);
    CLAP_PROCESS_ERROR
}

/// Zeroes every output channel of `process`.
unsafe fn silence_outputs(process: *const ClapProcess) {
    if process.is_null() {
        return;
    }
    let process = &*process;
    let frames = process.frames_count as usize;
    if process.audio_outputs.is_null() {
        return;
    }
    for port in 0..process.audio_outputs_count as usize {
        let buffer = &*process.audio_outputs.add(port);
        if buffer.data32.is_null() {
            continue;
        }
        for channel in 0..buffer.channel_count as usize {
            let data = *buffer.data32.add(channel);
            if !data.is_null() {
                std::slice::from_raw_parts_mut(data, frames).fill(0.0);
            }
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn ffi_guard_returns_the_fallback_on_a_panic() {
        assert_eq!(ffi_guard(7, || 3), 3);
        assert_eq!(ffi_guard(7, || -> i32 { panic!("inside a plugin") }), 7);
    }
}

/// Sizes and offsets of the host-extension structs, checked against the
/// C layout of the headers on 64-bit Linux (8-byte pointers, `uint64_t`
/// 8-aligned).
#[cfg(test)]
mod layout_tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn log_matches_the_header() {
        assert_eq!(size_of::<ClapHostLog>(), 8);
        assert_eq!(CLAP_EXT_LOG, b"clap.log\0");
        assert_eq!(
            [
                CLAP_LOG_DEBUG,
                CLAP_LOG_INFO,
                CLAP_LOG_WARNING,
                CLAP_LOG_ERROR,
                CLAP_LOG_FATAL,
                CLAP_LOG_HOST_MISBEHAVING,
                CLAP_LOG_PLUGIN_MISBEHAVING,
            ],
            [0, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn mini_curve_display_matches_the_header() {
        use std::mem::offset_of;
        assert_eq!(CLAP_EXT_MINI_CURVE_DISPLAY, b"clap.mini-curve-display/3\0");
        assert_eq!(
            [
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED,
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE,
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE,
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION,
                CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES,
            ],
            [0, 1, 2, 3, 4, 5]
        );
        assert_eq!(
            [
                CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED,
                CLAP_MINI_CURVE_DISPLAY_AXIS_NAME_CHANGED
            ],
            [1, 2]
        );
        assert_eq!(size_of::<ClapMiniCurveDisplayCurveHints>(), 32);
        assert_eq!(size_of::<ClapMiniCurveDisplayCurveData>(), 24);
        assert_eq!(offset_of!(ClapMiniCurveDisplayCurveData, values), 8);
        assert_eq!(offset_of!(ClapMiniCurveDisplayCurveData, values_count), 16);
        assert_eq!(size_of::<ClapPluginMiniCurveDisplay>(), 32);
        assert_eq!(size_of::<ClapHostMiniCurveDisplay>(), 24);
    }

    #[test]
    fn posix_fd_support_matches_the_header() {
        assert_eq!(CLAP_EXT_POSIX_FD_SUPPORT, b"clap.posix-fd-support\0");
        assert_eq!(
            [CLAP_POSIX_FD_READ, CLAP_POSIX_FD_WRITE, CLAP_POSIX_FD_ERROR],
            [1, 2, 4]
        );
        assert_eq!(size_of::<ClapPluginPosixFdSupport>(), 8);
        assert_eq!(size_of::<ClapHostPosixFdSupport>(), 24);
    }

    #[test]
    fn the_zuiver_readout_has_a_pinned_layout() {
        assert_eq!(
            CLAP_EXT_ZUIVER_READOUTS,
            b"com.slimphonic.zuiver.readouts\0"
        );
        use std::mem::offset_of;
        assert_eq!(size_of::<ClapZuiverReadouts>(), 36);
        assert_eq!(offset_of!(ClapZuiverReadouts, heard_hz), 16);
        assert_eq!(offset_of!(ClapZuiverReadouts, output_hz), 20);
        assert_eq!(offset_of!(ClapZuiverReadouts, lingering), 24);
        assert_eq!(ClapZuiverReadouts::for_get().size, 36);
        assert_eq!(size_of::<ClapPluginZuiverReadouts>(), size_of::<usize>());
    }

    #[test]
    fn preset_discovery_matches_the_header() {
        use std::mem::{align_of, offset_of};
        assert_eq!(
            CLAP_PRESET_DISCOVERY_FACTORY_ID,
            b"clap.preset-discovery-factory/2\0"
        );
        assert_eq!(
            CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT,
            b"clap.preset-discovery-factory/draft-2\0"
        );
        assert_eq!(
            [
                CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN
            ],
            [0, 1]
        );
        assert_eq!(
            [
                CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
                CLAP_PRESET_DISCOVERY_IS_USER_CONTENT,
                CLAP_PRESET_DISCOVERY_IS_DEMO_CONTENT,
                CLAP_PRESET_DISCOVERY_IS_FAVORITE,
            ],
            [1, 2, 4, 8]
        );
        assert_eq!(size_of::<ClapTimestamp>(), 8);

        assert_eq!(size_of::<ClapUniversalPluginId>(), 16);
        assert_eq!(offset_of!(ClapUniversalPluginId, id), 8);

        // receiver_data, then ten function pointers.
        assert_eq!(size_of::<ClapPresetDiscoveryMetadataReceiver>(), 8 * 11);
        assert_eq!(offset_of!(ClapPresetDiscoveryMetadataReceiver, on_error), 8);
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, begin_preset),
            16
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, add_plugin_id),
            24
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, set_soundpack_id),
            32
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, set_flags),
            40
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, add_creator),
            48
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, set_description),
            56
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, set_timestamps),
            64
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, add_feature),
            72
        );
        assert_eq!(
            offset_of!(ClapPresetDiscoveryMetadataReceiver, add_extra_info),
            80
        );

        assert_eq!(size_of::<ClapPresetDiscoveryFiletype>(), 24);
        assert_eq!(offset_of!(ClapPresetDiscoveryFiletype, description), 8);
        assert_eq!(offset_of!(ClapPresetDiscoveryFiletype, file_extension), 16);

        assert_eq!(size_of::<ClapPresetDiscoveryLocation>(), 32);
        assert_eq!(offset_of!(ClapPresetDiscoveryLocation, name), 8);
        assert_eq!(offset_of!(ClapPresetDiscoveryLocation, kind), 16);
        assert_eq!(offset_of!(ClapPresetDiscoveryLocation, location), 24);

        assert_eq!(size_of::<ClapPresetDiscoverySoundpack>(), 64);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, id), 8);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, name), 16);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, description), 24);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, homepage_url), 32);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, vendor), 40);
        assert_eq!(offset_of!(ClapPresetDiscoverySoundpack, image_path), 48);
        assert_eq!(
            offset_of!(ClapPresetDiscoverySoundpack, release_timestamp),
            56
        );

        assert_eq!(size_of::<ClapPresetDiscoveryProviderDescriptor>(), 40);
        assert_eq!(offset_of!(ClapPresetDiscoveryProviderDescriptor, id), 16);
        assert_eq!(offset_of!(ClapPresetDiscoveryProviderDescriptor, name), 24);
        assert_eq!(
            offset_of!(ClapPresetDiscoveryProviderDescriptor, vendor),
            32
        );

        assert_eq!(size_of::<ClapPresetDiscoveryProvider>(), 48);
        assert_eq!(offset_of!(ClapPresetDiscoveryProvider, provider_data), 8);
        assert_eq!(offset_of!(ClapPresetDiscoveryProvider, init), 16);
        assert_eq!(offset_of!(ClapPresetDiscoveryProvider, destroy), 24);
        assert_eq!(offset_of!(ClapPresetDiscoveryProvider, get_metadata), 32);
        assert_eq!(offset_of!(ClapPresetDiscoveryProvider, get_extension), 40);

        assert_eq!(size_of::<ClapPresetDiscoveryIndexer>(), 88);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, name), 16);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, vendor), 24);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, url), 32);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, version), 40);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, indexer_data), 48);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, declare_filetype), 56);
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, declare_location), 64);
        assert_eq!(
            offset_of!(ClapPresetDiscoveryIndexer, declare_soundpack),
            72
        );
        assert_eq!(offset_of!(ClapPresetDiscoveryIndexer, get_extension), 80);
        assert_eq!(size_of::<ClapPresetDiscoveryFactory>(), 24);
        assert_eq!(offset_of!(ClapPresetDiscoveryFactory, get_descriptor), 8);
        assert_eq!(offset_of!(ClapPresetDiscoveryFactory, create), 16);
        // A null function pointer from a plugin is representable.
        assert_eq!(size_of::<Option<unsafe extern "C" fn()>>(), 8);
        assert_eq!(align_of::<ClapPresetDiscoveryIndexer>(), 8);
    }

    #[test]
    fn track_info_matches_the_header() {
        use std::mem::{align_of, offset_of};
        assert_eq!(size_of::<ClapColor>(), 4);
        assert_eq!(offset_of!(ClapColor, alpha), 0);
        assert_eq!(offset_of!(ClapColor, red), 1);
        assert_eq!(offset_of!(ClapColor, green), 2);
        assert_eq!(offset_of!(ClapColor, blue), 3);
        assert_eq!(offset_of!(ClapTrackInfo, flags), 0);
        assert_eq!(offset_of!(ClapTrackInfo, name), 8);
        assert_eq!(offset_of!(ClapTrackInfo, color), 8 + 256);
        assert_eq!(offset_of!(ClapTrackInfo, audio_channel_count), 268);
        assert_eq!(offset_of!(ClapTrackInfo, audio_port_type), 272);
        assert_eq!(size_of::<ClapTrackInfo>(), 280);
        assert_eq!(align_of::<ClapTrackInfo>(), 8);
        assert_eq!(size_of::<ClapPluginTrackInfo>(), 8);
        assert_eq!(size_of::<ClapHostTrackInfo>(), 8);
        let flags = [
            CLAP_TRACK_INFO_HAS_TRACK_NAME,
            CLAP_TRACK_INFO_HAS_TRACK_COLOR,
            CLAP_TRACK_INFO_HAS_AUDIO_CHANNEL,
            CLAP_TRACK_INFO_IS_FOR_RETURN_TRACK,
            CLAP_TRACK_INFO_IS_FOR_BUS,
            CLAP_TRACK_INFO_IS_FOR_MASTER,
        ];
        assert_eq!(flags, [1, 2, 4, 8, 16, 32]);
        assert_eq!(CLAP_EXT_TRACK_INFO, b"clap.track-info/1\0");
        assert_eq!(CLAP_EXT_TRACK_INFO_COMPAT, b"clap.track-info.draft/1\0");
    }

    #[test]
    fn params_and_gesture_events_match_the_headers() {
        use std::mem::offset_of;
        let flags: Vec<u32> = (0..=16).map(|b| 1u32 << b).collect();
        assert_eq!(
            [
                CLAP_PARAM_IS_STEPPED,
                CLAP_PARAM_IS_PERIODIC,
                CLAP_PARAM_IS_HIDDEN,
                CLAP_PARAM_IS_READONLY,
                CLAP_PARAM_IS_BYPASS,
                CLAP_PARAM_IS_AUTOMATABLE,
                CLAP_PARAM_IS_AUTOMATABLE_PER_NOTE_ID,
                CLAP_PARAM_IS_AUTOMATABLE_PER_KEY,
                CLAP_PARAM_IS_AUTOMATABLE_PER_CHANNEL,
                CLAP_PARAM_IS_AUTOMATABLE_PER_PORT,
                CLAP_PARAM_IS_MODULATABLE,
                CLAP_PARAM_IS_MODULATABLE_PER_NOTE_ID,
                CLAP_PARAM_IS_MODULATABLE_PER_KEY,
                CLAP_PARAM_IS_MODULATABLE_PER_CHANNEL,
                CLAP_PARAM_IS_MODULATABLE_PER_PORT,
                CLAP_PARAM_REQUIRES_PROCESS,
                CLAP_PARAM_IS_ENUM,
            ],
            flags.as_slice()
        );
        assert_eq!(
            [
                CLAP_PARAM_RESCAN_VALUES,
                CLAP_PARAM_RESCAN_TEXT,
                CLAP_PARAM_RESCAN_INFO,
                CLAP_PARAM_RESCAN_ALL
            ],
            [1, 2, 4, 8]
        );
        assert_eq!(
            [
                CLAP_PARAM_CLEAR_ALL,
                CLAP_PARAM_CLEAR_AUTOMATIONS,
                CLAP_PARAM_CLEAR_MODULATIONS
            ],
            [1, 2, 4]
        );
        assert_eq!(offset_of!(ClapHostParams, rescan), 0);
        assert_eq!(offset_of!(ClapHostParams, clear), 8);
        assert_eq!(offset_of!(ClapHostParams, request_flush), 16);
        assert_eq!(size_of::<ClapHostParams>(), 24);
        assert_eq!(offset_of!(ClapSwing, feel_ms), 4);
        assert_eq!(size_of::<ClapSwing>(), 8);
        assert_eq!(size_of::<ClapHostSwing>(), 8);
        assert_eq!(
            [
                CLAP_EVENT_PARAM_VALUE,
                CLAP_EVENT_PARAM_MOD,
                CLAP_EVENT_PARAM_GESTURE_BEGIN,
                CLAP_EVENT_PARAM_GESTURE_END
            ],
            [5, 6, 7, 8]
        );
        assert_eq!([CLAP_EVENT_IS_LIVE, CLAP_EVENT_DONT_RECORD], [1, 2]);
        assert_eq!(
            [
                CLAP_EVENT_NOTE_EXPRESSION as i32,
                CLAP_NOTE_EXPRESSION_PAN,
                CLAP_NOTE_EXPRESSION_TUNING,
                CLAP_NOTE_EXPRESSION_BRIGHTNESS,
                CLAP_NOTE_EXPRESSION_PRESSURE
            ],
            [4, 1, 2, 5, 6]
        );
        assert_eq!(offset_of!(ClapEventNoteExpression, expression_id), 16);
        assert_eq!(offset_of!(ClapEventNoteExpression, value), 32);
        assert_eq!(size_of::<ClapEventNoteExpression>(), 40);
        assert_eq!(offset_of!(ClapEventParamGesture, param_id), 16);
        assert_eq!(size_of::<ClapEventParamGesture>(), 20);
    }

    #[test]
    fn voice_info_matches_the_header() {
        use std::mem::offset_of;
        assert_eq!(offset_of!(ClapVoiceInfo, voice_count), 0);
        assert_eq!(offset_of!(ClapVoiceInfo, voice_capacity), 4);
        assert_eq!(offset_of!(ClapVoiceInfo, flags), 8);
        assert_eq!(size_of::<ClapVoiceInfo>(), 16);
        assert_eq!(size_of::<ClapPluginVoiceInfo>(), 8);
        assert_eq!(size_of::<ClapHostVoiceInfo>(), 8);
        assert_eq!(CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES, 1);
        assert_eq!(CLAP_EXT_VOICE_INFO, b"clap.voice-info\0");
        assert_eq!(CLAP_EXT_VOICE_INFO_COMPAT, b"clap.voice-info.draft/0\0");
    }

    #[test]
    fn draft_ids_match_the_headers() {
        assert_eq!(CLAP_EXT_CONTEXT_MENU, b"clap.context-menu/1\0");
        assert_eq!(CLAP_EXT_CONTEXT_MENU_COMPAT, b"clap.context-menu.draft/0\0");
        assert_eq!(CLAP_EXT_PRESET_LOAD, b"clap.preset-load/2\0");
        assert_eq!(CLAP_EXT_PRESET_LOAD_COMPAT, b"clap.preset-load.draft/2\0");
    }

    #[test]
    fn param_indication_matches_the_header() {
        use std::mem::offset_of;
        assert_eq!(offset_of!(ClapPluginParamIndication, set_mapping), 0);
        assert_eq!(offset_of!(ClapPluginParamIndication, set_automation), 8);
        assert_eq!(size_of::<ClapPluginParamIndication>(), 16);
        assert_eq!(
            [
                CLAP_PARAM_INDICATION_AUTOMATION_NONE,
                CLAP_PARAM_INDICATION_AUTOMATION_PRESENT,
                CLAP_PARAM_INDICATION_AUTOMATION_PLAYING,
                CLAP_PARAM_INDICATION_AUTOMATION_RECORDING,
                CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING,
            ],
            [0, 1, 2, 3, 4]
        );
        assert_eq!(CLAP_EXT_PARAM_INDICATION, b"clap.param-indication/4\0");
        assert_eq!(
            CLAP_EXT_PARAM_INDICATION_COMPAT,
            b"clap.param-indication.draft/4\0"
        );
    }
}
