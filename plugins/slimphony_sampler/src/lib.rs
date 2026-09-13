//! Slimphony's own Sampler — a real CLAP plugin (see
//! `plans/G.BetterSampler.md` phase 4), hosted the same way any other
//! bundled instrument is. Authored in Rust rather than C (this plugin
//! used to be a plain C `sampler_clap.c` — see git history) following
//! `plugins/slimphony_parametric_eq`'s own precedent: this plugin's
//! scope (a stateful non-destructive edit stack, sinc interpolation,
//! loop crossfade, a real waveform-editor GUI later) is squarely in
//! "hand-rolled C DSP bugs are expensive" territory. See that plan's own
//! "Implementation vehicle" section.
//!
//! **This phase has no GUI yet** (`plans/G.BetterSampler.md` phase 4's
//! own explicit scope) — every parameter here is reachable through
//! `clap.params`/a host's generic editor, and a sample is loaded either
//! through `clap.state` (a saved project/preset already names a path)
//! or, if none has ever been loaded, this plugin synthesizes a short
//! default sine tone so it's never silent out of the box (the same
//! "ships with a sensible default sound" expectation `plugins/
//! slimphony_triwave` meets by just being a waveform generator with
//! nothing to load in the first place).
//!
//! Hand-rolled `#[repr(C)]` CLAP structs (no `clap-sys`/SDK crate) —
//! transcribed field-for-field from `src/clap_host.rs`'s own, already
//! verified against real hosted plugins, plus two extensions that
//! crate's host side doesn't implement yet (`clap.note-ports`,
//! `clap.voice-info` — see this file's own note on that below), for
//! which the struct layouts come from the CLAP 1.2 spec directly
//! instead.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_sampler.so sampler.clap
//!
//! Real-time safety in `process()`: every parameter is a plain atomic
//! (`AtomicF32`, same pattern `plugins/slimphony_parametric_eq`/
//! `src/params.rs` use), written from whichever thread a host calls
//! `params.flush`/delivers events from and read fresh each block on the
//! audio thread — no locks. Loading a sample file (`state_load`, or the
//! very first `create_plugin` building the default tone) does allocate
//! and run `symphonia`/DSP measurement passes, but both only ever run
//! on the main thread per their own extensions' spec, never inside
//! `process()`.
//!
//! **Host-side note on `clap.note-ports`/`clap.voice-info`**: `src/
//! clap_host.rs` (this app's own CLAP host) doesn't query `clap.
//! note-ports` at all — it hardcodes note port 0 and always sends
//! `CLAP_EVENT_NOTE_ON`/`_OFF`/`_CHOKE` (never reads `NOTE_END`/
//! `voice-info` back), a deliberate simplification justified by "it
//! only ever loads its own [previously two, now three] bundled
//! instruments" (see that file's own doc comment above
//! `ClapInstrument`). This plugin still implements both extensions
//! properly (any fully CLAP-compliant host benefits, and it's what
//! `plans/G.BetterSampler.md` section 6 asks for), but hosting it in
//! Slimphony itself won't exercise that path until the host gains
//! matching support — a follow-up noted in that plan, not done here.

use resampling::{anti_alias_cutoff_hz, band_limited_copy, AdsrParams, InterpolationQuality, VoicePool};
use sample_asset::{LoopMode, LoopSettings, LoopedSampleSource, NormalizeMode, SampleAsset, SampleAssetChannel, SampleEdits};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

// ============================================================
// Raw FFI layout — see this file's own doc comment above for where
// each struct's layout comes from.
// ============================================================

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

unsafe impl Sync for ClapPluginDescriptor {}
unsafe impl Send for ClapPluginDescriptor {}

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
const CLAP_EVENT_NOTE_ON: u16 = 0;
const CLAP_EVENT_NOTE_OFF: u16 = 1;
const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
/// Sent *from* this plugin back to the host once a voice's envelope
/// fully finishes — CLAP's cooperative voice-lifetime model
/// (`plans/G.BetterSampler.md` section 6). `src/clap_host.rs` doesn't
/// read this back yet (see this file's top-of-file doc comment).
const CLAP_EVENT_NOTE_END: u16 = 3;
const CLAP_EVENT_PARAM_VALUE: u16 = 5;

#[repr(C)]
struct ClapEventNote {
    header: ClapEventHeader,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    velocity: f64,
}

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
const CLAP_AUDIO_PORT_IS_MAIN: u32 = 1 << 0;

#[repr(C)]
struct ClapPluginAudioPorts {
    count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapAudioPortInfo) -> bool,
}

/// `clap.note-ports` — see CLAP's `note-ports.h`. `src/clap_host.rs`
/// doesn't query this today (this file's own top-of-file doc comment),
/// but a host that does gets an honest answer: this plugin's own
/// preferred dialect is `CLAP_NOTE_DIALECT_CLAP` (sample-accurate,
/// stable note ids — what `NOTE_END` correlation needs), with plain
/// MIDI supported as a fallback dialect for hosts that only speak that.
#[repr(C)]
struct ClapNotePortInfo {
    id: u32,
    supported_dialects: u32,
    preferred_dialect: u32,
    name: [c_char; 256],
}
const CLAP_NOTE_DIALECT_CLAP: u32 = 1 << 0;
const CLAP_NOTE_DIALECT_MIDI: u32 = 1 << 1;

#[repr(C)]
struct ClapPluginNotePorts {
    count: unsafe extern "C" fn(*const ClapPlugin, bool) -> u32,
    get: unsafe extern "C" fn(*const ClapPlugin, u32, bool, *mut ClapNotePortInfo) -> bool,
}

/// `clap.voice-info` — see CLAP's `voice-info.h`. Reports this
/// instance's current polyphony count/capacity; not read back by
/// `src/clap_host.rs` today (same caveat as note-ports above).
#[repr(C)]
struct ClapVoiceInfo {
    voice_count: u32,
    voice_capacity: u32,
    flags: u64,
}

#[repr(C)]
struct ClapPluginVoiceInfo {
    get: unsafe extern "C" fn(*const ClapPlugin, *mut ClapVoiceInfo) -> bool,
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
const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;

#[repr(C)]
struct ClapPluginParams {
    count: unsafe extern "C" fn(*const ClapPlugin) -> u32,
    get_info: unsafe extern "C" fn(*const ClapPlugin, u32, *mut ClapParamInfo) -> bool,
    get_value: unsafe extern "C" fn(*const ClapPlugin, u32, *mut f64) -> bool,
    value_to_text: unsafe extern "C" fn(*const ClapPlugin, u32, f64, *mut c_char, u32) -> bool,
    text_to_value: unsafe extern "C" fn(*const ClapPlugin, u32, *const c_char, *mut f64) -> bool,
    flush: unsafe extern "C" fn(*const ClapPlugin, *const ClapInputEvents, *const ClapOutputEvents),
}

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

/// A small custom (non-CLAP-spec) extension, in the same spirit as
/// `ClapInstrument::load_sample`/`set_param_by_name` in `src/
/// clap_host.rs` (already Slimphony-specific, bypassing strict CLAP
/// purity where a standard mechanism doesn't fit) — lets the host's
/// waveform editor (`ui/sampler_ui.rs`) draw a live playhead marker
/// without inventing a generic "plugin reports a meter value" CLAP
/// extension for a need this specific. Reports only the most recently
/// triggered voice (see `resampling::VoicePool::newest_voice_playhead`'s
/// own doc comment on why one marker, not one per simultaneous voice).
#[repr(C)]
struct ClapPluginSamplerPlayhead {
    /// Writes the active voice's position (`0.0..=1.0`, a fraction of
    /// the loaded sample's own length, already resolved through
    /// whatever loop wrapping is active) into `*out_position` and
    /// returns `true` — or leaves `*out_position` untouched and returns
    /// `false` if no voice is currently active/audible.
    get: unsafe extern "C" fn(*const ClapPlugin, *mut f32) -> bool,
}

const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
const CLAP_EXT_NOTE_PORTS: &[u8] = b"clap.note-ports\0";
const CLAP_EXT_VOICE_INFO: &[u8] = b"clap.voice-info\0";
const CLAP_EXT_SAMPLER_PLAYHEAD: &[u8] = b"com.slimphony.sampler.playhead\0";
const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";
const CLAP_EXT_STATE: &[u8] = b"clap.state\0";
const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";

// ============================================================
// A tiny lock-free f32 cell — same minimal shape as `plugins/
// slimphony_parametric_eq`'s own `AtomicF32`, redeclared rather than
// shared for the same "this crate deliberately depends on nothing from
// the main `slimphony` binary, or from that other plugin" reason.
// ============================================================

struct AtomicF32(AtomicU32);

impl AtomicF32 {
    fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// ============================================================
// Parameter identity — a flat list (unlike the EQ's per-band-repeated
// layout, this plugin has no repeating structure to encode ids for).
// `plans/G.BetterSampler.md` sections 2/3/4's own controls.
// ============================================================

const PARAM_ROOT_KEY: u32 = 0;
const PARAM_KEYBOARD_TRACKING: u32 = 1;
const PARAM_COARSE_TUNE: u32 = 2;
const PARAM_FINE_TUNE: u32 = 3;
const PARAM_INTERP_QUALITY: u32 = 4;
const PARAM_POLYPHONY: u32 = 5;
// Names match `ADSR_PARAM_NAMES` in `src/ui/widgets.rs` exactly (and the
// same AHDSR+tension shape `resampling::AdsrEnvelope` now implements,
// ported from `plugins/common/adsr.h`) so Slimphony's existing generic
// instrument-editor GUI picks this plugin up as an ADSR knob cluster
// for free, the same as it already does for the bundled TriWave.
const PARAM_ATTACK: u32 = 6;
const PARAM_ATTACK_TENSION: u32 = 7;
const PARAM_HOLD: u32 = 8;
const PARAM_DECAY: u32 = 9;
const PARAM_DECAY_TENSION: u32 = 10;
const PARAM_SUSTAIN: u32 = 11;
const PARAM_RELEASE: u32 = 12;
const PARAM_RELEASE_TENSION: u32 = 13;
const PARAM_LOOP_MODE: u32 = 14;
const PARAM_LOOP_START: u32 = 15;
const PARAM_LOOP_END: u32 = 16;
const PARAM_LOOP_CROSSFADE: u32 = 17;
const PARAM_REVERSE: u32 = 18;
const PARAM_SWAP_STEREO: u32 = 19;
const PARAM_REMOVE_DC: u32 = 20;
const PARAM_NORMALIZE_MODE: u32 = 21;
const PARAM_OUTPUT_GAIN: u32 = 22;
/// Fraction (0..1) of the loaded sample's own length that the *next*
/// note-on should start playback from — set by the host right before a
/// note-on event for a sample clip that's trimmed and/or being caught
/// up on mid-playback (`src/audio.rs`, via `ClapInstrument::
/// set_param_by_name("Start Offset", ...)` — the exact same mechanism
/// and param name the old C Sampler used, preserved here so Sample-track
/// clip trimming keeps working unchanged). Read once, at the moment of
/// note-on, into that voice's own starting playhead — later changes
/// don't retroactively move a voice already playing.
const PARAM_START_OFFSET: u32 = 23;
/// Shows/hides the AHDSR knob cluster in the Sampler's own editor panel
/// (`ui/sampler_ui.rs`) *and* actually enables/disables envelope shaping
/// — off means every voice instead gets a fixed, minimal-click "gate"
/// envelope (near-instant attack, full sustain for as long as held, a
/// short fixed release), not just a hidden set of knobs whose values
/// silently keep applying underneath. See `PluginInstance::
/// envelope_params`.
const PARAM_ENVELOPE_ACTIVE: u32 = 24;
const PARAM_IDS: [u32; 25] = [
    PARAM_ROOT_KEY,
    PARAM_KEYBOARD_TRACKING,
    PARAM_COARSE_TUNE,
    PARAM_FINE_TUNE,
    PARAM_INTERP_QUALITY,
    PARAM_POLYPHONY,
    PARAM_ATTACK,
    PARAM_ATTACK_TENSION,
    PARAM_HOLD,
    PARAM_DECAY,
    PARAM_DECAY_TENSION,
    PARAM_SUSTAIN,
    PARAM_RELEASE,
    PARAM_RELEASE_TENSION,
    PARAM_LOOP_MODE,
    PARAM_LOOP_START,
    PARAM_LOOP_END,
    PARAM_LOOP_CROSSFADE,
    PARAM_REVERSE,
    PARAM_SWAP_STEREO,
    PARAM_REMOVE_DC,
    PARAM_NORMALIZE_MODE,
    PARAM_OUTPUT_GAIN,
    PARAM_START_OFFSET,
    PARAM_ENVELOPE_ACTIVE,
];

/// A hard ceiling, not a default anyone is expected to reach — protects
/// against runaway CPU cost from a pathological input (a pedal-stuck
/// MIDI file, a buggy automation lane) rather than something a user
/// tunes routinely. Not exposed in the Sampler's own dedicated editor
/// panel (`ui/sampler_ui.rs`) — see `DEFAULT_POLYPHONY`'s own doc
/// comment for why the default alone already covers ordinary use.
const MAX_POLYPHONY: f64 = 128.0;
/// High enough that a user should never actually notice this limit in
/// ordinary playing — even a dense sustain-pedal piano part or a thick
/// chord-plus-release-tails passage rarely overlaps more than a few
/// dozen notes at once — while still bounded well below `MAX_POLYPHONY`
/// so the common case never risks the CPU cost `MAX_POLYPHONY` itself
/// is there to cap.
const DEFAULT_POLYPHONY: f64 = 64.0;

fn interp_quality_from_param(v: f32) -> InterpolationQuality {
    match v.round() as i64 {
        0 => InterpolationQuality::None,
        2 => InterpolationQuality::Sinc,
        _ => InterpolationQuality::Cubic,
    }
}

fn loop_mode_from_param(v: f32) -> LoopMode {
    match v.round() as i64 {
        1 => LoopMode::Forward,
        2 => LoopMode::PingPong,
        3 => LoopMode::UntilRelease,
        _ => LoopMode::Off,
    }
}

/// The largest usable crossfade length (in frames) for a loop region of
/// `loop_len` frames — everything up to, but not including, the whole
/// loop itself. `LoopedSampleSource`'s crossfade blends the tail
/// `[end-crossfade_len, end)` with the head `[start,
/// start+crossfade_len)`; those two windows only ever collapse onto the
/// exact same underlying sample index (the genuinely degenerate case —
/// blending a signal with itself under equal-power gains, whose *sum*
/// isn't constant, audibly bulges output level near the fade's midpoint)
/// when `crossfade_len == loop_len` *exactly*. Everywhere below that,
/// including well above half the loop length, the two windows read
/// genuinely distinct sample positions. An earlier `loop_len / 2` cap
/// here was overly conservative and silently discarded anything a user
/// dialed in above 50% — this is why "Crossfade" at or near 100% used
/// to audibly do nothing beyond half.
fn max_crossfade_len(loop_len: usize) -> usize {
    loop_len.saturating_sub(1)
}

fn normalize_mode_from_param(v: f32) -> Option<NormalizeMode> {
    match v.round() as i64 {
        1 => Some(NormalizeMode::Peak { target_dbfs: -0.1 }),
        2 => Some(NormalizeMode::Rms { target_dbfs: -18.0 }),
        _ => None,
    }
}

// ============================================================
// Default built-in tone — used until a real sample is loaded via
// `clap.state`, so this plugin is never silent out of the box (see this
// file's own top-of-file doc comment).
// ============================================================

const DEFAULT_TONE_SAMPLE_RATE: u32 = 48_000;
const DEFAULT_TONE_HZ: f32 = 440.0;
const DEFAULT_TONE_SECONDS: f32 = 1.0;

fn build_default_tone_asset() -> SampleAsset {
    let n = (DEFAULT_TONE_SAMPLE_RATE as f32 * DEFAULT_TONE_SECONDS) as usize;
    let data: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / DEFAULT_TONE_SAMPLE_RATE as f32;
            // A short fade-out at the tail so the one-shot default tone
            // doesn't end in an audible click when a voice plays it to
            // its natural end (e.g. `LoopMode::Off`, a fast release).
            let fade_start = n - (DEFAULT_TONE_SAMPLE_RATE as usize / 20);
            let fade = if i > fade_start { 1.0 - (i - fade_start) as f32 / (n - fade_start) as f32 } else { 1.0 };
            (2.0 * std::f32::consts::PI * DEFAULT_TONE_HZ * t).sin() * 0.5 * fade
        })
        .collect();
    SampleAsset::new(1, DEFAULT_TONE_SAMPLE_RATE, data)
}

/// Loads any `symphonia`-supported audio file, preserving mono/stereo
/// (3+ channel files are downmixed to their first two channels —
/// `SampleAsset` only models up to stereo, same as `src/audio.rs`'s own
/// decoder). Structurally the same probe/decode loop as that function;
/// duplicated rather than shared since this plugin deliberately depends
/// on nothing from the main `slimphony` binary.
fn load_audio_file(path: &str) -> Result<SampleAsset, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(path).extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).map_err(|e| format!("unrecognized audio format: {e}"))?;
    let mut format = probed.format;

    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("no supported audio track found in this file")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;

    let mut interleaved: Vec<f32> = Vec::new();
    let mut src_rate: Option<u32> = None;
    let mut channels: usize = 1;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let spec = *decoded.spec();
        src_rate.get_or_insert(spec.rate);
        channels = spec.channels.count().clamp(1, 2);
        let mut sample_buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sample_buf.copy_interleaved_ref(decoded);
        let samples = sample_buf.samples();
        let src_channels = spec.channels.count().max(1);
        for frame in samples.chunks(src_channels) {
            if channels == 1 {
                interleaved.push(frame[0]);
            } else {
                interleaved.push(frame[0]);
                interleaved.push(frame[1]);
            }
        }
    }

    let src_rate = src_rate.ok_or("file contained no decodable audio")?;
    Ok(SampleAsset::new(channels as u16, src_rate, interleaved))
}

// ============================================================
// Cubic anti-aliasing pre-pass cache
// ============================================================

/// How finely the required cutoff is quantized before comparing against
/// the cache's own `cutoff_hz` — avoids rebuilding on every
/// microscopic pitch wobble while still re-filtering promptly for any
/// musically meaningful pitch change (a semitone at the low end of the
/// keyboard is already a much bigger frequency-ratio step than this).
const CUTOFF_QUANTIZE_HZ: f32 = 10.0;

/// See `PluginInstance::band_limit_cache`'s own doc comment. Holds a
/// filtered *finite* copy of each channel's raw, edit-applied signal —
/// built once via `SampleAssetChannel` (never a `LoopedSampleSource`,
/// whose `len()` can be unbounded — see `render_segment`'s own note on
/// why filtering has to happen before loop-wrapping is applied, not
/// after), then wrapped in a fresh, edit-free `SampleAsset` so
/// `LoopedSampleSource` can loop/crossfade over the *filtered* data
/// using the exact same frame indices (`LoopSettings.start`/`end`) as
/// the original — biquad filtering doesn't change a buffer's length or
/// its frame alignment, so this stays correct.
struct BandLimitCache {
    asset_generation: u64,
    edits: SampleEdits,
    cutoff_hz: f32,
    filtered_l: SampleAsset,
    filtered_r: SampleAsset,
}

fn build_band_limited_asset(asset: &SampleAsset, channel: usize, cutoff_hz: f32, sample_rate: f32) -> SampleAsset {
    let raw = SampleAssetChannel { asset, channel };
    let filtered = band_limited_copy(&raw, cutoff_hz, sample_rate);
    SampleAsset::new(1, asset.sample_rate, filtered)
}

/// Rebuilds `*cache` if stale, then returns `(filtered_l, filtered_r)`.
/// A free function taking `cache`/`asset` as separate parameters
/// (rather than a `&mut PluginInstance` method) deliberately, so a
/// caller can borrow `inst.band_limit_cache`/`inst.asset` here while
/// still holding a separate `&mut inst.voice_pool` borrow afterward —
/// Rust's disjoint-field-borrow analysis only sees through direct field
/// paths like that, not through an opaque `&mut self` method boundary.
fn ensure_band_limit_cache<'a>(cache: &'a mut Option<BandLimitCache>, asset: &SampleAsset, asset_generation: u64, cutoff_hz: f32, right_channel: usize) -> (&'a SampleAsset, &'a SampleAsset) {
    let quantized_cutoff = (cutoff_hz / CUTOFF_QUANTIZE_HZ).round() * CUTOFF_QUANTIZE_HZ;
    let stale = match cache.as_ref() {
        Some(c) => c.asset_generation != asset_generation || c.edits != asset.edits || (c.cutoff_hz - quantized_cutoff).abs() > f32::EPSILON,
        None => true,
    };
    if stale {
        let sample_rate = asset.sample_rate as f32;
        let filtered_l = build_band_limited_asset(asset, 0, quantized_cutoff, sample_rate);
        let filtered_r = build_band_limited_asset(asset, right_channel, quantized_cutoff, sample_rate);
        *cache = Some(BandLimitCache { asset_generation, edits: asset.edits, cutoff_hz: quantized_cutoff, filtered_l, filtered_r });
    }
    let c = cache.as_ref().unwrap();
    (&c.filtered_l, &c.filtered_r)
}

// ============================================================
// Plugin state
// ============================================================

struct PluginInstance {
    sample_rate: f64,
    asset: SampleAsset,
    /// The path this instance last (successfully) loaded — persisted by
    /// `clap.state` so a reload/preset-switch knows what to re-decode.
    /// `None` while still playing the built-in default tone.
    sample_path: Option<String>,
    voice_pool: VoicePool,
    /// The `PARAM_POLYPHONY` value `voice_pool` was last built for — a
    /// capacity change needs a fresh `VoicePool` (its capacity is fixed
    /// at construction), detected once per block rather than replacing
    /// the pool on every single `params.flush`.
    voice_pool_capacity: usize,
    /// Bumped every time `asset` is replaced wholesale (a new file
    /// loaded via `clap.state`) — part of `band_limit_cache`'s own
    /// invalidation key, alongside the current edits and cutoff, so a
    /// stale filtered copy is never reused after a preset/project
    /// switches to a different sample.
    asset_generation: u64,
    /// Cache for the cubic anti-aliasing pre-pass
    /// (`resampling::band_limited_copy`) — rebuilding a filtered copy of
    /// the whole sample on *every block* would scan a potentially
    /// multi-million-sample buffer at audio-thread rate, nowhere near
    /// real-time safe. Rebuilt only when `asset_generation`, `edits`, or
    /// the *rounded* cutoff frequency actually changes (see
    /// `render_segment`'s own use of this) — a real-time-optimal version
    /// (per-voice incremental filtering, or updating only the touched
    /// region) is deliberately deferred, per `resampling::
    /// band_limited_copy`'s own doc comment about this exact tradeoff.
    band_limit_cache: Option<BandLimitCache>,

    root_key: AtomicF32,
    keyboard_tracking: AtomicF32,
    coarse_tune: AtomicF32,
    fine_tune: AtomicF32,
    interp_quality: AtomicF32,
    polyphony: AtomicF32,
    attack: AtomicF32,
    attack_tension: AtomicF32,
    hold: AtomicF32,
    decay: AtomicF32,
    decay_tension: AtomicF32,
    sustain: AtomicF32,
    release: AtomicF32,
    release_tension: AtomicF32,
    loop_mode: AtomicF32,
    loop_start: AtomicF32,
    loop_end: AtomicF32,
    loop_crossfade: AtomicF32,
    reverse: AtomicF32,
    swap_stereo: AtomicF32,
    remove_dc: AtomicF32,
    normalize_mode: AtomicF32,
    output_gain_db: AtomicF32,
    start_offset: AtomicF32,
    envelope_active: AtomicF32,
}

/// C5 — matches `crate::instrument`-side conventions across the whole
/// app (`SAMPLE_CLIP_TRIGGER_NOTE`/`TEST_NOTE` in `src/audio.rs`/`src/
/// ui/effects_ui.rs` are both 72) and the old hardcoded C Sampler's own
/// `ROOT_NOTE`. A fresh instance defaulting anywhere else would play a
/// dropped-in sample transposed relative to every other bundled
/// instrument's own "root key" convention, and specifically would break
/// Sample-track clip playback outright (that feature always triggers
/// note 72 expecting rate 1.0 at that key — see `PARAM_START_OFFSET`'s
/// own doc comment).
const DEFAULT_ROOT_KEY: f32 = 72.0;

impl PluginInstance {
    fn new(_host: *const ClapHost) -> Self {
        Self {
            sample_rate: DEFAULT_TONE_SAMPLE_RATE as f64,
            asset: build_default_tone_asset(),
            sample_path: None,
            voice_pool: VoicePool::new(DEFAULT_POLYPHONY as usize, DEFAULT_TONE_SAMPLE_RATE as f32),
            voice_pool_capacity: DEFAULT_POLYPHONY as usize,
            asset_generation: 0,
            band_limit_cache: None,
            root_key: AtomicF32::new(DEFAULT_ROOT_KEY),
            keyboard_tracking: AtomicF32::new(1.0),
            coarse_tune: AtomicF32::new(0.0),
            fine_tune: AtomicF32::new(0.0),
            interp_quality: AtomicF32::new(1.0), // Cubic
            polyphony: AtomicF32::new(DEFAULT_POLYPHONY as f32),
            attack: AtomicF32::new(5.0),
            attack_tension: AtomicF32::new(0.0),
            hold: AtomicF32::new(0.0),
            decay: AtomicF32::new(50.0),
            decay_tension: AtomicF32::new(0.0),
            sustain: AtomicF32::new(1.0),
            release: AtomicF32::new(50.0),
            release_tension: AtomicF32::new(0.0),
            loop_mode: AtomicF32::new(0.0), // Off
            loop_start: AtomicF32::new(0.0),
            loop_end: AtomicF32::new(1.0),
            loop_crossfade: AtomicF32::new(0.0),
            reverse: AtomicF32::new(0.0),
            swap_stereo: AtomicF32::new(0.0),
            remove_dc: AtomicF32::new(0.0),
            normalize_mode: AtomicF32::new(0.0), // Off
            output_gain_db: AtomicF32::new(0.0),
            start_offset: AtomicF32::new(0.0),
            envelope_active: AtomicF32::new(0.0),
        }
    }

    /// `resampling::AdsrParams` is in seconds; `attack`/`hold`/`decay`/
    /// `release` are stored in **milliseconds** here — matching the old
    /// C Sampler's own `attack_ms`/etc. convention, which is also what
    /// Slimphony's shared `draw_adsr_knob_cluster` widget
    /// (`KnobFormat::SecondsFromMs`, `src/ui/widgets.rs`) assumes for
    /// any plugin whose params match `ADSR_PARAM_NAMES` — so converted
    /// to seconds only here, at the DSP boundary.
    fn envelope_params(&self) -> AdsrParams {
        if self.envelope_active.get() < 0.5 {
            // `PARAM_ENVELOPE_ACTIVE` off: not a full bypass (an
            // instantaneous on/off would click) — a fixed, minimal-click
            // "gate" instead, ignoring the user's own AHDSR knob values
            // entirely: on essentially immediately, full sustain for as
            // long as held, a short fixed release.
            return AdsrParams { attack_secs: 0.001, attack_tension: 0.0, hold_secs: 0.0, decay_secs: 0.001, decay_tension: 0.0, sustain_level: 1.0, release_secs: 0.005, release_tension: 0.0 };
        }
        AdsrParams {
            attack_secs: self.attack.get().max(0.0) / 1000.0,
            attack_tension: self.attack_tension.get(),
            hold_secs: self.hold.get().max(0.0) / 1000.0,
            decay_secs: self.decay.get().max(0.0) / 1000.0,
            decay_tension: self.decay_tension.get(),
            sustain_level: self.sustain.get().clamp(0.0, 1.0),
            release_secs: self.release.get().max(0.0) / 1000.0,
            release_tension: self.release_tension.get(),
        }
    }

    /// Combines the tuning-driven ratio (`resampling::playback_ratio` —
    /// keyboard tracking + coarse/fine tune) with the *sample-rate*
    /// ratio between the loaded asset's own native rate and this
    /// plugin's session rate. Without the latter, a sample recorded at
    /// any rate other than the session's own would play back
    /// mis-pitched by exactly that ratio (e.g. a 44.1kHz sample in a
    /// 48kHz session would come out ~9% sharp) even at its root key
    /// with zero tuning applied — `resampling`'s own playback-ratio
    /// math is deliberately rate-agnostic (it only knows semitones), so
    /// this correction belongs here, at the one place that knows both
    /// rates.
    fn playback_ratio_for_note(&self, key: i32) -> f32 {
        let tuning_ratio = resampling::playback_ratio(key, self.root_key.get().round() as i32, self.keyboard_tracking.get() >= 0.5, self.coarse_tune.get().round(), self.fine_tune.get());
        let sample_rate_ratio = self.asset.sample_rate as f32 / self.sample_rate as f32;
        tuning_ratio * sample_rate_ratio
    }

    /// Loop settings in real frame indices, derived from the
    /// normalized-position params (`PARAM_LOOP_START`/`_END` are
    /// `0.0..=1.0` fractions of the *current* asset's length — see
    /// those params' own doc comment in `params_get_info` for why:
    /// their valid range depends on whichever sample happens to be
    /// loaded, which a fixed CLAP param range can't express directly).
    /// Crossfade is clamped to at most half the loop length so the fade
    /// window can never overlap itself.
    fn loop_settings(&self) -> LoopSettings {
        let frame_count = self.asset.frame_count();
        if frame_count == 0 {
            return LoopSettings::default();
        }
        let mode = loop_mode_from_param(self.loop_mode.get());
        let start = (self.loop_start.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize;
        let end = ((self.loop_end.get().clamp(0.0, 1.0) as f64 * frame_count as f64) as usize).max(start + 1).min(frame_count);
        let loop_len = end - start;
        let crossfade = ((self.loop_crossfade.get().clamp(0.0, 1.0) as f64 * loop_len as f64) as usize).min(max_crossfade_len(loop_len));
        LoopSettings { mode, start, end, crossfade_len: crossfade }
    }

    /// Applies this instance's edit-toggle params to `self.asset.edits`
    /// and recomputes its caches — called once per block (cheap: the
    /// whole-buffer rescan in `recompute_caches` only actually runs
    /// when something changed, per the early-return check here) rather
    /// than on every single param event.
    fn sync_edits_from_params(&mut self) {
        let reverse = self.reverse.get() >= 0.5;
        let swap_stereo = self.swap_stereo.get() >= 0.5;
        let remove_dc_offset = self.remove_dc.get() >= 0.5;
        let normalize = normalize_mode_from_param(self.normalize_mode.get());
        let unchanged = self.asset.edits.reverse == reverse
            && self.asset.edits.swap_stereo == swap_stereo
            && self.asset.edits.remove_dc_offset == remove_dc_offset
            && self.asset.edits.normalize == normalize;
        if unchanged {
            return;
        }
        self.asset.edits.reverse = reverse;
        self.asset.edits.swap_stereo = swap_stereo;
        self.asset.edits.remove_dc_offset = remove_dc_offset;
        self.asset.edits.normalize = normalize;
        self.asset.recompute_caches();
    }

    /// Returns (rebuilding first if stale — see `BandLimitCache`'s own
    /// doc comment) a finite, band-limited copy of each channel's raw,
    /// edit-applied signal, filtered at `cutoff_hz`. `right_channel` is
    /// `1` for a genuinely stereo asset, `0` for mono (matching
    /// `render_segment`'s own channel resolution).
    fn param_value(&self, id: u32) -> Option<f64> {
        Some(match id {
            PARAM_ROOT_KEY => self.root_key.get() as f64,
            PARAM_KEYBOARD_TRACKING => self.keyboard_tracking.get() as f64,
            PARAM_COARSE_TUNE => self.coarse_tune.get() as f64,
            PARAM_FINE_TUNE => self.fine_tune.get() as f64,
            PARAM_INTERP_QUALITY => self.interp_quality.get() as f64,
            PARAM_POLYPHONY => self.polyphony.get() as f64,
            PARAM_ATTACK => self.attack.get() as f64,
            PARAM_ATTACK_TENSION => self.attack_tension.get() as f64,
            PARAM_HOLD => self.hold.get() as f64,
            PARAM_DECAY => self.decay.get() as f64,
            PARAM_DECAY_TENSION => self.decay_tension.get() as f64,
            PARAM_SUSTAIN => self.sustain.get() as f64,
            PARAM_RELEASE => self.release.get() as f64,
            PARAM_RELEASE_TENSION => self.release_tension.get() as f64,
            PARAM_LOOP_MODE => self.loop_mode.get() as f64,
            PARAM_LOOP_START => self.loop_start.get() as f64,
            PARAM_LOOP_END => self.loop_end.get() as f64,
            PARAM_LOOP_CROSSFADE => self.loop_crossfade.get() as f64,
            PARAM_REVERSE => self.reverse.get() as f64,
            PARAM_SWAP_STEREO => self.swap_stereo.get() as f64,
            PARAM_REMOVE_DC => self.remove_dc.get() as f64,
            PARAM_NORMALIZE_MODE => self.normalize_mode.get() as f64,
            PARAM_OUTPUT_GAIN => self.output_gain_db.get() as f64,
            PARAM_START_OFFSET => self.start_offset.get() as f64,
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.get() as f64,
            _ => return None,
        })
    }

    fn apply_param_value(&self, id: u32, value: f64) {
        let v = value as f32;
        match id {
            PARAM_ROOT_KEY => self.root_key.set(v),
            PARAM_KEYBOARD_TRACKING => self.keyboard_tracking.set(v),
            PARAM_COARSE_TUNE => self.coarse_tune.set(v),
            PARAM_FINE_TUNE => self.fine_tune.set(v),
            PARAM_INTERP_QUALITY => self.interp_quality.set(v),
            PARAM_POLYPHONY => self.polyphony.set(v),
            PARAM_ATTACK => self.attack.set(v),
            PARAM_ATTACK_TENSION => self.attack_tension.set(v),
            PARAM_HOLD => self.hold.set(v),
            PARAM_DECAY => self.decay.set(v),
            PARAM_DECAY_TENSION => self.decay_tension.set(v),
            PARAM_SUSTAIN => self.sustain.set(v),
            PARAM_RELEASE => self.release.set(v),
            PARAM_RELEASE_TENSION => self.release_tension.set(v),
            PARAM_LOOP_MODE => self.loop_mode.set(v),
            PARAM_LOOP_START => self.loop_start.set(v),
            PARAM_LOOP_END => self.loop_end.set(v),
            PARAM_LOOP_CROSSFADE => self.loop_crossfade.set(v),
            PARAM_REVERSE => self.reverse.set(v),
            PARAM_SWAP_STEREO => self.swap_stereo.set(v),
            PARAM_REMOVE_DC => self.remove_dc.set(v),
            PARAM_NORMALIZE_MODE => self.normalize_mode.set(v),
            PARAM_OUTPUT_GAIN => self.output_gain_db.set(v),
            PARAM_START_OFFSET => self.start_offset.set(v),
            PARAM_ENVELOPE_ACTIVE => self.envelope_active.set(v),
            _ => {}
        }
    }
}

// ============================================================
// clap_plugin vtable
// ============================================================

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(plugin: *const ClapPlugin, sample_rate: f64, _min_frames: u32, _max_frames: u32) -> bool {
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0);
    let capacity = inst.polyphony.get().round().clamp(1.0, MAX_POLYPHONY as f32) as usize;
    inst.voice_pool = VoicePool::new(capacity, inst.sample_rate as f32);
    inst.voice_pool_capacity = capacity;
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
}

/// Sends a `CLAP_EVENT_NOTE_END` for `(note, note_id)` at sample offset
/// `time` — CLAP's cooperative voice-lifetime model
/// (`plans/G.BetterSampler.md` section 6). `note_id < 0` (this host
/// sends `-1`/"unspecified" today, since `src/clap_host.rs` doesn't
/// track stable note ids — see this file's top-of-file doc comment)
/// still gets a well-formed event; a host that *does* track note ids
/// matches on it, one that doesn't falls back to `key`/`channel`, both
/// of which are always set correctly here regardless.
unsafe fn send_note_end(out_events: *const ClapOutputEvents, time: u32, note: u8, note_id: i64) {
    if out_events.is_null() {
        return;
    }
    let ev = ClapEventNote {
        header: ClapEventHeader { size: std::mem::size_of::<ClapEventNote>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, event_type: CLAP_EVENT_NOTE_END, flags: 0 },
        note_id: note_id.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        port_index: 0,
        channel: 0,
        key: note as i16,
        velocity: 0.0,
    };
    let out = &*out_events;
    (out.try_push)(out_events, &ev.header as *const ClapEventHeader);
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
    let proc = &*process;
    let frame_count = proc.frames_count as usize;

    // A `PARAM_POLYPHONY` change needs a fresh `VoicePool` (its capacity
    // is fixed at construction) — checked once per block, not per event.
    let capacity = inst.polyphony.get().round().clamp(1.0, MAX_POLYPHONY as f32) as usize;
    if capacity != inst.voice_pool_capacity {
        inst.voice_pool = VoicePool::new(capacity, inst.sample_rate as f32);
        inst.voice_pool_capacity = capacity;
    }
    inst.sync_edits_from_params();

    if proc.audio_outputs_count == 0 || frame_count == 0 {
        return CLAP_PROCESS_CONTINUE;
    }
    let output = &mut *proc.audio_outputs;
    if output.channel_count < 2 || output.data32.is_null() {
        return CLAP_PROCESS_CONTINUE;
    }
    let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
    let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);
    out_l.fill(0.0);
    out_r.fill(0.0);

    // Bucket every note/param event by its own sample offset so the
    // block can be rendered in offset-aligned segments — sample-accurate
    // note handling (`plans/G.BetterSampler.md` section 6): a note
    // starts/stops exactly at its event's offset, not just at the block
    // boundary.
    enum Pending {
        NoteOn { key: u8, note_id: i64 },
        NoteOff { key: u8 },
        Choke,
    }
    let mut segments: Vec<(u32, Pending)> = Vec::new();
    if !proc.in_events.is_null() {
        let events = &*proc.in_events;
        let n = (events.size)(proc.in_events);
        for i in 0..n {
            let header = (events.get)(proc.in_events, i);
            if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID {
                continue;
            }
            match (*header).event_type {
                CLAP_EVENT_PARAM_VALUE => {
                    let ev = &*(header as *const ClapEventParamValue);
                    inst.apply_param_value(ev.param_id, ev.value);
                }
                CLAP_EVENT_NOTE_ON => {
                    let ev = &*(header as *const ClapEventNote);
                    if ev.key >= 0 {
                        segments.push(((*header).time, Pending::NoteOn { key: ev.key as u8, note_id: ev.note_id as i64 }));
                    }
                }
                CLAP_EVENT_NOTE_OFF => {
                    let ev = &*(header as *const ClapEventNote);
                    if ev.key >= 0 {
                        segments.push(((*header).time, Pending::NoteOff { key: ev.key as u8 }));
                    }
                }
                CLAP_EVENT_NOTE_CHOKE => {
                    segments.push(((*header).time, Pending::Choke));
                }
                _ => {}
            }
        }
    }
    segments.sort_by_key(|(time, _)| *time);

    // Every `PARAM_VALUE` event in this block was already applied in
    // the scan above, before any note is processed below — so the
    // audio segments rendered next all see this block's own final
    // param state throughout, matching how `plugins/
    // slimphony_parametric_eq` buckets param events ahead of its own
    // per-block DSP work rather than applying them mid-segment.
    let interp_quality = interp_quality_from_param(inst.interp_quality.get());
    let loop_settings = inst.loop_settings();

    let mut cursor = 0u32;
    // `(sample offset the voice actually finished at, note, note_id)` —
    // the offset lets `NOTE_END` carry each voice's own real finish
    // time instead of collapsing every one to the last sample of the
    // block.
    let mut finished_notes: Vec<(u32, u8, i64)> = Vec::new();
    for (time, pending) in segments {
        let time = time.min(frame_count as u32);
        if time > cursor {
            let mut finished = Vec::new();
            render_segment(inst, interp_quality, loop_settings, out_l, out_r, cursor as usize, time as usize, &mut finished);
            finished_notes.extend(finished.into_iter().map(|(note, note_id)| (time, note, note_id)));
        }
        match pending {
            Pending::NoteOn { key, note_id } => {
                let ratio = inst.playback_ratio_for_note(key as i32);
                let envelope = inst.envelope_params();
                // Read once, at the moment of note-on, same as the old
                // C Sampler's identical mechanism (`PARAM_START_OFFSET`'s
                // own doc comment) — a later change to this param
                // doesn't retroactively move a voice already playing.
                let start_frame = inst.start_offset.get().clamp(0.0, 1.0) as f64 * inst.asset.frame_count() as f64;
                inst.voice_pool.note_on_at(key, note_id, ratio, envelope, start_frame);
            }
            Pending::NoteOff { key } => inst.voice_pool.note_off(key),
            Pending::Choke => {
                inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
            }
        }
        cursor = time;
    }
    if (cursor as usize) < frame_count {
        let mut finished = Vec::new();
        render_segment(inst, interp_quality, loop_settings, out_l, out_r, cursor as usize, frame_count, &mut finished);
        finished_notes.extend(finished.into_iter().map(|(note, note_id)| (frame_count as u32, note, note_id)));
    }

    for (time, note, note_id) in finished_notes {
        send_note_end(proc.out_events, time.min(frame_count.saturating_sub(1) as u32), note, note_id);
    }

    let gain = db_to_linear(inst.output_gain_db.get());
    if gain != 1.0 {
        for i in 0..frame_count {
            out_l[i] *= gain;
            out_r[i] *= gain;
        }
    }

    CLAP_PROCESS_CONTINUE
}

/// Renders `[start, end)` of the current block for both output
/// channels, appending any voices that finished during this segment
/// into `finished_notes` (see [`plugin_process`]'s own `NOTE_END`
/// handling), advancing both channels from **one shared playhead per
/// voice** via `resampling::VoicePool::render_stereo_and_collect_finished`
/// (calling the mono `render` twice, once per channel, against the same
/// pool would double-advance every voice — see that method's own doc
/// comment).
///
/// Anti-aliasing for the cubic path (`plans/G.BetterSampler.md` section
/// 2: cubic interpolation at `playback_ratio > 1.0` needs its source
/// band-limited *before* interpolation, not after) is resolved via
/// [`PluginInstance::band_limited_channels`], which filters the raw,
/// *finite*, edit-applied signal (never a [`LoopedSampleSource`]
/// directly, whose `len()` is unbounded while looping — filtering has
/// to happen before the loop-wrapping index remap, exactly the same
/// "filter first, then read sparsely" ordering `resampling::
/// band_limited_copy`'s own doc comment explains) and caches the
/// result, rebuilt only when the asset/edits/cutoff actually change —
/// see that cache's own doc comment for why rebuilding per block would
/// be nowhere near real-time safe.
///
/// Uses the fastest active voice's own ratio for the shared cutoff when
/// several voices are playing different pitches at once — a
/// simplification (a slower-pitched voice sharing the pool gets a
/// stricter cutoff than it strictly needs); revisit with one filtered
/// copy per distinct ratio if that turns out to audibly matter.
#[allow(clippy::too_many_arguments)]
fn render_segment(inst: &mut PluginInstance, quality: InterpolationQuality, loop_settings: LoopSettings, out_l: &mut [f32], out_r: &mut [f32], start: usize, end: usize, finished_notes: &mut Vec<(u8, i64)>) {
    if start >= end {
        return;
    }
    let right_channel = if inst.asset.channels >= 2 { 1 } else { 0 };
    let max_ratio = inst.voice_pool.max_active_playback_ratio().unwrap_or(1.0);

    if quality == InterpolationQuality::Cubic && max_ratio > 1.0 {
        let cutoff = anti_alias_cutoff_hz(max_ratio, inst.sample_rate as f32);
        let (filtered_l_asset, filtered_r_asset) = ensure_band_limit_cache(&mut inst.band_limit_cache, &inst.asset, inst.asset_generation, cutoff, right_channel);
        let left = LoopedSampleSource { asset: filtered_l_asset, channel: 0, loop_settings };
        let right = LoopedSampleSource { asset: filtered_r_asset, channel: 0, loop_settings };
        let finished = inst.voice_pool.render_stereo_and_collect_finished(&left, &right, InterpolationQuality::Cubic, &mut out_l[start..end], &mut out_r[start..end]);
        finished_notes.extend(finished);
    } else {
        let left = LoopedSampleSource { asset: &inst.asset, channel: 0, loop_settings };
        let right = LoopedSampleSource { asset: &inst.asset, channel: right_channel, loop_settings };
        let finished = inst.voice_pool.render_stereo_and_collect_finished(&left, &right, quality, &mut out_l[start..end], &mut out_r[start..end]);
        finished_notes.extend(finished);
    }
}

// ============================================================
// clap.audio-ports — one stereo output, no input (an instrument)
// ============================================================

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        0
    } else {
        1
    }
}

unsafe extern "C" fn audio_ports_get(_plugin: *const ClapPlugin, index: u32, is_input: bool, info: *mut ClapAudioPortInfo) -> bool {
    if is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    write_c_string(&mut info.name, "Output");
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = u32::MAX;
    true
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts { count: audio_ports_count, get: audio_ports_get };

// ============================================================
// clap.note-ports — one input note port, CLAP dialect preferred, MIDI
// as fallback. See this file's top-of-file doc comment for the honest
// caveat that `src/clap_host.rs` doesn't query this yet.
// ============================================================

unsafe extern "C" fn note_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
    if is_input {
        1
    } else {
        0
    }
}

unsafe extern "C" fn note_ports_get(_plugin: *const ClapPlugin, index: u32, is_input: bool, info: *mut ClapNotePortInfo) -> bool {
    if !is_input || index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    write_c_string(&mut info.name, "Notes In");
    true
}

static NOTE_PORTS_EXT: ClapPluginNotePorts = ClapPluginNotePorts { count: note_ports_count, get: note_ports_get };

// ============================================================
// clap.voice-info
// ============================================================

unsafe extern "C" fn voice_info_get(plugin: *const ClapPlugin, info: *mut ClapVoiceInfo) -> bool {
    if info.is_null() {
        return false;
    }
    let inst = instance_of(plugin);
    let info = &mut *info;
    info.voice_count = inst.voice_pool.active_voice_count() as u32;
    info.voice_capacity = inst.voice_pool_capacity as u32;
    info.flags = 0;
    true
}

static VOICE_INFO_EXT: ClapPluginVoiceInfo = ClapPluginVoiceInfo { get: voice_info_get };

// ============================================================
// com.slimphony.sampler.playhead — see ClapPluginSamplerPlayhead's own
// doc comment.
// ============================================================

unsafe extern "C" fn sampler_playhead_get(plugin: *const ClapPlugin, out_position: *mut f32) -> bool {
    let inst = instance_of(plugin);
    let Some((raw_playhead, release_anchor)) = inst.voice_pool.newest_voice_playhead() else { return false };
    let frame_count = inst.asset.frame_count();
    if frame_count == 0 {
        return false;
    }
    let loop_settings = inst.loop_settings();
    let source = LoopedSampleSource { asset: &inst.asset, channel: 0, loop_settings };
    let wrapped = source.wrapped_index(raw_playhead.round() as i64, release_anchor);
    if wrapped < 0 || wrapped as usize >= frame_count {
        // Past the sample's real end (an UntilRelease tail that's fully
        // played out) — no meaningful position to show.
        return false;
    }
    if out_position.is_null() {
        return false;
    }
    *out_position = wrapped as f32 / frame_count as f32;
    true
}

static SAMPLER_PLAYHEAD_EXT: ClapPluginSamplerPlayhead = ClapPluginSamplerPlayhead { get: sampler_playhead_get };

// ============================================================
// clap.params
// ============================================================

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    PARAM_IDS.len() as u32
}

unsafe extern "C" fn params_get_info(_plugin: *const ClapPlugin, index: u32, info: *mut ClapParamInfo) -> bool {
    let Some(&id) = PARAM_IDS.get(index as usize) else { return false };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = id;
    info.cookie = std::ptr::null_mut();
    write_c_string(&mut info.module, "");

    let (name, flags, min, max, default): (&str, u32, f64, f64, f64) = match id {
        PARAM_ROOT_KEY => ("Root Key", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 127.0, DEFAULT_ROOT_KEY as f64),
        PARAM_KEYBOARD_TRACKING => ("Keyboard Tracking", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 1.0, 1.0),
        PARAM_COARSE_TUNE => ("Coarse Tune", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, -48.0, 48.0, 0.0),
        PARAM_FINE_TUNE => ("Fine Tune", CLAP_PARAM_IS_AUTOMATABLE, -100.0, 100.0, 0.0),
        // 0=None (nearest-neighbor), 1=Cubic, 2=Sinc — `plans/
        // G.BetterSampler.md` section 2's own three-way choice.
        PARAM_INTERP_QUALITY => ("Interpolation", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 2.0, 1.0),
        PARAM_POLYPHONY => ("Polyphony", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 1.0, MAX_POLYPHONY, DEFAULT_POLYPHONY),
        // Attack/Hold/Decay/Release are in **milliseconds**, not
        // seconds — matching the old C Sampler's own `attack_ms`/etc.
        // convention, which `src/ui/widgets.rs`'s shared
        // `draw_adsr_knob_cluster` (`KnobFormat::SecondsFromMs`) also
        // assumes for any plugin whose params match `ADSR_PARAM_NAMES`.
        // Converted to seconds only at the DSP boundary
        // (`PluginInstance::envelope_params`).
        PARAM_ATTACK => ("Attack", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 10_000.0, 5.0),
        PARAM_ATTACK_TENSION => ("Attack Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
        PARAM_HOLD => ("Hold", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 10_000.0, 0.0),
        PARAM_DECAY => ("Decay", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 10_000.0, 50.0),
        PARAM_DECAY_TENSION => ("Decay Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
        PARAM_SUSTAIN => ("Sustain", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 1.0),
        PARAM_RELEASE => ("Release", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 10_000.0, 50.0),
        PARAM_RELEASE_TENSION => ("Release Tension", CLAP_PARAM_IS_AUTOMATABLE, -1.0, 1.0, 0.0),
        // 0=Off, 1=Forward, 2=PingPong, 3=UntilRelease.
        PARAM_LOOP_MODE => ("Loop Mode", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 3.0, 0.0),
        // Normalized 0..1 fraction of the *currently loaded* sample's
        // length, not a raw frame index — a fixed CLAP param range can't
        // depend on which sample happens to be loaded, so loop editing
        // is expressed relative to the sample instead (translated to
        // real frame indices in `PluginInstance::loop_settings`). The
        // waveform editor GUI (phase 5) is what makes this a sensible
        // thing for a human to drag directly; a host's generic
        // 0.0..1.0 slider is a reasonable fallback in the meantime.
        PARAM_LOOP_START => ("Loop Start", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
        PARAM_LOOP_END => ("Loop End", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 1.0),
        PARAM_LOOP_CROSSFADE => ("Loop Crossfade", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
        PARAM_REVERSE => ("Reverse", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 1.0, 0.0),
        PARAM_SWAP_STEREO => ("Swap Stereo", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 1.0, 0.0),
        PARAM_REMOVE_DC => ("Remove DC Offset", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 1.0, 0.0),
        // 0=Off, 1=Peak (-0.1dBFS), 2=RMS (-18dBFS) — fixed targets
        // rather than a separate target-dB param, keeping this phase's
        // param count reasonable; revisit if the GUI (phase 5) wants
        // user-adjustable targets.
        PARAM_NORMALIZE_MODE => ("Normalize", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 2.0, 0.0),
        PARAM_OUTPUT_GAIN => ("Output Gain", CLAP_PARAM_IS_AUTOMATABLE, -12.0, 6.0, 0.0),
        // Normally driven only by `set_param_by_name` right before a
        // note-on (`PARAM_START_OFFSET`'s own doc comment), same as the
        // old C Sampler's identical param — still a normal automatable
        // continuous param from the host/CLAP-event point of view.
        PARAM_START_OFFSET => ("Start Offset", CLAP_PARAM_IS_AUTOMATABLE, 0.0, 1.0, 0.0),
        PARAM_ENVELOPE_ACTIVE => ("Envelope", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 0.0, 1.0, 0.0),
        _ => return false,
    };
    write_c_string(&mut info.name, name);
    info.flags = flags;
    info.min_value = min;
    info.max_value = max;
    info.default_value = default;
    true
}

unsafe extern "C" fn params_get_value(plugin: *const ClapPlugin, param_id: u32, out_value: *mut f64) -> bool {
    let inst = instance_of(plugin);
    match inst.param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(_plugin: *const ClapPlugin, param_id: u32, value: f64, out_buf: *mut c_char, out_size: u32) -> bool {
    let text = match param_id {
        PARAM_ROOT_KEY => format!("{}", value.round() as i32),
        PARAM_KEYBOARD_TRACKING | PARAM_REVERSE | PARAM_SWAP_STEREO | PARAM_REMOVE_DC | PARAM_ENVELOPE_ACTIVE => if value >= 0.5 { "On" } else { "Off" }.to_string(),
        PARAM_COARSE_TUNE => format!("{:+} st", value.round() as i32),
        PARAM_FINE_TUNE => format!("{value:+.0} ct"),
        PARAM_INTERP_QUALITY => ["None", "Cubic", "Sinc"].get(value.round() as usize).copied().unwrap_or("?").to_string(),
        PARAM_POLYPHONY => format!("{}", value.round() as i32),
        PARAM_ATTACK | PARAM_HOLD | PARAM_DECAY | PARAM_RELEASE => format!("{value:.1} ms"),
        PARAM_ATTACK_TENSION | PARAM_DECAY_TENSION | PARAM_RELEASE_TENSION => format!("{value:+.2}"),
        PARAM_SUSTAIN => format!("{:.0}%", value * 100.0),
        PARAM_LOOP_MODE => ["Off", "Forward", "Ping-Pong", "Until Release"].get(value.round() as usize).copied().unwrap_or("?").to_string(),
        PARAM_LOOP_START | PARAM_LOOP_END | PARAM_LOOP_CROSSFADE | PARAM_START_OFFSET => format!("{:.1}%", value * 100.0),
        PARAM_NORMALIZE_MODE => ["Off", "Peak", "RMS"].get(value.round() as usize).copied().unwrap_or("?").to_string(),
        PARAM_OUTPUT_GAIN => format!("{value:+.1} dB"),
        _ => return false,
    };
    let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
    let bytes = text.as_bytes();
    let n = bytes.len().min(out.len().saturating_sub(1));
    out[..n].copy_from_slice(&bytes[..n]);
    if n < out.len() {
        out[n] = 0;
    }
    true
}

unsafe extern "C" fn params_text_to_value(_plugin: *const ClapPlugin, _param_id: u32, text: *const c_char, out_value: *mut f64) -> bool {
    let Ok(text) = CStr::from_ptr(text).to_str() else { return false };
    let numeric: String = text.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+').collect();
    match numeric.parse::<f64>() {
        Ok(v) => {
            *out_value = v;
            true
        }
        Err(_) => false,
    }
}

unsafe extern "C" fn params_flush(plugin: *const ClapPlugin, in_events: *const ClapInputEvents, _out_events: *const ClapOutputEvents) {
    if in_events.is_null() {
        return;
    }
    let inst = instance_of(plugin);
    let events = &*in_events;
    let n = (events.size)(in_events);
    for i in 0..n {
        let header = (events.get)(in_events, i);
        if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
            continue;
        }
        let ev = &*(header as *const ClapEventParamValue);
        inst.apply_param_value(ev.param_id, ev.value);
    }
}

static PARAMS_EXT: ClapPluginParams =
    ClapPluginParams { count: params_count, get_info: params_get_info, get_value: params_get_value, value_to_text: params_value_to_text, text_to_value: params_text_to_value, flush: params_flush };

// ============================================================
// clap.state — magic+version header, every param's f64 value in
// `PARAM_IDS` order, then the sample path (`u32` byte length + UTF-8
// bytes; length `0` means "no file — default tone"). Same hand-rolled,
// dependency-free approach as `plugins/slimphony_parametric_eq`'s own
// state format.
// ============================================================

const STATE_MAGIC: u32 = 0x534d_504c; // "SMPL"
const STATE_VERSION: u32 = 1;

unsafe fn stream_write_all(stream: *const ClapOStream, mut bytes: &[u8]) -> bool {
    let ostream = &*stream;
    while !bytes.is_empty() {
        let n = (ostream.write)(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64);
        if n <= 0 {
            return false;
        }
        bytes = &bytes[n as usize..];
    }
    true
}

unsafe fn stream_read_exact(stream: *const ClapIStream, buf: &mut [u8]) -> bool {
    let istream = &*stream;
    let mut filled = 0;
    while filled < buf.len() {
        let n = (istream.read)(stream, buf[filled..].as_mut_ptr() as *mut c_void, (buf.len() - filled) as u64);
        if n <= 0 {
            return false;
        }
        filled += n as usize;
    }
    true
}

unsafe extern "C" fn state_save(plugin: *const ClapPlugin, stream: *const ClapOStream) -> bool {
    let inst = instance_of(plugin);
    if !stream_write_all(stream, &STATE_MAGIC.to_le_bytes()) || !stream_write_all(stream, &STATE_VERSION.to_le_bytes()) {
        return false;
    }
    for &id in &PARAM_IDS {
        let value = inst.param_value(id).unwrap_or(0.0);
        if !stream_write_all(stream, &value.to_le_bytes()) {
            return false;
        }
    }
    let path_bytes = inst.sample_path.as_deref().unwrap_or("").as_bytes();
    if !stream_write_all(stream, &(path_bytes.len() as u32).to_le_bytes()) || !stream_write_all(stream, path_bytes) {
        return false;
    }
    true
}

/// The old C Sampler's own `clap.state` format (see its doc comment,
/// preserved in git history): just `[frame_count: u32 LE][frame_count*2
/// interleaved stereo f32 samples]` — no magic, no version, no
/// params, no path. `src/clap_host.rs`'s `ClapInstrument::load_sample`
/// still sends *exactly* this (used by dragging a `.wav` from the
/// Browser's Samples tab onto a track, and by Sample-track clip
/// content), so `state_load` below has to keep recognizing it or that
/// drag-and-drop flow silently breaks — which is exactly what happened
/// when this plugin's own state format was first introduced, before this
/// fallback was added back. The host always pre-decodes *and*
/// pre-resamples the file to the session's own rate before calling this
/// (see `audio::load_audio_file_resampled`), so the resulting
/// `SampleAsset`'s `sample_rate` is simply this plugin's own current
/// session rate, not something the blob itself carries.
unsafe fn state_load_legacy_pcm(inst: &mut PluginInstance, stream: *const ClapIStream, frame_count: u32) -> bool {
    let frame_count = frame_count as usize;
    let mut byte_buf = vec![0u8; frame_count * 2 * 4];
    if !stream_read_exact(stream, &mut byte_buf) {
        return false;
    }
    let data: Vec<f32> = byte_buf.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)).collect();
    inst.asset = SampleAsset::new(2, inst.sample_rate.max(1.0) as u32, data);
    inst.asset_generation += 1;
    inst.sample_path = None;
    inst.sync_edits_from_params();
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
    let mut first4 = [0u8; 4];
    if !stream_read_exact(stream, &mut first4) {
        return false;
    }
    let first_u32 = u32::from_le_bytes(first4);
    if first_u32 != STATE_MAGIC {
        let ok = state_load_legacy_pcm(inst, stream, first_u32);
        if ok {
            inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
        }
        return ok;
    }
    let mut version_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut version_buf) {
        return false;
    }
    let version = u32::from_le_bytes(version_buf);
    if version != STATE_VERSION {
        return false;
    }
    for &id in &PARAM_IDS {
        let mut buf = [0u8; 8];
        if !stream_read_exact(stream, &mut buf) {
            return false;
        }
        inst.apply_param_value(id, f64::from_le_bytes(buf));
    }
    let mut len_buf = [0u8; 4];
    if !stream_read_exact(stream, &mut len_buf) {
        return false;
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > 0 {
        let mut path_buf = vec![0u8; len];
        if !stream_read_exact(stream, &mut path_buf) {
            return false;
        }
        let Ok(path) = String::from_utf8(path_buf) else { return false };
        match load_audio_file(&path) {
            Ok(asset) => {
                inst.asset = asset;
                inst.asset_generation += 1;
                inst.sample_path = Some(path);
                inst.sync_edits_from_params();
            }
            // A missing/unreadable file at load time (moved, deleted,
            // wrong machine) shouldn't fail the whole preset/project
            // load — keep whatever was already loaded (or the default
            // tone) and remember the path anyway, so a later manual
            // re-point (once the GUI, phase 5, can do that) doesn't
            // need the user to have noticed a load error scrolled by.
            Err(_) => inst.sample_path = Some(path),
        }
    }
    inst.voice_pool = VoicePool::new(inst.voice_pool_capacity, inst.sample_rate as f32);
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState { save: state_save, load: state_load };

unsafe extern "C" fn plugin_get_extension(_plugin: *const ClapPlugin, id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_NOTE_PORTS {
        &NOTE_PORTS_EXT as *const ClapPluginNotePorts as *const c_void
    } else if id == CLAP_EXT_VOICE_INFO {
        &VOICE_INFO_EXT as *const ClapPluginVoiceInfo as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE_EXT as *const ClapPluginState as *const c_void
    } else if id == CLAP_EXT_SAMPLER_PLAYHEAD {
        &SAMPLER_PLAYHEAD_EXT as *const ClapPluginSamplerPlayhead as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

// ============================================================
// Descriptor, factory, entry point
// ============================================================

const PLUGIN_ID: &CStr = c"com.slimphony.sampler";
const PLUGIN_NAME: &CStr = c"Slimphony Sampler";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"Sample playback instrument with loop points and non-destructive edits";
const FEATURE_INSTRUMENT: &CStr = c"instrument";
const FEATURE_SAMPLER: &CStr = c"sampler";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(vec![FEATURE_INSTRUMENT.as_ptr(), FEATURE_SAMPLER.as_ptr(), std::ptr::null()].into_boxed_slice());
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(_factory: *const ClapPluginFactory, index: u32) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(_factory: *const ClapPluginFactory, host: *const ClapHost, plugin_id: *const c_char) -> *const ClapPlugin {
    let Ok(id) = CStr::from_ptr(plugin_id).to_str() else { return std::ptr::null() };
    if id != PLUGIN_ID.to_str().unwrap() {
        return std::ptr::null();
    }
    let instance = Box::new(PluginInstance::new(host));
    let plugin = ClapPlugin {
        desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
        plugin_data: Box::into_raw(instance) as *mut c_void,
        init: plugin_init,
        destroy: plugin_destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: plugin_start_processing,
        stop_processing: plugin_stop_processing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    };
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory { get_plugin_count: factory_get_plugin_count, get_plugin_descriptor: factory_get_plugin_descriptor, create_plugin: factory_create_plugin };

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

/// The one symbol a CLAP host looks for by name (`b"clap_entry\0"`,
/// e.g. `src/clap_host.rs`'s own `scan_plugins`/plugin loader) in a
/// `.clap` file — a `static`, not a function, per the CLAP spec.
#[no_mangle]
#[allow(non_upper_case_globals)] // the CLAP spec's own required symbol name
static clap_entry: ClapPluginEntry = ClapPluginEntry { clap_version: CLAP_VERSION, init: entry_init, deinit: entry_deinit, get_factory: entry_get_factory };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_crossfade_len_allows_almost_the_whole_loop_not_just_half() {
        // Regression test for the "Crossfade at 100% doesn't sound like
        // 100% overlap" bug: the old `loop_len / 2` cap silently
        // discarded everything above 50%. It should now allow up to
        // (but not including) the whole loop.
        assert_eq!(max_crossfade_len(8), 7);
        assert_eq!(max_crossfade_len(100), 99);
    }

    #[test]
    fn max_crossfade_len_never_reaches_the_full_loop_length() {
        // Exactly `loop_len` is the one genuinely degenerate case (see
        // this function's own doc comment) — must never be reachable.
        for loop_len in [0usize, 1, 2, 8, 1000] {
            assert!(max_crossfade_len(loop_len) < loop_len.max(1), "loop_len={loop_len}");
        }
    }
}
