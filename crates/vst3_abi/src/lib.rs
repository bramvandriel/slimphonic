//! Hand-transcribed VST3 COM/vtable ABI: the slice needed to host one
//! main stereo bus, 32-bit float, with note input and no GUI embedding.
//! Transcribed field for field from `steinbergmedia/vst3_pluginterfaces`
//! (MIT, notice in `LICENSE-STEINBERG-VST3`); a wrong method order in a vtable is a silent memory-safety
//! bug, not a logic bug.
//!
//! Unlike CLAP's flat structs, VST3 is COM-style: every object exposes
//! `FUnknown` plus interfaces discovered by GUID. One plain `#[repr(C)]`
//! struct per interface still works: for plugin-implemented interfaces
//! we only call through a pointer `queryInterface` already adjusted,
//! and for host-implemented ones we never give one Rust object more
//! than one vtable. No interface has a virtual destructor, so every
//! vtable is exactly `queryInterface`/`addRef`/`release` then the
//! interface's methods in declaration order.
//!
//! `TUID` layout: `INLINE_UID` byte-swaps the first 8 bytes on Windows
//! (`COM_COMPATIBLE`); on Linux all four longs are plain big-endian.
//! The wrong layout makes every `queryInterface` fail silently with
//! `kNoInterface`. `tuid()` lays a TUID out for the system this crate is
//! built for; [`canonical`] and [`from_canonical`] convert to and from the
//! four longs' big-endian bytes, the form a class id is written as text in.

use std::ffi::c_void;

/// Whether this build uses the SDK's COM-compatible layout and result codes
/// (`COM_COMPATIBLE` in `funknown.h`): on Windows.
pub const COM_COMPATIBLE: bool = cfg!(windows);

// Core types and result codes (`funknown.h`): the plain sequential-enum
// values, or on Windows the HRESULT ones (`E_NOINTERFACE`, ...).

pub type TResult = i32;
pub type TBool = u8;
pub type TUid = [u8; 16];
/// `char16` — VST3 strings (`String128` and friends) are UTF-16, not
/// UTF-8/ASCII.
pub type Char16 = u16;

/// The base `FUnknown` interface's own IID (`funknown.h`) -- the real
/// COM `IUnknown` GUID `{00000000-0000-0000-C000-000000000046}`. Needed
/// once a host-implemented object's own `queryInterface` has to answer
/// it correctly rather than the earlier host objects' blanket
/// `K_NO_INTERFACE` stub (safe only because nothing ever re-queried
/// them).
pub const IID_FUNKNOWN: TUid = tuid(0x00000000, 0x00000000, 0xC0000000, 0x00000046);

pub const K_RESULT_OK: TResult = 0;
pub const K_RESULT_TRUE: TResult = 0;
pub const K_RESULT_FALSE: TResult = 1;
#[cfg(not(windows))]
mod result_codes {
    use super::TResult;
    pub const K_NO_INTERFACE: TResult = -1;
    pub const K_INVALID_ARGUMENT: TResult = 2;
    pub const K_NOT_IMPLEMENTED: TResult = 3;
    pub const K_INTERNAL_ERROR: TResult = 4;
    pub const K_NOT_INITIALIZED: TResult = 5;
    pub const K_OUT_OF_MEMORY: TResult = 6;
}
#[cfg(windows)]
mod result_codes {
    use super::TResult;
    pub const K_NO_INTERFACE: TResult = 0x8000_4002_u32 as TResult; // E_NOINTERFACE
    pub const K_INVALID_ARGUMENT: TResult = 0x8007_0057_u32 as TResult; // E_INVALIDARG
    pub const K_NOT_IMPLEMENTED: TResult = 0x8000_4001_u32 as TResult; // E_NOTIMPL
    pub const K_INTERNAL_ERROR: TResult = 0x8000_4005_u32 as TResult; // E_FAIL
    pub const K_NOT_INITIALIZED: TResult = 0x8000_FFFF_u32 as TResult; // E_UNEXPECTED
    pub const K_OUT_OF_MEMORY: TResult = 0x8007_000E_u32 as TResult; // E_OUTOFMEMORY
}
pub use result_codes::*;

/// The four longs' big-endian bytes, in order: Linux's `INLINE_UID`, and the
/// text form of a class id on every system.
const fn big_endian(l1: u32, l2: u32, l3: u32, l4: u32) -> [u8; 16] {
    let a = l1.to_be_bytes();
    let b = l2.to_be_bytes();
    let c = l3.to_be_bytes();
    let d = l4.to_be_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3], d[0], d[1], d[2],
        d[3],
    ]
}

/// The COM layout from the big-endian one and back (it is its own inverse):
/// the first long little-endian, the next two 16-bit halves of the second
/// little-endian each, the last 8 bytes as they are.
pub const fn com_swap(t: [u8; 16]) -> [u8; 16] {
    [
        t[3], t[2], t[1], t[0], t[5], t[4], t[7], t[6], t[8], t[9], t[10], t[11], t[12], t[13],
        t[14], t[15],
    ]
}

/// A 16-byte `TUID` from the 4 longs of a `DECLARE_CLASS_IID` line, laid
/// out as `INLINE_UID` does on this system (see the module doc).
const fn tuid(l1: u32, l2: u32, l3: u32, l4: u32) -> TUid {
    from_canonical(big_endian(l1, l2, l3, l4))
}

/// `t` as the four longs' big-endian bytes: what a class id's text form spells.
pub const fn canonical(t: TUid) -> [u8; 16] {
    if COM_COMPATIBLE {
        com_swap(t)
    } else {
        t
    }
}

/// The `TUID` on this system whose text form is `c`.
pub const fn from_canonical(c: [u8; 16]) -> TUid {
    if COM_COMPATIBLE {
        com_swap(c)
    } else {
        c
    }
}

// The 4-long values themselves are quoted verbatim from each
// interface's own `DECLARE_CLASS_IID` line in the real headers.
pub const IID_IPLUGIN_FACTORY: TUid = tuid(0x7A4D811C, 0x52114A1F, 0xAED9D2EE, 0x0B43BF9F);
pub const IID_ICOMPONENT: TUid = tuid(0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802);
pub const IID_IAUDIO_PROCESSOR: TUid = tuid(0x42043F99, 0xB7DA453C, 0xA569E79D, 0x9AAEC33D);
pub const IID_IEDIT_CONTROLLER: TUid = tuid(0xDCD7BBE3, 0x7742448D, 0xA874AACC, 0x979C759E);

/// Every vtable starts with exactly these 3 methods; each `*Vtbl` below
/// repeats them inline. Documentation only; never constructed.
#[repr(C)]
pub struct FUnknownVtbl {
    pub query_interface:
        unsafe extern "C" fn(this: *mut c_void, iid: *const TUid, obj: *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(this: *mut c_void) -> u32,
    pub release: unsafe extern "C" fn(this: *mut c_void) -> u32,
}

// IPluginFactory (`ipluginbase.h`); `2` and `3` follow below.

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
    /// Spec'd as `FIDString` for `cid`/`_iid`, but always a raw 16-byte
    /// `TUID`; modeled as `*const TUid`.
    pub create_instance:
        unsafe extern "C" fn(*mut c_void, *const TUid, *const TUid, *mut *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IPluginFactory {
    pub vtbl: *const IPluginFactoryVtbl,
}

// IPluginFactory2 (`ipluginbase.h`): `IPluginFactory` plus `getClassInfo2`, whose
// `PClassInfo2` carries the `|`-separated sub-categories ("Instrument|Synth").

pub const IID_IPLUGIN_FACTORY2: TUid = tuid(0x0007B650, 0xF24B4C0B, 0xA464EDB9, 0xF00B2ABB);
pub const PCLASS_VENDOR_SIZE: usize = 64;
pub const PCLASS_VERSION_SIZE: usize = 64;
pub const PCLASS_SUB_CATEGORIES_SIZE: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PClassInfo2 {
    pub cid: TUid,
    pub cardinality: i32,
    pub category: [u8; PCLASS_CATEGORY_SIZE],
    pub name: [u8; PCLASS_NAME_SIZE],
    pub class_flags: u32,
    pub sub_categories: [u8; PCLASS_SUB_CATEGORIES_SIZE],
    pub vendor: [u8; PCLASS_VENDOR_SIZE],
    pub version: [u8; PCLASS_VERSION_SIZE],
    pub sdk_version: [u8; PCLASS_VERSION_SIZE],
}

/// `IPluginFactoryVtbl`'s slots, then `getClassInfo2`.
#[repr(C)]
pub struct IPluginFactory2Vtbl {
    pub base: IPluginFactoryVtbl,
    pub get_class_info2: unsafe extern "C" fn(*mut c_void, i32, *mut PClassInfo2) -> TResult,
}

// IPluginFactory3 (`ipluginbase.h`): `IPluginFactory2` plus `getClassInfoUnicode` (the
// UTF-16 `PClassInfoW`) and `setHostContext`.

pub const IID_IPLUGIN_FACTORY3: TUid = tuid(0x4555A2AB, 0xC1234E57, 0x9B122910, 0x36878931);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PClassInfoW {
    pub cid: TUid,
    pub cardinality: i32,
    pub category: [u8; PCLASS_CATEGORY_SIZE],
    pub name: [Char16; PCLASS_NAME_SIZE],
    pub class_flags: u32,
    pub sub_categories: [u8; PCLASS_SUB_CATEGORIES_SIZE],
    pub vendor: [Char16; PCLASS_VENDOR_SIZE],
    pub version: [Char16; PCLASS_VERSION_SIZE],
    pub sdk_version: [Char16; PCLASS_VERSION_SIZE],
}

/// `IPluginFactory2Vtbl`'s slots, then `getClassInfoUnicode` and `setHostContext`.
#[repr(C)]
pub struct IPluginFactory3Vtbl {
    pub base: IPluginFactory2Vtbl,
    pub get_class_info_unicode: unsafe extern "C" fn(*mut c_void, i32, *mut PClassInfoW) -> TResult,
    pub set_host_context: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
}

// IComponent (`ivstcomponent.h`): inherits `IPluginBase`
// (`initialize`/`terminate`), folded inline.

pub const MEDIA_TYPE_AUDIO: i32 = 0;
/// `kEvent`: the event-bus media type an instrument's note input shows
/// up under; a class with an event input bus is instrument-capable.
pub const MEDIA_TYPE_EVENT: i32 = 1;
pub const BUS_DIRECTION_INPUT: i32 = 0;
pub const BUS_DIRECTION_OUTPUT: i32 = 1;
pub const BUS_TYPE_MAIN: i32 = 0;
/// `kAux`: a bus that isn't the plugin's main signal (a sidechain input).
pub const BUS_TYPE_AUX: i32 = 1;
/// `SpeakerArrangement` bit masks: `kSpeakerL | kSpeakerR`, and `kSpeakerM`.
pub const SPEAKER_ARR_STEREO: u64 = 0b11;
pub const SPEAKER_ARR_MONO: u64 = 1 << 19;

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
        // SAFETY: all-zero is valid for every field; an out-parameter
        // scratch buffer.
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

// IAudioProcessor (`ivstaudioprocessor.h`): inherits `FUnknown` directly.

pub const SAMPLE_SIZE_32: i32 = 0;
pub const SAMPLE_SIZE_64: i32 = 1;

/// `ProcessModes`: `kRealtime`, `kOffline` (`kPrefetch` is 1).
pub const PROCESS_MODE_REALTIME: i32 = 0;
pub const PROCESS_MODE_OFFLINE: i32 = 2;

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
    /// The spec's field is a union; this host only handles 32-bit float,
    /// so it's typed as the `Sample32**` variant.
    pub channel_buffers32: *mut *mut f32,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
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
    // `Chord` (3 bytes): never populated, but the space must exist so
    // later fields land at the right offsets.
    pub chord_key_note: u8,
    pub chord_root_note: u8,
    pub chord_mask: i16,
    pub smpte_offset_subframes: i32,
    pub frame_rate_fps: u32,
    pub frame_rate_flags: u32,
    pub samples_to_next_clock: i32,
}

// `ProcessContext::State` bits (`ivstprocesscontext.h`).
pub const PROCESS_CONTEXT_PLAYING: u32 = 1 << 1;
pub const PROCESS_CONTEXT_CYCLE_ACTIVE: u32 = 1 << 2;
pub const PROCESS_CONTEXT_RECORDING: u32 = 1 << 3;
pub const PROCESS_CONTEXT_SYSTEM_TIME_VALID: u32 = 1 << 8;
pub const PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID: u32 = 1 << 9;
pub const PROCESS_CONTEXT_TEMPO_VALID: u32 = 1 << 10;
pub const PROCESS_CONTEXT_BAR_POSITION_VALID: u32 = 1 << 11;
pub const PROCESS_CONTEXT_CYCLE_VALID: u32 = 1 << 12;
pub const PROCESS_CONTEXT_TIME_SIG_VALID: u32 = 1 << 13;
pub const PROCESS_CONTEXT_CONT_TIME_VALID: u32 = 1 << 17;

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

// IEditController (`ivsteditcontroller.h`): inherits `IPluginBase`.
// `createView` is declared for the offsets but never called.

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

// `ParameterInfo::ParameterFlags` (`ivsteditcontroller.h`).
pub const PARAM_CAN_AUTOMATE: i32 = 1;
pub const PARAM_IS_READ_ONLY: i32 = 1 << 1;
pub const PARAM_IS_WRAP_AROUND: i32 = 1 << 2;
pub const PARAM_IS_LIST: i32 = 1 << 3;
pub const PARAM_IS_HIDDEN: i32 = 1 << 4;
pub const PARAM_IS_PROGRAM_CHANGE: i32 = 1 << 15;
pub const PARAM_IS_BYPASS: i32 = 1 << 16;

// IUnitInfo (`ivstunits.h`): the controller's tree of units ("Osc 1",
// "Filter"), which `ParameterInfo::unitId` names. Only the units are read;
// the program-list half is declared for the offsets.

pub const IID_IUNIT_INFO: TUid = tuid(0x3D4BD6B5, 0x913A4FD2, 0xA886E768, 0xA5EB92C1);
/// `kRootUnitId`: the unit every parameter without one belongs to.
pub const ROOT_UNIT_ID: i32 = 0;
/// `kNoParentUnitId`: the root unit's parent.
pub const NO_PARENT_UNIT_ID: i32 = -1;

#[repr(C)]
pub struct UnitInfo {
    pub id: i32,
    pub parent_unit_id: i32,
    pub name: [Char16; STRING128_LEN],
    pub program_list_id: i32,
}

impl Default for UnitInfo {
    fn default() -> Self {
        // SAFETY: every field accepts an all-zero bit pattern.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct IUnitInfoVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub get_unit_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_unit_info: unsafe extern "C" fn(*mut c_void, i32, *mut UnitInfo) -> TResult,
    pub get_program_list_count: unsafe extern "C" fn(*mut c_void) -> i32,
    pub get_program_list_info: unsafe extern "C" fn(*mut c_void, i32, *mut c_void) -> TResult,
    pub get_program_name: unsafe extern "C" fn(*mut c_void, i32, i32, *mut Char16) -> TResult,
    pub get_program_info:
        unsafe extern "C" fn(*mut c_void, i32, i32, *const u8, *mut Char16) -> TResult,
    pub has_program_pitch_names: unsafe extern "C" fn(*mut c_void, i32, i32) -> TResult,
    pub get_program_pitch_name:
        unsafe extern "C" fn(*mut c_void, i32, i32, i16, *mut Char16) -> TResult,
    pub get_selected_unit: unsafe extern "C" fn(*mut c_void) -> i32,
    pub select_unit: unsafe extern "C" fn(*mut c_void, i32) -> TResult,
    pub get_unit_by_bus: unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32, *mut i32) -> TResult,
    pub set_unit_program_data: unsafe extern "C" fn(*mut c_void, i32, i32, *mut c_void) -> TResult,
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

// IBStream (`ibstream.h`): host-implemented, handed to the plugin for
// `getState`/`setState`; `src/vst3_host.rs` owns the function bodies.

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

// IParameterChanges / IParamValueQueue (`ivstparameterchanges.h`):
// host-implemented, one of each per `process()` call to deliver
// parameter changes.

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

// Event / IEventList (`ivstevents.h`): host-implemented, one per
// `process()` call to deliver note events to an instrument's event bus.

/// The `Event::type` values this host constructs; the spec has several
/// more.
pub const K_NOTE_ON_EVENT: u16 = 0;
pub const K_NOTE_OFF_EVENT: u16 = 1;
/// `Event::EventFlags::kIsLive`: played live, not read from a sequence.
pub const EVENT_FLAG_IS_LIVE: u16 = 1;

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

/// The real `Event::type` union has ten variants, some with pointer
/// fields, so its alignment is 8; its largest, `NoteExpressionTextEvent`,
/// is 24 bytes, so the union is too and `Event` 48. This host only writes
/// `NoteOnEvent` (20 bytes) or `NoteOffEvent` (16) at offset 0, modeled as
/// a `#[repr(C, align(8))]` byte buffer of exactly that size: `getEvent`
/// writes a whole `Event` into the plugin's own, so a larger one overruns
/// it (u-he's synths crashed on their first note when it was 32).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct EventData {
    pub bytes: [u8; 24],
}

impl EventData {
    pub fn note_on(e: NoteOnEvent) -> Self {
        let mut d = EventData { bytes: [0; 24] };
        // SAFETY: 20 bytes fit the 24-byte buffer and the alignment matches
        // or exceeds `NoteOnEvent`'s.
        unsafe { std::ptr::write(d.bytes.as_mut_ptr() as *mut NoteOnEvent, e) };
        d
    }
    pub fn note_off(e: NoteOffEvent) -> Self {
        let mut d = EventData { bytes: [0; 24] };
        unsafe { std::ptr::write(d.bytes.as_mut_ptr() as *mut NoteOffEvent, e) };
        d
    }
}

/// `ivstevents.h`'s `Event`. `ppq_position` is never populated (no
/// `flags` bit marks it valid); kept for the following fields' offsets.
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

// IMidiMapping (`ivstmidicontrollers.h`): queried from the controller at
// instantiate time. VST3 has no raw-MIDI event, so pitch bend/CC is
// delivered as a parameter change on whatever `ParamID` the plugin names
// for that virtual controller number.

pub const IID_IMIDI_MAPPING: TUid = tuid(0xDF0FF9F7, 0x49B74669, 0xB63AB732, 0x7ADBF5E5);

/// `ControllerNumbers::kPitchBend`, one of the virtual controller
/// numbers (128 and up) `getMidiControllerAssignment` accepts.
pub const CTRL_NUMBER_PITCH_BEND: i16 = 129;
/// `ControllerNumbers::kAfterTouch` (channel pressure).
pub const CTRL_NUMBER_AFTER_TOUCH: i16 = 128;

#[repr(C)]
pub struct IMidiMappingVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// `busIndex`/`channel`/`midiControllerNumber` in, the mapped
    /// `ParamID` out (`kResultTrue` if mapped).
    pub get_midi_controller_assignment:
        unsafe extern "C" fn(*mut c_void, i32, i16, i16, *mut u32) -> TResult,
}

// IPlugView / IPlugFrame (`pluginterfaces/gui/iplugview.h`): the native
// GUI surface a VST3 controller creates, and the host callback object
// it's handed (via `IPlugView::setFrame`) to ask for a resize. Neither
// inherits anything beyond `FUnknown`.

pub const IID_IPLUG_VIEW: TUid = tuid(0x5BC32507, 0xD06049EA, 0xA6151B52, 0x2B755B29);
pub const IID_IPLUG_FRAME: TUid = tuid(0x367FAF01, 0xAFA94693, 0x8D4DA2A0, 0xED0882A3);

/// `IPlugView::attached`/`isPlatformTypeSupported`'s platform-type id
/// for X11 XEmbed -- a null-terminated `FIDString`, the same `const
/// char*` shape `clap_host.rs`'s own `CLAP_WINDOW_API_X11` already uses.
pub const K_PLATFORM_TYPE_X11_EMBED_WINDOW_ID: &[u8] = b"X11EmbedWindowID\0";
/// The same on Windows (the parent is an `HWND`) and on macOS (an `NSView*`).
pub const K_PLATFORM_TYPE_HWND: &[u8] = b"HWND\0";
pub const K_PLATFORM_TYPE_NSVIEW: &[u8] = b"NSView\0";

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ViewRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct IPlugViewVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub is_platform_type_supported: unsafe extern "C" fn(*mut c_void, *const u8) -> TResult,
    pub attached: unsafe extern "C" fn(*mut c_void, *mut c_void, *const u8) -> TResult,
    pub removed: unsafe extern "C" fn(*mut c_void) -> TResult,
    pub on_wheel: unsafe extern "C" fn(*mut c_void, f32) -> TResult,
    pub on_key_down: unsafe extern "C" fn(*mut c_void, Char16, i16, i16) -> TResult,
    pub on_key_up: unsafe extern "C" fn(*mut c_void, Char16, i16, i16) -> TResult,
    pub get_size: unsafe extern "C" fn(*mut c_void, *mut ViewRect) -> TResult,
    pub on_size: unsafe extern "C" fn(*mut c_void, *mut ViewRect) -> TResult,
    pub on_focus: unsafe extern "C" fn(*mut c_void, TBool) -> TResult,
    /// Spec'd `IPlugFrame*`; modeled as `*mut c_void` like every other
    /// interface pointer this host passes across the ABI boundary.
    pub set_frame: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub can_resize: unsafe extern "C" fn(*mut c_void) -> TResult,
    pub check_size_constraint: unsafe extern "C" fn(*mut c_void, *mut ViewRect) -> TResult,
}

#[repr(C)]
pub struct IPlugView {
    pub vtbl: *const IPlugViewVtbl,
}

#[repr(C)]
pub struct IPlugFrameVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Spec'd `IPlugView*`; see `IPlugViewVtbl::set_frame`'s own note.
    pub resize_view: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut ViewRect) -> TResult,
}

#[repr(C)]
pub struct IPlugFrame {
    pub vtbl: *const IPlugFrameVtbl,
}

// IPlugViewContentScaleSupport (`pluginterfaces/gui/
// iplugviewcontentscalesupport.h`): optional on the plugin's view. The
// host passes the display scale (`setContentScaleFactor`, before
// `attached` and on a change), as a CLAP plugin gets `clap.gui`'s
// `set_scale`; view sizes stay physical pixels on X11. The plugin then
// reports its scaled size through `getSize` (before `attached`) or
// `IPlugFrame::resizeView`. A JUCE editor on Linux, hosted, starts at
// scale 1.0 and follows only this factor, as it follows CLAP's.

pub const IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT: TUid =
    tuid(0x65ED9690, 0x8AC44525, 0x8AADEF7A, 0x72EA703F);

#[repr(C)]
pub struct IPlugViewContentScaleSupportVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub set_content_scale_factor: unsafe extern "C" fn(*mut c_void, f32) -> TResult,
}

#[repr(C)]
pub struct IPlugViewContentScaleSupport {
    pub vtbl: *const IPlugViewContentScaleSupportVtbl,
}

// Steinberg::Linux::{IEventHandler, ITimerHandler, IRunLoop}
// (`pluginterfaces/gui/iplugview.h`): on Linux there's no per-platform
// global event loop the way there is on Windows/macOS, so a plugin view
// depends entirely on the host servicing its own X11 connection's file
// descriptor and any timers it registers -- this host's counterpart to
// `clap.timer-support`, and mandatory (not optional) for a Linux view.

pub const IID_LINUX_IEVENT_HANDLER: TUid = tuid(0x561E65C9, 0x13A0496F, 0x813A2C35, 0x654D7983);
pub const IID_LINUX_ITIMER_HANDLER: TUid = tuid(0x10BDD94F, 0x41424774, 0x821FAD8F, 0xECA72CA9);
pub const IID_LINUX_IRUN_LOOP: TUid = tuid(0x18C35366, 0x97764F1A, 0x9C5B8385, 0x7A871389);

#[repr(C)]
pub struct IEventHandlerVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// `void`-returning in the spec, not `tresult`.
    pub on_fd_is_set: unsafe extern "C" fn(*mut c_void, i32),
}

#[repr(C)]
pub struct IEventHandler {
    pub vtbl: *const IEventHandlerVtbl,
}

#[repr(C)]
pub struct ITimerHandlerVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub on_timer: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
pub struct ITimerHandler {
    pub vtbl: *const ITimerHandlerVtbl,
}

#[repr(C)]
pub struct IRunLoopVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Spec'd `IEventHandler*`; see `IPlugViewVtbl::set_frame`'s own note.
    pub register_event_handler: unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> TResult,
    pub unregister_event_handler: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    /// Spec'd `ITimerHandler*`, `TimerInterval` (`uint64`) milliseconds.
    pub register_timer: unsafe extern "C" fn(*mut c_void, *mut c_void, u64) -> TResult,
    pub unregister_timer: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IRunLoop {
    pub vtbl: *const IRunLoopVtbl,
}

// IComponentHandler / IComponentHandler2 (`ivsteditcontroller.h`): the
// host callback a controller reports its own GUI's parameter edits
// through, and asks to restart (re-read all params, or recheck latency)
// when something coarser changed.

pub const IID_ICOMPONENT_HANDLER: TUid = tuid(0x93A0BEA3, 0x0BD045DB, 0x8E890B0C, 0xC1E46AC6);
pub const IID_ICOMPONENT_HANDLER2: TUid = tuid(0xF040B4B3, 0xA36045EC, 0xABCDC045, 0xB4D5A2CC);

// `RestartFlags` (`ivsteditcontroller.h`), every one; see
// `vst3_host/restart.rs` for what the host does with each.
/// `kReloadComponent`: reload the plugin (this host: in place, a cycle
/// plus a state round trip).
pub const RESTART_RELOAD_COMPONENT: i32 = 1 << 0;
/// `kIoChanged`: the bus configuration or count changed.
pub const RESTART_IO_CHANGED: i32 = 1 << 1;
/// `kParamValuesChanged`: re-read every parameter's value.
pub const RESTART_PARAM_VALUES_CHANGED: i32 = 1 << 2;
/// `kLatencyChanged`: `getLatencySamples` changes once reactivated.
pub const RESTART_LATENCY_CHANGED: i32 = 1 << 3;
/// `kParamTitlesChanged`: titles, defaults, step counts or flags.
pub const RESTART_PARAM_TITLES_CHANGED: i32 = 1 << 4;
/// `kMidiCCAssignmentChanged`: rebuild the MIDI-CC to parameter mapping.
pub const RESTART_MIDI_CC_ASSIGNMENT_CHANGED: i32 = 1 << 5;
/// `kNoteExpressionChanged`.
pub const RESTART_NOTE_EXPRESSION_CHANGED: i32 = 1 << 6;
/// `kIoTitlesChanged`: bus titles.
pub const RESTART_IO_TITLES_CHANGED: i32 = 1 << 7;
/// `kPrefetchableSupportChanged`: needs a deactivate/activate cycle.
pub const RESTART_PREFETCHABLE_SUPPORT_CHANGED: i32 = 1 << 8;
/// `kRoutingInfoChanged`.
pub const RESTART_ROUTING_INFO_CHANGED: i32 = 1 << 9;
/// `kKeyswitchChanged`.
pub const RESTART_KEYSWITCH_CHANGED: i32 = 1 << 10;
/// `kParamIDMappingChanged`: the parameter ids changed (raised from a
/// state load).
pub const RESTART_PARAM_ID_MAPPING_CHANGED: i32 = 1 << 11;

#[repr(C)]
pub struct IComponentHandlerVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub begin_edit: unsafe extern "C" fn(*mut c_void, u32) -> TResult,
    pub perform_edit: unsafe extern "C" fn(*mut c_void, u32, f64) -> TResult,
    pub end_edit: unsafe extern "C" fn(*mut c_void, u32) -> TResult,
    pub restart_component: unsafe extern "C" fn(*mut c_void, i32) -> TResult,
}

#[repr(C)]
pub struct IComponentHandler {
    pub vtbl: *const IComponentHandlerVtbl,
}

#[repr(C)]
pub struct IComponentHandler2Vtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub set_dirty: unsafe extern "C" fn(*mut c_void, TBool) -> TResult,
    pub request_open_editor: unsafe extern "C" fn(*mut c_void, *const u8) -> TResult,
    pub start_group_edit: unsafe extern "C" fn(*mut c_void) -> TResult,
    pub finish_group_edit: unsafe extern "C" fn(*mut c_void) -> TResult,
}

#[repr(C)]
pub struct IComponentHandler2 {
    pub vtbl: *const IComponentHandler2Vtbl,
}

// IHostApplication (`ivsthostapplication.h`): the `context` a GUI-
// capable plugin's `initialize()` needs (unlike the `null` this host
// passes today) so it can allocate the `IMessage`/`IAttributeList`
// objects a split controller/processor connection sends over.

pub const IID_IHOST_APPLICATION: TUid = tuid(0x58E595CC, 0xDB2D4969, 0x8B6AAF8C, 0x36A664E5);

#[repr(C)]
pub struct IHostApplicationVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Out-param is `String128` (`Char16[128]`), passed as a pointer to
    /// its first element, same shape as `ParameterInfo`'s string fields.
    pub get_name: unsafe extern "C" fn(*mut c_void, *mut Char16) -> TResult,
    /// Spec'd as `TUID cid, TUID _iid` -- a `TUID` is a C array, which
    /// decays to a pointer at the ABI boundary, same reasoning as
    /// `IPluginFactoryVtbl::create_instance`'s own note.
    pub create_instance:
        unsafe extern "C" fn(*mut c_void, *const TUid, *const TUid, *mut *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IHostApplication {
    pub vtbl: *const IHostApplicationVtbl,
}

/// `IPlugInterfaceSupport` (`ivstpluginterfacesupport.h`): the host object a
/// plugin asks, through the `IHostApplication` context, which interfaces
/// this host implements.
pub const IID_IPLUG_INTERFACE_SUPPORT: TUid = tuid(0x4FB58B9E, 0x9EAA4E0F, 0xAB361C1C, 0xCCB56FEA);

#[repr(C)]
pub struct IPlugInterfaceSupportVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// `kResultTrue` when the host implements the interface, else
    /// `kResultFalse`.
    pub is_plug_interface_supported: unsafe extern "C" fn(*mut c_void, *const TUid) -> TResult,
}

// IMessage / IAttributeList / IConnectionPoint (`ivstmessage.h`): how a
// split controller and processor find each other and pass values once
// connected. `IMessage`/`IAttributeList` are host-implemented (created
// via `IHostApplication::createInstance`); `IConnectionPoint` is
// implemented by the plugin's own component and controller objects,
// queried and connected to each other directly (no proxy).

pub const IID_IMESSAGE: TUid = tuid(0x936F033B, 0xC6C047DB, 0xBB0882F8, 0x13C1E613);
pub const IID_IATTRIBUTE_LIST: TUid = tuid(0x1E5F0AEB, 0xCC7F4533, 0xA2544011, 0x38AD5EE4);
pub const IID_ICONNECTION_POINT: TUid = tuid(0x70A4156F, 0x6E6E4026, 0x989148BF, 0xAA60D8D1);

#[repr(C)]
pub struct IMessageVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Returns `FIDString` (`const char*`), null-terminated.
    pub get_message_id: unsafe extern "C" fn(*mut c_void) -> *const u8,
    pub set_message_id: unsafe extern "C" fn(*mut c_void, *const u8),
    /// Spec'd `IAttributeList*`; see `IPlugViewVtbl::set_frame`'s note.
    pub get_attributes: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
}

#[repr(C)]
pub struct IMessage {
    pub vtbl: *const IMessageVtbl,
}

#[repr(C)]
pub struct IAttributeListVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// `AttrID` is `const char*`.
    pub set_int: unsafe extern "C" fn(*mut c_void, *const u8, i64) -> TResult,
    pub get_int: unsafe extern "C" fn(*mut c_void, *const u8, *mut i64) -> TResult,
    pub set_float: unsafe extern "C" fn(*mut c_void, *const u8, f64) -> TResult,
    pub get_float: unsafe extern "C" fn(*mut c_void, *const u8, *mut f64) -> TResult,
    pub set_string: unsafe extern "C" fn(*mut c_void, *const u8, *const Char16) -> TResult,
    pub get_string: unsafe extern "C" fn(*mut c_void, *const u8, *mut Char16, u32) -> TResult,
    pub set_binary: unsafe extern "C" fn(*mut c_void, *const u8, *const c_void, u32) -> TResult,
    pub get_binary:
        unsafe extern "C" fn(*mut c_void, *const u8, *mut *const c_void, *mut u32) -> TResult,
}

#[repr(C)]
pub struct IAttributeList {
    pub vtbl: *const IAttributeListVtbl,
}

#[repr(C)]
pub struct IConnectionPointVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Spec'd `IConnectionPoint*`; see `IPlugViewVtbl::set_frame`'s note.
    pub connect: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    pub disconnect: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
    /// Spec'd `IMessage*`.
    pub notify: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IConnectionPoint {
    pub vtbl: *const IConnectionPointVtbl,
}

// ChannelContext::IInfoListener (`pluginterfaces/vst/
// ivstchannelcontextinfo.h`): implemented by the plugin's controller;
// the host calls `setChannelContextInfos` (UI thread) with an
// `IAttributeList` of the channel's name, color, ... on load and on every
// change. Keys are `AttrID`s (`const char*`); the color is a `ColorSpec`,
// a `uint32` ARGB read with `getInt`.

pub const IID_IINFO_LISTENER: TUid = tuid(0x0F194781, 0x8D984ADA, 0xBBA0C1EF, 0xC011D8D0);
/// String (`TChar`): the channel's name as displayed in the mixer.
pub const CHANNEL_NAME_KEY: &[u8] = b"channel name\0";
/// Integer: the number of characters in `CHANNEL_NAME_KEY`.
pub const CHANNEL_NAME_LENGTH_KEY: &[u8] = b"channel name length\0";
/// Color (`ColorSpec`, ARGB in a `uint32`), passed as an integer.
pub const CHANNEL_COLOR_KEY: &[u8] = b"channel color\0";

/// `ColorSpec` from its components (`GetAlpha`/`GetRed`/... inverted).
pub const fn color_spec(alpha: u8, red: u8, green: u8, blue: u8) -> u32 {
    ((alpha as u32) << 24) | ((red as u32) << 16) | ((green as u32) << 8) | blue as u32
}

#[repr(C)]
pub struct IInfoListenerVtbl {
    pub query_interface:
        unsafe extern "C" fn(*mut c_void, *const TUid, *mut *mut c_void) -> TResult,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    /// Spec'd `IAttributeList*`.
    pub set_channel_context_infos: unsafe extern "C" fn(*mut c_void, *mut c_void) -> TResult,
}

#[repr(C)]
pub struct IInfoListener {
    pub vtbl: *const IInfoListenerVtbl,
}

// Module entry points (Linux-specific): a `.vst3` bundle's `.so` must
// export these beside `GetPluginFactory`; the host calls `ModuleEntry`
// right after `dlopen` and `ModuleExit` before `dlclose`, since Linux has
// no DllMain-style hook. (Slimphonic never `dlclose`s a module, so it
// calls `ModuleEntry` once per module and `ModuleExit` as the process ends.)

pub type ModuleEntryFn = unsafe extern "C" fn(shared_library_handle: *mut c_void) -> bool;
pub type ModuleExitFn = unsafe extern "C" fn() -> bool;
pub type GetPluginFactoryFn = unsafe extern "C" fn() -> *mut IPluginFactory;

// Module entry points (Windows): optional; the host calls `InitDll` right after
// `LoadLibrary` and `ExitDll` before `FreeLibrary`. A module without them is entered by
// loading alone.
pub type InitDllFn = unsafe extern "system" fn() -> bool;
pub type ExitDllFn = unsafe extern "system" fn() -> bool;

#[cfg(test)]
mod tuid_layout_tests {
    use super::*;

    /// `IComponent` (`0xE831FF31, 0xF2D54301, 0x928EBBEE, 0x25697802`) in both layouts:
    /// big-endian longs on Linux, the COM GUID bytes `{E831FF31-F2D5-4301-928E-BBEE25697802}`
    /// on Windows.
    #[test]
    fn both_layouts_of_icomponent() {
        let text_form = [
            0xE8, 0x31, 0xFF, 0x31, 0xF2, 0xD5, 0x43, 0x01, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69,
            0x78, 0x02,
        ];
        let com = [
            0x31, 0xFF, 0x31, 0xE8, 0xD5, 0xF2, 0x01, 0x43, 0x92, 0x8E, 0xBB, 0xEE, 0x25, 0x69,
            0x78, 0x02,
        ];
        assert_eq!(com_swap(text_form), com);
        assert_eq!(com_swap(com), text_form);
        assert_eq!(canonical(IID_ICOMPONENT), text_form);
        assert_eq!(from_canonical(text_form), IID_ICOMPONENT);
        assert_eq!(IID_ICOMPONENT, if COM_COMPATIBLE { com } else { text_form });
    }

    /// Windows uses the HRESULT values (`funknown.h`, `COM_COMPATIBLE`), elsewhere the enum's.
    #[test]
    fn result_codes_for_this_system() {
        let (no_interface, not_implemented) = if COM_COMPATIBLE {
            (0x8000_4002_u32 as TResult, 0x8000_4001_u32 as TResult)
        } else {
            (-1, 3)
        };
        assert_eq!(K_NO_INTERFACE, no_interface);
        assert_eq!(K_NOT_IMPLEMENTED, not_implemented);
        assert_eq!((K_RESULT_OK, K_RESULT_TRUE, K_RESULT_FALSE), (0, 0, 1));
    }
}

#[cfg(test)]
mod plugin_factory2_tests {
    use super::*;

    #[test]
    fn factory2_matches_the_header() {
        // `DECLARE_CLASS_IID (IPluginFactory2, 0x0007B650, 0xF24B4C0B, 0xA464EDB9, 0xF00B2ABB)`.
        assert_eq!(
            canonical(IID_IPLUGIN_FACTORY2),
            [
                0x00, 0x07, 0xB6, 0x50, 0xF2, 0x4B, 0x4C, 0x0B, 0xA4, 0x64, 0xED, 0xB9, 0xF0, 0x0B,
                0x2A, 0xBB
            ]
        );
        // cid 16, cardinality 4, category 32, name 64, classFlags 4, subCategories 128,
        // vendor 64, version 64, sdkVersion 64: no padding anywhere.
        assert_eq!(std::mem::size_of::<PClassInfo2>(), 440);
        assert_eq!(std::mem::offset_of!(PClassInfo2, class_flags), 116);
        assert_eq!(std::mem::offset_of!(PClassInfo2, sub_categories), 120);
        // FUnknown's three, the factory's four, then `getClassInfo2`.
        assert_eq!(std::mem::size_of::<IPluginFactory2Vtbl>(), 8 * 8);
    }

    #[test]
    fn factory3_matches_the_header() {
        // `DECLARE_CLASS_IID (IPluginFactory3, 0x4555A2AB, 0xC1234E57, 0x9B122910, 0x36878931)`.
        assert_eq!(
            canonical(IID_IPLUGIN_FACTORY3)[..4],
            [0x45, 0x55, 0xA2, 0xAB]
        );
        assert_eq!(
            canonical(IID_IPLUGIN_FACTORY3)[12..],
            [0x36, 0x87, 0x89, 0x31]
        );
        // cid 16, cardinality 4, category 32, name 64 char16, classFlags 4, subCategories 128,
        // then vendor, version and sdkVersion at 64 char16 each.
        assert_eq!(std::mem::offset_of!(PClassInfoW, name), 52);
        assert_eq!(std::mem::offset_of!(PClassInfoW, class_flags), 180);
        assert_eq!(std::mem::offset_of!(PClassInfoW, sub_categories), 184);
        assert_eq!(std::mem::offset_of!(PClassInfoW, vendor), 312);
        assert_eq!(std::mem::size_of::<PClassInfoW>(), 696);
        // `IPluginFactory2`'s eight, then the two.
        assert_eq!(std::mem::size_of::<IPluginFactory3Vtbl>(), 10 * 8);
    }

    #[test]
    fn event_matches_the_header() {
        // busIndex, sampleOffset, ppqPosition, flags, type, then the 24-byte union at 24.
        assert_eq!(std::mem::size_of::<EventData>(), 24);
        assert_eq!(std::mem::offset_of!(Event, data), 24);
        assert_eq!(std::mem::size_of::<Event>(), 48);
        assert_eq!(std::mem::size_of::<NoteOnEvent>(), 20);
        assert_eq!(std::mem::size_of::<NoteOffEvent>(), 16);
    }
}

#[cfg(test)]
mod restart_flag_tests {
    use super::*;

    /// `RestartFlags` in `ivsteditcontroller.h`'s order, one bit each
    /// (`kPrefetchableSupportChanged` was once bound to `kIoTitlesChanged`'s
    /// bit).
    #[test]
    fn restart_flags_match_the_header() {
        let in_order = [
            RESTART_RELOAD_COMPONENT,
            RESTART_IO_CHANGED,
            RESTART_PARAM_VALUES_CHANGED,
            RESTART_LATENCY_CHANGED,
            RESTART_PARAM_TITLES_CHANGED,
            RESTART_MIDI_CC_ASSIGNMENT_CHANGED,
            RESTART_NOTE_EXPRESSION_CHANGED,
            RESTART_IO_TITLES_CHANGED,
            RESTART_PREFETCHABLE_SUPPORT_CHANGED,
            RESTART_ROUTING_INFO_CHANGED,
            RESTART_KEYSWITCH_CHANGED,
            RESTART_PARAM_ID_MAPPING_CHANGED,
        ];
        for (bit, flag) in in_order.into_iter().enumerate() {
            assert_eq!(flag, 1 << bit);
        }
    }
}

#[cfg(test)]
mod channel_context_tests {
    use super::*;

    #[test]
    fn info_listener_matches_the_header() {
        assert_eq!(
            canonical(IID_IINFO_LISTENER),
            [
                0x0F, 0x19, 0x47, 0x81, 0x8D, 0x98, 0x4A, 0xDA, 0xBB, 0xA0, 0xC1, 0xEF, 0xC0, 0x11,
                0xD8, 0xD0
            ]
        );
        // FUnknown's three slots, then `setChannelContextInfos`.
        assert_eq!(std::mem::size_of::<IInfoListenerVtbl>(), 4 * 8);
        assert_eq!(color_spec(0xFF, 0x12, 0x34, 0x56), 0xFF12_3456);
        assert_eq!(CHANNEL_NAME_KEY, b"channel name\0");
        assert_eq!(CHANNEL_COLOR_KEY, b"channel color\0");
    }
}

#[cfg(test)]
mod struct_layout_tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    // Sizes and offsets from the SDK headers on x86-64 (`vsttypes.h`,
    // `ivstaudioprocessor.h`, `ivstcomponent.h`, `ivsteditcontroller.h`),
    // which a plugin compiled against them reads at exactly these places.

    #[test]
    fn process_context_is_112_bytes() {
        assert_eq!(size_of::<ProcessContext>(), 112);
        assert_eq!(offset_of!(ProcessContext, sample_rate), 8);
        assert_eq!(offset_of!(ProcessContext, project_time_samples), 16);
        assert_eq!(offset_of!(ProcessContext, system_time), 24);
        assert_eq!(offset_of!(ProcessContext, continuous_time_samples), 32);
        assert_eq!(offset_of!(ProcessContext, project_time_music), 40);
        assert_eq!(offset_of!(ProcessContext, bar_position_music), 48);
        assert_eq!(offset_of!(ProcessContext, cycle_start_music), 56);
        assert_eq!(offset_of!(ProcessContext, cycle_end_music), 64);
        assert_eq!(offset_of!(ProcessContext, tempo), 72);
        assert_eq!(offset_of!(ProcessContext, time_sig_numerator), 80);
        assert_eq!(offset_of!(ProcessContext, time_sig_denominator), 84);
        assert_eq!(offset_of!(ProcessContext, chord_key_note), 88);
        assert_eq!(offset_of!(ProcessContext, smpte_offset_subframes), 92);
        assert_eq!(offset_of!(ProcessContext, frame_rate_fps), 96);
        assert_eq!(offset_of!(ProcessContext, frame_rate_flags), 100);
        assert_eq!(offset_of!(ProcessContext, samples_to_next_clock), 104);
    }

    #[test]
    fn process_data_and_buses_match_the_header() {
        assert_eq!(size_of::<ProcessData>(), 80);
        assert_eq!(offset_of!(ProcessData, inputs), 24);
        assert_eq!(offset_of!(ProcessData, outputs), 32);
        assert_eq!(offset_of!(ProcessData, input_parameter_changes), 40);
        assert_eq!(offset_of!(ProcessData, output_parameter_changes), 48);
        assert_eq!(offset_of!(ProcessData, input_events), 56);
        assert_eq!(offset_of!(ProcessData, output_events), 64);
        assert_eq!(offset_of!(ProcessData, process_context), 72);
        assert_eq!(size_of::<AudioBusBuffers>(), 24);
        assert_eq!(offset_of!(AudioBusBuffers, silence_flags), 8);
        assert_eq!(offset_of!(AudioBusBuffers, channel_buffers32), 16);
        assert_eq!(size_of::<ProcessSetup>(), 24);
        assert_eq!(offset_of!(ProcessSetup, max_samples_per_block), 8);
        assert_eq!(offset_of!(ProcessSetup, sample_rate), 16);
    }

    #[test]
    fn parameter_and_bus_info_match_the_header() {
        // id, three String128 (UTF-16, 256 bytes each), stepCount, then the double.
        assert_eq!(size_of::<ParameterInfo>(), 792);
        assert_eq!(offset_of!(ParameterInfo, title), 4);
        assert_eq!(offset_of!(ParameterInfo, short_title), 260);
        assert_eq!(offset_of!(ParameterInfo, units), 516);
        assert_eq!(offset_of!(ParameterInfo, step_count), 772);
        assert_eq!(offset_of!(ParameterInfo, default_normalized_value), 776);
        assert_eq!(offset_of!(ParameterInfo, unit_id), 784);
        assert_eq!(offset_of!(ParameterInfo, flags), 788);
        assert_eq!(size_of::<BusInfo>(), 276);
        assert_eq!(offset_of!(BusInfo, name), 12);
        assert_eq!(offset_of!(BusInfo, bus_type), 268);
        assert_eq!(offset_of!(BusInfo, flags), 272);
    }

    #[test]
    fn unit_info_matches_the_header() {
        // `DECLARE_CLASS_IID (IUnitInfo, 0x3D4BD6B5, 0x913A4FD2, 0xA886E768, 0xA5EB92C1)`.
        assert_eq!(
            canonical(IID_IUNIT_INFO),
            [
                0x3D, 0x4B, 0xD6, 0xB5, 0x91, 0x3A, 0x4F, 0xD2, 0xA8, 0x86, 0xE7, 0x68, 0xA5, 0xEB,
                0x92, 0xC1
            ]
        );
        // id, parentUnitId, String128 name, programListId.
        assert_eq!(size_of::<UnitInfo>(), 268);
        assert_eq!(offset_of!(UnitInfo, name), 8);
        assert_eq!(offset_of!(UnitInfo, program_list_id), 264);
        // FUnknown's three, then the interface's twelve.
        assert_eq!(size_of::<IUnitInfoVtbl>(), 15 * 8);
        assert_eq!(offset_of!(IUnitInfoVtbl, get_unit_info), 4 * 8);
        assert_eq!(PARAM_IS_LIST, 8);
        assert_eq!(PARAM_IS_PROGRAM_CHANGE, 0x8000);
        assert_eq!(PARAM_IS_BYPASS, 0x10000);
    }
}
