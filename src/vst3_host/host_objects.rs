//! The GUI-hosting host objects: `IHostApplication`, `IMessage`,
//! `IAttributeList`, `IComponentHandler(2)`, `IPlugFrame` + `IRunLoop`.

use super::*;
use std::cell::Cell;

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

pub(super) unsafe fn read_c_string(ptr: *const u8) -> String {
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
pub(super) unsafe fn write_char16(s: &str, out: *mut Char16, max_chars: usize) {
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
pub(super) struct HostAttributeListObj {
    vtbl: *const IAttributeListVtbl,
    ref_count: AtomicU32,
    values: std::collections::HashMap<String, AttrValue>,
}

impl HostAttributeListObj {
    pub(super) fn new_raw() -> *mut c_void {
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
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if iid.is_null() || obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let want = *iid;
        if want == IID_FUNKNOWN || want == IID_IATTRIBUTE_LIST {
            al_add_ref(this);
            *obj = this;
            return K_RESULT_OK;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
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
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &mut *(this as *mut HostAttributeListObj);
        s.values.insert(read_c_string(id), AttrValue::Int(value));
        K_RESULT_OK
    })
}
unsafe extern "C" fn al_get_int(this: *mut c_void, id: *const u8, value: *mut i64) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || value.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &*(this as *mut HostAttributeListObj);
        match s.values.get(&read_c_string(id)) {
            Some(AttrValue::Int(v)) => {
                *value = *v;
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        }
    })
}
unsafe extern "C" fn al_set_float(this: *mut c_void, id: *const u8, value: f64) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &mut *(this as *mut HostAttributeListObj);
        s.values.insert(read_c_string(id), AttrValue::Float(value));
        K_RESULT_OK
    })
}
unsafe extern "C" fn al_get_float(this: *mut c_void, id: *const u8, value: *mut f64) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || value.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &*(this as *mut HostAttributeListObj);
        match s.values.get(&read_c_string(id)) {
            Some(AttrValue::Float(v)) => {
                *value = *v;
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        }
    })
}
unsafe extern "C" fn al_set_string(
    this: *mut c_void,
    id: *const u8,
    string: *const Char16,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || string.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &mut *(this as *mut HostAttributeListObj);
        let mut len = 0usize;
        while *string.add(len) != 0 {
            len += 1;
        }
        let units = std::slice::from_raw_parts(string, len);
        let text = String::from_utf16_lossy(units);
        s.values.insert(read_c_string(id), AttrValue::Str(text));
        K_RESULT_OK
    })
}
unsafe extern "C" fn al_get_string(
    this: *mut c_void,
    id: *const u8,
    string: *mut Char16,
    size_in_bytes: u32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || string.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &*(this as *mut HostAttributeListObj);
        match s.values.get(&read_c_string(id)) {
            Some(AttrValue::Str(v)) => {
                let max_chars = (size_in_bytes as usize) / std::mem::size_of::<Char16>();
                write_char16(v, string, max_chars);
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        }
    })
}
unsafe extern "C" fn al_set_binary(
    this: *mut c_void,
    id: *const u8,
    data: *const c_void,
    size_in_bytes: u32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || (data.is_null() && size_in_bytes != 0) {
            return K_INVALID_ARGUMENT;
        }
        let s = &mut *(this as *mut HostAttributeListObj);
        // An empty value may come with a null pointer, which a slice can't.
        let bytes = if size_in_bytes == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec()
        };
        s.values.insert(read_c_string(id), AttrValue::Binary(bytes));
        K_RESULT_OK
    })
}
unsafe extern "C" fn al_get_binary(
    this: *mut c_void,
    id: *const u8,
    data: *mut *const c_void,
    size_in_bytes: *mut u32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if id.is_null() || data.is_null() || size_in_bytes.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let s = &*(this as *mut HostAttributeListObj);
        match s.values.get(&read_c_string(id)) {
            Some(AttrValue::Binary(v)) => {
                *data = v.as_ptr() as *const c_void;
                *size_in_bytes = v.len() as u32;
                K_RESULT_OK
            }
            _ => K_RESULT_FALSE,
        }
    })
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

pub(super) fn new_message_raw() -> *mut c_void {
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
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if iid.is_null() || obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let want = *iid;
        if want == IID_FUNKNOWN || want == IID_IMESSAGE {
            msg_add_ref(this);
            *obj = this;
            return K_RESULT_OK;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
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
    clap_abi::ffi_guard(std::ptr::null(), || {
        let s = &*(this as *mut HostMessageObj);
        s.message_id
            .as_ref()
            .map(|c| c.as_ptr() as *const u8)
            .unwrap_or(std::ptr::null())
    })
}
unsafe extern "C" fn msg_set_message_id(this: *mut c_void, id: *const u8) {
    clap_abi::ffi_guard((), || {
        if id.is_null() {
            return;
        }
        let s = &mut *(this as *mut HostMessageObj);
        s.message_id = std::ffi::CString::new(read_c_string(id)).ok();
    })
}
unsafe extern "C" fn msg_get_attributes(this: *mut c_void) -> *mut c_void {
    clap_abi::ffi_guard(std::ptr::null_mut(), || {
        let s = &*(this as *mut HostMessageObj);
        s.attributes
    })
}

static MESSAGE_VTBL: IMessageVtbl = IMessageVtbl {
    query_interface: msg_query_interface,
    add_ref: msg_add_ref,
    release: msg_release,
    get_message_id: msg_get_message_id,
    set_message_id: msg_set_message_id,
    get_attributes: msg_get_attributes,
};

// ---- IHostApplication + IPlugInterfaceSupport -----------------------

#[repr(C)]
pub(super) struct HostApplicationObj {
    vtbl: *const IHostApplicationVtbl,
    /// The second interface, `IPlugInterfaceSupport`: a pointer to this
    /// field is what `queryInterface` hands out for it.
    support_vtbl: *const IPlugInterfaceSupportVtbl,
    ref_count: AtomicU32,
    /// Where an interface asked for and not offered is reported, once.
    pub(super) guard: crate::plugin_callback_guard::CallbackGuard,
    /// The instance's frame once its GUI half exists (`link_run_loop`), one reference held:
    /// its `Linux::IRunLoop` is answered here too.
    run_loop_frame: std::sync::atomic::AtomicPtr<c_void>,
}

const SUPPORT_OFFSET: usize = std::mem::offset_of!(HostApplicationObj, support_vtbl);

unsafe fn support_outer(this: *mut c_void) -> *mut c_void {
    (this as *mut u8).sub(SUPPORT_OFFSET) as *mut c_void
}

/// The host application a plugin named `plugin_name` is initialized with.
pub(super) fn new_host_application_raw(plugin_name: &str) -> *mut c_void {
    let obj = Box::new(HostApplicationObj {
        vtbl: &HOST_APPLICATION_VTBL,
        support_vtbl: &PLUG_INTERFACE_SUPPORT_VTBL,
        ref_count: AtomicU32::new(1),
        guard: crate::plugin_callback_guard::CallbackGuard::new(plugin_name),
        run_loop_frame: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
    });
    Box::into_raw(obj) as *mut c_void
}

/// Lets the host application at `host_app` answer `Linux::IRunLoop` with the run loop of
/// the frame at `frame`, the same one the editor's frame offers. The spec puts the run loop
/// on the frame only, but some plugins look for it on the host context they were
/// initialized with: Plogue's sforzando logs "No host context to create timers" and falls
/// back to timers of its own, which leave its editor half redrawn. Holds a reference to the
/// frame until the host application goes. Main thread, once per instance.
pub(super) unsafe fn link_run_loop(host_app: *mut c_void, frame: *mut c_void) {
    if host_app.is_null() || frame.is_null() {
        return;
    }
    frame_add_ref(frame);
    let previous = (*(host_app as *const HostApplicationObj))
        .run_loop_frame
        .swap(frame, std::sync::atomic::Ordering::AcqRel);
    if !previous.is_null() {
        frame_release(previous);
    }
}

/// Undoes `link_run_loop`: the host application stops answering `Linux::IRunLoop` and
/// lets go of the frame, so the GUI half's teardown releases the frame itself, outside the
/// module lock.
pub(super) unsafe fn unlink_run_loop(host_app: *mut c_void) {
    if host_app.is_null() {
        return;
    }
    let frame = (*(host_app as *const HostApplicationObj))
        .run_loop_frame
        .swap(std::ptr::null_mut(), std::sync::atomic::Ordering::AcqRel);
    if !frame.is_null() {
        frame_release(frame);
    }
}

unsafe extern "C" fn ha_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if iid.is_null() || obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let want = *iid;
        if want == IID_FUNKNOWN || want == IID_IHOST_APPLICATION {
            ha_add_ref(this);
            *obj = this;
            return K_RESULT_OK;
        }
        if want == IID_IPLUG_INTERFACE_SUPPORT {
            ha_add_ref(this);
            *obj = std::ptr::addr_of_mut!((*(this as *mut HostApplicationObj)).support_vtbl)
                as *mut c_void;
            return K_RESULT_OK;
        }
        if want == IID_LINUX_IRUN_LOOP {
            let frame = (*(this as *const HostApplicationObj))
                .run_loop_frame
                .load(std::sync::atomic::Ordering::Acquire);
            if !frame.is_null() {
                // The frame's own answer: its run loop, a reference on the frame.
                return frame_query_interface(frame, iid, obj);
            }
        }
        log_unoffered(&(*(this as *const HostApplicationObj)).guard, &want);
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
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
        let owned = Box::from_raw(this as *mut HostApplicationObj);
        let frame = owned
            .run_loop_frame
            .swap(std::ptr::null_mut(), std::sync::atomic::Ordering::AcqRel);
        drop(owned);
        if !frame.is_null() {
            frame_release(frame);
        }
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn ha_get_name(_this: *mut c_void, name: *mut Char16) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if name.is_null() {
            return K_INVALID_ARGUMENT;
        }
        write_char16("Slimphonic", name, STRING128_LEN);
        K_RESULT_OK
    })
}
unsafe extern "C" fn ha_create_instance(
    _this: *mut c_void,
    cid: *const TUid,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if cid.is_null() || iid.is_null() || obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // The two host object kinds the spec names for this call
        // (`allocateMessage`'s own doc comment, and `IAttributeList`),
        // handed out as the interface asked for, or declined.
        let want = *cid;
        let created = if want == IID_IMESSAGE {
            new_message_raw()
        } else if want == IID_IATTRIBUTE_LIST {
            HostAttributeListObj::new_raw()
        } else {
            *obj = std::ptr::null_mut();
            return K_NO_INTERFACE;
        };
        let vtbl = &*(*(created as *const *const IAttributeListVtbl));
        let result = (vtbl.query_interface)(created, iid, obj);
        // Our creation reference goes; the one `queryInterface` took, if
        // it answered, stays with the caller.
        release(created);
        if result != K_RESULT_OK {
            *obj = std::ptr::null_mut();
        }
        result
    })
}

/// The interfaces this host implements: what `isPlugInterfaceSupported`
/// answers `kResultTrue` for (the host application and its support
/// object, messages, attribute lists, the component handlers, the frame).
/// Not `Linux::IRunLoop`: the view's frame is where the spec offers it; the host
/// application answers it only once the instance's frame exists (`link_run_loop`), for
/// plugins that look there anyway, so it is not advertised.
fn host_implements(iid: &TUid) -> bool {
    [
        IID_IHOST_APPLICATION,
        IID_IPLUG_INTERFACE_SUPPORT,
        IID_IMESSAGE,
        IID_IATTRIBUTE_LIST,
        IID_ICOMPONENT_HANDLER,
        IID_ICOMPONENT_HANDLER2,
        IID_IPLUG_FRAME,
    ]
    .contains(iid)
}

unsafe extern "C" fn pis_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    ha_query_interface(support_outer(this), iid, obj)
}
unsafe extern "C" fn pis_add_ref(this: *mut c_void) -> u32 {
    ha_add_ref(support_outer(this))
}
unsafe extern "C" fn pis_release(this: *mut c_void) -> u32 {
    ha_release(support_outer(this))
}
unsafe extern "C" fn pis_is_supported(_this: *mut c_void, iid: *const TUid) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if iid.is_null() {
            return K_INVALID_ARGUMENT;
        }
        if host_implements(&*iid) {
            K_RESULT_TRUE
        } else {
            K_RESULT_FALSE
        }
    })
}

static PLUG_INTERFACE_SUPPORT_VTBL: IPlugInterfaceSupportVtbl = IPlugInterfaceSupportVtbl {
    query_interface: pis_query_interface,
    add_ref: pis_add_ref,
    release: pis_release,
    is_plug_interface_supported: pis_is_supported,
};

static HOST_APPLICATION_VTBL: IHostApplicationVtbl = IHostApplicationVtbl {
    query_interface: ha_query_interface,
    add_ref: ha_add_ref,
    release: ha_release,
    get_name: ha_get_name,
    create_instance: ha_create_instance,
};

// ---- IComponentHandler + IComponentHandler2 ----------------------

/// A parameter edit reported through `beginEdit`/`performEdit`/`endEdit`,
/// applied by `Vst3Gui::apply_pending_component_edits` on the GUI thread
/// (never from inside the vtable call itself). `Copy`, so the queue
/// neither allocates nor frees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ComponentEdit {
    Begin(u32),
    Perform(u32, f64),
    End(u32),
}

/// Room for this many edits between two drains; a plugin sending more
/// gets a full resync instead (`BoundedMpsc::take_dropped`).
pub(super) const EDIT_CAPACITY: usize = 1024;

#[repr(C)]
struct ComponentHandlerSub {
    vtbl: *const IComponentHandlerVtbl,
}
#[repr(C)]
struct ComponentHandler2Sub {
    vtbl: *const IComponentHandler2Vtbl,
}

/// The host's `IComponentHandler(2)`. A plugin may call it from any
/// thread (its audio thread, or a message thread of its own), so every
/// field is atomic or fixed at construction: edits go through a
/// lock-free bounded queue, restart requests are OR-ed into a bitmask,
/// and the GUI thread drains both.
#[repr(C)]
pub(super) struct HostComponentHandlerObj {
    handler: ComponentHandlerSub,
    handler2: ComponentHandler2Sub,
    ref_count: AtomicU32,
    pub(super) edits: rt_handoff::BoundedMpsc<ComponentEdit, EDIT_CAPACITY>,
    /// `restartComponent` flags since the GUI thread last looked.
    pub(super) restart_flags: std::sync::atomic::AtomicI32,
    /// Owned, so a plugin that keeps the handler past `Vst3Gui` still
    /// has somewhere to land its signals.
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    /// Built on the app's GUI thread; the callbacks are accepted from any
    /// thread but reported from others.
    pub(super) guard: crate::plugin_callback_guard::CallbackGuard,
}

pub(super) fn new_component_handler_raw(
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    plugin_name: &str,
) -> *mut c_void {
    let obj = Box::new(HostComponentHandlerObj {
        handler: ComponentHandlerSub {
            vtbl: &COMPONENT_HANDLER_VTBL,
        },
        handler2: ComponentHandler2Sub {
            vtbl: &COMPONENT_HANDLER2_VTBL,
        },
        ref_count: AtomicU32::new(1),
        edits: rt_handoff::BoundedMpsc::new(),
        restart_flags: std::sync::atomic::AtomicI32::new(0),
        readouts,
        guard: crate::plugin_callback_guard::CallbackGuard::new(plugin_name),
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

/// Runs a handler callback `what` through `plugin_callback_guard::
/// guarded`. A call from another thread is accepted, since JUCE plugins
/// send their edits from a message thread of their own, with one warning
/// per callback; the state it touches is all atomic.
unsafe fn handler_call<R>(
    h: *mut HostComponentHandlerObj,
    what: &'static str,
    panicked: R,
    f: impl FnOnce(&HostComponentHandlerObj) -> R,
) -> R {
    let h = &*h;
    crate::plugin_callback_guard::guarded(
        &h.guard.gate(),
        what,
        crate::plugin_callback_guard::OffMainThread::Accept,
        panicked,
        || {
            test_panic_hook(what);
            f(h)
        },
    )
}

/// A test's injected panic (`run_loop_test_hooks`); nothing outside tests.
#[inline(always)]
fn test_panic_hook(_what: &str) {
    #[cfg(test)]
    if run_loop_test_hooks::PANIC_INSIDE.with(std::cell::Cell::get) {
        panic!("a test's panic inside {_what}");
    }
}

impl HostComponentHandlerObj {
    fn push_edit(&self, edit: ComponentEdit) {
        // A value the plugin raises while the host loads its state is the
        // host's own doing (the same rule `setDirty` follows).
        if matches!(edit, ComponentEdit::Perform(..)) && self.readouts.host_is_loading_state() {
            return;
        }
        if !self.edits.try_push(edit) {
            self.guard.log_once(
                clap_abi::CLAP_LOG_WARNING,
                b"edit queue full",
                b"parameter edits arrived faster than the host takes them; resyncing",
            );
        }
        self.readouts
            .request_attention(crate::plugin_readouts::ATTENTION_PARAM_EDIT);
    }
}

/// Logs, once per distinct `iid` per host object, an interface a plugin
/// asked that object for and does not get; assembled on the stack (any
/// thread). Debug level (stderr only), as CLAP's unoffered extensions:
/// plugins probe for many optional interfaces, which is not a fault.
fn log_unoffered(guard: &crate::plugin_callback_guard::CallbackGuard, iid: &TUid) {
    const HEAD: &[u8] = b"plugin asked the host for an interface it does not offer: ";
    let mut msg = [0u8; HEAD.len() + 32];
    msg[..HEAD.len()].copy_from_slice(HEAD);
    for (i, byte) in iid.iter().enumerate() {
        msg[HEAD.len() + 2 * i] = b"0123456789ABCDEF"[(byte >> 4) as usize];
        msg[HEAD.len() + 2 * i + 1] = b"0123456789ABCDEF"[(byte & 15) as usize];
    }
    guard.log_once(clap_abi::CLAP_LOG_DEBUG, iid, &msg);
}

unsafe extern "C" fn ch_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let outer = handler_outer(this);
    handler_call(outer, "queryInterface", K_INTERNAL_ERROR, |h| {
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
        log_unoffered(&h.guard, &want);
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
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
    handler_call(handler_outer(this), "beginEdit", K_INTERNAL_ERROR, |h| {
        h.push_edit(ComponentEdit::Begin(id));
        K_RESULT_OK
    })
}
unsafe extern "C" fn ch_perform_edit(this: *mut c_void, id: u32, value: f64) -> TResult {
    handler_call(handler_outer(this), "performEdit", K_INTERNAL_ERROR, |h| {
        h.push_edit(ComponentEdit::Perform(id, value));
        K_RESULT_OK
    })
}
unsafe extern "C" fn ch_end_edit(this: *mut c_void, id: u32) -> TResult {
    handler_call(handler_outer(this), "endEdit", K_INTERNAL_ERROR, |h| {
        h.push_edit(ComponentEdit::End(id));
        K_RESULT_OK
    })
}
unsafe extern "C" fn ch_restart_component(this: *mut c_void, flags: i32) -> TResult {
    handler_call(
        handler_outer(this),
        "restartComponent",
        K_INTERNAL_ERROR,
        |h| {
            h.restart_flags
                .fetch_or(flags, std::sync::atomic::Ordering::AcqRel);
            h.readouts.request_attention(
                crate::plugin_readouts::ATTENTION_RESTART
                    | crate::plugin_readouts::ATTENTION_PARAM_EDIT,
            );
            K_RESULT_OK
        },
    )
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
// Vst3Gui.md`): JUCE queries it, but this host doesn't batch group edits
// and every call succeeds. `setDirty(true)` counts in the instance's
// dirty epoch at once (an atomic; ignored while the host loads the
// plugin's state); `false` (the plugin saying it was saved) changes
// nothing, since only a project save clears it here.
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
unsafe extern "C" fn ch2_set_dirty(this: *mut c_void, state: TBool) -> TResult {
    handler_call(handler2_outer(this), "setDirty", K_INTERNAL_ERROR, |h| {
        if state != 0 {
            h.readouts.mark_state_dirty_from_plugin();
        }
        K_RESULT_OK
    })
}
unsafe extern "C" fn ch2_request_open_editor(this: *mut c_void, _name: *const u8) -> TResult {
    handler_call(
        handler2_outer(this),
        "requestOpenEditor",
        K_INTERNAL_ERROR,
        |_| K_RESULT_OK,
    )
}
unsafe extern "C" fn ch2_start_group_edit(this: *mut c_void) -> TResult {
    handler_call(
        handler2_outer(this),
        "startGroupEdit",
        K_INTERNAL_ERROR,
        |_| K_RESULT_OK,
    )
}
unsafe extern "C" fn ch2_finish_group_edit(this: *mut c_void) -> TResult {
    handler_call(
        handler2_outer(this),
        "finishGroupEdit",
        K_INTERNAL_ERROR,
        |_| K_RESULT_OK,
    )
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

/// The frame's run loop: `Linux::ITimerHandler*`s and
/// `Linux::IEventHandler*`s, each `addRef`'d while registered (once per
/// registration) and released when unregistered or with the frame.
pub(super) type Vst3RunLoop = crate::plugin_run_loop::RunLoop<*mut c_void, *mut c_void>;

#[repr(C)]
struct FrameSub {
    vtbl: *const IPlugFrameVtbl,
}
#[repr(C)]
struct RunLoopSub {
    vtbl: *const IRunLoopVtbl,
}

#[repr(C)]
pub(super) struct HostFrameObj {
    frame: FrameSub,
    run_loop: RunLoopSub,
    ref_count: AtomicU32,
    /// The editor view's size, shared with `Vst3Gui`.
    pub(super) sizing: ViewSizing,
    /// Timers and event handlers, shared code with CLAP's
    /// (`plugin_run_loop.rs`); the fd waker sets `ATTENTION_FD` on the
    /// readouts it was given.
    pub(super) services: Vst3RunLoop,
    /// Built on the thread that loaded the plugin (the app's GUI thread),
    /// the only one the frame's and run loop's callbacks accept: `services`
    /// and `sizing` are used there, without a lock. Its log is
    /// `plugin_log::GLOBAL_LOG` outside tests.
    pub(super) guard: crate::plugin_callback_guard::CallbackGuard,
}

/// The editor view's size as the host knows it, written by the frame's
/// `resizeView` and by `Vst3Gui` (`set_size`, `embed`). Main thread only;
/// `Cell`s because the plugin re-enters the frame from inside a call the
/// host makes on the view (`onSize`, `attached`, `setContentScaleFactor`).
pub(super) struct ViewSizing {
    /// The view; `Vst3Gui` holds the reference. Null with no view.
    pub(super) view: Cell<*mut c_void>,
    /// Between a successful `attached` and `removed`: no `onSize` before.
    pub(super) attached: Cell<bool>,
    /// The view's size: `getSize` at create, then every `onSize` the view
    /// accepted and every `resizeView` granted.
    pub(super) size: Cell<Option<(u32, u32)>>,
    /// Inside an `onSize` the host makes: a `resizeView` now is refused.
    in_on_size: Cell<bool>,
    /// A size the plugin asked for, for the wrapper window to follow; taken once.
    pub(super) pending_resize: Cell<Option<(u32, u32)>>,
    /// A `resizeView` was granted before `attached` returned (a JUCE editor
    /// asks on a content scale and again from inside `attached`): its
    /// `onSize` is still owed, paid once right after `attached`.
    pub(super) on_size_owed: Cell<bool>,
}

impl ViewSizing {
    fn new() -> Self {
        Self {
            view: Cell::new(std::ptr::null_mut()),
            attached: Cell::new(false),
            size: Cell::new(None),
            in_on_size: Cell::new(false),
            pending_resize: Cell::new(None),
            on_size_owed: Cell::new(false),
        }
    }

    /// Forgets the view (`removed`, or none created).
    pub(super) fn clear(&self) {
        self.view.set(std::ptr::null_mut());
        self.attached.set(false);
        self.size.set(None);
        self.pending_resize.set(None);
        self.on_size_owed.set(false);
    }

    /// `onSize(size)` on the attached view; a `resizeView` the plugin makes
    /// from inside it is refused. `true` if the view accepted it, which
    /// then is its size. Never before `attached`.
    pub(super) unsafe fn on_size(&self, size: (u32, u32)) -> bool {
        let view = self.view.get();
        if view.is_null() || !self.attached.get() || self.in_on_size.get() {
            return false;
        }
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: size.0 as i32,
            bottom: size.1 as i32,
        };
        self.in_on_size.set(true);
        let view_vtbl = &*(*(view as *const *const IPlugViewVtbl));
        let accepted = (view_vtbl.on_size)(view, &mut rect) == K_RESULT_OK;
        self.in_on_size.set(false);
        if accepted {
            self.size.set(Some(size));
        }
        accepted
    }
}

/// The sizing state of the frame at `frame_ptr`.
pub(super) unsafe fn frame_sizing<'a>(frame_ptr: *mut c_void) -> &'a ViewSizing {
    &(*frame_outer(frame_ptr)).sizing
}

/// A frame whose ready fds set `ATTENTION_FD` on `readouts`, so the GUI's
/// per-frame pass services them whether or not the view is open. Its run
/// loop accepts calls only from the calling thread.
pub(super) fn new_host_frame_raw(
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    plugin_name: &str,
) -> *mut c_void {
    let mut services = Vst3RunLoop::new();
    services.set_waker(
        Arc::new(move || readouts.request_attention(crate::plugin_readouts::ATTENTION_FD)),
        plugin_name,
    );
    let obj = Box::new(HostFrameObj {
        frame: FrameSub {
            vtbl: &PLUG_FRAME_VTBL,
        },
        run_loop: RunLoopSub {
            vtbl: &RUN_LOOP_VTBL,
        },
        ref_count: AtomicU32::new(1),
        sizing: ViewSizing::new(),
        services,
        guard: crate::plugin_callback_guard::CallbackGuard::new(plugin_name),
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

/// The frame's run loop, as a pointer: servicing calls into the plugin,
/// whose handlers re-enter the frame, so no reference may span the calls.
unsafe fn services_of(frame_ptr: *mut c_void) -> *mut Vst3RunLoop {
    std::ptr::addr_of_mut!((*frame_outer(frame_ptr)).services)
}

unsafe extern "C" fn frame_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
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
    log_unoffered(&(*outer).guard, &want);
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
        // Emptied before the releases: a handler's own teardown that
        // unregisters finds nothing left to release twice.
        let (handlers, timers) = {
            let owned = &mut *outer_ptr;
            (owned.services.take_fds(), owned.services.take_timers())
        };
        for handler in handlers.into_iter().chain(timers) {
            release(handler);
        }
        drop(Box::from_raw(outer_ptr));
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
    if new_size.is_null() {
        return K_INVALID_ARGUMENT;
    }
    let outer = frame_outer(this);
    // `sizing` is the main thread's, so another thread's request is
    // refused (with one warning), not queued.
    crate::plugin_callback_guard::guarded(
        &(*outer).guard.gate(),
        "resizeView",
        crate::plugin_callback_guard::OffMainThread::Refuse(K_NOT_IMPLEMENTED),
        K_INTERNAL_ERROR,
        || {
            test_panic_hook("resizeView");
            resize_view_on_main_thread(&(*outer).sizing, &(*outer).guard, &*new_size)
        },
    )
}

/// `resizeView` (spec: the host resizes its window, then calls `onSize`).
/// Granted and recorded for the wrapper window to follow; an attached view
/// gets `onSize` at once, unless that is its size already, one not yet
/// attached right after `attached` (`on_size_owed`). A call from
/// inside an `onSize` the host is making is refused: the plugin answering
/// the host's size with a size of its own would otherwise recurse.
fn resize_view_on_main_thread(
    sizing: &ViewSizing,
    guard: &crate::plugin_callback_guard::CallbackGuard,
    rect: &ViewRect,
) -> TResult {
    if sizing.in_on_size.get() {
        guard.log_once(
            clap_abi::CLAP_LOG_DEBUG,
            b"nested resizeView",
            b"resizeView from inside the host's onSize refused",
        );
        return K_RESULT_FALSE;
    }
    let size = super::gui::rect_size(rect);
    sizing.pending_resize.set(Some(size));
    if sizing.size.get() != Some(size) && sizing.attached.get() {
        // SAFETY: `view` is the live view while `attached` is set.
        unsafe { sizing.on_size(size) };
    }
    if !sizing.attached.get() {
        sizing.on_size_owed.set(true);
    }
    sizing.size.set(Some(size));
    K_RESULT_TRUE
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
/// The run loop behind a `Linux::IRunLoop` callback named `what`, or
/// `None` when it comes from another thread than the one that built the
/// frame (a warning is queued, without allocating). The run loop is
/// serviced on that thread without a lock, so an off-thread registration
/// would change it under an iteration; the VST3 counterpart of
/// `clap_host`'s `main_thread_state`. Each callback derives its `&mut` for
/// its own body only, never across a call into the plugin, and only to
/// `services`: the view's `sizing` may be borrowed across such a call.
unsafe fn run_loop_on_main_thread<'a>(
    this: *mut c_void,
    what: &'static str,
) -> Option<&'a mut Vst3RunLoop> {
    let outer = run_loop_outer(this);
    test_panic_hook(what);
    // Only the guard, fixed at construction, is read before the check:
    // the main thread may be using the run loop right now.
    if !(*outer).guard.gate().check(what) {
        return None;
    }
    Some(&mut *std::ptr::addr_of_mut!((*outer).services))
}

unsafe extern "C" fn rl_register_event_handler(
    this: *mut c_void,
    handler: *mut c_void,
    fd: i32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if handler.is_null() || fd < 0 {
            return K_INVALID_ARGUMENT;
        }
        let Some(services) = run_loop_on_main_thread(this, "IRunLoop::registerEventHandler") else {
            return K_RESULT_FALSE;
        };
        if services
            .add_fd(handler, fd, crate::plugin_run_loop::FD_READ)
            .is_err()
        {
            return K_RESULT_FALSE;
        }
        let vtbl = *(handler as *const *const FUnknownVtbl);
        ((*vtbl).add_ref)(handler);
        K_RESULT_OK
    })
}
unsafe extern "C" fn rl_unregister_event_handler(
    this: *mut c_void,
    handler: *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        let Some(services) = run_loop_on_main_thread(this, "IRunLoop::unregisterEventHandler")
        else {
            return K_RESULT_FALSE;
        };
        let removed = services.remove_fds_of(handler);
        for _ in 0..removed {
            release(handler);
        }
        if removed > 0 {
            K_RESULT_OK
        } else {
            K_RESULT_FALSE
        }
    })
}
unsafe extern "C" fn rl_register_timer(
    this: *mut c_void,
    handler: *mut c_void,
    milliseconds: u64,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if handler.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let Some(services) = run_loop_on_main_thread(this, "IRunLoop::registerTimer") else {
            return K_RESULT_FALSE;
        };
        // The run loop clamps the period (`plugin_run_loop::MIN_TIMER_PERIOD`).
        let interval = std::time::Duration::from_millis(milliseconds);
        if services.add_timer(handler, interval).is_err() {
            return K_RESULT_FALSE;
        }
        let vtbl = *(handler as *const *const FUnknownVtbl);
        ((*vtbl).add_ref)(handler);
        K_RESULT_OK
    })
}
unsafe extern "C" fn rl_unregister_timer(this: *mut c_void, handler: *mut c_void) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        let Some(services) = run_loop_on_main_thread(this, "IRunLoop::unregisterTimer") else {
            return K_RESULT_FALSE;
        };
        let removed = services.remove_timers(handler);
        for _ in 0..removed {
            release(handler);
        }
        if removed > 0 {
            K_RESULT_OK
        } else {
            K_RESULT_FALSE
        }
    })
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

/// Calls `onFDIsSet` for every registered fd that is ready (a handler
/// unregistered earlier in the same pass is skipped, never called after
/// its release) and rearms the fd waker for them.
pub(super) unsafe fn service_host_frame_fds(frame_ptr: *mut c_void) {
    Vst3RunLoop::service_fds(
        services_of(frame_ptr),
        |handler, fd, _| {
            let vtbl = &*(*(handler as *const *const IEventHandlerVtbl));
            (vtbl.on_fd_is_set)(handler, fd);
        },
        // A registration dropped for a closed fd gives back its reference,
        // as `unregisterEventHandler` would have.
        |handler| release(handler),
    );
}

/// Services every ready fd and due timer, the VST3/Linux counterpart of
/// `ClapMainThread::gui_pump`; returns how long until the next timer is
/// due (fds bring their own frame through the fd waker).
pub(super) unsafe fn pump_host_frame(frame_ptr: *mut c_void) -> Option<std::time::Duration> {
    service_host_frame_fds(frame_ptr);
    Vst3RunLoop::service_timers(
        services_of(frame_ptr),
        std::time::Instant::now(),
        |handler| {
            let vtbl = &*(*(handler as *const *const ITimerHandlerVtbl));
            (vtbl.on_timer)(handler);
        },
    )
}

/// A panic inside a run-loop callback, injected by a test to prove each
/// one is caught at the `extern "C"` boundary (`clap_abi::ffi_guard`).
#[cfg(test)]
pub(super) mod run_loop_test_hooks {
    thread_local! {
        pub(in crate::vst3_host) static PANIC_INSIDE: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }
}
