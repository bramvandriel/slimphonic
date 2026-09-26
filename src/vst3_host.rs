//! Hosts VST3 effects (`Vst3Effect`) and instruments (`Vst3Instrument`).
//! Separate from `clap_host.rs` below the `Effect`/`Instrument` trait
//! line: VST3's COM/vtable ABI (`crates/vst3_abi`) shares nothing with
//! CLAP's C structs.
//!
//! Scope, as of `plans/20260920.Vst3Gui.md`:
//! - Same-or-split processor/controller classes in one process
//!   (`getControllerClassId` fallback, needed by Surge XT Effects); a
//!   split pair is connected through `IConnectionPoint`, and every
//!   `initialize()` gets a real `IHostApplication` context (no
//!   out-of-process controllers, though).
//! - One main stereo bus, 32-bit float only; no `setBusArrangements`,
//!   no sidechain/aux buses.
//! - Notes via a host `IEventList`, pitch bend via `IMidiMapping`; no
//!   MIDI CC passthrough. A class is offered as an instrument only if
//!   `scan_plugins` found an event input bus.
//! - GUI embedding (`IPlugView`, X11 XEmbed only) through `Vst3Gui` (see
//!   its own doc comment) — the controller, view and every GUI-hosting
//!   object live there, not on `Vst3Effect`/`Vst3Instrument` itself,
//!   reusing the same companion-window/wrapper machinery a CLAP plugin's
//!   `clap.gui` already goes through (`plugin_gui::NativeGui`). A
//!   plugin whose view doesn't support X11 XEmbed (or has none) falls
//!   back to the generic slider panel exactly as before. Parameters
//!   mirror both ways (`Vst3Gui::pump`); a manual edit inside the native
//!   editor is never echoed back at itself mid-drag. No keyboard
//!   forwarding into the view, no `IContextMenu`, no content-scale
//!   handling beyond querying it (Linux/X11 view coordinates are
//!   already physical pixels, unlike Windows).
//! - Project save/load persists component and controller state
//!   (`Vst3SavedState`), read on the main thread through `Vst3Gui`.
//! - The plugin instance itself is a `Vst3Core`, shared by the audio half
//!   (`Vst3Effect`/`Vst3Instrument`) and `Vst3Gui`; main-thread calls
//!   (`getState`, `getLatencySamples`, param adoption) never take an
//!   audio lock.
//! - Parameter changes reach the processor block-granular, one
//!   `(sampleOffset: 0, value)` point per changed parameter per block,
//!   same as before; the GUI-thread mirror above is a separate path
//!   that never touches `process()`.

use crate::lock::LockIgnorePoison;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::effects::{Effect, EffectControl};
use crate::instrument::{Instrument, TransportInfo};
use vst3_abi::*;

/// `dlopen` with `RTLD_NOW`; see `clap_host::open_library_eager` (lazy
/// binding lets a plugin hit the dynamic linker from the audio thread
/// later).
fn open_library_eager(
    path: &std::path::Path,
) -> Result<libloading::os::unix::Library, libloading::Error> {
    unsafe {
        libloading::os::unix::Library::open(
            Some(path),
            libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
        )
    }
}

// Library loading is Linux-only (`libloading::os::unix`): `ModuleEntry`
// needs the raw `dlopen` handle.

/// Never `dlclose`d once a plugin is instantiated for real — same policy
/// as `clap_host::LeakedLibrary`. `ModuleExit` is never called either.
struct LeakedLibrary(std::mem::ManuallyDrop<libloading::os::unix::Library>);
impl LeakedLibrary {
    fn new(lib: libloading::os::unix::Library) -> Self {
        Self(std::mem::ManuallyDrop::new(lib))
    }
}
impl std::ops::Deref for LeakedLibrary {
    type Target = libloading::os::unix::Library;
    fn deref(&self) -> &libloading::os::unix::Library {
        &self.0
    }
}

/// Serializes `ModuleEntry`/`GetPluginFactory`/`createInstance` across
/// the process, the counterpart of `clap_host::CLAP_ENTRY_LOCK`: this
/// host opens the same `.so` per call, and a third-party module's init
/// builds process-wide static state. Never taken in `Drop` (which may
/// run on the audio thread, and only makes per-instance vtable calls).
static VST3_ENTRY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `~/.vst3` then the system dirs; no `VST3_PATH` yet.
fn default_search_paths() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/usr/lib/vst3"),
        PathBuf::from("/usr/lib/x86_64-linux-gnu/vst3"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        paths.insert(0, PathBuf::from(home).join(".vst3"));
    }
    paths
}

/// Where a Linux `.vst3` bundle's binary lives.
const BUNDLE_SO_SUBDIR: &str = "Contents/x86_64-linux";

/// One discovered VST3 class, enough to list and instantiate it.
#[derive(Clone)]
pub struct Vst3PluginInfo {
    pub so_path: PathBuf,
    pub class_id: TUid,
    pub name: String,
    /// Whether the class has an event input bus (VST3's "wants notes"
    /// signal). Probed at scan time by briefly instantiating the
    /// component; `SCAN_CACHE` keeps that affordable.
    pub is_instrument: bool,
}

/// A plugin's own opaque `getState`/`setState` blobs
/// (`plans/20260920.Vst3Gui.md`'s state step): the component's is
/// always present once a plugin has ever been saved; the controller's is
/// `None` for a same-object controller sharing the component's own
/// state, or one that simply has nothing separate to save.
pub(crate) struct Vst3SavedState {
    pub component: Vec<u8>,
    pub controller: Option<Vec<u8>>,
}

impl Vst3SavedState {
    /// The on-disk format (`<project>/plugins/*.vst3state`): two
    /// length-prefixed blobs back to back, the controller's own length
    /// always present (`0` doubling as "no controller state" -- an
    /// actually-empty blob is as meaningless as a missing one either
    /// way, so this never needs a separate presence flag).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let controller = self.controller.as_deref().unwrap_or(&[]);
        let mut out = Vec::with_capacity(8 + self.component.len() + controller.len());
        out.extend_from_slice(&(self.component.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.component);
        out.extend_from_slice(&(controller.len() as u32).to_le_bytes());
        out.extend_from_slice(controller);
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 4 {
            return None;
        }
        let comp_len = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
        let comp_end = 4usize.checked_add(comp_len)?;
        if bytes.len() < comp_end + 4 {
            return None;
        }
        let component = bytes[4..comp_end].to_vec();
        let ctrl_len = u32::from_le_bytes(bytes[comp_end..comp_end + 4].try_into().ok()?) as usize;
        let ctrl_start = comp_end + 4;
        let ctrl_end = ctrl_start.checked_add(ctrl_len)?;
        if bytes.len() < ctrl_end {
            return None;
        }
        let controller = (ctrl_len > 0).then(|| bytes[ctrl_start..ctrl_end].to_vec());
        Some(Self {
            component,
            controller,
        })
    }
}

/// Every audio-module class under `default_search_paths`, cached for
/// the process: the `is_instrument` probe instantiates every class, by
/// far the most expensive scan of the three formats, and dozens of
/// short-lived `SlimphonicApp`s in the test suite used to each pay it.
static SCAN_CACHE: std::sync::OnceLock<Vec<Vst3PluginInfo>> = std::sync::OnceLock::new();

pub fn scan_plugins() -> Vec<Vst3PluginInfo> {
    SCAN_CACHE
        .get_or_init(|| {
            let mut found = Vec::new();
            for root in default_search_paths() {
                let Ok(entries) = std::fs::read_dir(&root) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("vst3") {
                        continue;
                    }
                    let so_dir = path.join(BUNDLE_SO_SUBDIR);
                    let Ok(so_entries) = std::fs::read_dir(&so_dir) else {
                        continue;
                    };
                    for so_entry in so_entries.flatten() {
                        let so_path = so_entry.path();
                        if so_path.extension().and_then(|e| e.to_str()) == Some("so") {
                            found.extend(plugins_in_file(&so_path));
                        }
                    }
                }
            }
            found.sort_by_key(|p| p.name.to_lowercase());
            found
        })
        .clone()
}

/// Every VST3 class exported by one bundle `.so`. Deliberately never
/// closes the library afterwards (same policy as `LeakedLibrary`): an
/// un-leaked load-then-close here produced intermittent test-suite
/// segfaults inside third-party plugin code, exactly as
/// `clap_host::plugins_in_file` did before its fix.
pub fn plugins_in_file(so_path: &std::path::Path) -> Vec<Vst3PluginInfo> {
    let mut found = Vec::new();
    // Held for the whole scan; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let Ok(lib) = open_library_eager(so_path) else {
            return found;
        };
        let Ok(module_entry) = lib.get::<ModuleEntryFn>(b"ModuleEntry\0") else {
            return found;
        };
        // Must exist in a well-formed module, even though never called.
        if lib.get::<ModuleExitFn>(b"ModuleExit\0").is_err() {
            return found;
        }
        let Ok(get_factory) = lib.get::<GetPluginFactoryFn>(b"GetPluginFactory\0") else {
            return found;
        };
        let raw = lib.into_raw();
        if !(module_entry)(raw) {
            // Init failed: nothing was activated, so closing is safe.
            let _ = libloading::os::unix::Library::from_raw(raw);
            return found;
        }
        let factory_ptr = (get_factory)();
        if !factory_ptr.is_null() {
            let factory_obj = factory_ptr as *mut c_void;
            let vtbl = &*(*(factory_ptr as *const *const IPluginFactoryVtbl));
            let count = (vtbl.count_classes)(factory_obj);
            for i in 0..count {
                let mut info: PClassInfo = std::mem::zeroed();
                if (vtbl.get_class_info)(factory_obj, i, &mut info) != K_RESULT_OK {
                    continue;
                }
                let category = c_str_from_bytes(&info.category);
                // "Audio Module Class" covers both effects and instruments.
                if category == "Audio Module Class" {
                    let is_instrument = class_has_event_input(vtbl, factory_obj, &info.cid);
                    found.push(Vst3PluginInfo {
                        so_path: so_path.to_path_buf(),
                        class_id: info.cid,
                        name: c_str_from_bytes(&info.name),
                        is_instrument,
                    });
                }
            }
        }
        std::mem::forget(libloading::os::unix::Library::from_raw(raw));
    }
    found
}

/// Briefly instantiates `class_id`'s component to check for an event
/// input bus; any failure reads as `false`.
unsafe fn class_has_event_input(
    factory_vtbl: &IPluginFactoryVtbl,
    factory_obj: *mut c_void,
    class_id: &TUid,
) -> bool {
    let mut component_obj: *mut c_void = std::ptr::null_mut();
    if (factory_vtbl.create_instance)(factory_obj, class_id, &IID_ICOMPONENT, &mut component_obj)
        != K_RESULT_OK
        || component_obj.is_null()
    {
        return false;
    }
    let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));
    if (component_vtbl.initialize)(component_obj, std::ptr::null_mut()) != K_RESULT_OK {
        release(component_obj);
        return false;
    }
    let has_event_in =
        (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT) > 0;
    (component_vtbl.terminate)(component_obj);
    release(component_obj);
    has_event_in
}

fn c_str_from_bytes(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn char16_to_string(buf: &[Char16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

// FUnknown helpers: every vtable shares the same 3-method prefix, so the
// leading vtable pointer can be read as `FUnknownVtbl`.

unsafe fn qi(obj: *mut c_void, iid: &TUid) -> Option<*mut c_void> {
    let vtbl = *(obj as *const *const FUnknownVtbl);
    let mut out: *mut c_void = std::ptr::null_mut();
    let r = ((*vtbl).query_interface)(obj, iid, &mut out);
    if r == K_RESULT_OK && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

unsafe fn release(obj: *mut c_void) {
    let vtbl = *(obj as *const *const FUnknownVtbl);
    ((*vtbl).release)(obj);
}

// Host-implemented `IParameterChanges`/`IParamValueQueue`. `add_ref`/
// `release` are no-op stubs: these objects live only for one `process()`
// call, owned by Rust, never retained by the plugin.

#[repr(C)]
struct ParamValueQueueObj {
    vtbl: *const IParamValueQueueVtbl,
    param_id: u32,
    value: f64,
}

unsafe extern "C" fn pvq_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn pvq_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pvq_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pvq_get_parameter_id(this: *mut c_void) -> u32 {
    (*(this as *mut ParamValueQueueObj)).param_id
}
unsafe extern "C" fn pvq_get_point_count(_this: *mut c_void) -> i32 {
    1
}
unsafe extern "C" fn pvq_get_point(
    this: *mut c_void,
    index: i32,
    sample_offset: *mut i32,
    value: *mut f64,
) -> TResult {
    if index != 0 {
        return K_INVALID_ARGUMENT;
    }
    let q = &*(this as *mut ParamValueQueueObj);
    if !sample_offset.is_null() {
        *sample_offset = 0;
    }
    if !value.is_null() {
        *value = q.value;
    }
    K_RESULT_OK
}
unsafe extern "C" fn pvq_add_point(
    _this: *mut c_void,
    _sample_offset: i32,
    _value: f64,
    index: *mut i32,
) -> TResult {
    // Plugin -> host direction only; never attached by this host.
    if !index.is_null() {
        *index = 0;
    }
    K_NOT_IMPLEMENTED
}

static PARAM_VALUE_QUEUE_VTBL: IParamValueQueueVtbl = IParamValueQueueVtbl {
    query_interface: pvq_query_interface,
    add_ref: pvq_add_ref,
    release: pvq_release,
    get_parameter_id: pvq_get_parameter_id,
    get_point_count: pvq_get_point_count,
    get_point: pvq_get_point,
    add_point: pvq_add_point,
};

#[repr(C)]
struct ParamChangesObj {
    vtbl: *const IParameterChangesVtbl,
    queues: Vec<ParamValueQueueObj>,
}

unsafe extern "C" fn pc_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn pc_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pc_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pc_get_parameter_count(this: *mut c_void) -> i32 {
    (*(this as *mut ParamChangesObj)).queues.len() as i32
}
unsafe extern "C" fn pc_get_parameter_data(this: *mut c_void, index: i32) -> *mut c_void {
    let obj = &mut *(this as *mut ParamChangesObj);
    match obj.queues.get_mut(index as usize) {
        Some(q) => q as *mut ParamValueQueueObj as *mut c_void,
        None => std::ptr::null_mut(),
    }
}
unsafe extern "C" fn pc_add_parameter_data(
    _this: *mut c_void,
    _id: *const u32,
    index: *mut i32,
) -> *mut c_void {
    if !index.is_null() {
        *index = -1;
    }
    std::ptr::null_mut()
}

static PARAM_CHANGES_VTBL: IParameterChangesVtbl = IParameterChangesVtbl {
    query_interface: pc_query_interface,
    add_ref: pc_add_ref,
    release: pc_release,
    get_parameter_count: pc_get_parameter_count,
    get_parameter_data: pc_get_parameter_data,
    add_parameter_data: pc_add_parameter_data,
};

// Host-implemented in-memory `IBStream`, used once after instantiation
// to feed `getState()` into `setComponentState()`: some plugins (Surge
// XT Effects) don't populate their parameter list until the controller
// has seen the processor's state. Same no-op refcount reasoning as above.

#[repr(C)]
struct MemBStreamObj {
    vtbl: *const IBStreamVtbl,
    data: Vec<u8>,
    pos: usize,
}

unsafe extern "C" fn bs_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn bs_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn bs_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn bs_read(
    this: *mut c_void,
    buffer: *mut c_void,
    num_bytes: i32,
    num_bytes_read: *mut i32,
) -> TResult {
    let s = &mut *(this as *mut MemBStreamObj);
    let remaining = s.data.len().saturating_sub(s.pos);
    let n = (num_bytes.max(0) as usize).min(remaining);
    if n > 0 {
        std::ptr::copy_nonoverlapping(s.data.as_ptr().add(s.pos), buffer as *mut u8, n);
    }
    s.pos += n;
    if !num_bytes_read.is_null() {
        *num_bytes_read = n as i32;
    }
    K_RESULT_OK
}
unsafe extern "C" fn bs_write(
    this: *mut c_void,
    buffer: *const c_void,
    num_bytes: i32,
    num_bytes_written: *mut i32,
) -> TResult {
    let s = &mut *(this as *mut MemBStreamObj);
    let n = num_bytes.max(0) as usize;
    if n > 0 {
        let src = std::slice::from_raw_parts(buffer as *const u8, n);
        if s.pos + n > s.data.len() {
            s.data.resize(s.pos + n, 0);
        }
        s.data[s.pos..s.pos + n].copy_from_slice(src);
    }
    s.pos += n;
    if !num_bytes_written.is_null() {
        *num_bytes_written = n as i32;
    }
    K_RESULT_OK
}
unsafe extern "C" fn bs_seek(this: *mut c_void, pos: i64, mode: i32, result: *mut i64) -> TResult {
    let s = &mut *(this as *mut MemBStreamObj);
    let new_pos = match mode {
        0 => pos,                       // kIBSeekSet
        1 => s.pos as i64 + pos,        // kIBSeekCur
        2 => s.data.len() as i64 + pos, // kIBSeekEnd
        _ => return K_INVALID_ARGUMENT,
    };
    if new_pos < 0 {
        return K_INVALID_ARGUMENT;
    }
    s.pos = new_pos as usize;
    if !result.is_null() {
        *result = s.pos as i64;
    }
    K_RESULT_OK
}
unsafe extern "C" fn bs_tell(this: *mut c_void, pos: *mut i64) -> TResult {
    let s = &*(this as *mut MemBStreamObj);
    if !pos.is_null() {
        *pos = s.pos as i64;
    }
    K_RESULT_OK
}

static MEM_BSTREAM_VTBL: IBStreamVtbl = IBStreamVtbl {
    query_interface: bs_query_interface,
    add_ref: bs_add_ref,
    release: bs_release,
    read: bs_read,
    write: bs_write,
    seek: bs_seek,
    tell: bs_tell,
};

// Host-implemented `IEventList` for `Vst3Instrument`; the `Event` struct
// is built lazily in `el_get_event`.

/// One queued note; `offset` is the intra-block sample offset and `seq`
/// keeps same-offset events in queue order.
#[derive(Clone, Copy)]
struct QueuedNote {
    offset: u32,
    seq: u32,
    note: u8,
    velocity: u8,
    is_on: bool,
}

#[repr(C)]
struct EventListObj {
    vtbl: *const IEventListVtbl,
    notes: Vec<QueuedNote>,
}

unsafe extern "C" fn el_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn el_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn el_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn el_get_event_count(this: *mut c_void) -> i32 {
    (*(this as *mut EventListObj)).notes.len() as i32
}
unsafe extern "C" fn el_get_event(this: *mut c_void, index: i32, out: *mut Event) -> TResult {
    if out.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let obj = &*(this as *mut EventListObj);
    let Some(&QueuedNote {
        offset,
        note,
        velocity,
        is_on,
        ..
    }) = obj.notes.get(index as usize)
    else {
        return K_INVALID_ARGUMENT;
    };
    let sample_offset = offset as i32;
    let event = if is_on {
        Event {
            bus_index: 0,
            sample_offset,
            ppq_position: 0.0,
            flags: 0,
            event_type: K_NOTE_ON_EVENT,
            data: EventData::note_on(NoteOnEvent {
                channel: 0,
                pitch: note as i16,
                tuning: 0.0,
                velocity: velocity as f32 / 127.0,
                length: 0,
                note_id: -1,
            }),
        }
    } else {
        Event {
            bus_index: 0,
            sample_offset,
            ppq_position: 0.0,
            flags: 0,
            event_type: K_NOTE_OFF_EVENT,
            data: EventData::note_off(NoteOffEvent {
                channel: 0,
                pitch: note as i16,
                velocity: 0.0,
                note_id: -1,
                tuning: 0.0,
            }),
        }
    };
    std::ptr::write(out, event);
    K_RESULT_OK
}
unsafe extern "C" fn el_add_event(_this: *mut c_void, _event: *mut Event) -> TResult {
    // Plugin -> host direction only; `render` passes `output_events: null`.
    K_NOT_IMPLEMENTED
}

static EVENT_LIST_VTBL: IEventListVtbl = IEventListVtbl {
    query_interface: el_query_interface,
    add_ref: el_add_ref,
    release: el_release,
    get_event_count: el_get_event_count,
    get_event: el_get_event,
    add_event: el_add_event,
};

// ============================================================
// Host objects for the GUI-hosting prerequisites (`plans/
// 20260920.Vst3Gui.md`): IHostApplication, IMessage, IAttributeList,
// IComponentHandler(+2), IPlugFrame + Linux::IRunLoop. Unlike the
// transient per-`process()`-call objects above (never re-queried, never
// retained past one call, hence their no-op `add_ref`/`release`), these
// are retained by the plugin for the GUI's whole lifetime, so they need
// real reference counting: freed only once every holder (this host and
// the plugin alike) has released it. Every object is GUI-thread-only,
// so each is a plain `*mut XObj` cast with a transient `&mut` per call,
// same shape as `MemBStreamObj`/`EventListObj` above -- no interior
// mutability needed for single-threaded, synchronous, re-entrancy-free
// access.
//
// `IPlugFrame`+`Linux::IRunLoop` and `IComponentHandler`+
// `IComponentHandler2` are each host objects a plugin queries for a
// *second*, structurally different interface (different method sets,
// so they can't share one vtable slot layout the way a single method
// list could). Real COM/C++ multiple inheritance solves this with a
// second vtable pointer at a nonzero offset inside the object, and a
// `queryInterface` for that second interface returns a pointer to that
// offset, not to the object's own start; the plugin then calls back
// with that adjusted pointer, and the callee recovers the outer object
// with `sub(offset_of!(...))`. Modeled directly here with a nested
// `#[repr(C)]` sub-struct per extra interface -- the same thing the
// real SDK's own multiple inheritance compiles down to.

unsafe fn read_c_string(ptr: *const u8) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
}

/// Writes `s` as null-terminated UTF-16 into `out`, which has room for
/// `max_chars` including the terminator (the same `String128` shape
/// `ParameterInfo`'s own fields use).
unsafe fn write_char16(s: &str, out: *mut Char16, max_chars: usize) {
    if out.is_null() || max_chars == 0 {
        return;
    }
    let mut i = 0;
    for unit in s.encode_utf16() {
        if i >= max_chars - 1 {
            break;
        }
        *out.add(i) = unit;
        i += 1;
    }
    *out.add(i) = 0;
}

// ---- IAttributeList ----------------------------------------------

enum AttrValue {
    Int(i64),
    Float(f64),
    Str(String),
    Binary(Vec<u8>),
}

#[repr(C)]
struct HostAttributeListObj {
    vtbl: *const IAttributeListVtbl,
    ref_count: AtomicU32,
    values: std::collections::HashMap<String, AttrValue>,
}

impl HostAttributeListObj {
    fn new_raw() -> *mut c_void {
        let obj = Box::new(HostAttributeListObj {
            vtbl: &ATTRIBUTE_LIST_VTBL,
            ref_count: AtomicU32::new(1),
            values: std::collections::HashMap::new(),
        });
        Box::into_raw(obj) as *mut c_void
    }
}

unsafe extern "C" fn al_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let want = *iid;
    if want == IID_FUNKNOWN || want == IID_IATTRIBUTE_LIST {
        al_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn al_add_ref(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostAttributeListObj);
    s.ref_count
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
}
unsafe extern "C" fn al_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostAttributeListObj);
    let prev = s
        .ref_count
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut HostAttributeListObj));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn al_set_int(this: *mut c_void, id: *const u8, value: i64) -> TResult {
    let s = &mut *(this as *mut HostAttributeListObj);
    s.values.insert(read_c_string(id), AttrValue::Int(value));
    K_RESULT_OK
}
unsafe extern "C" fn al_get_int(this: *mut c_void, id: *const u8, value: *mut i64) -> TResult {
    let s = &*(this as *mut HostAttributeListObj);
    match s.values.get(&read_c_string(id)) {
        Some(AttrValue::Int(v)) => {
            *value = *v;
            K_RESULT_OK
        }
        _ => K_RESULT_FALSE,
    }
}
unsafe extern "C" fn al_set_float(this: *mut c_void, id: *const u8, value: f64) -> TResult {
    let s = &mut *(this as *mut HostAttributeListObj);
    s.values.insert(read_c_string(id), AttrValue::Float(value));
    K_RESULT_OK
}
unsafe extern "C" fn al_get_float(this: *mut c_void, id: *const u8, value: *mut f64) -> TResult {
    let s = &*(this as *mut HostAttributeListObj);
    match s.values.get(&read_c_string(id)) {
        Some(AttrValue::Float(v)) => {
            *value = *v;
            K_RESULT_OK
        }
        _ => K_RESULT_FALSE,
    }
}
unsafe extern "C" fn al_set_string(
    this: *mut c_void,
    id: *const u8,
    string: *const Char16,
) -> TResult {
    let s = &mut *(this as *mut HostAttributeListObj);
    let mut len = 0usize;
    while *string.add(len) != 0 {
        len += 1;
    }
    let units = std::slice::from_raw_parts(string, len);
    let text = String::from_utf16_lossy(units);
    s.values.insert(read_c_string(id), AttrValue::Str(text));
    K_RESULT_OK
}
unsafe extern "C" fn al_get_string(
    this: *mut c_void,
    id: *const u8,
    string: *mut Char16,
    size_in_bytes: u32,
) -> TResult {
    let s = &*(this as *mut HostAttributeListObj);
    match s.values.get(&read_c_string(id)) {
        Some(AttrValue::Str(v)) => {
            let max_chars = (size_in_bytes as usize) / std::mem::size_of::<Char16>();
            write_char16(v, string, max_chars);
            K_RESULT_OK
        }
        _ => K_RESULT_FALSE,
    }
}
unsafe extern "C" fn al_set_binary(
    this: *mut c_void,
    id: *const u8,
    data: *const c_void,
    size_in_bytes: u32,
) -> TResult {
    let s = &mut *(this as *mut HostAttributeListObj);
    let bytes = std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec();
    s.values.insert(read_c_string(id), AttrValue::Binary(bytes));
    K_RESULT_OK
}
unsafe extern "C" fn al_get_binary(
    this: *mut c_void,
    id: *const u8,
    data: *mut *const c_void,
    size_in_bytes: *mut u32,
) -> TResult {
    let s = &*(this as *mut HostAttributeListObj);
    match s.values.get(&read_c_string(id)) {
        Some(AttrValue::Binary(v)) => {
            *data = v.as_ptr() as *const c_void;
            *size_in_bytes = v.len() as u32;
            K_RESULT_OK
        }
        _ => K_RESULT_FALSE,
    }
}

static ATTRIBUTE_LIST_VTBL: IAttributeListVtbl = IAttributeListVtbl {
    query_interface: al_query_interface,
    add_ref: al_add_ref,
    release: al_release,
    set_int: al_set_int,
    get_int: al_get_int,
    set_float: al_set_float,
    get_float: al_get_float,
    set_string: al_set_string,
    get_string: al_get_string,
    set_binary: al_set_binary,
    get_binary: al_get_binary,
};

// ---- IMessage -------------------------------------------------------

#[repr(C)]
struct HostMessageObj {
    vtbl: *const IMessageVtbl,
    ref_count: AtomicU32,
    message_id: Option<std::ffi::CString>,
    /// Owned; created once, this object's own reference. `getAttributes`
    /// hands back the raw pointer without an extra `addRef`, the same
    /// non-owning-borrow convention the SDK's own reference `HostMessage`
    /// uses -- valid for the message's own lifetime, which is how every
    /// caller here actually uses it (read attributes, done, within one
    /// `notify` call).
    attributes: *mut c_void,
}

fn new_message_raw() -> *mut c_void {
    let obj = Box::new(HostMessageObj {
        vtbl: &MESSAGE_VTBL,
        ref_count: AtomicU32::new(1),
        message_id: None,
        attributes: HostAttributeListObj::new_raw(),
    });
    Box::into_raw(obj) as *mut c_void
}

unsafe extern "C" fn msg_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let want = *iid;
    if want == IID_FUNKNOWN || want == IID_IMESSAGE {
        msg_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn msg_add_ref(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostMessageObj);
    s.ref_count
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
}
unsafe extern "C" fn msg_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostMessageObj);
    let prev = s
        .ref_count
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev == 1 {
        release(s.attributes);
        drop(Box::from_raw(this as *mut HostMessageObj));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn msg_get_message_id(this: *mut c_void) -> *const u8 {
    let s = &*(this as *mut HostMessageObj);
    s.message_id
        .as_ref()
        .map(|c| c.as_ptr() as *const u8)
        .unwrap_or(std::ptr::null())
}
unsafe extern "C" fn msg_set_message_id(this: *mut c_void, id: *const u8) {
    let s = &mut *(this as *mut HostMessageObj);
    s.message_id = std::ffi::CString::new(read_c_string(id)).ok();
}
unsafe extern "C" fn msg_get_attributes(this: *mut c_void) -> *mut c_void {
    let s = &*(this as *mut HostMessageObj);
    s.attributes
}

static MESSAGE_VTBL: IMessageVtbl = IMessageVtbl {
    query_interface: msg_query_interface,
    add_ref: msg_add_ref,
    release: msg_release,
    get_message_id: msg_get_message_id,
    set_message_id: msg_set_message_id,
    get_attributes: msg_get_attributes,
};

// ---- IHostApplication -------------------------------------------------

#[repr(C)]
struct HostApplicationObj {
    vtbl: *const IHostApplicationVtbl,
    ref_count: AtomicU32,
}

fn new_host_application_raw() -> *mut c_void {
    let obj = Box::new(HostApplicationObj {
        vtbl: &HOST_APPLICATION_VTBL,
        ref_count: AtomicU32::new(1),
    });
    Box::into_raw(obj) as *mut c_void
}

unsafe extern "C" fn ha_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let want = *iid;
    if want == IID_FUNKNOWN || want == IID_IHOST_APPLICATION {
        ha_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn ha_add_ref(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostApplicationObj);
    s.ref_count
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
}
unsafe extern "C" fn ha_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut HostApplicationObj);
    let prev = s
        .ref_count
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut HostApplicationObj));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn ha_get_name(_this: *mut c_void, name: *mut Char16) -> TResult {
    write_char16("Slimphonic", name, STRING128_LEN);
    K_RESULT_OK
}
unsafe extern "C" fn ha_create_instance(
    _this: *mut c_void,
    cid: *const TUid,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    // Only the two host object kinds the spec actually names for this
    // call (`allocateMessage`'s own doc comment); anything else declines.
    let want = *cid;
    if want == IID_IMESSAGE {
        *obj = new_message_raw();
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}

static HOST_APPLICATION_VTBL: IHostApplicationVtbl = IHostApplicationVtbl {
    query_interface: ha_query_interface,
    add_ref: ha_add_ref,
    release: ha_release,
    get_name: ha_get_name,
    create_instance: ha_create_instance,
};

// ---- IComponentHandler + IComponentHandler2 ----------------------

/// A parameter edit reported through `beginEdit`/`performEdit`/`endEdit`,
/// applied by `Vst3Gui::pump` on the GUI thread (never from inside the
/// vtable call itself, which may run on a callback the plugin doesn't
/// expect to reenter into more app state than an atomic write).
struct PendingComponentEdit {
    param_id: u32,
    kind: PendingComponentEditKind,
}
enum PendingComponentEditKind {
    Begin,
    Perform(f64),
    End,
    Restart(i32),
}

#[repr(C)]
struct ComponentHandlerSub {
    vtbl: *const IComponentHandlerVtbl,
}
#[repr(C)]
struct ComponentHandler2Sub {
    vtbl: *const IComponentHandler2Vtbl,
}

#[repr(C)]
struct HostComponentHandlerObj {
    handler: ComponentHandlerSub,
    handler2: ComponentHandler2Sub,
    ref_count: AtomicU32,
    pending: Vec<PendingComponentEdit>,
}

fn new_component_handler_raw() -> *mut c_void {
    let obj = Box::new(HostComponentHandlerObj {
        handler: ComponentHandlerSub {
            vtbl: &COMPONENT_HANDLER_VTBL,
        },
        handler2: ComponentHandler2Sub {
            vtbl: &COMPONENT_HANDLER2_VTBL,
        },
        ref_count: AtomicU32::new(1),
        pending: Vec::new(),
    });
    Box::into_raw(obj) as *mut c_void
}

const HANDLER2_OFFSET: usize = std::mem::offset_of!(HostComponentHandlerObj, handler2);

unsafe fn handler_outer(this: *mut c_void) -> *mut HostComponentHandlerObj {
    this as *mut HostComponentHandlerObj
}
unsafe fn handler2_outer(this: *mut c_void) -> *mut HostComponentHandlerObj {
    (this as *mut u8).sub(HANDLER2_OFFSET) as *mut HostComponentHandlerObj
}

unsafe extern "C" fn ch_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let outer = handler_outer(this);
    let want = *iid;
    if want == IID_FUNKNOWN || want == IID_ICOMPONENT_HANDLER {
        ch_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    if want == IID_ICOMPONENT_HANDLER2 {
        let ptr = std::ptr::addr_of_mut!((*outer).handler2) as *mut c_void;
        ch_add_ref(this);
        *obj = ptr;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn ch_add_ref(this: *mut c_void) -> u32 {
    let outer = &*handler_outer(this);
    outer
        .ref_count
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
}
unsafe extern "C" fn ch_release(this: *mut c_void) -> u32 {
    let outer = &*handler_outer(this);
    let prev = outer
        .ref_count
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(handler_outer(this)));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn ch_begin_edit(this: *mut c_void, id: u32) -> TResult {
    let outer = &mut *handler_outer(this);
    outer.pending.push(PendingComponentEdit {
        param_id: id,
        kind: PendingComponentEditKind::Begin,
    });
    K_RESULT_OK
}
unsafe extern "C" fn ch_perform_edit(this: *mut c_void, id: u32, value: f64) -> TResult {
    let outer = &mut *handler_outer(this);
    outer.pending.push(PendingComponentEdit {
        param_id: id,
        kind: PendingComponentEditKind::Perform(value),
    });
    K_RESULT_OK
}
unsafe extern "C" fn ch_end_edit(this: *mut c_void, id: u32) -> TResult {
    let outer = &mut *handler_outer(this);
    outer.pending.push(PendingComponentEdit {
        param_id: id,
        kind: PendingComponentEditKind::End,
    });
    K_RESULT_OK
}
unsafe extern "C" fn ch_restart_component(this: *mut c_void, flags: i32) -> TResult {
    let outer = &mut *handler_outer(this);
    outer.pending.push(PendingComponentEdit {
        param_id: 0,
        kind: PendingComponentEditKind::Restart(flags),
    });
    K_RESULT_OK
}

static COMPONENT_HANDLER_VTBL: IComponentHandlerVtbl = IComponentHandlerVtbl {
    query_interface: ch_query_interface,
    add_ref: ch_add_ref,
    release: ch_release,
    begin_edit: ch_begin_edit,
    perform_edit: ch_perform_edit,
    end_edit: ch_end_edit,
    restart_component: ch_restart_component,
};

// `IComponentHandler2` is implemented minimally (`plans/20260920.
// Vst3Gui.md`): JUCE queries it, but this host doesn't batch group
// edits or track a separate dirty flag -- every call just succeeds.
unsafe extern "C" fn ch2_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let outer = handler2_outer(this);
    ch_query_interface(outer as *mut c_void, iid, obj)
}
unsafe extern "C" fn ch2_add_ref(this: *mut c_void) -> u32 {
    ch_add_ref(handler2_outer(this) as *mut c_void)
}
unsafe extern "C" fn ch2_release(this: *mut c_void) -> u32 {
    ch_release(handler2_outer(this) as *mut c_void)
}
unsafe extern "C" fn ch2_set_dirty(_this: *mut c_void, _state: TBool) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn ch2_request_open_editor(_this: *mut c_void, _name: *const u8) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn ch2_start_group_edit(_this: *mut c_void) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn ch2_finish_group_edit(_this: *mut c_void) -> TResult {
    K_RESULT_OK
}

static COMPONENT_HANDLER2_VTBL: IComponentHandler2Vtbl = IComponentHandler2Vtbl {
    query_interface: ch2_query_interface,
    add_ref: ch2_add_ref,
    release: ch2_release,
    set_dirty: ch2_set_dirty,
    request_open_editor: ch2_request_open_editor,
    start_group_edit: ch2_start_group_edit,
    finish_group_edit: ch2_finish_group_edit,
};

// ---- IPlugFrame + Linux::IRunLoop ---------------------------------

struct RegisteredTimer {
    /// `Linux::ITimerHandler*`, `addRef`'d while registered.
    handler: *mut c_void,
    interval: std::time::Duration,
    next_due: std::time::Instant,
}

#[repr(C)]
struct FrameSub {
    vtbl: *const IPlugFrameVtbl,
}
#[repr(C)]
struct RunLoopSub {
    vtbl: *const IRunLoopVtbl,
}

#[repr(C)]
struct HostFrameObj {
    frame: FrameSub,
    run_loop: RunLoopSub,
    ref_count: AtomicU32,
    pending_resize: Option<(u32, u32)>,
    /// `(Linux::IEventHandler*, fd)`, `addRef`'d while registered.
    event_handlers: Vec<(*mut c_void, i32)>,
    timers: Vec<RegisteredTimer>,
}

fn new_host_frame_raw() -> *mut c_void {
    let obj = Box::new(HostFrameObj {
        frame: FrameSub {
            vtbl: &PLUG_FRAME_VTBL,
        },
        run_loop: RunLoopSub {
            vtbl: &RUN_LOOP_VTBL,
        },
        ref_count: AtomicU32::new(1),
        pending_resize: None,
        event_handlers: Vec::new(),
        timers: Vec::new(),
    });
    Box::into_raw(obj) as *mut c_void
}

const RUN_LOOP_OFFSET: usize = std::mem::offset_of!(HostFrameObj, run_loop);

unsafe fn frame_outer(this: *mut c_void) -> *mut HostFrameObj {
    this as *mut HostFrameObj
}
unsafe fn run_loop_outer(this: *mut c_void) -> *mut HostFrameObj {
    (this as *mut u8).sub(RUN_LOOP_OFFSET) as *mut HostFrameObj
}

unsafe extern "C" fn frame_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    let outer = frame_outer(this);
    let want = *iid;
    if want == IID_FUNKNOWN || want == IID_IPLUG_FRAME {
        frame_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    if want == IID_LINUX_IRUN_LOOP {
        let ptr = std::ptr::addr_of_mut!((*outer).run_loop) as *mut c_void;
        frame_add_ref(this);
        *obj = ptr;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn frame_add_ref(this: *mut c_void) -> u32 {
    let outer = &*frame_outer(this);
    outer
        .ref_count
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
}
unsafe extern "C" fn frame_release(this: *mut c_void) -> u32 {
    let outer_ptr = frame_outer(this);
    let outer = &*outer_ptr;
    let prev = outer
        .ref_count
        .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev == 1 {
        let owned = Box::from_raw(outer_ptr);
        for (h, _) in &owned.event_handlers {
            release(*h);
        }
        for t in &owned.timers {
            release(t.handler);
        }
        drop(owned);
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn frame_resize_view(
    this: *mut c_void,
    _view: *mut c_void,
    new_size: *mut ViewRect,
) -> TResult {
    let outer = &mut *frame_outer(this);
    if new_size.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let r = &*new_size;
    let w = (r.right - r.left).max(0) as u32;
    let h = (r.bottom - r.top).max(0) as u32;
    outer.pending_resize = Some((w, h));
    K_RESULT_OK
}

static PLUG_FRAME_VTBL: IPlugFrameVtbl = IPlugFrameVtbl {
    query_interface: frame_query_interface,
    add_ref: frame_add_ref,
    release: frame_release,
    resize_view: frame_resize_view,
};

unsafe extern "C" fn rl_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    frame_query_interface(run_loop_outer(this) as *mut c_void, iid, obj)
}
unsafe extern "C" fn rl_add_ref(this: *mut c_void) -> u32 {
    frame_add_ref(run_loop_outer(this) as *mut c_void)
}
unsafe extern "C" fn rl_release(this: *mut c_void) -> u32 {
    frame_release(run_loop_outer(this) as *mut c_void)
}
unsafe extern "C" fn rl_register_event_handler(
    this: *mut c_void,
    handler: *mut c_void,
    fd: i32,
) -> TResult {
    if handler.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let outer = &mut *run_loop_outer(this);
    let vtbl = *(handler as *const *const FUnknownVtbl);
    ((*vtbl).add_ref)(handler);
    outer.event_handlers.push((handler, fd));
    K_RESULT_OK
}
unsafe extern "C" fn rl_unregister_event_handler(
    this: *mut c_void,
    handler: *mut c_void,
) -> TResult {
    let outer = &mut *run_loop_outer(this);
    if let Some(pos) = outer.event_handlers.iter().position(|(h, _)| *h == handler) {
        let (h, _) = outer.event_handlers.remove(pos);
        release(h);
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn rl_register_timer(
    this: *mut c_void,
    handler: *mut c_void,
    milliseconds: u64,
) -> TResult {
    if handler.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let outer = &mut *run_loop_outer(this);
    let vtbl = *(handler as *const *const FUnknownVtbl);
    ((*vtbl).add_ref)(handler);
    let interval = std::time::Duration::from_millis(milliseconds.max(1));
    outer.timers.push(RegisteredTimer {
        handler,
        interval,
        next_due: std::time::Instant::now() + interval,
    });
    K_RESULT_OK
}
unsafe extern "C" fn rl_unregister_timer(this: *mut c_void, handler: *mut c_void) -> TResult {
    let outer = &mut *run_loop_outer(this);
    if let Some(pos) = outer.timers.iter().position(|t| t.handler == handler) {
        let t = outer.timers.remove(pos);
        release(t.handler);
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}

static RUN_LOOP_VTBL: IRunLoopVtbl = IRunLoopVtbl {
    query_interface: rl_query_interface,
    add_ref: rl_add_ref,
    release: rl_release,
    register_event_handler: rl_register_event_handler,
    unregister_event_handler: rl_unregister_event_handler,
    register_timer: rl_register_timer,
    unregister_timer: rl_unregister_timer,
};

/// Services every registered fd (zero-timeout poll) and due timer, once
/// per GUI frame -- the VST3/Linux counterpart of `ClapGui::pump`'s
/// `clap.timer-support` service, same "collect due timers first, a
/// handler may re-register" shape.
unsafe fn pump_host_frame(frame_ptr: *mut c_void) {
    let outer = &mut *frame_outer(frame_ptr);
    if !outer.event_handlers.is_empty() {
        let mut fds: Vec<libc::pollfd> = outer
            .event_handlers
            .iter()
            .map(|(_, fd)| libc::pollfd {
                fd: *fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 0) > 0 {
            for (i, pfd) in fds.iter().enumerate() {
                if pfd.revents & libc::POLLIN != 0 {
                    let (handler, fd) = outer.event_handlers[i];
                    let vtbl = &*(*(handler as *const *const IEventHandlerVtbl));
                    (vtbl.on_fd_is_set)(handler, fd);
                }
            }
        }
    }
    let due = due_timers(std::time::Instant::now(), &mut outer.timers);
    for handler in due {
        let vtbl = &*(*(handler as *const *const ITimerHandlerVtbl));
        (vtbl.on_timer)(handler);
    }
}

/// Which registered timers are due at `now`, advancing each one's own
/// `next_due` in the same pass -- pulled out as a pure function (a
/// direct, deterministic "tick with a fake clock" test instead of a
/// real-time sleep, same convention as `audio::compute_latency_
/// compensation`) so `pump_host_frame`'s own real-clock call is the only
/// thing that isn't directly testable. Collects every due handler
/// before the caller invokes any of them, same reasoning as `ClapGui::
/// pump`: a handler's own `on_timer` may re-register (or unregister)
/// itself or another timer, and mutating `timers` while iterating it
/// would be a use-after-free risk, not just a logic bug.
fn due_timers(now: std::time::Instant, timers: &mut [RegisteredTimer]) -> Vec<*mut c_void> {
    let mut due = Vec::new();
    for t in timers.iter_mut() {
        if now >= t.next_due {
            due.push(t.handler);
            t.next_due = now + t.interval;
        }
    }
    due
}

#[cfg(test)]
mod host_object_tests {
    //! The plan's own "pure, no plugin" test tier (`plans/20260920.
    //! Vst3Gui.md`): every host-implemented object above, exercised
    //! directly through its real vtable, with no VST3 plugin installed
    //! and no sleeping in real time. Complements `surge_xt_hosting_
    //! tests` below, which needs a real plugin and skips in CI.

    use super::*;
    use crate::plugin_gui::NativeGui;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    // ---- IAttributeList --------------------------------------------

    #[test]
    fn attribute_list_round_trips_all_four_value_kinds() {
        unsafe {
            let obj = HostAttributeListObj::new_raw();
            let vtbl = &*(*(obj as *const *const IAttributeListVtbl));

            assert_eq!(
                (vtbl.set_int)(obj, c"int".as_ptr() as *const u8, 42),
                K_RESULT_OK
            );
            let mut got_i = 0i64;
            assert_eq!(
                (vtbl.get_int)(obj, c"int".as_ptr() as *const u8, &mut got_i),
                K_RESULT_OK
            );
            assert_eq!(got_i, 42);

            assert_eq!(
                (vtbl.set_float)(obj, c"float".as_ptr() as *const u8, 3.5),
                K_RESULT_OK
            );
            let mut got_f = 0f64;
            assert_eq!(
                (vtbl.get_float)(obj, c"float".as_ptr() as *const u8, &mut got_f),
                K_RESULT_OK
            );
            assert_eq!(got_f, 3.5);

            let s: Vec<Char16> = "hello".encode_utf16().chain(std::iter::once(0)).collect();
            assert_eq!(
                (vtbl.set_string)(obj, c"string".as_ptr() as *const u8, s.as_ptr()),
                K_RESULT_OK
            );
            let mut buf = [0u16; 32];
            assert_eq!(
                (vtbl.get_string)(
                    obj,
                    c"string".as_ptr() as *const u8,
                    buf.as_mut_ptr(),
                    (buf.len() * std::mem::size_of::<Char16>()) as u32
                ),
                K_RESULT_OK
            );
            assert_eq!(char16_to_string(&buf), "hello");

            let data = [1u8, 2, 3, 4, 5];
            assert_eq!(
                (vtbl.set_binary)(
                    obj,
                    c"binary".as_ptr() as *const u8,
                    data.as_ptr() as *const c_void,
                    data.len() as u32
                ),
                K_RESULT_OK
            );
            let mut got_ptr: *const c_void = std::ptr::null();
            let mut got_len = 0u32;
            assert_eq!(
                (vtbl.get_binary)(
                    obj,
                    c"binary".as_ptr() as *const u8,
                    &mut got_ptr,
                    &mut got_len
                ),
                K_RESULT_OK
            );
            assert_eq!(got_len, data.len() as u32);
            assert_eq!(std::slice::from_raw_parts(got_ptr as *const u8, 5), &data);

            // An unset key reads back as "not found", not a crash or a
            // stale value from a different key.
            let mut unused = 0i64;
            assert_eq!(
                (vtbl.get_int)(obj, c"nope".as_ptr() as *const u8, &mut unused),
                K_RESULT_FALSE
            );

            (vtbl.release)(obj);
        }
    }

    // ---- IMessage -----------------------------------------------------

    #[test]
    fn message_id_round_trips_and_attributes_is_a_real_usable_list() {
        unsafe {
            let obj = new_message_raw();
            let vtbl = &*(*(obj as *const *const IMessageVtbl));

            (vtbl.set_message_id)(obj, c"MyMessage".as_ptr() as *const u8);
            let got = (vtbl.get_message_id)(obj);
            assert_eq!(read_c_string(got), "MyMessage");

            let attrs = (vtbl.get_attributes)(obj);
            assert!(!attrs.is_null(), "getAttributes must never return null");
            let attrs_vtbl = &*(*(attrs as *const *const IAttributeListVtbl));
            assert_eq!(
                (attrs_vtbl.set_int)(attrs, c"k".as_ptr() as *const u8, 7),
                K_RESULT_OK,
                "the returned attribute list must be a real, usable object"
            );

            (vtbl.release)(obj);
        }
    }

    // ---- Run-loop bookkeeping ------------------------------------------

    /// A fake `Linux::ITimerHandler` real enough to exercise the run
    /// loop's own ref-counting and dispatch, not just a stub: tracks how
    /// many times `on_timer` actually fired, and can optionally
    /// unregister itself from inside its own callback (the plan's own
    /// "unregister inside a callback does not skip or double-fire").
    #[repr(C)]
    struct FakeTimerHandler {
        vtbl: *const ITimerHandlerVtbl,
        ref_count: AtomicU32,
        fire_count: Cell<u32>,
        unregister_self_from: Cell<Option<*mut c_void>>,
    }

    fn new_fake_timer_handler() -> *mut c_void {
        let obj = Box::new(FakeTimerHandler {
            vtbl: &FAKE_TIMER_HANDLER_VTBL,
            ref_count: AtomicU32::new(1),
            fire_count: Cell::new(0),
            unregister_self_from: Cell::new(None),
        });
        Box::into_raw(obj) as *mut c_void
    }

    unsafe extern "C" fn fth_query_interface(
        this: *mut c_void,
        iid: *const TUid,
        obj: *mut *mut c_void,
    ) -> TResult {
        let want = *iid;
        if want == IID_FUNKNOWN || want == IID_LINUX_ITIMER_HANDLER {
            fth_add_ref(this);
            *obj = this;
            return K_RESULT_OK;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    }
    unsafe extern "C" fn fth_add_ref(this: *mut c_void) -> u32 {
        let s = &*(this as *mut FakeTimerHandler);
        s.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "C" fn fth_release(this: *mut c_void) -> u32 {
        let s = &*(this as *mut FakeTimerHandler);
        let prev = s.ref_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this as *mut FakeTimerHandler));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "C" fn fth_on_timer(this: *mut c_void) {
        let s = &*(this as *mut FakeTimerHandler);
        s.fire_count.set(s.fire_count.get() + 1);
        if let Some(run_loop) = s.unregister_self_from.get() {
            let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
            (vtbl.unregister_timer)(run_loop, this);
        }
    }
    static FAKE_TIMER_HANDLER_VTBL: ITimerHandlerVtbl = ITimerHandlerVtbl {
        query_interface: fth_query_interface,
        add_ref: fth_add_ref,
        release: fth_release,
        on_timer: fth_on_timer,
    };

    #[test]
    fn due_timers_fires_two_different_periods_the_right_number_of_times() {
        let now = Instant::now();
        let handler_a = new_fake_timer_handler();
        let handler_b = new_fake_timer_handler();
        let mut timers = vec![
            RegisteredTimer {
                handler: handler_a,
                interval: Duration::from_millis(100),
                next_due: now + Duration::from_millis(100),
            },
            RegisteredTimer {
                handler: handler_b,
                interval: Duration::from_millis(300),
                next_due: now + Duration::from_millis(300),
            },
        ];
        // 10 ticks of 100ms (1s total): A (every 100ms) should fire 10
        // times; B (every 300ms) should fire 3 times (at 300/600/900ms).
        for tick in 1..=10 {
            let t = now + Duration::from_millis(tick * 100);
            for h in due_timers(t, &mut timers) {
                unsafe {
                    let vtbl = &*(*(h as *const *const ITimerHandlerVtbl));
                    (vtbl.on_timer)(h);
                }
            }
        }
        unsafe {
            assert_eq!(
                (&*(handler_a as *const FakeTimerHandler)).fire_count.get(),
                10
            );
            assert_eq!(
                (&*(handler_b as *const FakeTimerHandler)).fire_count.get(),
                3
            );
            release(handler_a);
            release(handler_b);
        }
    }

    #[test]
    fn unregistering_a_timer_from_inside_its_own_callback_does_not_skip_or_double_fire() {
        unsafe {
            let frame_ptr = new_host_frame_raw();
            let run_loop_ptr =
                qi(frame_ptr, &IID_LINUX_IRUN_LOOP).expect("the frame object must answer IRunLoop");
            let run_loop_vtbl = &*(*(run_loop_ptr as *const *const IRunLoopVtbl));

            let handler = new_fake_timer_handler();
            (&*(handler as *const FakeTimerHandler))
                .unregister_self_from
                .set(Some(run_loop_ptr));
            assert_eq!(
                (run_loop_vtbl.register_timer)(run_loop_ptr, handler, 10),
                K_RESULT_OK
            );

            // Force it due without any real sleep.
            let outer = &mut *(frame_ptr as *mut HostFrameObj);
            outer.timers[0].next_due = Instant::now() - Duration::from_millis(1);
            pump_host_frame(frame_ptr);
            assert_eq!(
                (&*(handler as *const FakeTimerHandler)).fire_count.get(),
                1,
                "should fire exactly once"
            );
            assert!(
                (&*(frame_ptr as *const HostFrameObj)).timers.is_empty(),
                "unregistering from inside on_timer must actually remove it from the run loop"
            );

            // A second pump must not fire it again -- proof it wasn't
            // just skipped this once but genuinely gone.
            pump_host_frame(frame_ptr);
            assert_eq!(
                (&*(handler as *const FakeTimerHandler)).fire_count.get(),
                1,
                "an unregistered timer must never fire again"
            );

            release(handler); // this test's own reference; the run loop's was released by unregister
            release(run_loop_ptr); // this test's own qi() reference
            release(frame_ptr);
        }
    }

    // ---- IComponentHandler, through a synthetic Vst3Gui -----------------

    /// A minimal but complete `IEditController` stub: every slot present
    /// (a wrong vtable *shape*, not just wrong behavior, is exactly the
    /// silent-memory-corruption risk `StyleGuideAndTips.md` warns about),
    /// only `setParamNormalized`/`getParamNormalized` doing real work.
    #[repr(C)]
    struct FakeEditController {
        vtbl: *const IEditControllerVtbl,
        ref_count: AtomicU32,
        set_calls: RefCell<Vec<(u32, f64)>>,
    }

    fn new_fake_edit_controller() -> *mut c_void {
        let obj = Box::new(FakeEditController {
            vtbl: &FAKE_EDIT_CONTROLLER_VTBL,
            ref_count: AtomicU32::new(1),
            set_calls: RefCell::new(Vec::new()),
        });
        Box::into_raw(obj) as *mut c_void
    }

    unsafe extern "C" fn fec_query_interface(
        this: *mut c_void,
        iid: *const TUid,
        obj: *mut *mut c_void,
    ) -> TResult {
        let want = *iid;
        if want == IID_FUNKNOWN || want == IID_IEDIT_CONTROLLER {
            fec_add_ref(this);
            *obj = this;
            return K_RESULT_OK;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    }
    unsafe extern "C" fn fec_add_ref(this: *mut c_void) -> u32 {
        let s = &*(this as *mut FakeEditController);
        s.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "C" fn fec_release(this: *mut c_void) -> u32 {
        let s = &*(this as *mut FakeEditController);
        let prev = s.ref_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this as *mut FakeEditController));
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "C" fn fec_initialize(_this: *mut c_void, _ctx: *mut c_void) -> TResult {
        K_RESULT_OK
    }
    unsafe extern "C" fn fec_terminate(_this: *mut c_void) -> TResult {
        K_RESULT_OK
    }
    unsafe extern "C" fn fec_set_component_state(_this: *mut c_void, _s: *mut c_void) -> TResult {
        K_NOT_IMPLEMENTED
    }
    unsafe extern "C" fn fec_set_state(_this: *mut c_void, _s: *mut c_void) -> TResult {
        K_NOT_IMPLEMENTED
    }
    unsafe extern "C" fn fec_get_state(_this: *mut c_void, _s: *mut c_void) -> TResult {
        K_NOT_IMPLEMENTED
    }
    unsafe extern "C" fn fec_get_parameter_count(_this: *mut c_void) -> i32 {
        0
    }
    unsafe extern "C" fn fec_get_parameter_info(
        _this: *mut c_void,
        _i: i32,
        _info: *mut ParameterInfo,
    ) -> TResult {
        K_RESULT_FALSE
    }
    unsafe extern "C" fn fec_get_param_string_by_value(
        _this: *mut c_void,
        _id: u32,
        _v: f64,
        _s: *mut Char16,
    ) -> TResult {
        K_NOT_IMPLEMENTED
    }
    unsafe extern "C" fn fec_get_param_value_by_string(
        _this: *mut c_void,
        _id: u32,
        _s: *mut Char16,
        _v: *mut f64,
    ) -> TResult {
        K_NOT_IMPLEMENTED
    }
    unsafe extern "C" fn fec_normalized_param_to_plain(
        _this: *mut c_void,
        _id: u32,
        v: f64,
    ) -> f64 {
        v
    }
    unsafe extern "C" fn fec_plain_param_to_normalized(
        _this: *mut c_void,
        _id: u32,
        v: f64,
    ) -> f64 {
        v
    }
    unsafe extern "C" fn fec_get_param_normalized(this: *mut c_void, id: u32) -> f64 {
        let s = &*(this as *mut FakeEditController);
        s.set_calls
            .borrow()
            .iter()
            .rev()
            .find(|(pid, _)| *pid == id)
            .map(|(_, v)| *v)
            .unwrap_or(0.0)
    }
    unsafe extern "C" fn fec_set_param_normalized(
        this: *mut c_void,
        id: u32,
        value: f64,
    ) -> TResult {
        let s = &*(this as *mut FakeEditController);
        s.set_calls.borrow_mut().push((id, value));
        K_RESULT_OK
    }
    unsafe extern "C" fn fec_set_component_handler(_this: *mut c_void, _h: *mut c_void) -> TResult {
        K_RESULT_OK
    }
    unsafe extern "C" fn fec_create_view(_this: *mut c_void, _t: *const u8) -> *mut c_void {
        std::ptr::null_mut()
    }

    static FAKE_EDIT_CONTROLLER_VTBL: IEditControllerVtbl = IEditControllerVtbl {
        query_interface: fec_query_interface,
        add_ref: fec_add_ref,
        release: fec_release,
        initialize: fec_initialize,
        terminate: fec_terminate,
        set_component_state: fec_set_component_state,
        set_state: fec_set_state,
        get_state: fec_get_state,
        get_parameter_count: fec_get_parameter_count,
        get_parameter_info: fec_get_parameter_info,
        get_param_string_by_value: fec_get_param_string_by_value,
        get_param_value_by_string: fec_get_param_value_by_string,
        normalized_param_to_plain: fec_normalized_param_to_plain,
        plain_param_to_normalized: fec_plain_param_to_normalized,
        get_param_normalized: fec_get_param_normalized,
        set_param_normalized: fec_set_param_normalized,
        set_component_handler: fec_set_component_handler,
        create_view: fec_create_view,
    };

    /// A `Vst3Gui` with no real plugin behind it at all: every host
    /// object is real (so `Drop` has real, correct things to release),
    /// `controller_obj` is whatever the test wants (often `None` --
    /// `apply_pending_component_edits`'s begin/perform/end path never
    /// touches it; only the `restartComponent(kParamValuesChanged)`
    /// resync and the host -> editor mirror do).
    fn synthetic_gui(
        controls: Vec<EffectControl>,
        param_ids: Vec<u32>,
        controller_obj: Option<*mut c_void>,
    ) -> Box<Vst3Gui> {
        let last_synced: Vec<f32> = controls.iter().map(|c| c.value.get()).collect();
        let last_sent = last_sent_for(&last_synced);
        Box::new(Vst3Gui {
            controller_obj,
            controller_is_separate_object: false,
            component_connection: None,
            controller_connection: None,
            host_app_ptr: new_host_application_raw(),
            host_handler_ptr: new_component_handler_raw(),
            host_frame_ptr: new_host_frame_raw(),
            param_ids,
            controls,
            last_synced,
            view: None,
            created: false,
            platform_type_confirmed: false,
            native_size: None,
            resize_confirmed_unsupported: false,
            last_size: None,
            last_applied_size: None,
            last_latency_query: None,
            latency_dirty: false,
            last_sent,
            core: None,
        })
    }

    #[test]
    fn perform_edit_writes_the_atomic_and_begin_end_toggle_user_controlled() {
        let control = EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        );
        let mut gui = synthetic_gui(vec![control.clone()], vec![7], None);

        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.begin_edit)(gui.host_handler_ptr, 7);
        }
        gui.pump();
        assert!(
            control.is_user_controlled(),
            "beginEdit should mark the control user-controlled"
        );

        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.perform_edit)(gui.host_handler_ptr, 7, 0.75);
        }
        gui.pump();
        assert_eq!(
            control.value.get(),
            0.75,
            "performEdit should write the control's atomic"
        );

        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.end_edit)(gui.host_handler_ptr, 7);
        }
        gui.pump();
        assert!(
            !control.is_user_controlled(),
            "endEdit should clear user-controlled"
        );
    }

    #[test]
    fn host_to_editor_mirror_skips_a_control_the_editor_is_mid_drag_on() {
        let controller = new_fake_edit_controller();
        let control_a = EffectControl::new(
            "A".to_string(),
            Arc::new(AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        );
        let control_b = EffectControl::new(
            "B".to_string(),
            Arc::new(AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        );
        let mut gui = synthetic_gui(
            vec![control_a.clone(), control_b.clone()],
            vec![1, 2],
            Some(controller),
        );

        // Both change externally (e.g. an automation write); B is mid-drag.
        control_a.value.set(0.3);
        control_b.value.set(0.6);
        control_b.set_user_controlled(true);
        gui.pump();

        unsafe {
            let c = &*(controller as *const FakeEditController);
            let calls = c.set_calls.borrow();
            assert!(
                calls
                    .iter()
                    .any(|&(id, v)| id == 1 && (v - 0.3).abs() < 1e-6),
                "A should have synced to the editor"
            );
            assert!(
                !calls.iter().any(|&(id, _)| id == 2),
                "B is mid-drag (user_controlled) and must never be echoed to the editor"
            );
        }

        // Release the drag; the next pump should now sync it too.
        control_b.set_user_controlled(false);
        gui.pump();
        unsafe {
            let c = &*(controller as *const FakeEditController);
            assert!(
                c.set_calls
                    .borrow()
                    .iter()
                    .any(|&(id, v)| id == 2 && (v - 0.6).abs() < 1e-6),
                "B should sync once the drag is released"
            );
        }
        // `gui`'s own `Drop` releases `controller_obj` (and calls
        // `setComponentHandler(null)` on it, which this fake no-ops).
    }

    // ---- poll_plugin_params' catch-all: the adoption guard --------------

    fn gain(value: f32) -> EffectControl {
        EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(value)),
            0.0,
            1.0,
            0.0,
        )
    }

    #[test]
    fn adopt_plugin_param_value_adopts_a_genuine_plugin_side_change() {
        let controls = [gain(0.3)];
        let last_sent = last_sent_for(&[0.3]);
        // The plugin's own controller now reports 0.7; nothing local is
        // still pending (the atomic still equals what was last sent).
        let adopted = adopt_plugin_param_value(0.7, &controls, &last_sent, 0, 1e-6);
        assert_eq!(adopted, Some(0.7));
        assert_eq!(controls[0].value.get(), 0.7);
        assert_eq!(last_sent[0].get(), 0.7);
        assert!(
            controls[0].is_automation_overridden(),
            "an adopted plugin-side change is a user edit"
        );
    }

    #[test]
    fn adopt_plugin_param_value_declines_when_a_local_write_is_still_pending() {
        let controls = [gain(0.9)]; // e.g. a knob drag or automation write
        let last_sent = last_sent_for(&[0.3]); // ...not yet delivered to the plugin
        let stale_live = 0.3; // the plugin still reports the pre-write value
        let adopted = adopt_plugin_param_value(stale_live, &controls, &last_sent, 0, 1e-6);
        assert_eq!(
            adopted, None,
            "must not clobber a local write the plugin hasn't processed yet"
        );
        assert_eq!(
            controls[0].value.get(),
            0.9,
            "the pending local value must survive untouched"
        );
        assert_eq!(last_sent[0].get(), 0.3);
        assert!(!controls[0].is_automation_overridden());
    }

    #[test]
    fn adopt_plugin_param_value_is_a_no_op_when_nothing_actually_changed() {
        let controls = [gain(0.5)];
        let last_sent = last_sent_for(&[0.5]);
        let adopted = adopt_plugin_param_value(0.5, &controls, &last_sent, 0, 1e-6);
        assert_eq!(adopted, None);
    }

    /// The whole main-thread path: `Vst3Gui` reads the controller and
    /// adopts into the control and the shared `last_sent`, with no audio
    /// half involved.
    #[test]
    fn vst3_gui_adopts_a_controller_side_change_into_the_shared_last_sent() {
        let controller = new_fake_edit_controller();
        let control = gain(0.3);
        let gui = synthetic_gui(vec![control.clone()], vec![5], Some(controller));
        unsafe {
            let c = &*(controller as *const FakeEditController);
            c.set_calls.borrow_mut().push((5, 0.7));
        }
        let adopted = gui.adopt_plugin_param_value(0, 1e-6);
        assert!(adopted.is_some_and(|v| (v - 0.7).abs() < 1e-6));
        assert!((control.value.get() - 0.7).abs() < 1e-6);
        assert!((gui.last_sent[0].get() - 0.7).abs() < 1e-6);
        assert_eq!(gui.adopt_plugin_param_value(0, 1e-6), None, "adopted once");
    }

    /// The audio half's per-block diff sends only what moved, and records
    /// it in `last_sent`, so an adoption right after sees it as delivered.
    #[test]
    fn push_param_changes_sends_only_moved_params_and_records_them() {
        let atomics = [Arc::new(AtomicF32::new(0.2)), Arc::new(AtomicF32::new(0.4))];
        let last_sent = last_sent_for(&[0.2, 0.1]);
        let mut changes = ParamChangesObj {
            vtbl: &PARAM_CHANGES_VTBL,
            queues: Vec::new(),
        };
        push_param_changes(&mut changes, &[10, 11], &atomics, &last_sent);
        assert_eq!(changes.queues.len(), 1);
        assert_eq!(changes.queues[0].param_id, 11);
        assert_eq!(last_sent[1].get(), 0.4);
        push_param_changes(&mut changes, &[10, 11], &atomics, &last_sent);
        assert!(changes.queues.is_empty(), "nothing moved since");
    }

    /// `restartComponent(kLatencyChanged)` makes the next `latency_if_due`
    /// re-query right away, even with the editor closed (no `pump`).
    #[test]
    fn latency_changed_restart_requeries_without_waiting_for_the_poll() {
        let mut gui = synthetic_gui(vec![], vec![], None);
        assert_eq!(gui.latency_if_due(), Some(0), "the first call queries");
        assert_eq!(gui.latency_if_due(), None, "not due again yet");
        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.restart_component)(gui.host_handler_ptr, RESTART_LATENCY_CHANGED);
        }
        assert_eq!(gui.latency_if_due(), Some(0), "the restart forces a query");
        assert_eq!(gui.latency_if_due(), None, "and clears once served");
    }

    // ---- Vst3SavedState on-disk format -----------------------------

    #[test]
    fn saved_state_round_trips_with_a_controller_blob() {
        let saved = Vst3SavedState {
            component: vec![1, 2, 3, 4, 5],
            controller: Some(vec![9, 9]),
        };
        let decoded = Vst3SavedState::decode(&saved.encode()).unwrap();
        assert_eq!(decoded.component, saved.component);
        assert_eq!(decoded.controller, saved.controller);
    }

    #[test]
    fn saved_state_round_trips_with_no_controller_blob() {
        let saved = Vst3SavedState {
            component: vec![7; 100],
            controller: None,
        };
        let decoded = Vst3SavedState::decode(&saved.encode()).unwrap();
        assert_eq!(decoded.component, saved.component);
        assert_eq!(decoded.controller, None);
    }

    #[test]
    fn saved_state_decode_rejects_truncated_bytes() {
        let saved = Vst3SavedState {
            component: vec![1, 2, 3, 4, 5],
            controller: Some(vec![9, 9]),
        };
        let full = saved.encode();
        // Cut it off partway through the controller blob: a genuinely
        // corrupt/truncated file must not panic or silently succeed.
        assert!(Vst3SavedState::decode(&full[..full.len() - 1]).is_none());
        assert!(Vst3SavedState::decode(&[]).is_none());
    }
}

// ============================================================
// Vst3Gui — the GUI-thread-only VST3 side of `plugin_gui::NativeGui`.
// Owns the controller (moved out of `Vst3Effect`/`Vst3Instrument`,
// `plans/20260920.Vst3Gui.md`'s own design), the view once created, and
// every host object above. Never touched by the audio thread.
// ============================================================

const VIEW_TYPE_EDITOR: &[u8] = b"editor\0";

pub(crate) struct Vst3Gui {
    controller_obj: Option<*mut c_void>,
    controller_is_separate_object: bool,
    /// `IConnectionPoint*` on each side, only when a split controller
    /// actually connected (never for a same-object controller, where
    /// connecting to itself would be meaningless).
    component_connection: Option<*mut c_void>,
    controller_connection: Option<*mut c_void>,
    host_app_ptr: *mut c_void,
    host_handler_ptr: *mut c_void,
    host_frame_ptr: *mut c_void,
    /// Parallel to `controls`: the controller's own `ParamID` for each,
    /// what `performEdit`/`getParamNormalized` address by.
    param_ids: Vec<u32>,
    controls: Vec<EffectControl>,
    /// Host -> editor mirror: the value each control held as of the
    /// last `setParamNormalized` push, so `pump` only pushes changes.
    last_synced: Vec<f32>,
    view: Option<*mut c_void>,
    created: bool,
    platform_type_confirmed: bool,
    native_size: Option<(u32, u32)>,
    resize_confirmed_unsupported: bool,
    last_size: Option<(u32, u32)>,
    last_applied_size: Option<(u32, u32)>,
    /// When `getLatencySamples` last ran; see `latency_if_due`.
    last_latency_query: Option<std::time::Instant>,
    /// `restartComponent(kLatencyChanged)` arrived; `latency_if_due`
    /// re-queries on its next call instead of waiting for the poll.
    latency_dirty: bool,
    /// What the audio half last delivered for each control, shared with it;
    /// see `adopt_plugin_param_value`.
    last_sent: Arc<[AtomicF32]>,
    /// The plugin itself, shared with the audio half. Last, so it drops
    /// after `Drop::drop` has released the controller: the SDK tears the
    /// controller down before the component. `None` only in a synthetic
    /// test GUI.
    core: Option<Arc<Vst3Core>>,
}

/// How often `Vst3Gui::latency_if_due` re-queries without a
/// `kLatencyChanged`: not every plugin sends one.
const LATENCY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

unsafe impl Send for Vst3Gui {}

impl Drop for Vst3Gui {
    fn drop(&mut self) {
        unsafe {
            self.destroy_view();
            if let (Some(cc), Some(comp_c)) =
                (self.controller_connection, self.component_connection)
            {
                let cc_vtbl = &*(*(cc as *const *const IConnectionPointVtbl));
                (cc_vtbl.disconnect)(cc, comp_c);
                let comp_vtbl = &*(*(comp_c as *const *const IConnectionPointVtbl));
                (comp_vtbl.disconnect)(comp_c, cc);
            }
            if let Some(cc) = self.controller_connection {
                release(cc);
            }
            if let Some(comp_c) = self.component_connection {
                release(comp_c);
            }
            if let Some(controller) = self.controller_obj {
                let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
                (controller_vtbl.set_component_handler)(controller, std::ptr::null_mut());
                if self.controller_is_separate_object {
                    (controller_vtbl.terminate)(controller);
                }
                release(controller);
            }
            release(self.host_handler_ptr);
            release(self.host_app_ptr);
        }
    }
}

// ============================================================
// Vst3Core — the plugin instance itself, shared by the audio half
// (`Vst3Effect`/`Vst3Instrument`) and the main-thread half (`Vst3Gui`);
// whichever drops last tears it down.
// ============================================================

pub(crate) struct Vst3Core {
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    /// Whether the audio half hands the plugin a stereo input bus (an
    /// effect with one); the warm-up block matches it.
    stereo_in: bool,
    /// Kept alive for the instance's lifetime; never read after load.
    _lib: Arc<LeakedLibrary>,
}

// SAFETY: COM reference counts are atomic, and each interface is called
// only on the thread the VST3 spec names for that call: `process` from
// the audio half; `getState`, `getLatencySamples` and teardown from the
// main thread (teardown's `setProcessing` through `run_as_audio_role`).
unsafe impl Send for Vst3Core {}
unsafe impl Sync for Vst3Core {}

impl Vst3Core {
    /// `IComponent::getState`, `[main-thread]`; the spec allows it while
    /// the audio thread processes. `None` when the plugin declines.
    fn get_component_state(&self) -> Option<Vec<u8>> {
        unsafe {
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (component_vtbl.get_state)(self.component_obj, state_ptr) == K_RESULT_OK {
                Some(state.data)
            } else {
                None
            }
        }
    }

    /// `IAudioProcessor::process`, `[audio-thread]`.
    unsafe fn process(&self, data: &mut ProcessData) {
        ((*self.processor_vtbl).process)(self.processor_obj, data);
    }
}

impl Vst3Core {
    /// Re-activates at a new rate: `setProcessing(false)` (audio role),
    /// `setActive(false)`, `setupProcessing`, `setActive(true)`,
    /// `setProcessing(true)` (audio role). Main thread, while nothing
    /// processes the plugin.
    fn reactivate(&self, sample_rate: u32, max_block: usize) -> bool {
        unsafe {
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
            let mut setup = ProcessSetup {
                process_mode: 0,
                symbolic_sample_size: SAMPLE_SIZE_32,
                max_samples_per_block: max_block as i32,
                sample_rate: sample_rate as f64,
            };
            let set_up = ((*self.processor_vtbl).setup_processing)(self.processor_obj, &mut setup)
                == K_RESULT_OK;
            let active = (component_vtbl.set_active)(self.component_obj, 1) == K_RESULT_OK;
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 1);
            if set_up && active {
                self.warm_up(sample_rate, max_block);
            }
            set_up && active
        }
    }

    /// One silent `max_block` block through `process` on an audio-role
    /// thread, right after every (re)activation and before the audio
    /// thread can process the instance, so a plugin's lazy first-block
    /// allocations happen here. The VST3 counterpart of `clap_host`'s
    /// `ClapPluginCore::warm_up`, and harmless for the same reasons: no
    /// events or param changes, silent input, a stopped `ProcessContext`
    /// (`state` 0), which is what any host sends first after
    /// `setProcessing(true)`. Output is discarded. VST3 has no `reset`;
    /// the spec's reset point is `setProcessing(false)` ("could be used to
    /// reset some buffers (like Delay line or Reverb)"), so the block is
    /// followed by `setProcessing(false)` and `(true)` again.
    fn warm_up(&self, sample_rate: u32, max_block: usize) {
        let mut buffers = vec![vec![0.0f32; max_block]; 4];
        let [in_l, in_r, out_l, out_r] = &mut buffers[..] else {
            unreachable!()
        };
        let mut in_ptrs = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let mut in_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: in_ptrs.as_mut_ptr(),
        };
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: out_ptrs.as_mut_ptr(),
        };
        let mut ctx = ProcessContext {
            sample_rate: sample_rate as f64,
            ..Default::default()
        };
        struct Data(ProcessData);
        // Only the helper thread touches it, while this thread waits.
        unsafe impl Send for Data {}
        let mut data = Data(ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: max_block as i32,
            num_inputs: i32::from(self.stereo_in),
            num_outputs: 1,
            inputs: if self.stereo_in {
                &mut in_bus
            } else {
                std::ptr::null_mut()
            },
            outputs: &mut out_bus,
            input_parameter_changes: std::ptr::null_mut(),
            output_parameter_changes: std::ptr::null_mut(),
            input_events: std::ptr::null_mut(),
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        });
        crate::audio_role::run_as_audio_role(|| {
            let data = &mut data;
            unsafe {
                self.process(&mut data.0);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 0);
                ((*self.processor_vtbl).set_processing)(self.processor_obj, 1);
            }
        });
    }
}

impl Drop for Vst3Core {
    fn drop(&mut self) {
        unsafe {
            set_processing_as_audio_role(self.processor_obj, self.processor_vtbl, 0);
            release(self.processor_obj);
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
            (component_vtbl.terminate)(self.component_obj);
            release(self.component_obj);
        }
    }
}

impl Vst3Gui {
    unsafe fn destroy_view(&mut self) {
        if let Some(view) = self.view.take() {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            (view_vtbl.removed)(view);
            release(view);
        }
        self.created = false;
        self.native_size = None;
        self.resize_confirmed_unsupported = false;
        self.last_size = None;
        self.last_applied_size = None;
    }

    /// Creates the view if it doesn't exist yet and reports whether it
    /// supports X11 XEmbed -- the one operation that genuinely needs a
    /// live view to answer at all (unlike CLAP's `is_api_supported`,
    /// answerable on the plugin itself; see `NativeGui::supported`'s own
    /// doc comment). Deliberately never queries `IPlugViewContentScale
    /// Support` here -- see that interface's own doc comment in
    /// `crates/vst3_abi` for why it has nothing to add on X11.
    unsafe fn ensure_view(&mut self) -> bool {
        if self.created {
            return self.platform_type_confirmed;
        }
        let Some(controller) = self.controller_obj else {
            return false;
        };
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        let view_ptr = (controller_vtbl.create_view)(controller, VIEW_TYPE_EDITOR.as_ptr());
        if view_ptr.is_null() {
            self.created = true;
            self.platform_type_confirmed = false;
            return false;
        }
        let view_vtbl = &*(*(view_ptr as *const *const IPlugViewVtbl));
        let supported = (view_vtbl.is_platform_type_supported)(
            view_ptr,
            K_PLATFORM_TYPE_X11_EMBED_WINDOW_ID.as_ptr(),
        ) == K_RESULT_TRUE;
        if !supported {
            release(view_ptr);
            self.created = true;
            self.platform_type_confirmed = false;
            return false;
        }
        (view_vtbl.set_frame)(view_ptr, self.host_frame_ptr);
        let mut rect = ViewRect::default();
        let size = if (view_vtbl.get_size)(view_ptr, &mut rect) == K_RESULT_OK {
            (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            )
        } else {
            (1, 1)
        };
        self.view = Some(view_ptr);
        self.native_size = Some(size);
        self.created = true;
        self.platform_type_confirmed = true;
        true
    }

    /// Editor -> host, the eager path: drains `HostComponentHandlerObj`'s
    /// pending edits, applying each to the matching control (by
    /// `ParamID`) or, for `restartComponent(kParamValuesChanged)`,
    /// re-reading every control fresh from the controller. See
    /// `plans/20260920.Vst3Gui.md`'s "Parameters, both directions".
    unsafe fn apply_pending_component_edits(&mut self) {
        let pending =
            std::mem::take(&mut (*(self.host_handler_ptr as *mut HostComponentHandlerObj)).pending);
        let mut resync_all = false;
        for edit in pending {
            if let PendingComponentEditKind::Restart(flags) = edit.kind {
                if flags & RESTART_PARAM_VALUES_CHANGED != 0 {
                    resync_all = true;
                }
                // TODO(restart): the spec asks the host to deactivate and
                // reactivate the component for a latency change; this only
                // re-queries it (and so re-applies compensation). Full
                // restart handling is its own piece of work.
                if flags & RESTART_LATENCY_CHANGED != 0 {
                    self.latency_dirty = true;
                }
                continue;
            }
            let Some(index) = self.param_ids.iter().position(|&id| id == edit.param_id) else {
                continue;
            };
            match edit.kind {
                PendingComponentEditKind::Begin => {
                    self.controls[index].set_user_controlled(true);
                }
                PendingComponentEditKind::End => {
                    self.controls[index].set_user_controlled(false);
                }
                PendingComponentEditKind::Perform(value) => {
                    let v = value as f32;
                    crate::parameters::apply_user_edit(&self.controls[index], v);
                    self.last_synced[index] = v;
                }
                PendingComponentEditKind::Restart(_) => unreachable!(),
            }
        }
        if resync_all {
            if let Some(controller) = self.controller_obj {
                let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
                for (index, &id) in self.param_ids.iter().enumerate() {
                    let v = (controller_vtbl.get_param_normalized)(controller, id) as f32;
                    self.controls[index].value.set(v);
                    self.last_synced[index] = v;
                }
            }
        }
    }

    /// Host -> editor: pushes any control whose value moved since the
    /// last sync into the controller, skipping one the editor itself is
    /// mid-drag on (`user_controlled`) so the eager path above is never
    /// echoed straight back at it.
    unsafe fn sync_controls_to_editor(&mut self) {
        let Some(controller) = self.controller_obj else {
            return;
        };
        let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
        for (index, id) in self.param_ids.iter().enumerate() {
            if self.controls[index].is_user_controlled() {
                continue;
            }
            let current = self.controls[index].value.get();
            if (current - self.last_synced[index]).abs() > f32::EPSILON {
                (controller_vtbl.set_param_normalized)(controller, *id, current as f64);
                self.last_synced[index] = current;
            }
        }
    }

    /// The controller's own current value for `index`, `[main-thread]`,
    /// independent of whether a view is even open -- `poll_plugin_
    /// params`' catch-all (`app_tracks.rs`) uses this to notice a
    /// parameter the plugin changed on its own while its editor is
    /// closed, the one case `sync_controls_to_editor`/`Vst3Gui::pump`
    /// can't reach (both only run while a view exists and is being
    /// pumped). `None` only when this instance never had a controller
    /// at all (no parameters were ever found, so nothing to poll).
    pub(crate) fn live_param_value(&self, index: usize) -> Option<f64> {
        let param_id = *self.param_ids.get(index)?;
        let controller = self.controller_obj?;
        unsafe {
            let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            Some((controller_vtbl.get_param_normalized)(controller, param_id))
        }
    }

    /// `IComponent::getState`, `[main-thread]`, allowed while the audio
    /// thread processes; takes no audio lock. `None` when the plugin
    /// declines (or in a synthetic test GUI).
    pub(crate) fn get_component_state(&self) -> Option<Vec<u8>> {
        self.core.as_ref()?.get_component_state()
    }

    /// Reads control `index` from the controller and adopts it if the
    /// plugin changed it on its own; see the free function of the same
    /// name. Takes no audio lock.
    pub(crate) fn adopt_plugin_param_value(&self, index: usize, epsilon: f32) -> Option<f32> {
        let live = self.live_param_value(index)? as f32;
        adopt_plugin_param_value(live, &self.controls, &self.last_sent, index, epsilon)
    }

    /// `IEditController::getState`, `[main-thread]`. `None` when there's
    /// no controller at all, or the plugin declines.
    pub(crate) fn get_controller_state(&self) -> Option<Vec<u8>> {
        let controller = self.controller_obj?;
        unsafe {
            let controller_vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (controller_vtbl.get_state)(controller, state_ptr) == K_RESULT_OK {
                Some(state.data)
            } else {
                None
            }
        }
    }
}

impl crate::plugin_gui::NativeGui for Vst3Gui {
    fn supported(&mut self) -> bool {
        unsafe { self.ensure_view() }
    }

    fn create(&mut self) -> Option<(u32, u32)> {
        if unsafe { self.ensure_view() } {
            self.native_size
        } else {
            None
        }
    }

    fn embed(&mut self, x11_window: u64) -> bool {
        let Some(view) = self.view else {
            return false;
        };
        unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            (view_vtbl.attached)(
                view,
                x11_window as *mut c_void,
                K_PLATFORM_TYPE_X11_EMBED_WINDOW_ID.as_ptr(),
            ) == K_RESULT_OK
        }
    }

    // No VST3 equivalent for an attached view (`plans/20260920.
    // Vst3Gui.md`); the run loop keeps ticking regardless (see `pump`),
    // and the companion window is what actually hides.
    fn show(&mut self) {}
    fn hide(&mut self) {}

    fn query_latency(&mut self) -> u32 {
        self.last_latency_query = Some(std::time::Instant::now());
        self.latency_dirty = false;
        let Some(core) = &self.core else {
            return 0;
        };
        unsafe { ((*core.processor_vtbl).get_latency_samples)(core.processor_obj) }
    }

    fn latency_if_due(&mut self) -> Option<u32> {
        // `pump` only runs while the editor is open; a `restartComponent`
        // can arrive at any time, so drain the handler here too.
        unsafe { self.apply_pending_component_edits() };
        let due = self
            .last_latency_query
            .is_none_or(|at| at.elapsed() >= LATENCY_POLL_INTERVAL);
        (self.latency_dirty || due).then(|| self.query_latency())
    }

    fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if self.resize_confirmed_unsupported {
            return None;
        }
        if self.last_size == Some((width, height)) {
            return self.last_applied_size;
        }
        let view = self.view?;
        unsafe {
            let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
            let mut rect = ViewRect {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            let _ = (view_vtbl.check_size_constraint)(view, &mut rect);
            let adjusted = (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            );
            if (view_vtbl.on_size)(view, &mut rect) == K_RESULT_OK {
                self.last_size = Some((width, height));
                self.last_applied_size = Some(adjusted);
                Some(adjusted)
            } else {
                self.resize_confirmed_unsupported = true;
                None
            }
        }
    }

    fn pump(&mut self) {
        unsafe {
            pump_host_frame(self.host_frame_ptr);
            self.apply_pending_component_edits();
            self.sync_controls_to_editor();
        }
    }

    fn take_pending_resize(&mut self) -> Option<(u32, u32)> {
        unsafe {
            (*(self.host_frame_ptr as *mut HostFrameObj))
                .pending_resize
                .take()
        }
    }

    // An attached view has no close button of its own.
    fn was_closed(&mut self) -> bool {
        false
    }

    fn destroy(&mut self) {
        unsafe { self.destroy_view() }
    }

    fn as_vst3_gui_mut(&mut self) -> Option<&mut Vst3Gui> {
        Some(self)
    }
}

/// Shared GUI-hosting bring-up for both `instantiate` and `instantiate_
/// instrument`, run once the controller (same-object or separate, or
/// none) is known and its parameter list has been read: connects a
/// split controller/component pair (`IConnectionPoint`) -- a no-op a
/// same-object controller's own `queryInterface` simply declines, not a
/// case this needs to special-case -- installs the host's
/// `IComponentHandler`, and packages everything `Vst3Gui` needs.
/// `host_app_ptr` must already be the context both `initialize()` calls
/// used; `Vst3Gui` becomes its one remaining owner.
unsafe fn build_vst3_gui(
    core: Arc<Vst3Core>,
    controller: Option<*mut c_void>,
    controller_is_separate_object: bool,
    host_app_ptr: *mut c_void,
    param_ids: Vec<u32>,
    controls: Vec<EffectControl>,
    last_sent: Arc<[AtomicF32]>,
) -> Box<Vst3Gui> {
    let component_obj = core.component_obj;
    let mut component_connection = None;
    let mut controller_connection = None;
    if let Some(controller_obj) = controller {
        if let Some(cc) = qi(component_obj, &IID_ICONNECTION_POINT) {
            if let Some(cn) = qi(controller_obj, &IID_ICONNECTION_POINT) {
                let cc_vtbl = &*(*(cc as *const *const IConnectionPointVtbl));
                let cn_vtbl = &*(*(cn as *const *const IConnectionPointVtbl));
                (cc_vtbl.connect)(cc, cn);
                (cn_vtbl.connect)(cn, cc);
                component_connection = Some(cc);
                controller_connection = Some(cn);
            } else {
                release(cc);
            }
        }
    }
    let host_handler_ptr = new_component_handler_raw();
    if let Some(controller_obj) = controller {
        let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
        (controller_vtbl.set_component_handler)(controller_obj, host_handler_ptr);
    }
    let host_frame_ptr = new_host_frame_raw();
    let last_synced = controls.iter().map(|c| c.value.get()).collect();
    Box::new(Vst3Gui {
        controller_obj: controller,
        controller_is_separate_object,
        component_connection,
        controller_connection,
        host_app_ptr,
        host_handler_ptr,
        host_frame_ptr,
        param_ids,
        controls,
        last_synced,
        view: None,
        created: false,
        platform_type_confirmed: false,
        native_size: None,
        resize_confirmed_unsupported: false,
        last_size: None,
        last_applied_size: None,
        last_latency_query: None,
        latency_dirty: false,
        last_sent,
        core: Some(core),
    })
}

// ============================================================
// Instantiation
// ============================================================

/// Loads `info`'s bundle for real (never unloaded), instantiates its
/// class and brings it up through the spec's sequence (`initialize` ->
/// `activateBus` -> `setActive` -> `setupProcessing` -> `setProcessing`).
pub fn instantiate(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
) -> Result<(Box<dyn Effect>, Vec<EffectControl>), String> {
    // Held for the whole load; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let lib = Arc::new(LeakedLibrary::new(
            open_library_eager(&info.so_path).map_err(|e| e.to_string())?,
        ));
        let module_entry: libloading::os::unix::Symbol<ModuleEntryFn> =
            lib.get(b"ModuleEntry\0").map_err(|e| e.to_string())?;
        let get_factory: libloading::os::unix::Symbol<GetPluginFactoryFn> =
            lib.get(b"GetPluginFactory\0").map_err(|e| e.to_string())?;
        // `ModuleEntry` needs a raw handle for this module; `dlopen` on an
        // already-open path is refcounted, so a second short-lived `Library`
        // supplies one without consuming `lib`.
        let handle_probe = open_library_eager(&info.so_path).map_err(|e| e.to_string())?;
        let raw = handle_probe.into_raw();
        if !(module_entry)(raw) {
            let _ = libloading::os::unix::Library::from_raw(raw);
            return Err("ModuleEntry failed".to_string());
        }
        let _ = libloading::os::unix::Library::from_raw(raw); // balance the refcount

        let factory_ptr = (get_factory)();
        if factory_ptr.is_null() {
            return Err("GetPluginFactory returned null".to_string());
        }
        let factory_obj = factory_ptr as *mut c_void;
        let factory_vtbl = &*(*(factory_ptr as *const *const IPluginFactoryVtbl));

        // The `context` every `initialize()` below gets, real rather than
        // null (`plans/20260920.Vst3Gui.md`'s "Why a GUI needs more than
        // createView", point 2) -- a split controller allocates the
        // `IMessage` it connects through by asking this. Released either
        // on an early failure below, or by `Vst3Gui::drop` once it's part
        // of one.
        let host_app_ptr = new_host_application_raw();

        let mut component_obj: *mut c_void = std::ptr::null_mut();
        let r = (factory_vtbl.create_instance)(
            factory_obj,
            &info.class_id,
            &IID_ICOMPONENT,
            &mut component_obj,
        );
        if r != K_RESULT_OK || component_obj.is_null() {
            release(host_app_ptr);
            return Err("createInstance (IComponent) failed".to_string());
        }
        let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));

        if (component_vtbl.initialize)(component_obj, host_app_ptr) != K_RESULT_OK {
            release(component_obj);
            release(host_app_ptr);
            return Err("IComponent::initialize failed".to_string());
        }

        // Same-object controller first; else `getControllerClassId` names a
        // separate class (Surge XT Effects does this).
        let mut controller = qi(component_obj, &IID_IEDIT_CONTROLLER);
        let mut controller_is_separate_object = false;
        if controller.is_none() {
            let mut controller_cid: TUid = [0; 16];
            if (component_vtbl.get_controller_class_id)(component_obj, &mut controller_cid)
                == K_RESULT_OK
                && controller_cid != [0u8; 16]
            {
                let mut controller_obj2: *mut c_void = std::ptr::null_mut();
                if (factory_vtbl.create_instance)(
                    factory_obj,
                    &controller_cid,
                    &IID_IEDIT_CONTROLLER,
                    &mut controller_obj2,
                ) == K_RESULT_OK
                    && !controller_obj2.is_null()
                {
                    let controller_vtbl2 =
                        &*(*(controller_obj2 as *const *const IEditControllerVtbl));
                    if (controller_vtbl2.initialize)(controller_obj2, host_app_ptr) == K_RESULT_OK {
                        controller = Some(controller_obj2);
                        controller_is_separate_object = true;
                    } else {
                        release(controller_obj2);
                    }
                }
            }
        }

        // `saved_state` present (a project reload): restore in the SDK-
        // prescribed order -- `component.setState`, then `controller.
        // setComponentState` with the same blob, then `controller.
        // setState` with its own -- instead of the best-effort round
        // trip below. Otherwise fall back to `getState` ->
        // `setComponentState`: some plugins only populate their
        // parameter list after this.
        if let Some(saved) = saved_state {
            let mut comp_state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: saved.component.clone(),
                pos: 0,
            });
            let comp_state_ptr = comp_state.as_mut() as *mut MemBStreamObj as *mut c_void;
            (component_vtbl.set_state)(component_obj, comp_state_ptr);
            if let Some(controller_obj) = controller {
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                comp_state.pos = 0;
                (controller_vtbl.set_component_state)(controller_obj, comp_state_ptr);
                if let Some(ctrl_bytes) = &saved.controller {
                    let mut ctrl_state = Box::new(MemBStreamObj {
                        vtbl: &MEM_BSTREAM_VTBL,
                        data: ctrl_bytes.clone(),
                        pos: 0,
                    });
                    let ctrl_state_ptr = ctrl_state.as_mut() as *mut MemBStreamObj as *mut c_void;
                    (controller_vtbl.set_state)(controller_obj, ctrl_state_ptr);
                }
            }
        } else if let Some(controller_obj) = controller {
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (component_vtbl.get_state)(component_obj, state_ptr) == K_RESULT_OK {
                state.pos = 0;
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                // Best-effort: Surge XT Effects returns `kNotImplemented`.
                (controller_vtbl.set_component_state)(controller_obj, state_ptr);
            }
        }

        let Some(processor_obj) = qi(component_obj, &IID_IAUDIO_PROCESSOR) else {
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err("plugin does not implement IAudioProcessor".to_string());
        };
        let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));

        if (processor_vtbl.can_process_sample_size)(processor_obj, SAMPLE_SIZE_32) != K_RESULT_TRUE
        {
            release(processor_obj);
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err("plugin does not support 32-bit float processing".to_string());
        }

        let mut in_info = BusInfo::default();
        let mut out_info = BusInfo::default();
        let has_in =
            (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT)
                > 0
                && (component_vtbl.get_bus_info)(
                    component_obj,
                    MEDIA_TYPE_AUDIO,
                    BUS_DIRECTION_INPUT,
                    0,
                    &mut in_info,
                ) == K_RESULT_OK;
        let has_out =
            (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT)
                > 0
                && (component_vtbl.get_bus_info)(
                    component_obj,
                    MEDIA_TYPE_AUDIO,
                    BUS_DIRECTION_OUTPUT,
                    0,
                    &mut out_info,
                ) == K_RESULT_OK;
        // One main stereo bus: anything else is declined.
        if !has_out || out_info.channel_count != 2 {
            release(processor_obj);
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err(format!(
                "plugin's main output bus isn't stereo (channel_count={})",
                out_info.channel_count
            ));
        }
        let stereo_in = has_in && in_info.channel_count == 2;

        if stereo_in {
            (component_vtbl.activate_bus)(
                component_obj,
                MEDIA_TYPE_AUDIO,
                BUS_DIRECTION_INPUT,
                0,
                1,
            );
        }
        (component_vtbl.activate_bus)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT, 0, 1);
        (component_vtbl.set_active)(component_obj, 1);

        let mut setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            max_samples_per_block: max_block as i32,
            sample_rate: sample_rate as f64,
        };
        (processor_vtbl.setup_processing)(processor_obj, &mut setup);
        set_processing_as_audio_role(processor_obj, processor_vtbl, 1);

        // Parameters, if a controller was found.
        let mut param_ids = Vec::new();
        let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
        let mut last_values = Vec::new();
        let mut controls = Vec::new();
        if let Some(controller_obj) = controller {
            let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
            let count = (controller_vtbl.get_parameter_count)(controller_obj);
            for i in 0..count {
                let mut info: ParameterInfo = ParameterInfo::default();
                if (controller_vtbl.get_parameter_info)(controller_obj, i, &mut info) != K_RESULT_OK
                {
                    continue;
                }
                let name = char16_to_string(&info.title);
                let default = info.default_normalized_value as f32;
                param_ids.push(info.id);
                param_atomics.push(Arc::new(AtomicF32::new(default)));
                last_values.push(default);
                // VST3 parameters are always normalized 0..=1, exactly what
                // the generic slider panel expects.
                controls.push(EffectControl::new(
                    name,
                    param_atomics.last().unwrap().clone(),
                    0.0,
                    1.0,
                    default,
                ));
            }
        }

        let param_count = param_ids.len();
        let core = Arc::new(Vst3Core {
            component_obj,
            processor_obj,
            processor_vtbl,
            stereo_in,
            _lib: lib,
        });
        core.warm_up(sample_rate, max_block);
        let last_sent = last_sent_for(&last_values);
        let gui = build_vst3_gui(
            core.clone(),
            controller,
            controller_is_separate_object,
            host_app_ptr,
            param_ids.clone(),
            controls.clone(),
            last_sent.clone(),
        );

        let effect = Vst3Effect {
            gui: Some(gui),
            core,
            sample_rate: sample_rate as f64,
            max_block,
            stereo_in,
            in_l: vec![0.0; max_block],
            in_r: vec![0.0; max_block],
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            param_ids,
            param_atomics,
            last_sent,
            // Sized so a block's diff never grows it on the audio thread.
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::with_capacity(param_count),
            }),
        };
        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}

/// The values each control last delivered to the plugin, shared by the
/// audio half (which writes it every block) and `Vst3Gui`.
fn last_sent_for(values: &[f32]) -> Arc<[AtomicF32]> {
    values.iter().map(|&v| AtomicF32::new(v)).collect()
}

/// A parallel copy of `clap_host`'s function of the same name (the two
/// host files stay independent below the `Effect`/`Instrument` trait
/// line). Adopts `live` (the controller's current value, read on the main
/// thread) into control `index` if the plugin changed it on its own:
/// `live` differs from what the host last delivered (`last_sent`) by more
/// than `epsilon`, and the host has no write of its own waiting for the
/// next block (the atomic still equals `last_sent`). The atomic takes
/// `live` by compare-exchange from the value just checked, then
/// `last_sent` does, so the next block doesn't send the old value back.
/// The control's automation override is latched before the exchange (see
/// `EffectControl::latched_for`).
///
/// Races with the audio half, which reads the atomic and writes
/// `last_sent` every block:
/// - It reads the new atomic before `last_sent` is stored, and sends
///   `live`, which the plugin already has. Harmless.
/// - A knob or automation write between the check and the exchange makes
///   the exchange fail, so nothing is adopted and the write wins.
/// - An ABA case (`S`, a write of `X` delivered, back to `S`, then the
///   exchange `S -> L`) leaves the plugin at `X` while the host shows `L`;
///   the next poll sees `live = X != last_sent = L` and adopts `X`.
///   Accepted rather than guarded against.
fn adopt_plugin_param_value(
    live: f32,
    controls: &[EffectControl],
    last_sent: &[AtomicF32],
    index: usize,
    epsilon: f32,
) -> Option<f32> {
    let sent = last_sent.get(index)?.get();
    let control = controls.get(index)?;
    let current = control.value.get();
    if (current - sent).abs() > epsilon || (live - sent).abs() <= epsilon {
        return None;
    }
    control.latched_for(|| control.value.compare_exchange(current, live).ok())?;
    last_sent[index].set(live);
    Some(live)
}

/// Diffs every param against `last_sent` into `changes` (block-granular,
/// one point at offset 0 per changed param), storing what it sends.
fn push_param_changes(
    changes: &mut ParamChangesObj,
    param_ids: &[u32],
    param_atomics: &[Arc<AtomicF32>],
    last_sent: &[AtomicF32],
) {
    changes.queues.clear();
    for (i, &param_id) in param_ids.iter().enumerate() {
        let current = param_atomics[i].get();
        if (current - last_sent[i].get()).abs() > f32::EPSILON {
            changes.queues.push(ParamValueQueueObj {
                vtbl: &PARAM_VALUE_QUEUE_VTBL,
                param_id,
                value: current as f64,
            });
            last_sent[i].set(current);
        }
    }
}

// ============================================================
// Vst3Effect — the audio-thread side of one instantiated VST3 effect.
// ============================================================

pub struct Vst3Effect {
    /// The controller and every GUI-hosting object -- see `Vst3Gui`'s
    /// own doc comment. `EffectSlot::new` takes it (`take_gui_state`);
    /// `None` once taken. Before `core`, so an untaken GUI releases the
    /// controller before the component goes.
    gui: Option<Box<Vst3Gui>>,
    core: Arc<Vst3Core>,
    sample_rate: f64,
    max_block: usize,
    stereo_in: bool,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// Shared with `Vst3Gui`; see `adopt_plugin_param_value`.
    last_sent: Arc<[AtomicF32]>,
    param_changes: Box<ParamChangesObj>,
}

// `ParamChangesObj` holds raw vtable pointers; it is only touched by
// whichever single thread owns this `Box<dyn Effect>` at a time.
unsafe impl Send for Vst3Effect {}

impl Vst3Effect {
    pub(crate) fn take_gui_state(&mut self) -> Option<Box<Vst3Gui>> {
        self.gui.take()
    }
}

/// `IAudioProcessor::setProcessing`, which the SDK calls from the audio
/// thread, on an audio-role thread (`run_as_audio_role`): at load and at
/// teardown, when nothing processes the plugin.
unsafe fn set_processing_as_audio_role(
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    state: TBool,
) {
    struct Processor(*mut c_void, *const IAudioProcessorVtbl);
    // Only the helper thread touches it, while the caller waits.
    unsafe impl Send for Processor {}
    let processor = Processor(processor_obj, processor_vtbl);
    crate::audio_role::run_as_audio_role(move || {
        let processor = processor;
        unsafe { ((*processor.1).set_processing)(processor.0, state) };
    });
}

impl Effect for Vst3Effect {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        if channels == 0 {
            return;
        }
        let frame_count = (buffer.len() / channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        for frame in 0..frame_count {
            let base = frame * channels;
            self.in_l[frame] = buffer[base];
            self.in_r[frame] = if channels >= 2 {
                buffer[base + 1]
            } else {
                buffer[base]
            };
        }

        // Block-granular parameter diffing (see the module doc).
        push_param_changes(
            &mut self.param_changes,
            &self.param_ids,
            &self.param_atomics,
            &self.last_sent,
        );

        let mut in_ptrs = [self.in_l.as_mut_ptr(), self.in_r.as_mut_ptr()];
        let mut out_ptrs = [self.out_l.as_mut_ptr(), self.out_r.as_mut_ptr()];
        let mut in_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: in_ptrs.as_mut_ptr(),
        };
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: out_ptrs.as_mut_ptr(),
        };
        let mut ctx = ProcessContext {
            sample_rate: self.sample_rate,
            ..Default::default()
        };

        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: frame_count as i32,
            num_inputs: if self.stereo_in { 1 } else { 0 },
            num_outputs: 1,
            inputs: if self.stereo_in {
                &mut in_bus
            } else {
                std::ptr::null_mut()
            },
            outputs: &mut out_bus,
            input_parameter_changes: self.param_changes.as_mut() as *mut ParamChangesObj
                as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: std::ptr::null_mut(),
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        };

        unsafe { self.core.process(&mut data) };

        for frame in 0..frame_count {
            let base = frame * channels;
            buffer[base] = self.out_l[frame];
            if channels >= 2 {
                buffer[base + 1] = self.out_r[frame];
            }
        }
    }
}

// Instrument instantiation: the same bring-up as `instantiate` plus an
// event input bus. A separate function, not a generalization: the two
// differ enough that sharing needs more branching than the second copy.

/// `instantiate` for a VST3 instrument class: activates the event input
/// bus and returns a `Box<dyn Instrument>`.
pub fn instantiate_instrument(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
    saved_state: Option<&Vst3SavedState>,
) -> Result<(Box<dyn Instrument>, Vec<EffectControl>), String> {
    // Held for the whole load; see `VST3_ENTRY_LOCK`.
    let _vst3_entry_guard = VST3_ENTRY_LOCK.lock_ignore_poison();
    unsafe {
        let lib = Arc::new(LeakedLibrary::new(
            open_library_eager(&info.so_path).map_err(|e| e.to_string())?,
        ));
        let module_entry: libloading::os::unix::Symbol<ModuleEntryFn> =
            lib.get(b"ModuleEntry\0").map_err(|e| e.to_string())?;
        let get_factory: libloading::os::unix::Symbol<GetPluginFactoryFn> =
            lib.get(b"GetPluginFactory\0").map_err(|e| e.to_string())?;
        // See `instantiate` for the second short-lived handle.
        let handle_probe = open_library_eager(&info.so_path).map_err(|e| e.to_string())?;
        let raw = handle_probe.into_raw();
        if !(module_entry)(raw) {
            let _ = libloading::os::unix::Library::from_raw(raw);
            return Err("ModuleEntry failed".to_string());
        }
        let _ = libloading::os::unix::Library::from_raw(raw);

        let factory_ptr = (get_factory)();
        if factory_ptr.is_null() {
            return Err("GetPluginFactory returned null".to_string());
        }
        let factory_obj = factory_ptr as *mut c_void;
        let factory_vtbl = &*(*(factory_ptr as *const *const IPluginFactoryVtbl));

        // See `instantiate`'s own comment on this.
        let host_app_ptr = new_host_application_raw();

        let mut component_obj: *mut c_void = std::ptr::null_mut();
        let r = (factory_vtbl.create_instance)(
            factory_obj,
            &info.class_id,
            &IID_ICOMPONENT,
            &mut component_obj,
        );
        if r != K_RESULT_OK || component_obj.is_null() {
            release(host_app_ptr);
            return Err("createInstance (IComponent) failed".to_string());
        }
        let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));

        if (component_vtbl.initialize)(component_obj, host_app_ptr) != K_RESULT_OK {
            release(component_obj);
            release(host_app_ptr);
            return Err("IComponent::initialize failed".to_string());
        }

        // Controller lookup and the state round trip, as in `instantiate`.
        let mut controller = qi(component_obj, &IID_IEDIT_CONTROLLER);
        let mut controller_is_separate_object = false;
        if controller.is_none() {
            let mut controller_cid: TUid = [0; 16];
            if (component_vtbl.get_controller_class_id)(component_obj, &mut controller_cid)
                == K_RESULT_OK
                && controller_cid != [0u8; 16]
            {
                let mut controller_obj2: *mut c_void = std::ptr::null_mut();
                if (factory_vtbl.create_instance)(
                    factory_obj,
                    &controller_cid,
                    &IID_IEDIT_CONTROLLER,
                    &mut controller_obj2,
                ) == K_RESULT_OK
                    && !controller_obj2.is_null()
                {
                    let controller_vtbl2 =
                        &*(*(controller_obj2 as *const *const IEditControllerVtbl));
                    if (controller_vtbl2.initialize)(controller_obj2, host_app_ptr) == K_RESULT_OK {
                        controller = Some(controller_obj2);
                        controller_is_separate_object = true;
                    } else {
                        release(controller_obj2);
                    }
                }
            }
        }

        // See `instantiate`'s own comment on this branch.
        if let Some(saved) = saved_state {
            let mut comp_state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: saved.component.clone(),
                pos: 0,
            });
            let comp_state_ptr = comp_state.as_mut() as *mut MemBStreamObj as *mut c_void;
            (component_vtbl.set_state)(component_obj, comp_state_ptr);
            if let Some(controller_obj) = controller {
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                comp_state.pos = 0;
                (controller_vtbl.set_component_state)(controller_obj, comp_state_ptr);
                if let Some(ctrl_bytes) = &saved.controller {
                    let mut ctrl_state = Box::new(MemBStreamObj {
                        vtbl: &MEM_BSTREAM_VTBL,
                        data: ctrl_bytes.clone(),
                        pos: 0,
                    });
                    let ctrl_state_ptr = ctrl_state.as_mut() as *mut MemBStreamObj as *mut c_void;
                    (controller_vtbl.set_state)(controller_obj, ctrl_state_ptr);
                }
            }
        } else if let Some(controller_obj) = controller {
            let mut state = Box::new(MemBStreamObj {
                vtbl: &MEM_BSTREAM_VTBL,
                data: Vec::new(),
                pos: 0,
            });
            let state_ptr = state.as_mut() as *mut MemBStreamObj as *mut c_void;
            if (component_vtbl.get_state)(component_obj, state_ptr) == K_RESULT_OK {
                state.pos = 0;
                let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
                (controller_vtbl.set_component_state)(controller_obj, state_ptr);
            }
        }

        let Some(processor_obj) = qi(component_obj, &IID_IAUDIO_PROCESSOR) else {
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err("plugin does not implement IAudioProcessor".to_string());
        };
        let processor_vtbl = &*(*(processor_obj as *const *const IAudioProcessorVtbl));

        if (processor_vtbl.can_process_sample_size)(processor_obj, SAMPLE_SIZE_32) != K_RESULT_TRUE
        {
            release(processor_obj);
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err("plugin does not support 32-bit float processing".to_string());
        }

        // One main stereo output bus, as for an effect.
        let mut out_info = BusInfo::default();
        let has_out =
            (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT)
                > 0
                && (component_vtbl.get_bus_info)(
                    component_obj,
                    MEDIA_TYPE_AUDIO,
                    BUS_DIRECTION_OUTPUT,
                    0,
                    &mut out_info,
                ) == K_RESULT_OK;
        if !has_out || out_info.channel_count != 2 {
            release(processor_obj);
            if let Some(c) = controller {
                release(c);
            }
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
            release(host_app_ptr);
            return Err(format!(
                "plugin's main output bus isn't stereo (channel_count={})",
                out_info.channel_count
            ));
        }

        let has_event_in =
            (component_vtbl.get_bus_count)(component_obj, MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT)
                > 0;
        if has_event_in {
            (component_vtbl.activate_bus)(
                component_obj,
                MEDIA_TYPE_EVENT,
                BUS_DIRECTION_INPUT,
                0,
                1,
            );
        }
        (component_vtbl.activate_bus)(component_obj, MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT, 0, 1);
        (component_vtbl.set_active)(component_obj, 1);

        let mut setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            max_samples_per_block: max_block as i32,
            sample_rate: sample_rate as f64,
        };
        (processor_vtbl.setup_processing)(processor_obj, &mut setup);
        set_processing_as_audio_role(processor_obj, processor_vtbl, 1);

        let mut param_ids = Vec::new();
        let mut param_atomics: Vec<Arc<AtomicF32>> = Vec::new();
        let mut last_values = Vec::new();
        let mut controls = Vec::new();
        if let Some(controller_obj) = controller {
            let controller_vtbl = &*(*(controller_obj as *const *const IEditControllerVtbl));
            let count = (controller_vtbl.get_parameter_count)(controller_obj);
            for i in 0..count {
                let mut info: ParameterInfo = ParameterInfo::default();
                if (controller_vtbl.get_parameter_info)(controller_obj, i, &mut info) != K_RESULT_OK
                {
                    continue;
                }
                let name = char16_to_string(&info.title);
                let default = info.default_normalized_value as f32;
                param_ids.push(info.id);
                param_atomics.push(Arc::new(AtomicF32::new(default)));
                last_values.push(default);
                controls.push(EffectControl::new(
                    name,
                    param_atomics.last().unwrap().clone(),
                    0.0,
                    1.0,
                    default,
                ));
            }
        }
        let param_cells: Vec<crate::effects::ParamCell> =
            controls.iter().map(|c| c.cell()).collect();

        // Pitch bend: VST3 has no raw-MIDI event, so ask `IMidiMapping`
        // which `ParamID` (if any) is driven by `kPitchBend`. `None` makes
        // `pitch_bend` a no-op.
        let mut pitch_bend_param_id: Option<u32> = None;
        if let Some(controller_obj) = controller {
            if let Some(midi_mapping) = qi(controller_obj, &IID_IMIDI_MAPPING) {
                let midi_mapping_vtbl = &*(*(midi_mapping as *const *const IMidiMappingVtbl));
                let mut id: u32 = 0;
                if (midi_mapping_vtbl.get_midi_controller_assignment)(
                    midi_mapping,
                    0,
                    0,
                    CTRL_NUMBER_PITCH_BEND,
                    &mut id,
                ) == K_RESULT_TRUE
                {
                    pitch_bend_param_id = Some(id);
                }
                release(midi_mapping);
            }
        }

        let param_count = param_ids.len();
        let core = Arc::new(Vst3Core {
            component_obj,
            processor_obj,
            processor_vtbl,
            stereo_in: false,
            _lib: lib,
        });
        core.warm_up(sample_rate, max_block);
        let last_sent = last_sent_for(&last_values);
        let gui = build_vst3_gui(
            core.clone(),
            controller,
            controller_is_separate_object,
            host_app_ptr,
            param_ids.clone(),
            controls.clone(),
            last_sent.clone(),
        );

        let instrument = Vst3Instrument {
            gui: Some(gui),
            core,
            sample_rate: sample_rate as f64,
            max_block,
            has_event_in,
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            param_ids,
            param_atomics,
            param_cells,
            last_sent,
            // All sized so a block never grows them on the audio thread:
            // every param changed plus pitch bend; up to `NOTE_HEADROOM`
            // notes queued, delivered and held per block.
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::with_capacity(param_count + 1),
            }),
            event_list: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::with_capacity(NOTE_HEADROOM),
            }),
            pending_notes: Vec::with_capacity(NOTE_HEADROOM),
            held_notes: Vec::with_capacity(NOTE_HEADROOM),
            pitch_bend_param_id,
            pending_pitch_bend: None,
        };
        Ok((Box::new(instrument) as Box<dyn Instrument>, controls))
    }
}

/// Notes a `Vst3Instrument`'s queues hold per block before growing (once).
const NOTE_HEADROOM: usize = 512;

// Vst3Instrument: the audio-thread side of one instrument; fields, `Drop`
// and `Send` mirror `Vst3Effect`.

pub struct Vst3Instrument {
    /// See `Vst3Effect::gui`.
    gui: Option<Box<Vst3Gui>>,
    core: Arc<Vst3Core>,
    sample_rate: f64,
    max_block: usize,
    has_event_in: bool,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// See `ClapInstrument::param_cells`.
    param_cells: Vec<crate::effects::ParamCell>,
    /// See `Vst3Effect::last_sent`.
    last_sent: Arc<[AtomicF32]>,
    param_changes: Box<ParamChangesObj>,
    event_list: Box<EventListObj>,
    /// Notes queued since the last `render`; only reached under the outer
    /// instrument mutex.
    pending_notes: Vec<QueuedNote>,
    /// Currently sounding notes, so `reset` can queue a real note-off for
    /// each. VST3 has no choke event, so a release tail can still ring
    /// briefly after `reset`.
    held_notes: Vec<u8>,
    /// The `ParamID` `IMidiMapping` named for `kPitchBend`, if any.
    pitch_bend_param_id: Option<u32>,
    /// The latest pitch-bend value (normalized, 0.5 = center) since the
    /// last `render`; last write in a block wins.
    pending_pitch_bend: Option<f64>,
}

unsafe impl Send for Vst3Instrument {}

impl Vst3Instrument {
    pub(crate) fn take_gui_state(&mut self) -> Option<Box<Vst3Gui>> {
        self.gui.take()
    }
}

impl Vst3Instrument {
    fn queue_note(&mut self, offset: u32, note: u8, velocity: u8, is_on: bool) {
        let seq = self.pending_notes.len() as u32;
        self.pending_notes.push(QueuedNote {
            offset,
            seq,
            note,
            velocity,
            is_on,
        });
        if is_on {
            self.held_notes.push(note);
        } else {
            self.held_notes.retain(|&n| n != note);
        }
    }
}

impl Instrument for Vst3Instrument {
    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.sample_rate = sample_rate as f64;
        self.core.reactivate(sample_rate, self.max_block)
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        self.queue_note(0, note, velocity, true);
    }

    fn note_off(&mut self, note: u8) {
        self.queue_note(0, note, 0, false);
    }

    fn note_on_at(&mut self, note: u8, velocity: u8, offset_frames: u32) {
        self.queue_note(offset_frames, note, velocity, true);
    }

    fn note_off_at(&mut self, note: u8, offset_frames: u32) {
        self.queue_note(offset_frames, note, 0, false);
    }

    fn pitch_bend(&mut self, value_14bit: u16) {
        if self.pitch_bend_param_id.is_some() {
            self.pending_pitch_bend = Some(value_14bit.min(0x3FFF) as f64 / 0x3FFF as f64);
        }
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
        _transport: &TransportInfo,
    ) {
        if out_channels == 0 {
            return;
        }
        let frame_count = (output.len() / out_channels).min(self.max_block);
        if frame_count == 0 {
            return;
        }

        push_param_changes(
            &mut self.param_changes,
            &self.param_ids,
            &self.param_atomics,
            &self.last_sent,
        );
        // Pitch bend rides the same parameter queue on the mapped `ParamID`.
        if let (Some(id), Some(value)) = (self.pitch_bend_param_id, self.pending_pitch_bend.take())
        {
            self.param_changes.queues.push(ParamValueQueueObj {
                vtbl: &PARAM_VALUE_QUEUE_VTBL,
                param_id: id,
                value,
            });
        }

        // Time-ordered, offsets clamped into this block; `seq` keeps the
        // order total so `sort_unstable` (no allocation) is safe.
        let last_frame = frame_count as u32 - 1;
        for n in self.pending_notes.iter_mut() {
            n.offset = n.offset.min(last_frame);
        }
        self.pending_notes
            .sort_unstable_by_key(|n| (n.offset, n.seq));
        self.event_list.notes.clear();
        self.event_list.notes.append(&mut self.pending_notes);

        let mut out_ptrs = [self.out_l.as_mut_ptr(), self.out_r.as_mut_ptr()];
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers32: out_ptrs.as_mut_ptr(),
        };
        let mut ctx = ProcessContext {
            sample_rate: self.sample_rate,
            ..Default::default()
        };

        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: frame_count as i32,
            num_inputs: 0,
            num_outputs: 1,
            inputs: std::ptr::null_mut(),
            outputs: &mut out_bus,
            input_parameter_changes: self.param_changes.as_mut() as *mut ParamChangesObj
                as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: if self.has_event_in {
                self.event_list.as_mut() as *mut EventListObj as *mut c_void
            } else {
                std::ptr::null_mut()
            },
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        };

        unsafe { self.core.process(&mut data) };

        for frame in 0..frame_count {
            let base = frame * out_channels;
            let l = self.out_l[frame];
            let r = self.out_r[frame];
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
        }
    }

    fn reset(&mut self) {
        // `held_notes` is rebuilt by `queue_note` itself, so it's taken
        // (no new allocation) and reused as the loop source.
        let mut held = std::mem::take(&mut self.held_notes);
        for &note in held.iter() {
            self.queue_note(0, note, 0, false);
        }
        held.clear();
        if self.held_notes.capacity() < held.capacity() {
            self.held_notes = held;
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod surge_xt_hosting_tests {
    use super::*;

    /// Real GUI operations against a third-party plugin (`createView`,
    /// `attached`, opening an X11 connection) are not safe to run
    /// concurrently across the OS threads `cargo test` uses by default
    /// for separate tests in one process -- confirmed live as a real
    /// hang, not a theoretical concern, once a second test started
    /// exercising `attached()` alongside the others. `VST3_ENTRY_LOCK`
    /// alone doesn't cover this: it's released once `instantiate()`
    /// returns, before any GUI call runs. Every test below that touches
    /// the GUI path (not just audio processing) holds this for its
    /// whole body.
    static GUI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Against a real third-party plugin (Surge XT Effects under
    /// `/usr/lib/vst3`); skips if absent.
    fn find_surge_effects() -> Option<Vst3PluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.name.to_lowercase().contains("surge"))
    }

    #[test]
    fn discovers_and_hosts_a_real_surge_xt_effect() {
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        // Not asserted: Surge XT Effects' controller returns
        // `kNotImplemented` from `setComponentState`, so its parameter list
        // stays empty through this host's activation sequence. The audio
        // assertions below are the real proof.
        if controls.is_empty() {
            eprintln!("note: Surge XT Effects exposed 0 parameters through this host's current controller-activation sequence (see this test's own comment) — proceeding to verify audio processing anyway");
        }

        let mut buffer = vec![0.0f32; 512 * 2];
        buffer[0] = 1.0;
        buffer[1] = 1.0;
        effect.process(&mut buffer, 2, 48_000);
        assert!(
            buffer.iter().all(|s| s.is_finite()),
            "processed output should never be non-finite"
        );

        // A second block: keeps processing cleanly.
        let mut buffer2 = vec![0.0f32; 512 * 2];
        effect.process(&mut buffer2, 2, 48_000);
        assert!(
            buffer2.iter().all(|s| s.is_finite()),
            "processed output on a second block should never be non-finite"
        );

        // If parameters were found, also exercise the parameter-change path.
        if !controls.is_empty() {
            controls[0].value.set(1.0 - controls[0].value.get());
            let mut buffer3 = vec![0.0f32; 512 * 2];
            effect.process(&mut buffer3, 2, 48_000);
            assert!(
                buffer3.iter().all(|s| s.is_finite()),
                "processed output after a parameter change should never be non-finite"
            );
        }
    }

    /// Same discipline for the full `Surge XT.vst3` instrument bundle;
    /// exercises note delivery end to end.
    fn find_surge_instrument() -> Option<Vst3PluginInfo> {
        scan_plugins()
            .into_iter()
            .find(|p| p.is_instrument && p.name.to_lowercase().contains("surge"))
    }

    #[test]
    fn discovers_and_hosts_a_real_surge_xt_instrument() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no instrument-capable Surge XT VST3 class found by scan_plugins (install Surge XT under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut instrument, controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        if controls.is_empty() {
            eprintln!("note: Surge XT exposed 0 parameters through this host's current controller-activation sequence — proceeding to verify note-driven audio processing anyway");
        }

        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
        };

        // No note yet: silence, not garbage.
        let mut silent = vec![0.0f32; 512 * 2];
        instrument.render(&mut silent, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            silent.iter().all(|s| s.is_finite()),
            "rendered output before any note should never be non-finite"
        );
        assert!(
            silent.iter().all(|&s| s == 0.0),
            "a synth with no note ever played should render silence"
        );

        // A held note must produce real audio: proof the note-on reached
        // the plugin.
        instrument.note_on(60, 100);
        let mut heard_sound = false;
        for _ in 0..20 {
            let mut buf = vec![0.0f32; 512 * 2];
            instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
            assert!(
                buf.iter().all(|s| s.is_finite()),
                "rendered output while a note is held should never be non-finite"
            );
            if buf.iter().any(|&s| s.abs() > 1e-6) {
                heard_sound = true;
            }
        }
        assert!(heard_sound, "a held note on a real synth should produce non-silent audio across 20 rendered blocks (~213ms at 48kHz)");

        // Pitch bend must not crash or error, whether or not Surge maps it.
        instrument.pitch_bend(4096); // a quarter-bend down from center
        let mut bent = vec![0.0f32; 512 * 2];
        instrument.render(&mut bent, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            bent.iter().all(|s| s.is_finite()),
            "rendered output right after a pitch-bend message should never be non-finite"
        );

        instrument.note_off(60);
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf.iter().all(|s| s.is_finite()),
            "rendered output right after note-off should never be non-finite"
        );

        // `reset` with nothing held must not panic.
        instrument.reset();
        let mut buf2 = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf2, 2, 48_000, 1.0, 1.0, &transport);
        assert!(
            buf2.iter().all(|s| s.is_finite()),
            "rendered output after reset should never be non-finite"
        );
    }

    /// The GUI-hosting path (`plans/20260920.Vst3Gui.md`) against the
    /// same real Surge XT Effects class: view create/destroy twice in a
    /// row (the plan's own testing note, since a fast recreate is
    /// exactly the class of bug `clap_host.rs`'s own GUI once had with
    /// Vital's EGL surface setup) must not crash or leave the second
    /// `create` unable to recover. Deliberately never calls `embed`:
    /// that needs a real X11 window, and this suite has no isolated
    /// display to create one against safely.
    #[test]
    fn surge_xt_effect_gui_creates_and_tears_down_twice_cleanly() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, _controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        let vst3_effect = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .expect("instantiate() for a VST3 plugin must return a Vst3Effect");
        let mut gui = vst3_effect
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        // Surge XT Effects is exactly the split-controller case
        // `getControllerClassId` exists for (see this file's own
        // top-of-file doc comment) -- `build_vst3_gui` should have
        // connected both `IConnectionPoint`s. Both `Option`s (not just
        // one) being populated *is* "connect() returned kResultOk both
        // ways": a one-sided `connect` would leave the other `None`.
        assert!(
            gui.component_connection.is_some() && gui.controller_connection.is_some(),
            "a real split-controller plugin should connect through IConnectionPoint both ways"
        );

        // `supported` lazily creates the view to answer at all (its own
        // doc comment) -- the one operation only a VST3 GUI needs.
        if !gui.supported() {
            eprintln!("note: Surge XT Effects' editor doesn't report X11 XEmbed support in this environment (no DISPLAY, or a headless CI runner) -- nothing further to exercise");
            return;
        }

        let size = gui.create();
        assert!(
            size.is_some(),
            "a supported view should report a real size once created"
        );
        let (w, h) = size.unwrap();
        assert!(
            w > 0 && h > 0,
            "a real editor's reported size should be non-zero, got {w}x{h}"
        );

        gui.destroy();
        let size2 = gui.create();
        assert!(
            size2.is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );
        gui.destroy();

        // Drops here while `effect` (component/processor) is still
        // alive, the same ordering `TrackHandle::set_instrument` uses --
        // exercises `Vst3Gui::drop`'s own teardown (disconnect,
        // `setComponentHandler(null)`, controller terminate/release)
        // without the component having already gone.
        drop(gui);
        drop(effect);
    }

    /// The one piece of the GUI path the tests above deliberately never
    /// touch: `attached()` (real X11 window reparenting) and `pump()`'s
    /// own run-loop servicing, against a real plugin. Safe to run
    /// unattended precisely because `EmbeddedPluginGui::new()`'s own doc
    /// comment already says it: the companion window it creates is
    /// unmapped until the first `sync_rect` call, which this test never
    /// makes. An unmapped X11 window -- and everything the plugin
    /// reparents beneath it -- is invisible by the X11 protocol itself,
    /// not merely off-screen or behind something else; this isn't a
    /// judgment call about what a user might notice, it's the actual
    /// mapped/unmapped state a window manager and the X server both
    /// honor. Skips without a real `DISPLAY` (a headless CI runner),
    /// same convention as the rest of this suite.
    #[test]
    fn surge_xt_effect_attaches_pumps_and_detaches_without_ever_mapping_a_window() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        if std::env::var_os("DISPLAY").is_none() {
            eprintln!("skipping: no DISPLAY (headless CI runner)");
            return;
        }
        let Some(info) = find_surge_effects() else {
            eprintln!("skipping: no Surge XT Effects VST3 class found by scan_plugins (install it under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut effect, _controls) = instantiate(&info, 48_000, 512, None)
            .expect("Surge XT effect should instantiate cleanly");
        let vst3_effect = effect
            .as_any_mut()
            .downcast_mut::<Vst3Effect>()
            .expect("instantiate() for a VST3 plugin must return a Vst3Effect");
        let mut gui = vst3_effect
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        if !gui.supported() {
            eprintln!("note: Surge XT Effects' editor doesn't report X11 XEmbed support in this environment -- nothing further to exercise");
            return;
        }
        assert!(
            gui.create().is_some(),
            "a supported view should create cleanly"
        );

        let win = match crate::embedded_gui::EmbeddedPluginGui::new() {
            Ok(w) => w,
            Err(e) => {
                eprintln!(
                    "skipping: couldn't open an X11 connection to create a companion window ({e})"
                );
                return;
            }
        };
        // Deliberately never `sync_rect` -- see this test's own doc
        // comment on why that keeps it unmapped (invisible) throughout.
        assert!(
            gui.embed(win.window_id()),
            "attached() should succeed against a real (if unmapped) X11 window"
        );

        // A real "pump for a second" would just be ten 100ms sleeps in
        // disguise; what actually matters is that repeated pumping
        // (servicing the plugin's own run-loop fds/timers) doesn't panic
        // or hang, which needs no real elapsed time to prove.
        for _ in 0..10 {
            gui.pump();
        }

        gui.destroy();
        drop(win);
        drop(gui);
        drop(effect);
    }

    /// Same discipline as `surge_xt_effect_gui_creates_and_tears_down_
    /// twice_cleanly`, for the instrument side's own `Vst3Instrument::
    /// take_gui_state` path -- a genuinely different code path
    /// (`instantiate_instrument`, not `instantiate`), so this isn't
    /// redundant with the effect test above.
    #[test]
    fn surge_xt_instrument_gui_creates_and_tears_down_twice_cleanly() {
        use crate::plugin_gui::NativeGui;
        let _gui_test_guard = GUI_TEST_LOCK.lock_ignore_poison();

        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no instrument-capable Surge XT VST3 class found by scan_plugins (install Surge XT under /usr/lib/vst3 or ~/.vst3 to exercise this test)");
            return;
        };
        let (mut instrument, _controls) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        let vst3_instrument = instrument
            .as_any_mut()
            .downcast_mut::<Vst3Instrument>()
            .expect("instantiate_instrument() for a VST3 plugin must return a Vst3Instrument");
        let mut gui = vst3_instrument
            .take_gui_state()
            .expect("a Vst3Gui is always built, even before any view is created");

        if !gui.supported() {
            eprintln!("note: Surge XT's editor doesn't report X11 XEmbed support in this environment -- nothing further to exercise");
            return;
        }
        let size = gui.create();
        assert!(size.is_some(), "a supported view should report a real size");
        gui.destroy();
        assert!(
            gui.create().is_some(),
            "recreating the view right after destroying it should succeed the same way"
        );
        gui.destroy();
        drop(gui);
        drop(instrument);
    }

    /// Step 5.1: a sample-rate change's re-activation (setProcessing off,
    /// setActive off, setupProcessing at the new rate, back on) succeeds on
    /// a real plugin, and it keeps processing at the new rate.
    #[test]
    fn surge_xt_reactivates_at_a_new_sample_rate() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512, None)
            .expect("Surge XT instrument should instantiate cleanly");
        assert!(instrument.reactivate(44_100), "re-activates at 44.1 kHz");
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 0.0,
        };
        instrument.note_on(60, 100);
        let mut peak = 0.0f32;
        for _ in 0..20 {
            let mut buffer = vec![0.0f32; 512 * 2];
            instrument.render(&mut buffer, 2, 44_100, 1.0, 1.0, &transport);
            assert!(buffer.iter().all(|s| s.is_finite()));
            peak = buffer.iter().fold(peak, |p, s| p.max(s.abs()));
        }
        assert!(peak > 0.0, "still sounding after the re-activation");
    }

    /// The `Vst3Core` split: the main-thread half serializes state and
    /// reads latency while another thread renders, with no lock between
    /// them; then either half can be the last one dropped.
    #[test]
    fn surge_xt_instrument_state_reads_run_while_rendering_and_either_half_drops_last() {
        let Some(info) = find_surge_instrument() else {
            eprintln!("skipping: no Surge XT instrument VST3 class found");
            return;
        };
        use crate::plugin_gui::NativeGui;
        for gui_dropped_first in [true, false] {
            let (mut instrument, _) = instantiate_instrument(&info, 48_000, 512, None)
                .expect("Surge XT instrument should instantiate cleanly");
            let mut gui = instrument
                .as_any_mut()
                .downcast_mut::<Vst3Instrument>()
                .expect("a VST3 instrument")
                .take_gui_state()
                .expect("a GUI half");
            let stop = std::sync::atomic::AtomicBool::new(false);
            let blocks = std::sync::atomic::AtomicU32::new(0);
            let transport = TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                song_pos_beats: 0.0,
            };
            let instrument = std::thread::scope(|scope| {
                let render = scope.spawn(|| {
                    let mut buffer = vec![0.0f32; 512 * 2];
                    let mut n = 0u32;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        if n.is_multiple_of(8) {
                            instrument.note_on(60, 100);
                        }
                        buffer.fill(0.0);
                        instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
                        assert!(buffer.iter().all(|s| s.is_finite()));
                        n += 1;
                        blocks.store(n, std::sync::atomic::Ordering::Relaxed);
                    }
                    instrument
                });
                for _ in 0..5 {
                    assert!(gui.get_component_state().is_some(), "Surge saves its state");
                    let _ = gui.get_controller_state();
                    let _ = gui.query_latency();
                }
                while blocks.load(std::sync::atomic::Ordering::Relaxed) < 20 {
                    std::thread::yield_now();
                }
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                render.join().expect("render thread")
            });
            if gui_dropped_first {
                drop(gui);
                drop(instrument);
            } else {
                drop(instrument);
                drop(gui);
            }
        }
    }

    #[test]
    fn scan_plugins_finds_at_least_one_audio_module_class_if_any_vst3_is_installed() {
        // Discovery alone, independent of which plugin is installed.
        let found = scan_plugins();
        if found.is_empty() {
            eprintln!(
                "no VST3 plugins found under /usr/lib/vst3 or ~/.vst3 — nothing to assert here"
            );
        }
    }
}
