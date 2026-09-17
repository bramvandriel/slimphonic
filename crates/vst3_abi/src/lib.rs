//! Hand-transcribed VST3 COM/vtable ABI — the minimal slice needed to
//! host a **single-class** VST3 audio effect (one object implementing
//! `IComponent` + `IAudioProcessor` + `IEditController` together, the
//! common case most real-world plugins use — see `src/vst3_host.rs`'s
//! own doc comment for why the general "processor and controller are
//! two separate, possibly cross-process objects" case is out of scope
//! for this first pass), one main stereo audio bus, 32-bit float only,
//! no note/event input, no GUI embedding (`IPlugView`) yet.
//!
//! Every struct/constant here was transcribed field-for-field from the
//! authoritative headers at `github.com/steinbergmedia/vst3_pluginterfaces`
//! (now MIT-licensed — see `plans/M.VST3Review.md` section 4), the same
//! "read the real header, don't recall it" discipline `crates/clap_abi`'s
//! own doc comment already states, doubly important here: unlike CLAP's
//! plain C ABI, a wrong *method order* in one of these vtables is a
//! silent, exploitable memory-safety bug (a call through the wrong
//! function pointer), not just a logic bug.
//!
//! # Why this looks so different from `crates/clap_abi`
//!
//! CLAP is a flat struct of function pointers with no inheritance —
//! `crates/clap_abi` mirrors that directly. VST3 is COM-style: every
//! object exposes `FUnknown` (`queryInterface`/`addRef`/`release`) plus
//! whatever real interfaces it implements, discovered dynamically by
//! GUID (`TUID`, 16 raw bytes) rather than assumed up front. This
//! module still gets away with one plain `#[repr(C)]` struct per
//! interface (rather than needing real multiple-inheritance/vtable-
//! thunk machinery) for two different reasons depending on which side
//! of the call we're on:
//! - For interfaces the **plugin** implements (`IComponent`/
//!   `IAudioProcessor`/`IEditController`/`IPluginFactory`) — we only
//!   ever *call through* a pointer `queryInterface` handed back, and
//!   that pointer is already correctly adjusted by the plugin's own
//!   compiler to point at exactly that interface's own vtable. We never
//!   need to know how the plugin's own class combined several
//!   interfaces internally.
//! - For interfaces **we** implement (`IBStream`/`IParameterChanges`/
//!   `IParamValueQueue`, all host→plugin) — we author them fresh in
//!   Rust, so we simply never give one Rust object more than one
//!   vtable; nothing forces real multiple inheritance here.
//!
//! Also unlike CLAP: none of these interfaces declare a C++ virtual
//! destructor (deliberate COM-style design, precisely so this doesn't
//! need to be a concern) — every vtable here is *exactly*
//! `queryInterface`/`addRef`/`release` followed by each interface's own
//! methods in declaration order, with no hidden destructor slots to
//! account for.
//!
//! # `TUID` byte layout — the single easiest thing to get wrong here
//!
//! A VST3 interface/class id is 16 raw bytes, built from 4 `uint32`
//! "longs" via Steinberg's own `INLINE_UID` macro — which has **two
//! entirely different byte layouts** depending on the `COM_COMPATIBLE`
//! preprocessor flag: on Windows (`COM_COMPATIBLE == 1`) the first 8
//! bytes are byte-swapped to match a Windows `GUID` struct's own
//! in-memory layout; everywhere else (`COM_COMPATIBLE == 0`, verified
//! directly from `pluginterfaces/base/fplatform.h`'s own `#elif
//! __gnu_linux__` branch — this project only ever runs on Linux) all
//! four longs are stored as plain big-endian bytes, back to back. Using
//! the wrong one silently makes *every* `queryInterface` call in this
//! host fail (not crash — `kNoInterface`, so it would look like "this
//! plugin doesn't support the interface we need" rather than an
//! obviously-wrong-ABI symptom). `tuid()` below implements the Linux
//! layout only, on purpose.

use std::ffi::c_void;

// ============================================================
// Core types and result codes — from `pluginterfaces/base/funknown.h`.
// The result-code *values* differ from Windows too (Windows uses
// HRESULT-style magic numbers under `COM_COMPATIBLE`; this is the
// plain sequential-enum branch used everywhere else, confirmed from
// the same header).
// ============================================================

pub type TResult = i32;
pub type TBool = u8;
pub type TUid = [u8; 16];
/// `char16` — VST3 strings (`String128` and friends) are UTF-16, not
/// UTF-8/ASCII.
pub type Char16 = u16;

pub const K_NO_INTERFACE: TResult = -1;
pub const K_RESULT_OK: TResult = 0;
pub const K_RESULT_TRUE: TResult = 0;
pub const K_RESULT_FALSE: TResult = 1;
pub const K_INVALID_ARGUMENT: TResult = 2;
pub const K_NOT_IMPLEMENTED: TResult = 3;
#[allow(dead_code)]
pub const K_INTERNAL_ERROR: TResult = 4;
#[allow(dead_code)]
pub const K_NOT_INITIALIZED: TResult = 5;
#[allow(dead_code)]
pub const K_OUT_OF_MEMORY: TResult = 6;

/// Builds a 16-byte `TUID` from 4 big-endian `uint32` "longs" the same
/// way `INLINE_UID` does on Linux — see this module's own doc comment
/// for why this is *not* the same layout Windows uses, and why getting
/// it wrong is a silent, hard-to-diagnose failure rather than a crash.
const fn tuid(l1: u32, l2: u32, l3: u32, l4: u32) -> TUid {
    let a = l1.to_be_bytes();
    let b = l2.to_be_bytes();
    let c = l3.to_be_bytes();
    let d = l4.to_be_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3], d[0], d[1], d[2],
        d[3],
    ]
}

// The 4-long values themselves are quoted verbatim from each
// interface's own `DECLARE_CLASS_IID` line in the real headers.
pub const IID_IPLUGIN_FACTORY: TUid = tuid(0x7A4D811C, 0x52114A1F, 0xAED9D2EE, 0x0B43BF9F);
pub const IID_ICOMPONENT: TUid = tuid(0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802);
pub const IID_IAUDIO_PROCESSOR: TUid = tuid(0x42043F99, 0xB7DA453C, 0xA569E79D, 0x9AAEC33D);
pub const IID_IEDIT_CONTROLLER: TUid = tuid(0xDCD7BBE3, 0x7742448D, 0xA874AACC, 0x979C759E);

/// Every `FUnknown`-derived vtable starts with exactly these 3 methods,
/// in this order — every `*Vtbl` struct below repeats them inline as
/// its own first 3 fields (see this module's own doc comment for why
/// that's correct here rather than needing real multiple-inheritance
/// machinery). Kept as its own type purely for documentation; nothing
/// ever constructs a bare `FUnknownVtbl` value.
#[repr(C)]
pub struct FUnknownVtbl {
    pub query_interface:
        unsafe extern "C" fn(this: *mut c_void, iid: *const TUid, obj: *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(this: *mut c_void) -> u32,
    pub release: unsafe extern "C" fn(this: *mut c_void) -> u32,
}

// ============================================================
// IPluginFactory — `pluginterfaces/base/ipluginbase.h`. Just the base
// `IPluginFactory` (not `IPluginFactory2`/`3`, which add optional
// richer class metadata this host doesn't need yet).
// ============================================================

pub const PFACTORY_VENDOR_SIZE: usize = 64;
pub const PFACTORY_URL_SIZE: usize = 256;
pub const PFACTORY_EMAIL_SIZE: usize = 128;
pub const PCLASS_CATEGORY_SIZE: usize = 32;
pub const PCLASS_NAME_SIZE: usize = 64;

#[repr(C)]
pub struct PFactoryInfo {
    pub vendor: [u8; PFACTORY_VENDOR_SIZE],
    pub url: [u8; PFACTORY_URL_SIZE],
    pub email: [u8; PFACTORY_EMAIL_SIZE],
    pub flags: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PClassInfo {
    pub cid: TUid,
    pub cardinality: i32,
    pub category: [u8; PCLASS_CATEGORY_SIZE],
    pub name: [u8; PCLASS_NAME_SIZE],
}

#[repr(C)]
pub struct IPluginFactoryVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_factory_info: unsafe extern "C" fn(*mut c_void, *mut PFactoryInfo) -> TResult,
    pub count_classes: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_class_info: unsafe extern "C" fn(*mut c_void, i32, *mut PClassInfo) -> TResult,
    /// Spec'd as `FIDString` (`const char*`) for both `cid`/`_iid`, but
    /// the caller always passes a raw 16-byte `TUID` reinterpreted as
    /// that pointer type — modeled directly as `*const TUid` here since
    /// that's what it actually points at, not a NUL-terminated string.
    pub create_instance:
        unsafe extern "C" fn(*mut c_void, *const TUid, *const TUid, *mut *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IPluginFactory {
    pub vtbl: *const IPluginFactoryVtbl,
}

// ============================================================
// IComponent — `pluginterfaces/vst/ivstcomponent.h`. Inherits
// `IPluginBase` (`initialize`/`terminate`), which inherits `FUnknown` —
// both folded inline here as this vtable's own leading slots (see this
// module's own doc comment).
// ============================================================

pub const MEDIA_TYPE_AUDIO: i32 = 0;
/// `kEvent` — the event-bus media type an instrument's note input (and,
/// for a very few effects, MIDI-CC-driven parameter control) shows up
/// under, queried the same way as an audio bus via `get_bus_count`/
/// `get_bus_info` — see `vst3_host.rs`'s own instrument-detection code
/// (a class with a `kEvent`/input bus is treated as instrument-capable).
pub const MEDIA_TYPE_EVENT: i32 = 1;
pub const BUS_DIRECTION_INPUT: i32 = 0;
pub const BUS_DIRECTION_OUTPUT: i32 = 1;
pub const BUS_TYPE_MAIN: i32 = 0;

pub const STRING128_LEN: usize = 128;

#[repr(C)]
pub struct BusInfo {
    pub media_type: i32,
    pub direction: i32,
    pub channel_count: i32,
    pub name: [Char16; STRING128_LEN],
    pub bus_type: i32,
    pub flags: u32,
}

impl Default for BusInfo {
    fn default() -> Self {
        // SAFETY: an all-zero `BusInfo` is a valid bit pattern for
        // every field (`i32`/`u32`/`u16` all accept `0`) — cheaper and
        // less error-prone than listing every field by hand for what's
        // purely an out-parameter scratch buffer.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct IComponentVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub terminate: unsafe extern "C" fn(*mut c_void) -> TResult,
    pub get_controller_class_id: unsafe extern "C" fn(*mut c_void, *mut TUid) -> TResult,
    pub set_io_mode: unsafe extern "C" fn(*mut c_void, i32) -> TResult,
    pub get_bus_count: unsafe extern "C" fn(*mut c_void, i32, i32) -> i32,
    pub get_bus_info: unsafe extern "C" fn(*mut c_void, i32, i32, i32, *mut BusInfo) -> TResult,
    pub get_routing_info: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> TResult,
    pub activate_bus: unsafe extern "C" fn(*mut c_void, i32, i32, i32, TBool) -> TResult,
    pub set_active: unsafe extern "C" fn(*mut c_void, TBool) -> TResult,
    pub set_state: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub get_state: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IComponent {
    pub vtbl: *const IComponentVtbl,
}

// ============================================================
// IAudioProcessor — `pluginterfaces/vst/ivstaudioprocessor.h`. Inherits
// `FUnknown` directly (not `IPluginBase` — no `initialize`/`terminate`
// slots here).
// ============================================================

pub const SAMPLE_SIZE_32: i32 = 0;
#[allow(dead_code)]
pub const SAMPLE_SIZE_64: i32 = 1;

#[repr(C)]
pub struct ProcessSetup {
    pub process_mode: i32,
    pub symbolic_sample_size: i32,
    pub max_samples_per_block: i32,
    pub sample_rate: f64,
}

#[repr(C)]
pub struct AudioBusBuffers {
    pub num_channels: i32,
    pub silence_flags: u64,
    /// The spec's own field is a C union (`channelBuffers32`/`
    /// channelBuffers64`) — this host only ever requests/handles 32-bit
    /// float (`SAMPLE_SIZE_32`), so this is typed directly as the
    /// `Sample32**` variant rather than modeling the union generically.
    pub channel_buffers32: *mut *mut f32,
}

#[repr(C)]
#[derive(Default)]
pub struct ProcessContext {
    pub state: u32,
    pub sample_rate: f64,
    pub project_time_samples: i64,
    pub system_time: i64,
    pub continuous_time_samples: i64,
    pub project_time_music: f64,
    pub bar_position_music: f64,
    pub cycle_start_music: f64,
    pub cycle_end_music: f64,
    pub tempo: f64,
    pub time_sig_numerator: i32,
    pub time_sig_denominator: i32,
    // `Chord` (3 bytes: key note, root note, chord mask) — never
    // populated by this host, but its own space still needs to exist
    // in the struct so every *following* field lands at the offset a
    // real plugin expects.
    pub chord_key_note: u8,
    pub chord_root_note: u8,
    pub chord_mask: i16,
    pub smpte_offset_subframes: i32,
    pub frame_rate_fps: u32,
    pub frame_rate_flags: u32,
    pub samples_to_next_clock: i32,
}

pub const PROCESS_CONTEXT_PLAYING: u32 = 1 << 1;
pub const PROCESS_CONTEXT_TEMPO_VALID: u32 = 1 << 10;
pub const PROCESS_CONTEXT_TIME_SIG_VALID: u32 = 1 << 13;

#[repr(C)]
pub struct ProcessData {
    pub process_mode: i32,
    pub symbolic_sample_size: i32,
    pub num_samples: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub inputs: *mut AudioBusBuffers,
    pub outputs: *mut AudioBusBuffers,
    pub input_parameter_changes: *mut c_void,
    pub output_parameter_changes: *mut c_void,
    pub input_events: *mut c_void,
    pub output_events: *mut c_void,
    pub process_context: *mut ProcessContext,
}

#[repr(C)]
pub struct IAudioProcessorVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub set_bus_arrangements:
        unsafe extern "C" fn(*mut c_void, *mut u64, i32, *mut u64, i32) -> TResult,
    pub get_bus_arrangement: unsafe extern "C" fn(*mut c_void, i32, i32, *mut u64) -> TResult,
    pub can_process_sample_size: unsafe extern "C" fn(*mut c_void, i32) -> TResult,
    pub get_latency_samples: unsafe extern "C" fn(*mut c_void) -> u32,
    pub setup_processing: unsafe extern "C" fn(*mut c_void, *mut ProcessSetup) -> TResult,
    pub set_processing: unsafe extern "C" fn(*mut c_void, TBool) -> TResult,
    pub process: unsafe extern "C" fn(*mut c_void, *mut ProcessData) -> TResult,
    pub get_tail_samples: unsafe extern "C" fn(*mut c_void) -> u32,
}

#[repr(C)]
pub struct IAudioProcessor {
    pub vtbl: *const IAudioProcessorVtbl,
}

// ============================================================
// IEditController — `pluginterfaces/vst/ivsteditcontroller.h`. Inherits
// `IPluginBase` like `IComponent` does. `createView` is declared (so
// later slots keep the right offsets) but this host never calls it —
// no GUI embedding yet, see this module's own doc comment.
// ============================================================

pub const PARAM_ID_INVALID: u32 = u32::MAX;

#[repr(C)]
pub struct ParameterInfo {
    pub id: u32,
    pub title: [Char16; STRING128_LEN],
    pub short_title: [Char16; STRING128_LEN],
    pub units: [Char16; STRING128_LEN],
    pub step_count: i32,
    pub default_normalized_value: f64,
    pub unit_id: i32,
    pub flags: i32,
}

impl Default for ParameterInfo {
    fn default() -> Self {
        // SAFETY: same reasoning as `BusInfo`'s own `Default` impl —
        // every field accepts an all-zero bit pattern.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct IEditControllerVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub terminate: unsafe extern "C" fn(*mut c_void) -> TResult,
    pub set_component_state: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub set_state: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub get_state: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub get_parameter_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_parameter_info: unsafe extern "C" fn(*mut c_void, i32, *mut ParameterInfo) -> TResult,
    pub get_param_string_by_value:
        unsafe extern "C" fn(*mut c_void, u32, f64, *mut Char16) -> TResult,
    pub get_param_value_by_string:
        unsafe extern "C" fn(*mut c_void, u32, *mut Char16, *mut f64) -> TResult,
    pub normalized_param_to_plain: unsafe extern "C" fn(*mut c_void, u32, f64) -> f64,
    pub plain_param_to_normalized: unsafe extern "C" fn(*mut c_void, u32, f64) -> f64,
    pub get_param_normalized: unsafe extern "C" fn(*mut c_void, u32) -> f64,
    pub set_param_normalized: unsafe extern "C" fn(*mut c_void, u32, f64) -> TResult,
    pub set_component_handler: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub create_view: unsafe extern "C" fn(*mut c_void, *const u8) -> *mut c_void,
}

#[repr(C)]
pub struct IEditController {
    pub vtbl: *const IEditControllerVtbl,
}

// ============================================================
// IBStream — `pluginterfaces/base/ibstream.h`. Host-*implemented*
// (handed to the plugin for `getState`/`setState`), not queried from
// the plugin — see this module's own doc comment on why that means we
// never need this interface's own `TUID` constant. `src/vst3_host.rs`
// owns the real `read`/`write`/`seek`/`tell` function bodies and the
// one `static IBSTREAM_VTBL` every instance points at.
// ============================================================

#[repr(C)]
pub struct IBStreamVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub read: unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> TResult,
    pub write: unsafe extern "C" fn(*mut c_void, *const c_void, i32, *mut i32) -> TResult,
    pub seek: unsafe extern "C" fn(*mut c_void, i64, i32, *mut i64) -> TResult,
    pub tell: unsafe extern "C" fn(*mut c_void, *mut i64) -> TResult,
}

// ============================================================
// IParameterChanges / IParamValueQueue —
// `pluginterfaces/vst/ivstparameterchanges.h`. Also host-implemented —
// this host builds one of each per `process()` call to deliver knob-
// driven parameter changes into the plugin (the same job `clap_host.
// rs`'s own flat `EventList` does for CLAP, just shaped as VST3's own
// nested per-parameter-queue convention instead — see `plans/M.
// VST3Review.md` section 2.5).
// ============================================================

#[repr(C)]
pub struct IParamValueQueueVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_parameter_id: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_point_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_point: unsafe extern "C" fn(*mut c_void, i32, *mut i32, *mut f64) -> TResult,
    pub add_point: unsafe extern "C" fn(*mut c_void, i32, f64, *mut i32) -> TResult,
}

#[repr(C)]
pub struct IParameterChangesVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_parameter_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_parameter_data: unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void,
    pub add_parameter_data: unsafe extern "C" fn(*mut c_void, *const u32, *mut i32) -> *mut c_void,
}

// ============================================================
// Event / IEventList — `pluginterfaces/vst/ivstevents.h`. Also host-
// implemented, same role `IParameterChanges` plays for knob-driven
// params: this host builds one per `process()` call to deliver queued
// note-on/note-off events into a hosted VST3 *instrument*'s event input
// bus (`vst3_host.rs`'s own `Vst3Instrument`) — see that module's own
// doc comment for the note-event build/drain loop this feeds.
// ============================================================

/// `Event::type` values this host ever constructs — the spec's own
/// `EventTypes` enum has several more (`kDataEvent`, `kPolyPressureEvent`,
/// note-expression/chord/scale/legacy-MIDI-CC variants) that a first-pass
/// "just get notes flowing" host has no need to emit.
pub const K_NOTE_ON_EVENT: u16 = 0;
pub const K_NOTE_OFF_EVENT: u16 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NoteOnEvent {
    pub channel: i16,
    pub pitch: i16,
    pub tuning: f32,
    pub velocity: f32,
    pub length: i32,
    pub note_id: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NoteOffEvent {
    pub channel: i16,
    pub pitch: i16,
    pub velocity: f32,
    pub note_id: i32,
    pub tuning: f32,
}

/// The real `Event::type` union has ten variants total (`NoteOnEvent`/
/// `NoteOffEvent`/`DataEvent`/`PolyPressureEvent`/three note-expression
/// variants/`ChordEvent`/`ScaleEvent`/`LegacyMIDICCOutEvent`) — several
/// of which (`DataEvent`, `ChordEvent`, `ScaleEvent`) carry a raw
/// pointer field, which is why the union's own real alignment is 8, not
/// 4. This host only ever *writes* a `NoteOnEvent`/`NoteOffEvent` (20
/// and 16 bytes respectively) into a plugin-owned `Event` — modeled here
/// as a right-sized, correctly-*aligned* byte buffer rather than a full
/// Rust `union` of every real variant: `#[repr(C, align(8))]` makes
/// Rust's own struct-layout algorithm insert the same padding before
/// this field inside `Event` that the real, fully-modeled union would
/// (see `Event`'s own doc comment) — the two known variants this host
/// constructs always fit inside `bytes`, and every write happens at
/// offset 0 relative to the union's own start, so this is safe
/// regardless of how much larger the real union's *other*, unmodeled
/// variants might be.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct EventData {
    pub bytes: [u8; 32],
}

impl EventData {
    pub fn note_on(e: NoteOnEvent) -> Self {
        let mut d = EventData { bytes: [0; 32] };
        // SAFETY: `NoteOnEvent` is 20 bytes, well within the 32-byte
        // buffer, and `EventData`'s own `align(8)` matches `NoteOnEvent`'s
        // natural alignment (4) or exceeds it, so this write is in-bounds
        // and correctly aligned.
        unsafe { std::ptr::write(d.bytes.as_mut_ptr() as *mut NoteOnEvent, e) };
        d
    }
    pub fn note_off(e: NoteOffEvent) -> Self {
        let mut d = EventData { bytes: [0; 32] };
        unsafe { std::ptr::write(d.bytes.as_mut_ptr() as *mut NoteOffEvent, e) };
        d
    }
}

/// `pluginterfaces/vst/ivstevents.h`'s own `Event` struct. `ppq_position`
/// is `TQuarterNotes` (a plain `double`); never populated by this host
/// (no `flags` bit ever marks it valid), kept only so every *following*
/// field — `flags`/`type`/the union itself — lands at the real offset a
/// plugin expects.
#[repr(C)]
pub struct Event {
    pub bus_index: i32,
    pub sample_offset: i32,
    pub ppq_position: f64,
    pub flags: u16,
    pub event_type: u16,
    pub data: EventData,
}

pub const IID_IEVENT_LIST: TUid = tuid(0x3A2C4214, 0x346349FE, 0xB2C4F397, 0xB9695A44);

#[repr(C)]
pub struct IEventListVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_event_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_event: unsafe extern "C" fn(*mut c_void, i32, *mut Event) -> TResult,
    pub add_event: unsafe extern "C" fn(*mut c_void, *mut Event) -> TResult,
}

// ============================================================
// IMidiMapping — `pluginterfaces/vst/ivstmidicontrollers.h`/
// `ivsteditcontroller.h`. Queried from the plugin (in practice,
// implemented by the edit controller) at instantiate time — see
// `vst3_host.rs`'s own doc comment on why pitch bend needs it: VST3 has
// no raw-MIDI passthrough event the way CLAP's `CLAP_EVENT_MIDI` does,
// so a host-side pitch-bend/CC message is delivered by translating it
// into an ordinary parameter change on whatever `ParamID` the plugin
// itself names for that "virtual" MIDI controller number, via the same
// `IParamValueQueue` mechanism every other parameter change already
// uses.
// ============================================================

pub const IID_IMIDI_MAPPING: TUid = tuid(0xDF0FF9F7, 0x49B74669, 0xB63AB732, 0x7ADBF5E5);

/// `ControllerNumbers::kPitchBend` — one of a handful of "virtual"
/// controller numbers (128 and up) `getMidiControllerAssignment` also
/// accepts alongside a real `0..127` MIDI CC number.
pub const CTRL_NUMBER_PITCH_BEND: i16 = 129;

#[repr(C)]
pub struct IMidiMappingVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// `busIndex`/`channel`/`midiControllerNumber` in, the mapped
    /// `ParamID` out (`kResultTrue` if this controller number is
    /// actually mapped to something).
    pub get_midi_controller_assignment:
        unsafe extern "C" fn(*mut c_void, i32, i16, i16, *mut u32) -> TResult,
}

// ============================================================
// Module entry points (Linux-specific) — a `.vst3` bundle's shared
// object must export these two C symbols in addition to
// `GetPluginFactory`; the host is required to call `ModuleEntry` right
// after `dlopen` (before ever touching `GetPluginFactory`) and `
// ModuleExit` right before `dlclose` — Linux has no standard module-
// load/unload hook the way Windows DllMain or macOS bundle loading do,
// so VST3's own Module Architecture spec mandates these explicitly for
// that platform.
// ============================================================

pub type ModuleEntryFn = unsafe extern "C" fn(shared_library_handle: *mut c_void) -> bool;
pub type ModuleExitFn = unsafe extern "C" fn() -> bool;
pub type GetPluginFactoryFn = unsafe extern "C" fn() -> *mut IPluginFactory;
