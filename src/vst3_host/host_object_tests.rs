//! The plan's own "pure, no plugin" test tier (`plans/20260920.
//! Vst3Gui.md`): every host-implemented object above, exercised
//! directly through its real vtable, with no VST3 plugin installed
//! and no sleeping in real time. Complements `surge_xt_hosting_
//! tests` below, which needs a real plugin and skips in CI.

use super::*;
use crate::plugin_gui::NativeGui;
use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::time::Duration;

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

        // An empty value with a null pointer (a JUCE plugin's own message
        // while it loads state) is an empty value, not a crash.
        assert_eq!(
            (vtbl.set_binary)(obj, c"empty".as_ptr() as *const u8, std::ptr::null(), 0),
            K_RESULT_OK
        );
        let mut empty_len = 1u32;
        (vtbl.get_binary)(
            obj,
            c"empty".as_ptr() as *const u8,
            &mut got_ptr,
            &mut empty_len,
        );
        assert_eq!(empty_len, 0);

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

/// A fake `Linux::IEventHandler`: counts `onFDIsSet` calls and, if set,
/// unregisters every handler in `unregister` from inside its own call
/// (itself, or the next ready one: `pump_host_frame` once read a stale
/// index after that).
#[repr(C)]
struct FakeEventHandler {
    vtbl: *const IEventHandlerVtbl,
    ref_count: AtomicU32,
    calls: Cell<u32>,
    run_loop: Cell<Option<*mut c_void>>,
    unregister: RefCell<Vec<*mut c_void>>,
}

fn new_fake_event_handler() -> *mut c_void {
    Box::into_raw(Box::new(FakeEventHandler {
        vtbl: &FAKE_EVENT_HANDLER_VTBL,
        ref_count: AtomicU32::new(1),
        calls: Cell::new(0),
        run_loop: Cell::new(None),
        unregister: RefCell::new(Vec::new()),
    })) as *mut c_void
}

unsafe extern "C" fn feh_query_interface(
    this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    feh_add_ref(this);
    *obj = this;
    K_RESULT_OK
}
unsafe extern "C" fn feh_add_ref(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FakeEventHandler);
    s.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "C" fn feh_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FakeEventHandler);
    let prev = s.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut FakeEventHandler));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn feh_on_fd_is_set(this: *mut c_void, fd: i32) {
    let s = &*(this as *mut FakeEventHandler);
    s.calls.set(s.calls.get() + 1);
    // Takes what made it ready, as a handler does; else it is called again.
    let mut byte = 0u8;
    libc::read(fd, (&mut byte as *mut u8).cast(), 1);
    if let Some(run_loop) = s.run_loop.get() {
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        for handler in s.unregister.borrow().iter() {
            (vtbl.unregister_event_handler)(run_loop, *handler);
        }
    }
}
static FAKE_EVENT_HANDLER_VTBL: IEventHandlerVtbl = IEventHandlerVtbl {
    query_interface: feh_query_interface,
    add_ref: feh_add_ref,
    release: feh_release,
    on_fd_is_set: feh_on_fd_is_set,
};

fn pipe() -> (i32, i32) {
    let mut fds = [0; 2];
    assert_eq!(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
        0
    );
    (fds[0], fds[1])
}

/// The run loop asks for a frame at its earliest timer only: a registered
/// fd brings its own frame through the fd waker, so it never schedules a
/// poll (VST3's old 16 ms one repainted the app at 60 Hz).
#[test]
fn the_run_loop_asks_for_service_at_its_earliest_timer_only() {
    unsafe {
        let frame_ptr = new_host_frame_raw(Arc::default(), "Test VST3");
        let run_loop = qi(frame_ptr, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let (read, write) = pipe();
        let handler = new_fake_event_handler();
        assert_eq!(
            (vtbl.register_event_handler)(run_loop, handler, read),
            K_RESULT_OK
        );
        assert_eq!(pump_host_frame(frame_ptr), None, "an fd alone: no frame");
        let timer = new_fake_timer_handler();
        assert_eq!((vtbl.register_timer)(run_loop, timer, 50), K_RESULT_OK);
        let next = pump_host_frame(frame_ptr).expect("a timer");
        assert!(next <= Duration::from_millis(50), "{next:?}");
        assert_eq!(
            (vtbl.register_event_handler)(run_loop, handler, -1),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (vtbl.register_event_handler)(run_loop, handler, read),
            K_RESULT_FALSE,
            "the same handler and fd twice"
        );
        assert_eq!((vtbl.unregister_timer)(run_loop, timer), K_RESULT_OK);
        assert_eq!(
            (vtbl.unregister_event_handler)(run_loop, handler),
            K_RESULT_OK
        );
        assert_eq!(
            (vtbl.unregister_event_handler)(run_loop, handler),
            K_RESULT_FALSE
        );
        release(timer);
        release(handler);
        release(run_loop);
        release(frame_ptr);
        libc::close(read);
        libc::close(write);
    }
}

/// A readable fd calls its handler; a handler that unregisters itself and
/// the next ready handler from inside `onFDIsSet` leaves the other one
/// uncalled (it was released), and both stay gone.
#[test]
fn an_event_handler_unregistering_others_inside_its_call_is_safe() {
    unsafe {
        let frame_ptr = new_host_frame_raw(Arc::default(), "Test VST3");
        let run_loop = qi(frame_ptr, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let (a_read, a_write) = pipe();
        let (b_read, b_write) = pipe();
        let a = new_fake_event_handler();
        let b = new_fake_event_handler();
        (vtbl.register_event_handler)(run_loop, a, a_read);
        (vtbl.register_event_handler)(run_loop, b, b_read);
        pump_host_frame(frame_ptr);
        let calls = |h: *mut c_void| (&*(h as *const FakeEventHandler)).calls.get();
        assert_eq!((calls(a), calls(b)), (0, 0), "nothing to read yet");

        libc::write(a_write, b"x".as_ptr().cast(), 1);
        pump_host_frame(frame_ptr);
        assert_eq!((calls(a), calls(b)), (1, 0));

        let fake_a = &*(a as *const FakeEventHandler);
        fake_a.run_loop.set(Some(run_loop));
        *fake_a.unregister.borrow_mut() = vec![a, b];
        libc::write(a_write, b"x".as_ptr().cast(), 1);
        libc::write(b_write, b"x".as_ptr().cast(), 1);
        pump_host_frame(frame_ptr);
        assert_eq!((calls(a), calls(b)), (2, 0), "b was unregistered by a");
        assert!(!(*(frame_ptr as *const HostFrameObj)).services.has_fds());
        pump_host_frame(frame_ptr);
        assert_eq!((calls(a), calls(b)), (2, 0));

        release(a);
        release(b);
        release(run_loop);
        release(frame_ptr);
        for fd in [a_read, a_write, b_read, b_write] {
            libc::close(fd);
        }
    }
}

#[test]
fn unregistering_a_timer_from_inside_its_own_callback_does_not_skip_or_double_fire() {
    unsafe {
        let frame_ptr = new_host_frame_raw(Arc::default(), "Test VST3");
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
        outer.services.force_timers_due();
        pump_host_frame(frame_ptr);
        assert_eq!(
            (&*(handler as *const FakeTimerHandler)).fire_count.get(),
            1,
            "should fire exactly once"
        );
        assert!(
            !(*(frame_ptr as *const HostFrameObj)).services.has_timers(),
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
    /// A `FakeInfoListener` handed out for `IID_IINFO_LISTENER`, or null.
    info_listener: *mut c_void,
    terminate_calls: AtomicU32,
}

fn new_fake_edit_controller() -> *mut c_void {
    new_fake_edit_controller_with_listener(std::ptr::null_mut())
}

fn new_fake_edit_controller_with_listener(info_listener: *mut c_void) -> *mut c_void {
    let obj = Box::new(FakeEditController {
        vtbl: &FAKE_EDIT_CONTROLLER_VTBL,
        ref_count: AtomicU32::new(1),
        set_calls: RefCell::new(Vec::new()),
        info_listener,
        terminate_calls: AtomicU32::new(0),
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
    let listener = (*(this as *mut FakeEditController)).info_listener;
    if want == IID_IINFO_LISTENER && !listener.is_null() {
        fil_add_ref(listener);
        *obj = listener;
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
unsafe extern "C" fn fec_terminate(this: *mut c_void) -> TResult {
    let s = &*(this as *mut FakeEditController);
    s.terminate_calls.fetch_add(1, Ordering::Relaxed);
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
unsafe extern "C" fn fec_normalized_param_to_plain(_this: *mut c_void, _id: u32, v: f64) -> f64 {
    v
}
unsafe extern "C" fn fec_plain_param_to_normalized(_this: *mut c_void, _id: u32, v: f64) -> f64 {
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
unsafe extern "C" fn fec_set_param_normalized(this: *mut c_void, id: u32, value: f64) -> TResult {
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
    let controller_seen = last_synced.clone();
    let info_listener = controller_obj.and_then(|c| unsafe { qi(c, &IID_IINFO_LISTENER) });
    let readouts: Arc<crate::plugin_readouts::PluginReadouts> = Arc::default();
    Box::new(Vst3Gui {
        info_listener,
        last_track_info: None,
        controller_obj,
        controller_is_separate_object: false,
        component_connection: None,
        controller_connection: None,
        host_app_ptr: new_host_application_raw("Test VST3"),
        host_handler_ptr: new_component_handler_raw(readouts.clone(), "Test VST3"),
        host_frame_ptr: new_host_frame_raw(Arc::default(), "Test VST3"),
        dirty_params: crate::plugin_readouts::DirtyParamCursor::new(&param_ids),
        param_ids,
        params: ParamMirror::new(controls.iter().map(|c| c.value.clone()).collect()),
        controls,
        last_synced,
        controller_seen,
        editor: Default::default(),
        last_latency_query: None,
        name: "Test VST3".to_string(),
        class_id: [0; 16],
        restart_limiter: Default::default(),
        acknowledged_restart_bits: 0,
        midi_targets: Vec::new(),
        param_text: Default::default(),
        readouts,
        core: None,
    })
}

// ---- ChannelContext::IInfoListener -----------------------------------

/// What one `setChannelContextInfos` call carried: name, name length,
/// color.
type ChannelInfoCall = (String, Option<i64>, Option<i64>);

/// A plugin-side `IInfoListener` that reads back every attribute list
/// the host hands it.
#[repr(C)]
struct FakeInfoListener {
    vtbl: *const IInfoListenerVtbl,
    ref_count: AtomicU32,
    calls: RefCell<Vec<ChannelInfoCall>>,
}

fn new_fake_info_listener() -> *mut c_void {
    Box::into_raw(Box::new(FakeInfoListener {
        vtbl: &FAKE_INFO_LISTENER_VTBL,
        ref_count: AtomicU32::new(1),
        calls: RefCell::new(Vec::new()),
    })) as *mut c_void
}

unsafe extern "C" fn fil_query_interface(
    this: *mut c_void,
    iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    if *iid == IID_FUNKNOWN || *iid == IID_IINFO_LISTENER {
        fil_add_ref(this);
        *obj = this;
        return K_RESULT_OK;
    }
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn fil_add_ref(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FakeInfoListener);
    s.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "C" fn fil_release(this: *mut c_void) -> u32 {
    let s = &*(this as *mut FakeInfoListener);
    let prev = s.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut FakeInfoListener));
        0
    } else {
        prev - 1
    }
}
unsafe extern "C" fn fil_set_channel_context_infos(
    this: *mut c_void,
    list: *mut c_void,
) -> TResult {
    let s = &*(this as *mut FakeInfoListener);
    let vtbl = &*(*(list as *const *const IAttributeListVtbl));
    let mut name = [0u16; 128];
    let got_name = (vtbl.get_string)(
        list,
        CHANNEL_NAME_KEY.as_ptr(),
        name.as_mut_ptr(),
        std::mem::size_of_val(&name) as u32,
    );
    let int = |key: &[u8]| {
        let mut v = 0i64;
        ((vtbl.get_int)(list, key.as_ptr(), &mut v) == K_RESULT_OK).then_some(v)
    };
    assert_eq!(got_name, K_RESULT_OK);
    s.calls.borrow_mut().push((
        char16_to_string(&name),
        int(CHANNEL_NAME_LENGTH_KEY),
        int(CHANNEL_COLOR_KEY),
    ));
    K_RESULT_OK
}

static FAKE_INFO_LISTENER_VTBL: IInfoListenerVtbl = IInfoListenerVtbl {
    query_interface: fil_query_interface,
    add_ref: fil_add_ref,
    release: fil_release,
    set_channel_context_infos: fil_set_channel_context_infos,
};

#[test]
fn the_track_name_and_color_reach_a_vst3_info_listener_only_on_change() {
    use crate::plugin_gui::{PluginTrackInfo, TrackRole};
    let listener = new_fake_info_listener();
    let controller = new_fake_edit_controller_with_listener(listener);
    let mut gui = synthetic_gui(Vec::new(), Vec::new(), Some(controller));
    let calls = || unsafe {
        (*(listener as *mut FakeInfoListener))
            .calls
            .borrow()
            .clone()
    };

    let bass = PluginTrackInfo {
        name: "Bäss",
        color: Some(egui::Color32::from_rgb(0x12, 0x34, 0x56)),
        role: TrackRole::Track,
    };
    gui.set_track_info(&bass);
    gui.set_track_info(&bass);
    assert_eq!(
        calls(),
        vec![("Bäss".to_string(), Some(4), Some(0xFF12_3456))],
        "sent once, color as ARGB"
    );

    gui.set_track_info(&PluginTrackInfo {
        name: "Bus 1",
        color: None,
        role: TrackRole::Bus,
    });
    assert_eq!(
        calls()[1],
        ("Bus 1".to_string(), Some(5), None),
        "no color key for a track without one"
    );

    drop(gui);
    unsafe {
        assert_eq!(
            (*(listener as *mut FakeInfoListener))
                .ref_count
                .load(Ordering::Relaxed),
            1,
            "the host released its own reference"
        );
        release(listener);
    }
}

#[test]
fn a_vst3_perform_edit_is_clamped_to_the_normalized_range_and_a_nan_is_refused() {
    let control = EffectControl::new(
        "Gain".to_string(),
        Arc::new(AtomicF32::new(0.5)),
        0.0,
        1.0,
        0.5,
    );
    let mut gui = synthetic_gui(vec![control.clone()], vec![7], None);
    let perform = |gui: &mut Vst3Gui, value: f64| {
        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.perform_edit)(gui.host_handler_ptr, 7, value);
        }
        gui.pump();
    };
    perform(&mut gui, 7.0);
    assert_eq!(control.value.get(), 1.0, "clamped to the top");
    perform(&mut gui, f64::NAN);
    assert_eq!(control.value.get(), 1.0, "a NaN leaves the value alone");
    perform(&mut gui, 0.25);
    assert_eq!(control.value.get(), 0.25, "a later edit still lands");
}

#[test]
fn a_host_stream_refuses_a_seek_or_write_past_the_state_cap() {
    let mut stream = MemBStreamObj::new(vec![1, 2, 3]);
    let s = &mut stream as *mut MemBStreamObj as *mut c_void;
    unsafe {
        let vtbl = &*(*(s as *const *const IBStreamVtbl));
        let mut at = 0i64;
        assert_eq!((vtbl.seek)(s, i64::MAX, 0, &mut at), K_INVALID_ARGUMENT);
        assert_eq!((vtbl.seek)(s, 1, 2, &mut at), K_RESULT_OK, "end + 1");
        assert_eq!(at, 4);
        assert_eq!(
            (vtbl.seek)(s, i64::MAX, 1, &mut at),
            K_INVALID_ARGUMENT,
            "no overflow"
        );
        assert_eq!(
            (vtbl.seek)(s, i64::MIN, 2, &mut at),
            K_INVALID_ARGUMENT,
            "negative"
        );
        let cap = crate::plugin_source::MAX_PLUGIN_STATE_BYTES as i64;
        assert_eq!((vtbl.seek)(s, cap + 1, 0, &mut at), K_INVALID_ARGUMENT);
        assert_eq!(stream.data.len(), 3, "nothing was resized");
        let mut written = 0;
        assert_eq!((vtbl.seek)(s, cap, 0, &mut at), K_RESULT_OK);
        assert_eq!(
            (vtbl.write)(s, [0u8; 1].as_ptr().cast(), 1, &mut written),
            K_INVALID_ARGUMENT,
            "a write past the cap"
        );
        assert_eq!(stream.data.len(), 3);
    }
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
fn a_vst3_perform_edit_becomes_the_base() {
    use crate::atomic_value::{LANE_ABSOLUTE, LANE_ADJUST};
    let control = EffectControl::new(
        "Gain".to_string(),
        Arc::new(AtomicF32::new(0.2)),
        0.0,
        1.0,
        0.0,
    );
    control.heard.set_lanes(LANE_ADJUST);
    let mut gui = synthetic_gui(vec![control.clone()], vec![7], None);
    gui.params =
        ParamMirror::new(vec![control.value.clone()]).with_heard(vec![control.heard.clone()]);
    // An adjustment is running: the lane stamped block 5, which the mirror has seen.
    control.heard.stamp(&control.value, 5, 0.6);
    gui.params
        .queue_pending(&mut gui.params.in_flight(), 5, |_| {});
    assert!(gui.params.is_adjusted(0));
    let perform = |gui: &mut Box<Vst3Gui>, value: f64| {
        unsafe {
            let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
            (vtbl.perform_edit)(gui.host_handler_ptr, 7, value);
        }
        gui.pump();
    };
    assert_eq!(
        gui.adopt_plugin_param_value(0, 1e-6),
        None,
        "no poll adopts"
    );
    perform(&mut gui, 0.75);
    assert_eq!(control.value.get(), 0.75, "the edit is the base");
    assert!(
        !control.is_automation_overridden(),
        "no Absolute lane to latch"
    );
    control.heard.set_lanes(LANE_ADJUST | LANE_ABSOLUTE);
    perform(&mut gui, 0.4);
    assert_eq!(control.value.get(), 0.4);
    assert!(
        control.is_automation_overridden(),
        "an Absolute lane is latched"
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
fn reconcile_adopts_a_genuine_plugin_side_change() {
    let control = gain(0.3);
    let (mut synced, mut seen) = (0.3, 0.3);
    // The controller now reports 0.7; the host has written nothing since
    // the last sync.
    let result = reconcile_with_controller(0.7, &control, &mut synced, &mut seen, 1e-6);
    assert_eq!(result, ControllerSync::Adopted(0.7));
    assert_eq!(control.value.get(), 0.7);
    assert_eq!((synced, seen), (0.7, 0.7));
    assert!(
        control.is_automation_overridden(),
        "an adopted plugin-side change is a user edit"
    );
}

/// A knob or automation write the controller hasn't been given yet: the
/// controller's stale value is not the plugin's own change, and the write
/// goes to the controller instead.
#[test]
fn reconcile_pushes_a_host_write_instead_of_adopting_the_stale_value() {
    let control = gain(0.9);
    let (mut synced, mut seen) = (0.3, 0.3);
    let result = reconcile_with_controller(0.3, &control, &mut synced, &mut seen, 1e-6);
    assert_eq!(result, ControllerSync::PushToController(0.9));
    assert_eq!(control.value.get(), 0.9, "the host write survives");
    assert_eq!(synced, 0.9);
    assert!(!control.is_automation_overridden());
}

#[test]
fn reconcile_is_a_no_op_when_nothing_changed() {
    let control = gain(0.5);
    let (mut synced, mut seen) = (0.5, 0.5);
    let result = reconcile_with_controller(0.5, &control, &mut synced, &mut seen, 1e-6);
    assert_eq!(result, ControllerSync::InSync);
}

/// The whole main-thread path: `Vst3Gui` reads the controller and
/// adopts into the control, with no audio half involved.
#[test]
fn vst3_gui_adopts_a_controller_side_change() {
    let controller = new_fake_edit_controller();
    let control = gain(0.3);
    let mut gui = synthetic_gui(vec![control.clone()], vec![5], Some(controller));
    unsafe {
        let c = &*(controller as *const FakeEditController);
        c.set_calls.borrow_mut().push((5, 0.7));
    }
    let adopted = gui.adopt_plugin_param_value(0, 1e-6);
    assert!(adopted.is_some_and(|v| (v - 0.7).abs() < 1e-6));
    assert!((control.value.get() - 0.7).abs() < 1e-6);
    assert_eq!(gui.adopt_plugin_param_value(0, 1e-6), None, "adopted once");
}

/// A host write (a knob, automation) with the editor closed: the audio
/// half delivers it to the processor, but the controller only learns it
/// from the host. A poll in between must not read the controller's old
/// value as the plugin's own change (that reverted the knob and latched
/// the override); it hands the controller the write instead.
#[test]
fn a_host_write_the_controller_has_not_seen_is_pushed_not_adopted() {
    let controller = new_fake_edit_controller();
    unsafe {
        let c = &*(controller as *const FakeEditController);
        c.set_calls.borrow_mut().push((5, 0.3));
    }
    let control = gain(0.3);
    let mut gui = synthetic_gui(vec![control.clone()], vec![5], Some(controller));
    let params = ParamMirror::new(vec![control.value.clone()]);
    let mut in_flight = params.in_flight();
    control.value.set(0.9);
    let mut changes = ParamChangesObj::new(2, 0);
    push_param_changes(&mut changes, &[5], &params, 0, &mut in_flight);
    params.commit(&mut in_flight);
    assert_eq!(gui.adopt_plugin_param_value(0, 1e-6), None);
    assert_eq!(control.value.get(), 0.9, "the host write survives");
    assert!(!control.is_automation_overridden());
    assert_eq!(
        gui.live_param_value(0),
        Some(0.9f32 as f64),
        "the controller now has it"
    );
    assert_eq!(gui.adopt_plugin_param_value(0, 1e-6), None, "in sync");
}

/// The audio half's per-block diff sends only what moved, addressed by
/// `ParamID`, and once committed, not again.
#[test]
fn push_param_changes_sends_only_moved_params_and_records_them() {
    let atomics = vec![Arc::new(AtomicF32::new(0.2)), Arc::new(AtomicF32::new(0.1))];
    let params = ParamMirror::new(atomics.clone());
    let mut in_flight = params.in_flight();
    atomics[1].set(0.4);
    let mut changes = ParamChangesObj::new(2, 0);
    push_param_changes(&mut changes, &[10, 11], &params, 0, &mut in_flight);
    assert_eq!(changes.queues.len(), 1);
    assert_eq!(changes.queues[0].param_id, 11);
    assert_eq!(changes.queues[0].points().len(), 1);
    assert_eq!(changes.queues[0].points()[0].offset, 0);
    assert_eq!(changes.queues[0].points()[0].value, 0.4f32 as f64);
    params.commit(&mut in_flight);
    assert_eq!(params.delivered(1), Some(0.4));
    push_param_changes(&mut changes, &[10, 11], &params, 0, &mut in_flight);
    assert!(changes.queues.is_empty(), "nothing moved since");
}

/// `IComponentHandler2::setDirty(true)`, reached through the handler's
/// own `queryInterface` as a plugin would, counts one change in the
/// instance's dirty epoch once the GUI's per-frame pass drains it, with
/// the editor closed; `setDirty(false)` counts nothing.
#[test]
fn set_dirty_bumps_the_dirty_epoch() {
    let mut gui = synthetic_gui(vec![], vec![], None);
    let readouts = gui.readouts.clone();
    unsafe {
        let mut handler2: *mut c_void = std::ptr::null_mut();
        let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
        assert_eq!(
            (vtbl.query_interface)(
                gui.host_handler_ptr,
                &IID_ICOMPONENT_HANDLER2,
                &mut handler2
            ),
            K_RESULT_OK
        );
        let vtbl2 = &*(*(handler2 as *const *const IComponentHandler2Vtbl));
        assert_eq!((vtbl2.set_dirty)(handler2, 1), K_RESULT_OK);
        assert_eq!(readouts.state_dirty_epoch(), 1, "counted at once");
        (vtbl2.set_dirty)(handler2, 0);
        gui.tick();
        assert_eq!(
            readouts.state_dirty_epoch(),
            1,
            "setDirty(false) changes nothing"
        );
        (vtbl2.release)(handler2);
    }
}

/// A `setDirty(true)` raised during a host-initiated state load, even one
/// drained afterwards, is ignored; one raised after it counts.
#[test]
fn set_dirty_during_a_host_state_load_is_ignored() {
    let mut gui = synthetic_gui(vec![], vec![], None);
    let readouts = gui.readouts.clone();
    unsafe {
        let mut handler2: *mut c_void = std::ptr::null_mut();
        let vtbl = &*(*(gui.host_handler_ptr as *const *const IComponentHandlerVtbl));
        (vtbl.query_interface)(
            gui.host_handler_ptr,
            &IID_ICOMPONENT_HANDLER2,
            &mut handler2,
        );
        let vtbl2 = &*(*(handler2 as *const *const IComponentHandler2Vtbl));
        gui.while_host_loads_state(|_| {
            (vtbl2.set_dirty)(handler2, 1);
        });
        gui.tick();
        assert_eq!(readouts.state_dirty_epoch(), 0, "the load's own setDirty");
        (vtbl2.set_dirty)(handler2, 1);
        gui.tick();
        assert_eq!(readouts.state_dirty_epoch(), 1, "a later one counts");
        (vtbl2.release)(handler2);
    }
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

// ---- load_vst3's failure paths ---------------------------------------

/// A separate controller `load_vst3` initialized is terminated before its
/// release on a late load error; a same-object one is only released.
#[test]
fn a_failed_load_terminates_a_separate_controller() {
    for (is_separate, terminated) in [(true, 1), (false, 0)] {
        let controller = new_fake_edit_controller();
        let fake = unsafe { &*(controller as *mut FakeEditController) };
        fake.ref_count.fetch_add(1, Ordering::AcqRel); // kept alive to inspect
        unsafe { super::load::cleanup_controller(Some(controller), is_separate) };
        assert_eq!(fake.terminate_calls.load(Ordering::Relaxed), terminated);
        assert_eq!(fake.ref_count.load(Ordering::Relaxed), 1, "released once");
        unsafe { release(controller) };
    }
}

// ---- Frame teardown and the run loop's thread rule -------------------

/// How many of this process's open fds are the pipe `fd` belongs to: the
/// test's own ends plus any `dup` the fd waker holds. By inode, so fds
/// other tests open at the same time don't count.
fn open_fds_on_pipe_of(fd: i32) -> usize {
    let target = std::fs::read_link(format!("/proc/self/fd/{fd}")).expect("our own fd");
    std::fs::read_dir("/proc/self/fd")
        .expect("/proc/self/fd")
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|link| *link == target)
        .count()
}

fn handler_refs(handler: *mut c_void) -> u32 {
    unsafe {
        (*(handler as *const FakeEventHandler))
            .ref_count
            .load(Ordering::Relaxed)
    }
}

fn timer_refs(handler: *mut c_void) -> u32 {
    unsafe {
        (*(handler as *const FakeTimerHandler))
            .ref_count
            .load(Ordering::Relaxed)
    }
}

/// Dropping a `Vst3Gui` releases its host frame: the frame's run loop
/// goes with it, releasing every handler still registered (a plugin that
/// never unregisters them) and closing the fd waker's `dup` of each fd.
#[test]
fn dropping_a_vst3_gui_releases_its_frame_handlers_and_fd_watches() {
    unsafe {
        let gui = synthetic_gui(Vec::new(), Vec::new(), None);
        let run_loop = qi(gui.host_frame_ptr, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let (read, write) = pipe();
        let before = open_fds_on_pipe_of(read);
        let handler = new_fake_event_handler();
        let timer = new_fake_timer_handler();
        assert_eq!(
            (vtbl.register_event_handler)(run_loop, handler, read),
            K_RESULT_OK
        );
        assert_eq!((vtbl.register_timer)(run_loop, timer, 10), K_RESULT_OK);
        // The plugin's own `queryInterface` reference, given back as a
        // plugin does once it has registered.
        release(run_loop);
        assert_eq!((handler_refs(handler), timer_refs(timer)), (2, 2));
        assert_eq!(
            open_fds_on_pipe_of(read),
            before + 1,
            "the fd waker watches a dup of the registered fd"
        );

        drop(gui);

        assert_eq!(
            (handler_refs(handler), timer_refs(timer)),
            (1, 1),
            "the frame reached zero and released both handlers"
        );
        assert_eq!(
            open_fds_on_pipe_of(read),
            before,
            "the waker's dup was closed with its watch"
        );
        release(handler);
        release(timer);
        libc::close(read);
        libc::close(write);
    }
}

/// A frame whose refused-call warnings land in a queue of the test's own.
fn frame_with_own_log() -> (*mut c_void, &'static crate::plugin_log::LogQueue) {
    let queue: &'static crate::plugin_log::LogQueue =
        Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
    let frame = new_host_frame_raw(Arc::default(), "Test VST3");
    unsafe { (*(frame as *mut HostFrameObj)).guard.log = queue };
    (frame, queue)
}

/// Every `IRunLoop` callback from another thread than the one that built
/// the frame is refused with a warning and changes nothing: no
/// registration, no reference taken or given back.
#[test]
fn run_loop_calls_from_another_thread_are_refused_with_a_warning() {
    unsafe {
        let (frame, log) = frame_with_own_log();
        let run_loop = qi(frame, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let (read, write) = pipe();
        let handler = new_fake_event_handler();
        let timer = new_fake_timer_handler();
        // Registered on the right thread, to see an off-thread unregister
        // leave them be.
        let registered = new_fake_event_handler();
        let registered_timer = new_fake_timer_handler();
        (vtbl.register_event_handler)(run_loop, registered, read);
        (vtbl.register_timer)(run_loop, registered_timer, 10);

        let ptrs = [run_loop, handler, timer, registered, registered_timer].map(|p| p as usize);
        let results = std::thread::spawn(move || {
            let [run_loop, handler, timer, registered, registered_timer] =
                ptrs.map(|p| p as *mut c_void);
            let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
            [
                (vtbl.register_event_handler)(run_loop, handler, read),
                (vtbl.register_timer)(run_loop, timer, 10),
                (vtbl.unregister_event_handler)(run_loop, registered),
                (vtbl.unregister_timer)(run_loop, registered_timer),
            ]
        })
        .join()
        .expect("no panic");
        assert_eq!(results, [K_RESULT_FALSE; 4]);

        let services = &(*(frame as *const HostFrameObj)).services;
        assert!(services.has_fds() && services.has_timers());
        assert_eq!((handler_refs(handler), timer_refs(timer)), (1, 1));
        assert_eq!(
            (handler_refs(registered), timer_refs(registered_timer)),
            (2, 2)
        );
        let warnings: Vec<_> = std::iter::from_fn(|| log.pop()).collect();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(warnings.iter().all(|w| w.plugin == "Test VST3"
            && w.severity == clap_abi::CLAP_LOG_WARNING
            && w.text
                .contains("is [main-thread] but was called from another thread")));
        assert!(warnings[0]
            .text
            .starts_with("IRunLoop::registerEventHandler"));

        release(run_loop);
        release(frame);
        assert_eq!(
            (handler_refs(registered), timer_refs(registered_timer)),
            (1, 1)
        );
        for h in [handler, registered] {
            release(h);
        }
        for t in [timer, registered_timer] {
            release(t);
        }
        libc::close(read);
        libc::close(write);
    }
}

/// A panic inside any of the four `IRunLoop` callbacks is caught at the
/// `extern "C"` boundary (it would abort the process) and reported as
/// `kInternalError`, with nothing registered or released.
#[test]
fn a_panic_inside_a_run_loop_callback_is_caught() {
    use super::host_objects::run_loop_test_hooks::PANIC_INSIDE;
    unsafe {
        let frame = new_host_frame_raw(Arc::default(), "Test VST3");
        let run_loop = qi(frame, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let (read, write) = pipe();
        let handler = new_fake_event_handler();
        let timer = new_fake_timer_handler();
        (vtbl.register_timer)(run_loop, timer, 10);

        PANIC_INSIDE.with(|p| p.set(true));
        let results = [
            (vtbl.register_event_handler)(run_loop, handler, read),
            (vtbl.register_timer)(run_loop, handler, 10),
            (vtbl.unregister_event_handler)(run_loop, handler),
            (vtbl.unregister_timer)(run_loop, timer),
        ];
        PANIC_INSIDE.with(|p| p.set(false));
        assert_eq!(results, [K_INTERNAL_ERROR; 4]);
        let services = &(*(frame as *const HostFrameObj)).services;
        assert!(!services.has_fds() && services.has_timers());
        assert_eq!((handler_refs(handler), timer_refs(timer)), (1, 2));

        assert_eq!((vtbl.unregister_timer)(run_loop, timer), K_RESULT_OK);
        release(run_loop);
        release(frame);
        release(handler);
        release(timer);
        libc::close(read);
        libc::close(write);
    }
}

/// A handler whose fd was closed while still registered is told once
/// (`onFDIsSet`), dropped, and its registration's reference given back.
#[test]
fn a_handler_dropped_for_a_closed_fd_is_released() {
    unsafe {
        let frame = new_host_frame_raw(Arc::default(), "Test VST3");
        let run_loop = qi(frame, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let handler = new_fake_event_handler();
        // Past any descriptor table: stands in for one the plugin closed
        // (closing a real one could close another test's reused number).
        assert_eq!(
            (vtbl.register_event_handler)(run_loop, handler, 999_999),
            K_RESULT_OK
        );
        assert_eq!(handler_refs(handler), 2);
        pump_host_frame(frame);
        pump_host_frame(frame);
        assert_eq!((*(handler as *const FakeEventHandler)).calls.get(), 1);
        assert!(!(*(frame as *const HostFrameObj)).services.has_fds());
        assert_eq!(handler_refs(handler), 1, "the registration's reference");
        release(run_loop);
        release(frame);
        release(handler);
    }
}

// ---- The lists every process call carries ------------------------------

/// A plugin with no-op `IComponent`/`IAudioProcessor` vtables whose
/// `process` records what each call's event list held.
#[repr(C)]
struct FakeProcessor {
    vtbl: *const IAudioProcessorVtbl,
    /// Per call: the event list's event count, `None` for a null list.
    events_seen: RefCell<Vec<Option<i32>>>,
}

#[repr(C)]
struct FakeComponent {
    vtbl: *const IComponentVtbl,
}

unsafe extern "C" fn fake_qi(_: *mut c_void, _: *const TUid, obj: *mut *mut c_void) -> TResult {
    *obj = std::ptr::null_mut();
    K_NO_INTERFACE
}
unsafe extern "C" fn fake_ref(_: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn fake_ok(_: *mut c_void) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fake_ok_ptr(_: *mut c_void, _: *mut c_void) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fake_ok_flag(_: *mut c_void, _: TBool) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fake_ok_i32(_: *mut c_void, _: i32) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fake_zero(_: *mut c_void) -> u32 {
    0
}
unsafe extern "C" fn fp_set_bus_arrangements(
    _: *mut c_void,
    _: *mut u64,
    _: i32,
    _: *mut u64,
    _: i32,
) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fp_get_bus_arrangement(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: *mut u64,
) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn fp_setup_processing(_: *mut c_void, _: *mut ProcessSetup) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn fp_process(this: *mut c_void, data: *mut ProcessData) -> TResult {
    let fake = &*(this as *const FakeProcessor);
    let list = (*data).input_events;
    let seen = (!list.is_null()).then(|| {
        let vtbl = &*(*(list as *const *const IEventListVtbl));
        (vtbl.get_event_count)(list)
    });
    fake.events_seen.borrow_mut().push(seen);
    K_RESULT_OK
}
static FAKE_PROCESSOR_VTBL: IAudioProcessorVtbl = IAudioProcessorVtbl {
    query_interface: fake_qi,
    add_ref: fake_ref,
    release: fake_ref,
    set_bus_arrangements: fp_set_bus_arrangements,
    get_bus_arrangement: fp_get_bus_arrangement,
    can_process_sample_size: fake_ok_i32,
    get_latency_samples: fake_zero,
    setup_processing: fp_setup_processing,
    set_processing: fake_ok_flag,
    process: fp_process,
    get_tail_samples: fake_zero,
};
unsafe extern "C" fn fc_get_controller_class_id(_: *mut c_void, _: *mut TUid) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn fc_get_bus_count(_: *mut c_void, _: i32, _: i32) -> i32 {
    0
}
unsafe extern "C" fn fc_get_bus_info(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: i32,
    _: *mut BusInfo,
) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn fc_get_routing_info(
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn fc_activate_bus(_: *mut c_void, _: i32, _: i32, _: i32, _: TBool) -> TResult {
    K_RESULT_OK
}
static FAKE_COMPONENT_VTBL: IComponentVtbl = IComponentVtbl {
    query_interface: fake_qi,
    add_ref: fake_ref,
    release: fake_ref,
    initialize: fake_ok_ptr,
    terminate: fake_ok,
    get_controller_class_id: fc_get_controller_class_id,
    set_io_mode: fake_ok_i32,
    get_bus_count: fc_get_bus_count,
    get_bus_info: fc_get_bus_info,
    get_routing_info: fc_get_routing_info,
    activate_bus: fc_activate_bus,
    set_active: fake_ok_flag,
    set_state: fake_ok_ptr,
    get_state: fake_ok_ptr,
};

/// A `Vst3Core` around the fakes (leaked: the vtables return constant
/// reference counts), and the processor to read back.
fn fake_core() -> (Arc<Vst3Core>, &'static FakeProcessor) {
    let processor: &'static FakeProcessor = Box::leak(Box::new(FakeProcessor {
        vtbl: &FAKE_PROCESSOR_VTBL,
        events_seen: RefCell::new(Vec::new()),
    }));
    let component: &'static mut FakeComponent = Box::leak(Box::new(FakeComponent {
        vtbl: &FAKE_COMPONENT_VTBL,
    }));
    let lib = crate::platform::dylib::this();
    let core = Arc::new(Vst3Core::new(
        component as *mut FakeComponent as *mut c_void,
        processor as *const FakeProcessor as *mut c_void,
        &FAKE_PROCESSOR_VTBL,
        BusPlan::stereo_effect(),
        BusKind::Audio,
        48_000,
        64,
        ProcessorOutput::new(&[], Arc::default()),
        Arc::new(LeakedLibrary::new(lib)),
    ));
    (core, processor)
}

/// An effect's every block carries an event list, empty, never null:
/// u-he's plugins read it unchecked.
#[test]
fn a_vst3_effect_block_carries_an_empty_event_list() {
    let (core, processor) = fake_core();
    let mut effect = Vst3Effect::assemble(
        core,
        None,
        48_000,
        64,
        Vec::new(),
        ParamMirror::new(Vec::new()),
    );
    let mut buffer = vec![0.25f32; 64 * 2];
    effect.process(&mut buffer, 2, 48_000);
    effect.process(&mut buffer, 2, 48_000);
    assert_eq!(*processor.events_seen.borrow(), [Some(0), Some(0)]);
}

/// An instrument's list is never null either: with an event bus it carries
/// the block's notes, without one it goes empty.
#[test]
fn a_vst3_instrument_block_carries_its_notes_or_an_empty_list() {
    for (has_event_in, expected) in [(true, Some(1)), (false, Some(0))] {
        let (core, processor) = fake_core();
        let mut instrument = Vst3Instrument::assemble(
            core,
            None,
            48_000,
            64,
            has_event_in,
            Vec::new(),
            ParamMirror::new(Vec::new()),
            Vec::new(),
            MidiMap::empty(),
        );
        instrument.note_on(60, 100);
        let mut buffer = vec![0.0f32; 64 * 2];
        instrument.render(&mut buffer, 2, 48_000, 1.0, 1.0, &TransportInfo::default());
        assert_eq!(
            *processor.events_seen.borrow(),
            [expected],
            "event bus {has_event_in}"
        );
    }
}

// ---- V1: thread-safe, guarded component-handler and host objects ------

/// A component handler whose warnings land in a queue of the test's own.
fn handler_with_own_log() -> (
    *mut c_void,
    Arc<crate::plugin_readouts::PluginReadouts>,
    &'static crate::plugin_log::LogQueue,
) {
    let queue: &'static crate::plugin_log::LogQueue =
        Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
    let readouts: Arc<crate::plugin_readouts::PluginReadouts> = Arc::default();
    let handler = new_component_handler_raw(readouts.clone(), "Test VST3");
    unsafe { (*(handler as *mut HostComponentHandlerObj)).guard.log = queue };
    (handler, readouts, queue)
}

fn handler_vtbl(handler: *mut c_void) -> &'static IComponentHandlerVtbl {
    unsafe { &*(*(handler as *const *const IComponentHandlerVtbl)) }
}

/// Edits from another thread arrive in the order that thread made them,
/// and the pushing thread allocates nothing (it may be the audio thread).
#[test]
fn edits_from_another_thread_arrive_in_order_without_allocating() {
    let (handler, readouts, _log) = handler_with_own_log();
    let addr = handler as usize;
    let allocs = std::thread::spawn(move || {
        let handler = addr as *mut c_void;
        let vtbl = handler_vtbl(handler);
        let before = alloc_counter::thread_alloc_count();
        for i in 0..100u32 {
            unsafe {
                (vtbl.begin_edit)(handler, i);
                (vtbl.perform_edit)(handler, i, i as f64 / 100.0);
                (vtbl.end_edit)(handler, i);
            }
        }
        alloc_counter::thread_alloc_count() - before
    })
    .join()
    .unwrap();
    assert_eq!(allocs, 0);
    let edits = unsafe { &(*(handler as *const HostComponentHandlerObj)).edits };
    for i in 0..100u32 {
        assert_eq!(edits.pop(), Some(ComponentEdit::Begin(i)));
        assert_eq!(
            edits.pop(),
            Some(ComponentEdit::Perform(i, i as f64 / 100.0))
        );
        assert_eq!(edits.pop(), Some(ComponentEdit::End(i)));
    }
    assert_eq!(edits.pop(), None);
    assert_ne!(
        readouts.take_attention() & crate::plugin_readouts::ATTENTION_PARAM_EDIT,
        0
    );
    unsafe { release(handler) };
}

/// Eight threads each sending 100 edits to a draining main thread: every
/// edit arrives, in each thread's own order, or the loss is counted.
#[test]
fn edits_from_many_threads_all_arrive_or_are_counted() {
    let (handler, _readouts, _log) = handler_with_own_log();
    let addr = handler as usize;
    let threads: Vec<_> = (0..8u32)
        .map(|t| {
            std::thread::spawn(move || {
                let handler = addr as *mut c_void;
                for i in 0..100u32 {
                    unsafe { (handler_vtbl(handler).perform_edit)(handler, t, i as f64) };
                }
            })
        })
        .collect();
    let edits = unsafe { &(*(handler as *const HostComponentHandlerObj)).edits };
    let mut next = [0.0f64; 8];
    let mut received = 0;
    let drain = |next: &mut [f64; 8], received: &mut usize| {
        while let Some(ComponentEdit::Perform(t, v)) = edits.pop() {
            assert!(v >= next[t as usize], "thread {t} out of order");
            next[t as usize] = v;
            *received += 1;
        }
    };
    for t in threads {
        drain(&mut next, &mut received);
        t.join().unwrap();
    }
    drain(&mut next, &mut received);
    assert_eq!(received + edits.take_dropped(), 800);
    unsafe { release(handler) };
}

/// `performEdit` from a thread other than the one that built the handler
/// is accepted, with exactly one warning however many calls follow.
#[test]
fn perform_edit_off_the_main_thread_is_accepted_with_one_warning() {
    let (handler, _readouts, log) = handler_with_own_log();
    let addr = handler as usize;
    let results = std::thread::spawn(move || {
        let handler = addr as *mut c_void;
        let vtbl = handler_vtbl(handler);
        unsafe {
            [
                (vtbl.perform_edit)(handler, 1, 0.1),
                (vtbl.perform_edit)(handler, 1, 0.2),
            ]
        }
    })
    .join()
    .unwrap();
    assert_eq!(results, [K_RESULT_OK; 2]);
    let edits = unsafe { &(*(handler as *const HostComponentHandlerObj)).edits };
    assert_eq!(edits.pop(), Some(ComponentEdit::Perform(1, 0.1)));
    assert_eq!(edits.pop(), Some(ComponentEdit::Perform(1, 0.2)));
    let warnings: Vec<_> = std::iter::from_fn(|| log.pop()).collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].text.starts_with("performEdit"));
    unsafe { release(handler) };
}

/// A full queue drops (and counts) the overflow, warns once, and the next
/// drain unlatches every control and applies what did fit.
#[test]
fn a_full_edit_queue_drops_warns_once_and_resyncs() {
    let control = EffectControl::new(
        "Gain".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        1.0,
        0.0,
    );
    let mut gui = synthetic_gui(vec![control.clone()], vec![7], None);
    let log: &'static crate::plugin_log::LogQueue =
        Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
    let handler = gui.host_handler_ptr;
    unsafe { (*(handler as *mut HostComponentHandlerObj)).guard.log = log };
    let vtbl = handler_vtbl(handler);
    unsafe { (vtbl.begin_edit)(handler, 7) };
    for _ in 0..(EDIT_CAPACITY + 50) {
        unsafe { (vtbl.perform_edit)(handler, 7, 0.5) };
    }
    let warnings: Vec<_> = std::iter::from_fn(|| log.pop()).collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].text.contains("faster than the host takes"));
    gui.pump();
    assert!(
        !control.is_user_controlled(),
        "a lost End must not leave the control latched"
    );
    assert_eq!(control.value.get(), 0.5, "the edits that fit were applied");
}

/// A panic inside any handler or frame callback is caught at the
/// `extern "C"` boundary and reported as `kInternalError`, with nothing
/// queued.
#[test]
fn a_panic_inside_a_handler_or_frame_callback_is_caught() {
    use super::host_objects::run_loop_test_hooks::PANIC_INSIDE;
    unsafe {
        let (handler, _readouts, _log) = handler_with_own_log();
        let vtbl = handler_vtbl(handler);
        let mut handler2: *mut c_void = std::ptr::null_mut();
        (vtbl.query_interface)(handler, &IID_ICOMPONENT_HANDLER2, &mut handler2);
        let vtbl2 = &*(*(handler2 as *const *const IComponentHandler2Vtbl));
        let frame = new_host_frame_raw(Arc::default(), "Test VST3");
        let frame_vtbl = &*(*(frame as *const *const IPlugFrameVtbl));
        let mut rect = ViewRect::default();

        PANIC_INSIDE.with(|p| p.set(true));
        let results = [
            (vtbl.begin_edit)(handler, 1),
            (vtbl.perform_edit)(handler, 1, 0.5),
            (vtbl.end_edit)(handler, 1),
            (vtbl.restart_component)(handler, RESTART_LATENCY_CHANGED),
            (vtbl2.set_dirty)(handler2, 1),
            (vtbl2.request_open_editor)(handler2, std::ptr::null()),
            (vtbl2.start_group_edit)(handler2),
            (vtbl2.finish_group_edit)(handler2),
            (frame_vtbl.resize_view)(frame, std::ptr::null_mut(), &mut rect),
        ];
        PANIC_INSIDE.with(|p| p.set(false));
        assert_eq!(results, [K_INTERNAL_ERROR; 9]);
        let h = &*(handler as *const HostComponentHandlerObj);
        assert_eq!(h.edits.pop(), None);
        assert_eq!(h.restart_flags.load(Ordering::Relaxed), 0);
        assert!((*(frame as *const HostFrameObj))
            .sizing
            .pending_resize
            .get()
            .is_none());

        (vtbl2.release)(handler2);
        release(handler);
        release(frame);
    }
}

/// Null arguments are refused with `kInvalidArgument`, never dereferenced.
#[test]
fn null_arguments_to_host_objects_are_refused() {
    unsafe {
        let (handler, _readouts, _log) = handler_with_own_log();
        let mut out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (handler_vtbl(handler).query_interface)(handler, std::ptr::null(), &mut out),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (handler_vtbl(handler).query_interface)(
                handler,
                &IID_ICOMPONENT_HANDLER,
                std::ptr::null_mut()
            ),
            K_INVALID_ARGUMENT
        );
        release(handler);

        let frame = new_host_frame_raw(Arc::default(), "Test VST3");
        let frame_vtbl = &*(*(frame as *const *const IPlugFrameVtbl));
        assert_eq!(
            (frame_vtbl.resize_view)(frame, std::ptr::null_mut(), std::ptr::null_mut()),
            K_INVALID_ARGUMENT
        );
        release(frame);

        let app = new_host_application_raw("Test VST3");
        let app_vtbl = &*(*(app as *const *const IHostApplicationVtbl));
        assert_eq!(
            (app_vtbl.get_name)(app, std::ptr::null_mut()),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (app_vtbl.create_instance)(app, std::ptr::null(), &IID_IMESSAGE, &mut out),
            K_INVALID_ARGUMENT
        );
        release(app);

        let list = HostAttributeListObj::new_raw();
        let list_vtbl = &*(*(list as *const *const IAttributeListVtbl));
        assert_eq!(
            (list_vtbl.get_int)(list, c"x".as_ptr().cast::<u8>(), std::ptr::null_mut()),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (list_vtbl.set_int)(list, std::ptr::null(), 1),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (list_vtbl.set_string)(list, c"x".as_ptr().cast::<u8>(), std::ptr::null()),
            K_INVALID_ARGUMENT
        );
        release(list);

        let mut stream = MemBStreamObj {
            vtbl: &MEM_BSTREAM_VTBL,
            data: vec![1, 2, 3],
            pos: 0,
        };
        let s = &mut stream as *mut MemBStreamObj as *mut c_void;
        let stream_vtbl = &*(*(s as *const *const IBStreamVtbl));
        let mut n = 0;
        assert_eq!(
            (stream_vtbl.read)(s, std::ptr::null_mut(), 3, &mut n),
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            (stream_vtbl.write)(s, std::ptr::null(), 3, &mut n),
            K_INVALID_ARGUMENT
        );
    }
}

/// `restartComponent` from another thread ORs its flags into the bitmask
/// and asks for attention; `service_restart` then drains it. With no
/// plugin behind this GUI no cycle can run (the fake-plugin tests in
/// `restart_tests.rs` cover the cycle itself).
#[test]
fn a_restart_from_another_thread_sets_its_bits_and_is_served() {
    let mut gui = synthetic_gui(vec![], vec![], None);
    let handler = gui.host_handler_ptr as usize;
    std::thread::spawn(move || {
        let handler = handler as *mut c_void;
        unsafe {
            (handler_vtbl(handler).restart_component)(handler, RESTART_LATENCY_CHANGED);
            (handler_vtbl(handler).restart_component)(handler, RESTART_PARAM_VALUES_CHANGED);
        }
    })
    .join()
    .unwrap();
    let h = unsafe { &*(gui.host_handler_ptr as *const HostComponentHandlerObj) };
    assert_eq!(
        h.restart_flags.load(Ordering::Relaxed),
        RESTART_LATENCY_CHANGED | RESTART_PARAM_VALUES_CHANGED
    );
    let bits = gui.readouts.take_attention();
    assert_ne!(bits & crate::plugin_readouts::ATTENTION_RESTART, 0);
    let ctx = crate::plugin_gui::RestartContext {
        heartbeat: None,
        with_audio_lock: &|_| false,
    };
    assert!(gui.service_restart(&ctx).is_none());
    assert_eq!(h.restart_flags.load(Ordering::Relaxed), 0, "drained");
}

/// `IHostApplication` answers `IPlugInterfaceSupport` with exactly the
/// interfaces the host implements (not the run loop, which only a frame
/// offers), and `createInstance` honours `iid` and makes attribute lists too.
#[test]
fn host_application_answers_interface_support_and_creates_objects() {
    unsafe {
        let app = new_host_application_raw("Test VST3");
        let support = qi(app, &IID_IPLUG_INTERFACE_SUPPORT).expect("IPlugInterfaceSupport");
        let vtbl = &*(*(support as *const *const IPlugInterfaceSupportVtbl));
        for yes in [IID_ICOMPONENT_HANDLER, IID_IPLUG_FRAME] {
            assert_eq!(
                (vtbl.is_plug_interface_supported)(support, &yes),
                K_RESULT_TRUE
            );
        }
        for no in [IID_IEDIT_CONTROLLER, IID_IPLUG_VIEW, IID_LINUX_IRUN_LOOP] {
            assert_eq!(
                (vtbl.is_plug_interface_supported)(support, &no),
                K_RESULT_FALSE
            );
        }
        let app_vtbl = &*(*(app as *const *const IHostApplicationVtbl));
        let mut list: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (app_vtbl.create_instance)(app, &IID_IATTRIBUTE_LIST, &IID_IATTRIBUTE_LIST, &mut list),
            K_RESULT_OK
        );
        assert!(!list.is_null());
        let mut wrong: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            (app_vtbl.create_instance)(app, &IID_IMESSAGE, &IID_IATTRIBUTE_LIST, &mut wrong),
            K_NO_INTERFACE,
            "a message is not an attribute list"
        );
        assert!(wrong.is_null());
        release(list);
        release(support);
        release(app);
    }
}

/// The host application answers `Linux::IRunLoop` once linked to the instance's frame, with
/// that frame's own run loop (sforzando asks its host context for one); before, it does
/// not. It keeps the frame alive until the host application goes.
#[test]
fn the_host_application_answers_the_frames_run_loop_once_linked() {
    unsafe {
        let app = new_host_application_raw("Test VST3");
        assert!(qi(app, &IID_LINUX_IRUN_LOOP).is_none(), "no frame yet");
        let frame_ptr = new_host_frame_raw(Arc::default(), "Test VST3");
        link_run_loop(app, frame_ptr);
        let run_loop = qi(app, &IID_LINUX_IRUN_LOOP).expect("IRunLoop from the host app");
        let from_frame = qi(frame_ptr, &IID_LINUX_IRUN_LOOP).expect("IRunLoop");
        assert_eq!(run_loop, from_frame, "the frame's own run loop");
        release(from_frame);

        let vtbl = &*(*(run_loop as *const *const IRunLoopVtbl));
        let timer = new_fake_timer_handler();
        assert_eq!((vtbl.register_timer)(run_loop, timer, 50), K_RESULT_OK);
        assert!(
            pump_host_frame(frame_ptr).is_some(),
            "the frame services it"
        );
        assert_eq!((vtbl.unregister_timer)(run_loop, timer), K_RESULT_OK);
        release(timer);
        release(run_loop);

        // The editor side lets go first; the host application still holds the frame.
        release(frame_ptr);
        let run_loop = qi(app, &IID_LINUX_IRUN_LOOP).expect("the frame lives on");
        release(run_loop);
        unlink_run_loop(app);
        assert!(qi(app, &IID_LINUX_IRUN_LOOP).is_none(), "unlinked");
        release(app);
    }
}
