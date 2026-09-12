//! Slimphony's own 7-band parametric EQ — a real CLAP plugin (see
//! `plans/F.ParametricEq.md` phase 2), hosted the same way the bundled
//! Sampler/TriWave/any third-party plugin is. Authored in Rust rather
//! than C (unlike `plugins/slimphony_sampler`/`plugins/slimphony_
//! triwave`) specifically so it can depend directly on the already-
//! written, already-tested `biquad` crate instead of re-deriving the
//! same RBJ cookbook math a second time by hand in C — everything
//! *else* about how this project builds/ships a bundled plugin still
//! applies: a small, dependency-light cdylib, hand-rolled `#[repr(C)]`
//! CLAP structs (no `clap-sys`/SDK crate — the struct layouts below are
//! transcribed field-for-field from `src/clap_host.rs`'s own, already
//! verified against real hosted plugins, not from memory), built via a
//! documented manual command (see below) and the resulting binary
//! committed alongside its source, not part of the main `cargo build`.
//!
//! Rebuild after editing:
//!   cargo build --release
//!   cp target/release/libslimphony_parametric_eq.so parametric_eq.clap
//!
//! This crate also implements phase 5's 2x oversampling: whenever any
//! active band's own frequency crosses roughly a quarter of the session
//! sample rate, the whole band cascade runs at double rate instead
//! (`oversample.rs`) for a much more accurate high-frequency response.
//! The added latency (`oversample::OVERSAMPLE_LATENCY_SAMPLES`) is
//! reported via `clap.latency`, and this plugin calls the host's own
//! `request_restart` (the thread-safe way to ask for a re-query, per
//! that extension's own spec) whenever oversampling engages or
//! disengages — honestly, though: `src/clap_host.rs`, this app's own
//! host, doesn't implement plugin-delay-compensation and treats
//! `request_restart` as a no-op today, so a real host that *does* PDC
//! would pick this up correctly, but hosting this plugin in Slimphony
//! itself won't yet compensate other tracks for the (small, ~7-sample)
//! timing shift at the moment oversampling toggles. Full engine-wide
//! PDC is a separate, larger piece of work, out of this phase's scope.
//!
//! Real-time safety in `process()`: every parameter is a plain atomic
//! (`AtomicF32`, same pattern `src/params.rs`/`audio::TrackHandle` use
//! host-side) written from whichever thread a host calls `params.
//! flush`/delivers events from, and read fresh each block on the audio
//! thread — no locks, no allocation, on the audio thread's own path.

mod linear_phase;
mod oversample;

use biquad::{EqBand, FilterKind, ParamEvent, ParamEventKind};
use linear_phase::{BandDesignParams, LinearPhaseChannel};
use oversample::{Oversample2x, OVERSAMPLE_LATENCY_SAMPLES};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};

// ============================================================
// Raw FFI layout — transcribed field-for-field from src/clap_host.rs
// (itself transcribed from the authoritative headers at
// github.com/free-audio/clap, version 1.2.10), just implemented from
// the plugin side instead of the host side this time. A wrong field
// order or size here is a memory-safety bug, not just a logic bug.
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

// Safety: every pointer a `ClapPluginDescriptor` this plugin ever
// constructs holds points at `'static` data (`CStr` literals, or a
// leaked, never-freed features array — see `descriptor()`) that's
// never mutated after construction. Read-only, immutable-for-the-
// process'-lifetime C-ABI data is exactly the case `unsafe impl Sync`
// exists for; the raw pointers themselves are what makes the compiler
// unable to verify that on its own.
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
const CLAP_EVENT_PARAM_VALUE: u16 = 5;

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

#[repr(C)]
struct ClapPluginLatency {
    get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";
const CLAP_EXT_STATE: &[u8] = b"clap.state\0";
const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";
const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";

// ============================================================
// A tiny lock-free f32 cell — GUI/host thread writes, audio thread
// reads, no locking either side. Same minimal shape as this project's
// own `src/params.rs::AtomicF32`; redeclared here rather than shared,
// since this crate deliberately depends on nothing from the main
// `slimphony` binary (see this file's own doc comment).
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

// ============================================================
// Band layout, defaults, and parameter identity
// ============================================================

/// 7 bands, in a fixed order — index into every per-band array below,
/// and the low digit of that band's own parameter ids (see
/// `band_param_id`). Also this plugin's own default seed frequencies:
/// roughly the center of each zone from `plans/F.ParametricEq.md`'s own
/// naming table, so a fresh instance starts with a sensible spread
/// across the spectrum instead of 7 bands stacked at one frequency.
const BAND_COUNT: usize = 7;
const DEFAULT_BAND_FREQS_HZ: [f32; BAND_COUNT] = [40.0, 150.0, 350.0, 1000.0, 3000.0, 5000.0, 10_000.0];
const BAND_ZONE_NAMES: [&str; BAND_COUNT] = ["Sub", "Bass", "Low Mid", "Mid", "High Mid", "Presence", "Air"];
/// This plugin's own default *type* per band on a fresh instance — the
/// user's own spec: a high-pass "bookend" to clear sub-bass rumble, a
/// low-pass "bookend" to clear air/hiss, a shelf for the presence
/// region, and plain surgical/tonal Peaking for everything in between —
/// a sensible general-purpose starting template rather than every band
/// defaulting to Peaking regardless of its own zone.
const DEFAULT_BAND_KINDS: [FilterKind; BAND_COUNT] =
    [FilterKind::HighPass, FilterKind::Peaking, FilterKind::Peaking, FilterKind::Peaking, FilterKind::Peaking, FilterKind::HighShelf, FilterKind::LowPass];

/// Upper bound on frames-per-block this plugin ever expects — matches
/// `effects::MAX_BLOCK_FRAMES` on the host side (`src/effects.rs`), so
/// the oversampled-path scratch buffers below can be sized once at
/// construction instead of reallocating (or worse, allocating on the
/// audio thread) per block. `plugin_process` defensively clamps to this
/// even though a well-behaved host never exceeds it.
const MAX_BLOCK_FRAMES: usize = 8192;
/// Roughly fs/4 — the threshold `plans/F.ParametricEq.md`'s own
/// "Oversampling: why, and when" names for when a band's frequency
/// starts skewing visibly under the bilinear transform at the session
/// rate.
const OVERSAMPLE_THRESHOLD_FRACTION: f32 = 0.25;

const FREQ_MIN_HZ: f64 = 20.0;
const FREQ_MAX_HZ: f64 = 20_000.0;
const GAIN_MIN_DB: f64 = -24.0;
const GAIN_MAX_DB: f64 = 24.0;
const Q_MIN: f64 = 0.1;
const Q_MAX: f64 = 18.0;
// Every band starts as Peaking (per plans/F.ParametricEq.md's own
// spec), so a type-aware "Low/High Pass should default to a
// Butterworth Q" isn't needed yet — there's no reseed-on-type-change
// behavior in this headless phase (no GUI to drive it from), so a band
// switched to Low/High Pass via automation or a host's generic editor
// simply keeps whatever Q it already had. Worth revisiting once phase
// 3's GUI makes "pick a new type" a first-class gesture.
const DEFAULT_Q: f32 = 1.0;
const MIN_SLOPE_STAGES: f64 = 1.0;
const MAX_SLOPE_STAGES: f64 = biquad::MAX_CASCADE_STAGES as f64;

/// A band's own "Type" parameter has one more option than
/// `biquad::FilterKind` does: `Off`, this plugin's own bypass state —
/// see that enum's own doc comment for why `biquad` itself doesn't
/// represent that (a higher-level, EQ-plugin-specific concern).
/// Param value `0.0` is Off; `1.0..=7.0` map to the 7 `FilterKind`
/// variants in `FILTER_KIND_ORDER`'s order.
#[derive(Clone, Copy, PartialEq)]
enum BandType {
    Off,
    Filter(FilterKind),
}

/// Fixed order `BandType`'s integer encoding walks — never reorder
/// this once shipped, since a saved project's stored integer depends
/// on it (same "the enum's numeric encoding is part of the save
/// format, don't reorder it" rule `plugins/slimphony_triwave`'s own
/// `Waveform` follows).
const FILTER_KIND_ORDER: [FilterKind; 7] =
    [FilterKind::LowPass, FilterKind::HighPass, FilterKind::BandPass, FilterKind::Notch, FilterKind::Peaking, FilterKind::LowShelf, FilterKind::HighShelf];

impl BandType {
    fn from_param_value(v: f64) -> Self {
        let step = v.round() as i64;
        if step <= 0 {
            BandType::Off
        } else {
            match FILTER_KIND_ORDER.get((step - 1) as usize) {
                Some(&kind) => BandType::Filter(kind),
                None => BandType::Filter(*FILTER_KIND_ORDER.last().unwrap()),
            }
        }
    }

    fn to_param_value(self) -> f64 {
        match self {
            BandType::Off => 0.0,
            BandType::Filter(kind) => 1.0 + FILTER_KIND_ORDER.iter().position(|&k| k == kind).unwrap_or(0) as f64,
        }
    }

    fn label(self) -> &'static str {
        match self {
            BandType::Off => "Off",
            BandType::Filter(FilterKind::LowPass) => "Low Pass",
            BandType::Filter(FilterKind::HighPass) => "High Pass",
            BandType::Filter(FilterKind::BandPass) => "Band Pass",
            BandType::Filter(FilterKind::Notch) => "Notch",
            BandType::Filter(FilterKind::Peaking) => "Peaking",
            BandType::Filter(FilterKind::LowShelf) => "Low Shelf",
            BandType::Filter(FilterKind::HighShelf) => "High Shelf",
        }
    }

    /// Not read anywhere yet — groundwork for phase 3's GUI, which
    /// needs to know whether to show a band's Slope control at all
    /// (only Low/High Pass bands have one that does anything; `clap.
    /// params` itself always exposes the full fixed set regardless of
    /// current type, per the extension's own spec, so this has no
    /// headless/phase-2 use).
    #[allow(dead_code)]
    fn shows_slope(self) -> bool {
        matches!(self, BandType::Filter(FilterKind::LowPass) | BandType::Filter(FilterKind::HighPass))
    }
}

/// Which of a band's own parameters — the low digit of a band's
/// parameter ids, matched against directly (`id % 10 == ...`) at every
/// call site that cares, so these are documented here once rather than
/// re-explained at each one.
const SLOT_TYPE: u32 = 0;
const SLOT_FREQ: u32 = 1;
const SLOT_GAIN: u32 = 2;
const SLOT_Q: u32 = 3;
const SLOT_SLOPE: u32 = 4;
const BAND_SLOT_COUNT: u32 = 5;

fn band_param_id(band: usize, slot: u32) -> u32 {
    band as u32 * 10 + slot
}

/// Global (not-per-band) parameters, given ids well past any band's own
/// range (`BAND_COUNT * 10`, i.e. 70+) so the two id spaces can never
/// collide even if `BAND_COUNT` grows later.
const PARAM_INPUT_GAIN: u32 = 1000;
const PARAM_OUTPUT_GAIN: u32 = 1001;
/// Standard (IIR, `Mode::Standard` = `0.0`) vs. Linear Phase (FFT block
/// convolution, `= 1.0`) — `plans/F.ParametricEq.md` phase 6's own
/// mode switch, deliberately deferred until phases 2/3 (Standard mode
/// itself) and 4 (the analyzer) were solid.
const PARAM_MODE: u32 = 1002;
/// Linear Phase mode's own impulse-response length — an index into
/// `linear_phase::PRECISION_IR_LENS` (`0`=Low/lowest latency,
/// `2`=High/highest). Has no effect in Standard mode.
const PARAM_PRECISION: u32 = 1003;
const GLOBAL_PARAM_IDS: [u32; 4] = [PARAM_INPUT_GAIN, PARAM_OUTPUT_GAIN, PARAM_MODE, PARAM_PRECISION];

const TOTAL_PARAM_COUNT: u32 = (BAND_COUNT as u32) * BAND_SLOT_COUNT + GLOBAL_PARAM_IDS.len() as u32;

/// Turns a flat `0..TOTAL_PARAM_COUNT` index (what `clap.params.count`/
/// `get_info` iterate over) into the actual parameter id at that
/// index — the inverse of how `band_param_id`/`GLOBAL_PARAM_IDS` are
/// laid out, kept in one place so the two stay in sync by construction.
fn param_id_at_index(index: u32) -> Option<u32> {
    if index < BAND_COUNT as u32 * BAND_SLOT_COUNT {
        let band = (index / BAND_SLOT_COUNT) as usize;
        let slot = index % BAND_SLOT_COUNT;
        Some(band_param_id(band, slot))
    } else {
        GLOBAL_PARAM_IDS.get((index - BAND_COUNT as u32 * BAND_SLOT_COUNT) as usize).copied()
    }
}

// ============================================================
// Plugin state
// ============================================================

/// One band's own live parameter values — the audio-thread-visible
/// side of a band. Read fresh (via `AtomicF32::get`) at coefficient-
/// recompute time inside `process()`; written from `params.flush`/an
/// event arriving in `process()`'s own event stream, never locked
/// either side.
struct BandParams {
    band_type: AtomicF32,
    freq_hz: AtomicF32,
    gain_db: AtomicF32,
    q: AtomicF32,
    slope_stages: AtomicF32,
}

impl BandParams {
    fn new(freq_hz: f32, kind: FilterKind) -> Self {
        Self {
            band_type: AtomicF32::new(BandType::Filter(kind).to_param_value() as f32),
            freq_hz: AtomicF32::new(freq_hz),
            gain_db: AtomicF32::new(0.0),
            q: AtomicF32::new(DEFAULT_Q),
            slope_stages: AtomicF32::new(1.0),
        }
    }
}

/// Everything one plugin instance owns — `ClapPlugin::plugin_data`
/// points at a `Box<PluginInstance>` leaked into a raw pointer for the
/// plugin's lifetime (freed by `plugin_destroy`).
struct PluginInstance {
    /// Used by `rebuild_bands_for_current_oversampling_state`'s own
    /// `process()`-time call to notify the host that reported latency
    /// may have changed (`clap.latency`'s own spec) — see this crate's
    /// own top-of-file doc comment for the honest limitation that this
    /// app's own host doesn't act on it (yet).
    host: *const ClapHost,
    sample_rate: f64,
    band_params: [BandParams; BAND_COUNT],
    input_gain_db: AtomicF32,
    output_gain_db: AtomicF32,
    /// The actual running filters — one `EqBand` per band per channel,
    /// so left/right keep independent filter *state* while following
    /// the same target parameters (an ordinary stereo EQ, not an M/S
    /// one — see `plans/F.ParametricEq.md`'s own note that M/S is a
    /// later-phase stretch goal). `None` until `activate()` provides a
    /// real sample rate — `EqBand`'s own smoothing/coefficient math
    /// needs one to construct at all. Built at either `sample_rate`
    /// (`oversampling_active == false`) or `2.0 * sample_rate`
    /// (`true`) — see `build_bands_at_rate`.
    bands_l: Option<Vec<EqBand>>,
    bands_r: Option<Vec<EqBand>>,
    /// Which band type each channel's running `EqBand` was last built
    /// for — `EqBand` has no `set_kind` cascade-stage-count coupling of
    /// its own beyond `set_kind`, but a *type* change (unlike freq/
    /// gain/Q) has no meaningful glide between shapes, so it's applied
    /// directly rather than smoothed; tracked per band so `process()`
    /// only touches `set_kind`/`set_stage_count` when they actually
    /// changed instead of every block.
    last_band_type: [BandType; BAND_COUNT],
    last_slope_stages: [usize; BAND_COUNT],
    /// This plugin's own 2x-oversampling stage (phase 5), one per
    /// channel — see `oversample.rs` and `any_band_needs_
    /// oversampling`/`rebuild_bands_for_current_oversampling_state`.
    oversample_l: Oversample2x,
    oversample_r: Oversample2x,
    /// Whether `bands_l`/`bands_r` are currently built for the
    /// oversampled rate — also what `clap.latency`'s own `get()`
    /// reports off of.
    oversampling_active: bool,
    /// Scratch space for the 2x-rate signal while oversampling is
    /// active, sized once for `MAX_BLOCK_FRAMES * 2` so `process()`
    /// never allocates.
    os_scratch_l: Vec<f32>,
    os_scratch_r: Vec<f32>,
    /// Standard vs. Linear Phase (`PARAM_MODE`) and the impulse-response
    /// precision Linear Phase mode uses (`PARAM_PRECISION`, an index
    /// into `linear_phase::PRECISION_IR_LENS`).
    mode: AtomicF32,
    precision: AtomicF32,
    /// Whether `linear_phase_l`/`_r` are currently the live signal path
    /// — also what `clap.latency`'s own `get()` checks first (ahead of
    /// `oversampling_active`, since the two modes are mutually
    /// exclusive; see `plans/F.ParametricEq.md`'s own "oversampling is
    /// a Standard-mode concern, independent of Linear Phase").
    linear_phase_active: bool,
    /// Which `linear_phase::PRECISION_IR_LENS` index `linear_phase_l`/
    /// `_r` are currently *built* for — compared against `precision`
    /// each block to detect a precision change, which (unlike an
    /// ordinary band parameter change) needs a full rebuild rather than
    /// a crossfaded update, since it changes every buffer's own length.
    linear_phase_precision_index: usize,
    /// `None` until Linear Phase mode is actually entered for the first
    /// time — most instances likely never leave Standard mode, so this
    /// (and the buffers below) are built lazily rather than always
    /// paying their memory cost. Once built, never freed again even
    /// after switching back to Standard, so a later switch back into
    /// Linear Phase doesn't need to reallocate.
    linear_phase_l: Option<LinearPhaseChannel>,
    linear_phase_r: Option<LinearPhaseChannel>,
    /// The Blackman-Harris window `design_impulse_response` needs,
    /// rebuilt only when `linear_phase_precision_index` changes (its
    /// length depends on the impulse-response length).
    lp_window: Vec<f32>,
    /// Reusable, `PRECISION_IR_LENS`-max-sized scratch for `design_
    /// impulse_response`'s own `out`/`scratch` parameters and this
    /// instance's own copy of the most recently designed impulse
    /// response — allocated once (at the point Linear Phase mode is
    /// first entered) rather than per redesign.
    lp_ir_scratch: Vec<f32>,
    lp_design_scratch: Vec<f32>,
    /// A plain input copy for `LinearPhaseChannel::process` — its own
    /// signature takes separate input/output slices (it can't process
    /// in place, unlike the Standard-mode biquad path), so `process()`
    /// copies `out_l`/`out_r` (already input-gain-scaled) in here
    /// first. Sized once for `MAX_BLOCK_FRAMES` so this never
    /// allocates.
    lp_in_scratch_l: Vec<f32>,
    lp_in_scratch_r: Vec<f32>,
}

const SMOOTHING_TIME_CONSTANT_MS: f32 = 10.0;

impl PluginInstance {
    fn new(host: *const ClapHost) -> Self {
        Self {
            host,
            sample_rate: 48_000.0,
            band_params: std::array::from_fn(|i| BandParams::new(DEFAULT_BAND_FREQS_HZ[i], DEFAULT_BAND_KINDS[i])),
            input_gain_db: AtomicF32::new(0.0),
            output_gain_db: AtomicF32::new(0.0),
            bands_l: None,
            bands_r: None,
            last_band_type: std::array::from_fn(|i| BandType::Filter(DEFAULT_BAND_KINDS[i])),
            last_slope_stages: [1; BAND_COUNT],
            oversample_l: Oversample2x::new(),
            oversample_r: Oversample2x::new(),
            oversampling_active: false,
            os_scratch_l: vec![0.0; MAX_BLOCK_FRAMES * 2],
            os_scratch_r: vec![0.0; MAX_BLOCK_FRAMES * 2],
            mode: AtomicF32::new(0.0),
            // Index 1 = `PRECISION_IR_LENS[1]` (1024 samples) — a
            // reasonable middle ground default between the lowest-
            // latency and highest-accuracy extremes.
            precision: AtomicF32::new(1.0),
            linear_phase_active: false,
            linear_phase_precision_index: 1,
            linear_phase_l: None,
            linear_phase_r: None,
            lp_window: Vec::new(),
            lp_ir_scratch: Vec::new(),
            lp_design_scratch: Vec::new(),
            lp_in_scratch_l: vec![0.0; MAX_BLOCK_FRAMES],
            lp_in_scratch_r: vec![0.0; MAX_BLOCK_FRAMES],
        }
    }

    /// Builds a fresh set of 7 `EqBand`s from the currently-stored
    /// parameter atomics, at `sample_rate` (which may be the session
    /// rate or double it — see `bands_l`'s own doc comment). Shared by
    /// `activate()`, `state_load`, and `rebuild_bands_for_current_
    /// oversampling_state` so all three agree on exactly what "rebuild
    /// the filters from scratch" means.
    fn build_bands_at_rate(&self, sample_rate: f64) -> Vec<EqBand> {
        (0..BAND_COUNT)
            .map(|i| {
                let p = &self.band_params[i];
                let band_type = BandType::from_param_value(p.band_type.get() as f64);
                let kind = match band_type {
                    BandType::Off => FilterKind::Peaking, // inert while Off — see `process`'s own bypass check
                    BandType::Filter(k) => k,
                };
                let stages = p.slope_stages.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
                EqBand::new(kind, p.freq_hz.get(), p.gain_db.get(), p.q.get().max(0.01), stages, sample_rate as f32, SMOOTHING_TIME_CONSTANT_MS)
            })
            .collect()
    }

    /// Whether any currently-active (non-`Off`) band's own frequency
    /// sits above `OVERSAMPLE_THRESHOLD_FRACTION` of the session rate —
    /// the plan's own "any band's frequency is set above a threshold"
    /// trigger for running the whole plugin at 2x instead of oversampling
    /// individual bands within one signal path (simpler to implement
    /// correctly, per the plan's own reasoning).
    fn any_band_needs_oversampling(&self) -> bool {
        let threshold = self.sample_rate as f32 * OVERSAMPLE_THRESHOLD_FRACTION;
        // Reads the type atomic fresh rather than `last_band_type` —
        // this is called both before and after that cache is refreshed
        // within the same rebuild, so it can't rely on it being current.
        (0..BAND_COUNT).any(|i| {
            let band_type = BandType::from_param_value(self.band_params[i].band_type.get() as f64);
            band_type != BandType::Off && self.band_params[i].freq_hz.get() > threshold
        })
    }

    /// Re-derives `oversampling_active` from the current parameters and,
    /// if it changed, rebuilds both channels' filters at the
    /// correspondingly new effective rate and resets the oversampler's
    /// own filter state (`Oversample2x::reset`'s own doc comment covers
    /// the small, accepted settling cost of that reset). Called from
    /// `activate()`/`state_load` (unconditionally, to establish the
    /// right starting state) and from `process()` (only when it
    /// actually changed, via `any_band_needs_oversampling`).
    fn rebuild_bands_for_current_oversampling_state(&mut self) {
        self.oversampling_active = self.any_band_needs_oversampling();
        let rate = if self.oversampling_active { self.sample_rate * 2.0 } else { self.sample_rate };
        self.bands_l = Some(self.build_bands_at_rate(rate));
        self.bands_r = Some(self.build_bands_at_rate(rate));
        self.oversample_l.reset();
        self.oversample_r.reset();
        for i in 0..BAND_COUNT {
            self.last_band_type[i] = BandType::from_param_value(self.band_params[i].band_type.get() as f64);
            self.last_slope_stages[i] = self.band_params[i].slope_stages.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
        }
    }

    fn selected_precision_index(&self) -> usize {
        self.precision.get().round().clamp(0.0, (linear_phase::PRECISION_IR_LENS.len() - 1) as f32) as usize
    }

    /// (Re)builds `linear_phase_l`/`_r` for `linear_phase_precision_
    /// index`'s current impulse-response length, and designs+applies a
    /// fresh initial impulse response (no crossfade — this is for a
    /// first-time entry into Linear Phase mode or a precision change,
    /// both already-discrete, already-accepted-as-a-clean-cut
    /// transitions, the same as `rebuild_bands_for_current_
    /// oversampling_state`'s own reasoning). Allocates — only ever
    /// called for this rare, discrete transition, never per block.
    fn rebuild_linear_phase_channels(&mut self) {
        let ir_len = linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index];
        self.linear_phase_l = Some(LinearPhaseChannel::new(ir_len, linear_phase::CHUNK, MAX_BLOCK_FRAMES));
        self.linear_phase_r = Some(LinearPhaseChannel::new(ir_len, linear_phase::CHUNK, MAX_BLOCK_FRAMES));
        self.lp_window = linear_phase::blackman_harris_window(ir_len);
        self.lp_ir_scratch = vec![0.0; ir_len];
        self.lp_design_scratch = vec![0.0; ir_len];
        self.design_and_apply_linear_phase_ir(true);
    }

    /// Designs an impulse response from the current band parameters and
    /// either applies it directly (`initial`, no crossfade — a fresh
    /// channel with no prior audio-domain state worth preserving) or
    /// queues it for a one-chunk crossfade (an ordinary band parameter
    /// change arriving while Linear Phase mode is already running —
    /// `plans/F.ParametricEq.md`'s own "allowing fast parameter changes
    /// without clicking").
    fn design_and_apply_linear_phase_ir(&mut self, initial: bool) {
        let ir_len = linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index];
        let bands: [BandDesignParams; BAND_COUNT] = std::array::from_fn(|i| {
            let p = &self.band_params[i];
            let band_type = BandType::from_param_value(p.band_type.get() as f64);
            BandDesignParams {
                kind: match band_type {
                    BandType::Off => None,
                    BandType::Filter(k) => Some(k),
                },
                freq_hz: p.freq_hz.get(),
                gain_db: p.gain_db.get(),
                q: p.q.get().max(0.01),
                stage_count: p.slope_stages.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize,
            }
        });
        linear_phase::design_impulse_response(&bands, self.sample_rate as f32, &self.lp_window[..ir_len], &mut self.lp_ir_scratch[..ir_len], &mut self.lp_design_scratch[..ir_len]);
        if initial {
            if let Some(ch) = &mut self.linear_phase_l {
                ch.set_initial_impulse_response(&self.lp_ir_scratch[..ir_len]);
            }
            if let Some(ch) = &mut self.linear_phase_r {
                ch.set_initial_impulse_response(&self.lp_ir_scratch[..ir_len]);
            }
        } else {
            if let Some(ch) = &mut self.linear_phase_l {
                ch.queue_pending_ir(&self.lp_ir_scratch[..ir_len]);
            }
            if let Some(ch) = &mut self.linear_phase_r {
                ch.queue_pending_ir(&self.lp_ir_scratch[..ir_len]);
            }
        }
    }

    /// Currently reported `clap.latency` — Linear Phase's own (when
    /// active) takes precedence over Standard mode's oversampling
    /// latency, since the two are mutually exclusive (`plans/
    /// F.ParametricEq.md`'s own "oversampling ... is independent of
    /// Linear Phase" note actually just means "Linear Phase doesn't
    /// need it," not "both could be active at once").
    fn current_latency_samples(&self) -> u32 {
        if self.linear_phase_active {
            linear_phase::total_latency_samples(linear_phase::PRECISION_IR_LENS[self.linear_phase_precision_index])
        } else if self.oversampling_active {
            OVERSAMPLE_LATENCY_SAMPLES
        } else {
            0
        }
    }

    /// Applies one `clap.params` value-change event — shared by
    /// `process()`'s own in-block event stream and `params.flush`
    /// (changes arriving while inactive/not processing), so both paths
    /// agree on what a given parameter id actually controls.
    fn apply_param_value(&self, param_id: u32, value: f64) {
        if param_id == PARAM_INPUT_GAIN {
            self.input_gain_db.set(value as f32);
            return;
        }
        if param_id == PARAM_OUTPUT_GAIN {
            self.output_gain_db.set(value as f32);
            return;
        }
        if param_id == PARAM_MODE {
            self.mode.set(value as f32);
            return;
        }
        if param_id == PARAM_PRECISION {
            self.precision.set(value as f32);
            return;
        }
        let band = (param_id / 10) as usize;
        let Some(p) = self.band_params.get(band) else { return };
        match param_id % 10 {
            SLOT_TYPE => p.band_type.set(value as f32),
            SLOT_FREQ => p.freq_hz.set(value as f32),
            SLOT_GAIN => p.gain_db.set(value as f32),
            SLOT_Q => p.q.set(value as f32),
            SLOT_SLOPE => p.slope_stages.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, param_id: u32) -> Option<f64> {
        if param_id == PARAM_INPUT_GAIN {
            return Some(self.input_gain_db.get() as f64);
        }
        if param_id == PARAM_OUTPUT_GAIN {
            return Some(self.output_gain_db.get() as f64);
        }
        if param_id == PARAM_MODE {
            return Some(self.mode.get() as f64);
        }
        if param_id == PARAM_PRECISION {
            return Some(self.precision.get() as f64);
        }
        let band = (param_id / 10) as usize;
        let p = self.band_params.get(band)?;
        Some(match param_id % 10 {
            SLOT_TYPE => p.band_type.get() as f64,
            SLOT_FREQ => p.freq_hz.get() as f64,
            SLOT_GAIN => p.gain_db.get() as f64,
            SLOT_Q => p.q.get() as f64,
            SLOT_SLOPE => p.slope_stages.get() as f64,
            _ => return None,
        })
    }
}

// ============================================================
// DSP: applying one channel's worth of events + coefficient refresh
// ============================================================

/// A CLAP param-value event, decoded into a `biquad::ParamEvent` if
/// it targets a band's Freq/Gain/Q (Type and Slope are handled
/// separately — see `PluginInstance::build_bands_at_rate`/`process` — since
/// `biquad`'s own `ParamEvent` only covers the three smoothed
/// parameters, not a filter's *shape*, which has no meaningful glide).
fn decode_band_event(param_id: u32, sample_offset: usize, value: f64) -> Option<ParamEvent> {
    let slot = param_id % 10;
    let kind = match slot {
        SLOT_FREQ => ParamEventKind::Freq,
        SLOT_GAIN => ParamEventKind::Gain,
        SLOT_Q => ParamEventKind::Q,
        _ => return None,
    };
    Some(ParamEvent { sample_offset, kind, value: value as f32 })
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
    inst.rebuild_bands_for_current_oversampling_state();
    true
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    inst.bands_l = None;
    inst.bands_r = None;
}

unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    let inst = instance_of(plugin);
    if let Some(bands) = &mut inst.bands_l {
        for b in bands {
            b.reset();
        }
    }
    if let Some(bands) = &mut inst.bands_r {
        for b in bands {
            b.reset();
        }
    }
    inst.oversample_l.reset();
    inst.oversample_r.reset();
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let inst = instance_of(plugin);
    let proc = &*process;
    // Defensive only — a well-behaved host never exceeds this (matches
    // `effects::MAX_BLOCK_FRAMES` on the host side), but the oversampled
    // path's scratch buffers are sized for it up front, so this clamp
    // is what actually keeps that guarantee true regardless.
    let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

    // Bucket every incoming param-value event by its own sample offset
    // once, up front — cheap at the tiny event counts a parametric EQ
    // actually sees per block, and keeps the per-band processing loop
    // below from re-scanning the whole event list once per band.
    let mut type_or_slope_changed = [false; BAND_COUNT];
    let mut band_events: Vec<Vec<ParamEvent>> = vec![Vec::new(); BAND_COUNT];
    if !proc.in_events.is_null() {
        let events = &*proc.in_events;
        let n = (events.size)(proc.in_events);
        for i in 0..n {
            let header = (events.get)(proc.in_events, i);
            if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            inst.apply_param_value(ev.param_id, ev.value);
            let band = (ev.param_id / 10) as usize;
            if band < BAND_COUNT {
                match ev.param_id % 10 {
                    SLOT_TYPE | SLOT_SLOPE => type_or_slope_changed[band] = true,
                    _ => {
                        if let Some(e) = decode_band_event(ev.param_id, (*header).time as usize, ev.value) {
                            band_events[band].push(e);
                        }
                    }
                }
            }
        }
    }

    // A Type/Slope change has no meaningful glide (see
    // `PluginInstance::last_band_type`'s own doc comment) — applied
    // directly to the running filter rather than through `biquad`'s own
    // smoothed-`ParamEvent` path, once per block, not per sample.
    for band in 0..BAND_COUNT {
        if !type_or_slope_changed[band] {
            continue;
        }
        let band_type = BandType::from_param_value(inst.band_params[band].band_type.get() as f64);
        let stages = inst.band_params[band].slope_stages.get().round().clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
        inst.last_band_type[band] = band_type;
        inst.last_slope_stages[band] = stages;
        if let BandType::Filter(kind) = band_type {
            if let Some(bands) = &mut inst.bands_l {
                bands[band].set_kind(kind);
                bands[band].set_stage_count(stages);
            }
            if let Some(bands) = &mut inst.bands_r {
                bands[band].set_kind(kind);
                bands[band].set_stage_count(stages);
            }
        }
    }

    let latency_before = inst.current_latency_samples();

    let mode_is_linear = inst.mode.get() >= 0.5;
    let any_band_param_changed = type_or_slope_changed.iter().any(|&c| c) || band_events.iter().any(|events| !events.is_empty());
    if mode_is_linear {
        let selected_precision = inst.selected_precision_index();
        if !inst.linear_phase_active || inst.linear_phase_precision_index != selected_precision || inst.linear_phase_l.is_none() {
            inst.linear_phase_precision_index = selected_precision;
            inst.rebuild_linear_phase_channels();
        } else if any_band_param_changed {
            inst.design_and_apply_linear_phase_ir(false);
        }
        inst.linear_phase_active = true;
    } else if inst.linear_phase_active {
        // Switched back to Standard — the biquad smoothers weren't
        // ticking while Linear Phase was live, so they need the same
        // fresh-snap rebuild `rebuild_bands_for_current_oversampling_
        // state` already gives an oversampling engage/disengage.
        inst.linear_phase_active = false;
        inst.rebuild_bands_for_current_oversampling_state();
    } else if inst.any_band_needs_oversampling() != inst.oversampling_active {
        // Phase 5: switch the whole plugin in or out of 2x oversampling
        // as the active bands' own frequencies cross roughly fs/4 (only
        // a Standard-mode concern — see `plans/F.ParametricEq.md`'s own
        // "independent of Linear Phase") — rare in practice, so this
        // only rebuilds the filter cascade on an actual transition, not
        // every block.
        inst.rebuild_bands_for_current_oversampling_state();
    }

    if inst.current_latency_samples() != latency_before && !inst.host.is_null() {
        // Thread-safe per `clap.latency`'s own spec — the correct way
        // to ask for a re-query from inside `process()` itself (calling
        // a host's `clap_host_latency::changed` directly would violate
        // its own [main-thread] requirement). See this crate's own
        // top-of-file doc comment for the honest limitation that this
        // app's own host doesn't act on it yet.
        ((*inst.host).request_restart)(inst.host);
    }

    if proc.audio_inputs_count == 0 || proc.audio_outputs_count == 0 || frame_count == 0 {
        return CLAP_PROCESS_CONTINUE;
    }
    let input = &*proc.audio_inputs;
    let output = &mut *proc.audio_outputs;
    if input.channel_count < 2 || output.channel_count < 2 || input.data32.is_null() || output.data32.is_null() {
        return CLAP_PROCESS_CONTINUE;
    }
    let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
    let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
    let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
    let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

    let in_gain = db_to_linear(inst.input_gain_db.get());
    let out_gain = db_to_linear(inst.output_gain_db.get());
    for i in 0..frame_count {
        out_l[i] = in_l[i] * in_gain;
        out_r[i] = in_r[i] * in_gain;
    }

    if inst.linear_phase_active {
        // `LinearPhaseChannel::process` can't work in place (its own
        // internal chunk staging needs a distinct source), so `out_l`/
        // `out_r` (already input-gain-scaled) get copied into a plain
        // scratch buffer first.
        inst.lp_in_scratch_l[..frame_count].copy_from_slice(out_l);
        inst.lp_in_scratch_r[..frame_count].copy_from_slice(out_r);
        if let Some(ch) = &mut inst.linear_phase_l {
            ch.process(&inst.lp_in_scratch_l[..frame_count], out_l);
        }
        if let Some(ch) = &mut inst.linear_phase_r {
            ch.process(&inst.lp_in_scratch_r[..frame_count], out_r);
        }
    } else if inst.oversampling_active {
        // Event sample offsets are relative to the block as delivered
        // (at the session rate) — doubled in place so they still land
        // on the right sample once the block itself is upsampled to 2x
        // length. Mutated in place rather than built into a new `Vec`
        // to keep this audio-thread path allocation-free.
        for events in band_events.iter_mut() {
            for e in events.iter_mut() {
                e.sample_offset *= 2;
            }
        }

        let os_len = frame_count * 2;
        inst.oversample_l.upsample(out_l, &mut inst.os_scratch_l[..os_len]);
        inst.oversample_r.upsample(out_r, &mut inst.os_scratch_r[..os_len]);

        if let (Some(bands_l), Some(bands_r)) = (&mut inst.bands_l, &mut inst.bands_r) {
            for band in 0..BAND_COUNT {
                if inst.last_band_type[band] == BandType::Off {
                    continue;
                }
                biquad::process_block(&mut bands_l[band], &mut inst.os_scratch_l[..os_len], &band_events[band]);
                biquad::process_block(&mut bands_r[band], &mut inst.os_scratch_r[..os_len], &band_events[band]);
            }
        }

        inst.oversample_l.downsample(&inst.os_scratch_l[..os_len], out_l);
        inst.oversample_r.downsample(&inst.os_scratch_r[..os_len], out_r);
    } else if let (Some(bands_l), Some(bands_r)) = (&mut inst.bands_l, &mut inst.bands_r) {
        for band in 0..BAND_COUNT {
            if inst.last_band_type[band] == BandType::Off {
                continue;
            }
            biquad::process_block(&mut bands_l[band], out_l, &band_events[band]);
            biquad::process_block(&mut bands_r[band], out_r, &band_events[band]);
        }
    }

    if out_gain != 1.0 {
        for i in 0..frame_count {
            out_l[i] *= out_gain;
            out_r[i] *= out_gain;
        }
    }

    CLAP_PROCESS_CONTINUE
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

// ============================================================
// clap.latency — see `PluginInstance::oversampling_active` and
// `oversample::OVERSAMPLE_LATENCY_SAMPLES`.
// ============================================================

unsafe extern "C" fn latency_get(plugin: *const ClapPlugin) -> u32 {
    instance_of(plugin).current_latency_samples()
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

unsafe extern "C" fn plugin_get_extension(_plugin: *const ClapPlugin, id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE_EXT as *const ClapPluginState as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &LATENCY_EXT as *const ClapPluginLatency as *const c_void
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

// ============================================================
// clap.audio-ports — one stereo input, one stereo output
// ============================================================

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn audio_ports_get(_plugin: *const ClapPlugin, index: u32, is_input: bool, info: *mut ClapAudioPortInfo) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = 0;
    true
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts { count: audio_ports_count, get: audio_ports_get };

// ============================================================
// clap.params
// ============================================================

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    TOTAL_PARAM_COUNT
}

unsafe extern "C" fn params_get_info(_plugin: *const ClapPlugin, index: u32, info: *mut ClapParamInfo) -> bool {
    let Some(id) = param_id_at_index(index) else { return false };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = id;
    info.cookie = std::ptr::null_mut();

    if id == PARAM_INPUT_GAIN || id == PARAM_OUTPUT_GAIN {
        write_c_string(&mut info.name, if id == PARAM_INPUT_GAIN { "Input Gain" } else { "Output Gain" });
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE;
        info.min_value = GAIN_MIN_DB;
        info.max_value = GAIN_MAX_DB;
        info.default_value = 0.0;
        return true;
    }
    if id == PARAM_MODE {
        write_c_string(&mut info.name, "Mode");
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
        info.min_value = 0.0;
        info.max_value = 1.0;
        info.default_value = 0.0;
        return true;
    }
    if id == PARAM_PRECISION {
        write_c_string(&mut info.name, "Precision");
        write_c_string(&mut info.module, "");
        info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
        info.min_value = 0.0;
        info.max_value = (linear_phase::PRECISION_IR_LENS.len() - 1) as f64;
        info.default_value = 1.0;
        return true;
    }

    let band = (id / 10) as usize;
    let Some(zone) = BAND_ZONE_NAMES.get(band) else { return false };
    write_c_string(&mut info.module, zone);
    match id % 10 {
        SLOT_TYPE => {
            write_c_string(&mut info.name, &format!("Band {} Type", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = FILTER_KIND_ORDER.len() as f64;
            info.default_value = BandType::Filter(DEFAULT_BAND_KINDS[band]).to_param_value();
        }
        SLOT_FREQ => {
            write_c_string(&mut info.name, &format!("Band {} Freq", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = FREQ_MIN_HZ;
            info.max_value = FREQ_MAX_HZ;
            info.default_value = DEFAULT_BAND_FREQS_HZ[band] as f64;
        }
        SLOT_GAIN => {
            write_c_string(&mut info.name, &format!("Band {} Gain", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = GAIN_MIN_DB;
            info.max_value = GAIN_MAX_DB;
            info.default_value = 0.0;
        }
        SLOT_Q => {
            write_c_string(&mut info.name, &format!("Band {} Q", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = Q_MIN;
            info.max_value = Q_MAX;
            info.default_value = DEFAULT_Q as f64;
        }
        SLOT_SLOPE => {
            write_c_string(&mut info.name, &format!("Band {} Slope", band + 1));
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = MIN_SLOPE_STAGES;
            info.max_value = MAX_SLOPE_STAGES;
            info.default_value = 1.0;
        }
        _ => return false,
    }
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
    let text = if param_id == PARAM_INPUT_GAIN || param_id == PARAM_OUTPUT_GAIN {
        format!("{value:+.1} dB")
    } else if param_id == PARAM_MODE {
        if value >= 0.5 { "Linear Phase".to_string() } else { "Standard".to_string() }
    } else if param_id == PARAM_PRECISION {
        let index = (value.round() as usize).min(linear_phase::PRECISION_IR_LENS.len() - 1);
        let ir_len = linear_phase::PRECISION_IR_LENS[index];
        let label = ["Low", "Medium", "High"].get(index).copied().unwrap_or("");
        format!("{label} ({ir_len})")
    } else if param_id % 10 == SLOT_TYPE {
        BandType::from_param_value(value).label().to_string()
    } else if param_id % 10 == SLOT_FREQ {
        format!("{value:.1} Hz")
    } else if param_id % 10 == SLOT_GAIN {
        format!("{value:+.1} dB")
    } else if param_id % 10 == SLOT_Q {
        format!("{value:.2}")
    } else if param_id % 10 == SLOT_SLOPE {
        format!("{} dB/oct", (value.round() as i32) * 12)
    } else {
        return false;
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
    // Accepts a plain leading number ("6", "-3.5dB", "1200 Hz", ...) —
    // good enough for a host's generic type-a-value box; this plugin's
    // own future GUI (phase 3) won't route through text entry at all
    // for most of these (drag/scroll on the graph instead).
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
// clap.state — a small fixed-layout binary format: a magic+version
// header, then every parameter's own f64 value in `param_id_at_index`
// order. No serde/JSON — this plugin has exactly one thing to persist
// (a flat list of known-count floats), so a hand-rolled format is both
// simpler and keeps the dependency list at zero.
// ============================================================

const STATE_MAGIC: u32 = 0x5350_4551; // "SPEQ"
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
    for index in 0..TOTAL_PARAM_COUNT {
        let id = param_id_at_index(index).unwrap();
        let value = inst.param_value(id).unwrap_or(0.0);
        if !stream_write_all(stream, &value.to_le_bytes()) {
            return false;
        }
    }
    true
}

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let inst = instance_of(plugin);
    let mut header = [0u8; 8];
    if !stream_read_exact(stream, &mut header) {
        return false;
    }
    let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if magic != STATE_MAGIC || version != STATE_VERSION {
        return false;
    }
    for index in 0..TOTAL_PARAM_COUNT {
        let mut buf = [0u8; 8];
        if !stream_read_exact(stream, &mut buf) {
            return false;
        }
        let value = f64::from_le_bytes(buf);
        let id = param_id_at_index(index).unwrap();
        inst.apply_param_value(id, value);
    }
    // `process()`'s own Type/Slope handling only reacts to a live event
    // arriving in that block's own event stream — a preset load has no
    // such event, so if the plugin is already active (a preset switched
    // mid-playback, not just loaded once at startup before the first
    // `activate()`), the running filters need to be rebuilt right here
    // instead, the same way `activate()` itself builds them from
    // scratch. A full preset load resetting filter state (a soft click
    // instead of a continued tail) is expected, ordinary behavior for
    // any plugin's preset change, not a bug to smooth over.
    if inst.bands_l.is_some() {
        inst.rebuild_bands_for_current_oversampling_state();
    }
    true
}

static STATE_EXT: ClapPluginState = ClapPluginState { save: state_save, load: state_load };

// ============================================================
// Descriptor, factory, entry point
// ============================================================

const PLUGIN_ID: &CStr = c"com.slimphony.parametric-eq";
const PLUGIN_NAME: &CStr = c"Slimphony Parametric EQ";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"A 7-band parametric EQ (RBJ biquads)";
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_EQ: &CStr = c"equalizer";

/// Built once (`factory_get_plugin_descriptor`'s own `OnceLock`) and
/// leaked — every pointer inside the returned `ClapPluginDescriptor`
/// needs to stay valid for the rest of the process' lifetime, which is
/// exactly what a plain `'static` value already guarantees for
/// everything here except this one heap-allocated features array,
/// hence the explicit leak rather than a `static` array literal (which
/// would need its own `unsafe impl Sync` for no real benefit over
/// just building it here once).
fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(vec![FEATURE_AUDIO_EFFECT.as_ptr(), FEATURE_EQ.as_ptr(), std::ptr::null()].into_boxed_slice());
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
    // Leaked once, on first request, and reused after — the descriptor
    // just needs to outlive the process, same as every other `static`
    // here; there's exactly one plugin in this factory so there's
    // nothing to key a cache by.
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
