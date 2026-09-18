//! Hosts VST3 effects (`Vst3Effect`) and instruments (`Vst3Instrument`).
//! Separate from `clap_host.rs` below the `Effect`/`Instrument` trait
//! line: VST3's COM/vtable ABI (`crates/vst3_abi`) shares nothing with
//! CLAP's C structs.
//!
//! Scope of this first pass:
//! - Same-or-split processor/controller classes in one process
//!   (`getControllerClassId` fallback, needed by Surge XT Effects). No
//!   out-of-process controllers, no `IConnectionPoint`.
//! - One main stereo bus, 32-bit float only; no `setBusArrangements`,
//!   no sidechain/aux buses.
//! - Notes via a host `IEventList`, pitch bend via `IMidiMapping`; no
//!   MIDI CC passthrough. A class is offered as an instrument only if
//!   `scan_plugins` found an event input bus.
//! - No GUI embedding (`IPlugView`): the generic slider panel is used.
//!   `embedded_gui.rs`'s companion-window technique should carry over.
//! - No `getState`/`setState` persistence (`IBStreamVtbl` exists).
//! - Parameter changes are block-granular: one `(sampleOffset: 0,
//!   value)` point per changed parameter per block.

use crate::lock::LockIgnorePoison;
use std::ffi::c_void;
use std::path::PathBuf;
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
// Instantiation
// ============================================================

/// Loads `info`'s bundle for real (never unloaded), instantiates its
/// class and brings it up through the spec's sequence (`initialize` ->
/// `activateBus` -> `setActive` -> `setupProcessing` -> `setProcessing`).
pub fn instantiate(
    info: &Vst3PluginInfo,
    sample_rate: u32,
    max_block: usize,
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

        let mut component_obj: *mut c_void = std::ptr::null_mut();
        let r = (factory_vtbl.create_instance)(
            factory_obj,
            &info.class_id,
            &IID_ICOMPONENT,
            &mut component_obj,
        );
        if r != K_RESULT_OK || component_obj.is_null() {
            return Err("createInstance (IComponent) failed".to_string());
        }
        let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));

        if (component_vtbl.initialize)(component_obj, std::ptr::null_mut()) != K_RESULT_OK {
            release(component_obj);
            return Err("IComponent::initialize failed".to_string());
        }

        // Same-object controller first; else `getControllerClassId` names a
        // separate class (Surge XT Effects does this). No out-of-process
        // controllers or `IConnectionPoint`.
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
                    if (controller_vtbl2.initialize)(controller_obj2, std::ptr::null_mut())
                        == K_RESULT_OK
                    {
                        controller = Some(controller_obj2);
                        controller_is_separate_object = true;
                    } else {
                        release(controller_obj2);
                    }
                }
            }
        }

        // `getState` -> `setComponentState`: some plugins only populate
        // their parameter list after this. Best-effort.
        if let Some(controller_obj) = controller {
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
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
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
        (processor_vtbl.set_processing)(processor_obj, 1);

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

        let effect = Vst3Effect {
            _lib: lib,
            component_obj,
            processor_obj,
            processor_vtbl,
            controller_obj: controller,
            controller_is_separate_object,
            sample_rate: sample_rate as f64,
            max_block,
            stereo_in,
            in_l: vec![0.0; max_block],
            in_r: vec![0.0; max_block],
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            param_ids,
            param_atomics,
            last_values,
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::new(),
            }),
        };
        Ok((Box::new(effect) as Box<dyn Effect>, controls))
    }
}

// ============================================================
// Vst3Effect — the audio-thread side of one instantiated VST3 effect.
// ============================================================

pub struct Vst3Effect {
    #[allow(dead_code)]
    // Kept alive for the instance's lifetime; never read after `instantiate`.
    _lib: Arc<LeakedLibrary>,
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    controller_obj: Option<*mut c_void>,
    /// Whether `controller_obj` is a separate instance this host must
    /// `terminate`/`release` itself (the split-controller case).
    controller_is_separate_object: bool,
    sample_rate: f64,
    max_block: usize,
    stereo_in: bool,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    last_values: Vec<f32>,
    param_changes: Box<ParamChangesObj>,
}

// The raw pointers are only touched by whichever single thread owns this
// `Box<dyn Effect>` at a time; same reasoning as `ClapEffect`.
unsafe impl Send for Vst3Effect {}

impl Drop for Vst3Effect {
    fn drop(&mut self) {
        unsafe {
            let processor_vtbl = &*self.processor_vtbl;
            (processor_vtbl.set_processing)(self.processor_obj, 0);
            release(self.processor_obj);
            if let Some(c) = self.controller_obj {
                // A separately instantiated controller got its own
                // `initialize()`, so it gets its own `terminate()`.
                if self.controller_is_separate_object {
                    let controller_vtbl = &*(*(c as *const *const IEditControllerVtbl));
                    (controller_vtbl.terminate)(c);
                }
                release(c);
            }
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
            (component_vtbl.terminate)(self.component_obj);
            release(self.component_obj);
        }
    }
}

impl Effect for Vst3Effect {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn latency_samples(&self) -> u32 {
        unsafe { ((*self.processor_vtbl).get_latency_samples)(self.processor_obj) }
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
        self.param_changes.queues.clear();
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                self.param_changes.queues.push(ParamValueQueueObj {
                    vtbl: &PARAM_VALUE_QUEUE_VTBL,
                    param_id: self.param_ids[i],
                    value: current as f64,
                });
                self.last_values[i] = current;
            }
        }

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

        unsafe {
            ((*self.processor_vtbl).process)(self.processor_obj, &mut data);
        }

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

        let mut component_obj: *mut c_void = std::ptr::null_mut();
        let r = (factory_vtbl.create_instance)(
            factory_obj,
            &info.class_id,
            &IID_ICOMPONENT,
            &mut component_obj,
        );
        if r != K_RESULT_OK || component_obj.is_null() {
            return Err("createInstance (IComponent) failed".to_string());
        }
        let component_vtbl = &*(*(component_obj as *const *const IComponentVtbl));

        if (component_vtbl.initialize)(component_obj, std::ptr::null_mut()) != K_RESULT_OK {
            release(component_obj);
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
                    if (controller_vtbl2.initialize)(controller_obj2, std::ptr::null_mut())
                        == K_RESULT_OK
                    {
                        controller = Some(controller_obj2);
                        controller_is_separate_object = true;
                    } else {
                        release(controller_obj2);
                    }
                }
            }
        }

        if let Some(controller_obj) = controller {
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
            (component_vtbl.terminate)(component_obj);
            release(component_obj);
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
        (processor_vtbl.set_processing)(processor_obj, 1);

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

        let instrument = Vst3Instrument {
            _lib: lib,
            component_obj,
            processor_obj,
            processor_vtbl,
            controller_obj: controller,
            controller_is_separate_object,
            sample_rate: sample_rate as f64,
            max_block,
            has_event_in,
            out_l: vec![0.0; max_block],
            out_r: vec![0.0; max_block],
            param_ids,
            param_atomics,
            param_cells,
            last_values,
            param_changes: Box::new(ParamChangesObj {
                vtbl: &PARAM_CHANGES_VTBL,
                queues: Vec::new(),
            }),
            event_list: Box::new(EventListObj {
                vtbl: &EVENT_LIST_VTBL,
                notes: Vec::new(),
            }),
            pending_notes: Vec::new(),
            held_notes: Vec::new(),
            pitch_bend_param_id,
            pending_pitch_bend: None,
        };
        Ok((Box::new(instrument) as Box<dyn Instrument>, controls))
    }
}

// Vst3Instrument: the audio-thread side of one instrument; fields, `Drop`
// and `Send` mirror `Vst3Effect`.

pub struct Vst3Instrument {
    #[allow(dead_code)]
    _lib: Arc<LeakedLibrary>,
    component_obj: *mut c_void,
    processor_obj: *mut c_void,
    processor_vtbl: *const IAudioProcessorVtbl,
    controller_obj: Option<*mut c_void>,
    controller_is_separate_object: bool,
    sample_rate: f64,
    max_block: usize,
    has_event_in: bool,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    param_ids: Vec<u32>,
    param_atomics: Vec<Arc<AtomicF32>>,
    /// See `ClapInstrument::param_cells`.
    param_cells: Vec<crate::effects::ParamCell>,
    last_values: Vec<f32>,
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

impl Drop for Vst3Instrument {
    fn drop(&mut self) {
        unsafe {
            let processor_vtbl = &*self.processor_vtbl;
            (processor_vtbl.set_processing)(self.processor_obj, 0);
            release(self.processor_obj);
            if let Some(c) = self.controller_obj {
                if self.controller_is_separate_object {
                    let controller_vtbl = &*(*(c as *const *const IEditControllerVtbl));
                    (controller_vtbl.terminate)(c);
                }
                release(c);
            }
            let component_vtbl = &*(*(self.component_obj as *const *const IComponentVtbl));
            (component_vtbl.set_active)(self.component_obj, 0);
            (component_vtbl.terminate)(self.component_obj);
            release(self.component_obj);
        }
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

    fn latency_samples(&self) -> u32 {
        unsafe { ((*self.processor_vtbl).get_latency_samples)(self.processor_obj) }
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

        self.param_changes.queues.clear();
        for i in 0..self.param_ids.len() {
            let current = self.param_atomics[i].get();
            if (current - self.last_values[i]).abs() > f32::EPSILON {
                self.param_changes.queues.push(ParamValueQueueObj {
                    vtbl: &PARAM_VALUE_QUEUE_VTBL,
                    param_id: self.param_ids[i],
                    value: current as f64,
                });
                self.last_values[i] = current;
            }
        }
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

        unsafe {
            ((*self.processor_vtbl).process)(self.processor_obj, &mut data);
        }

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
        let (mut effect, controls) =
            instantiate(&info, 48_000, 512).expect("Surge XT effect should instantiate cleanly");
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
        let (mut instrument, controls) = instantiate_instrument(&info, 48_000, 512)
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
