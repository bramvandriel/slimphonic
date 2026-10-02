//! The GUI-hosting host objects: `IHostApplication`, `IMessage`,
//! `IAttributeList`, `IComponentHandler(2)`, `IPlugFrame` + `IRunLoop`.

use super::*;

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

pub(super) fn new_host_application_raw() -> *mut c_void {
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
pub(super) struct PendingComponentEdit {
    pub(super) param_id: u32,
    pub(super) kind: PendingComponentEditKind,
}
pub(super) enum PendingComponentEditKind {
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
pub(super) struct HostComponentHandlerObj {
    handler: ComponentHandlerSub,
    handler2: ComponentHandler2Sub,
    ref_count: AtomicU32,
    pub(super) pending: Vec<PendingComponentEdit>,
}

pub(super) fn new_component_handler_raw() -> *mut c_void {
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

pub(super) struct RegisteredTimer {
    /// `Linux::ITimerHandler*`, `addRef`'d while registered.
    pub(super) handler: *mut c_void,
    pub(super) interval: std::time::Duration,
    pub(super) next_due: std::time::Instant,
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
pub(super) struct HostFrameObj {
    frame: FrameSub,
    run_loop: RunLoopSub,
    ref_count: AtomicU32,
    pub(super) pending_resize: Option<(u32, u32)>,
    /// `(Linux::IEventHandler*, fd)`, `addRef`'d while registered.
    event_handlers: Vec<(*mut c_void, i32)>,
    pub(super) timers: Vec<RegisteredTimer>,
}

pub(super) fn new_host_frame_raw() -> *mut c_void {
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

/// How often a registered fd is polled: nothing wakes the GUI thread when
/// one becomes readable (it's the plugin's own X11 connection, so its
/// mouse and keyboard input), so it's checked at a steady frame rate.
pub(super) const RUN_LOOP_FD_POLL_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(16);

/// Services every registered fd (zero-timeout poll) and due timer -- the
/// VST3/Linux counterpart of `ClapGui::pump`'s `clap.timer-support`
/// service, same "collect due timers first, a handler may re-register"
/// shape. Returns how soon it next needs to run (`next_service_in`).
pub(super) unsafe fn pump_host_frame(frame_ptr: *mut c_void) -> Option<std::time::Duration> {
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
    // Re-borrowed: a handler may have (un)registered a timer or fd.
    let outer = &*frame_outer(frame_ptr);
    next_service_in(
        std::time::Instant::now(),
        &outer.timers,
        !outer.event_handlers.is_empty(),
    )
}

/// How long from `now` until the run loop next needs servicing: the
/// earliest timer, or the fd poll interval if any fd is registered;
/// `None` if neither.
pub(super) fn next_service_in(
    now: std::time::Instant,
    timers: &[RegisteredTimer],
    has_fds: bool,
) -> Option<std::time::Duration> {
    let timer = timers
        .iter()
        .map(|t| t.next_due.saturating_duration_since(now))
        .min();
    let fds = has_fds.then_some(RUN_LOOP_FD_POLL_INTERVAL);
    match (timer, fds) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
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
pub(super) fn due_timers(
    now: std::time::Instant,
    timers: &mut [RegisteredTimer],
) -> Vec<*mut c_void> {
    let mut due = Vec::new();
    for t in timers.iter_mut() {
        if now >= t.next_due {
            due.push(t.handler);
            t.next_due = now + t.interval;
        }
    }
    due
}
