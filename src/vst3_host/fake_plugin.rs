//! A VST3 plugin written in the test itself, for host behaviour no real
//! plugin can be told to show: failing any one call on cue, and a call
//! log to check the lifecycle order against. It is created through a fake
//! `IPluginFactory` and `load_from_factory`, so the host structs it is
//! handed are the ones a real load builds. Combined (one object is
//! component, processor and controller) or split (a second object is the
//! controller); two parameters; a stereo output bus plus, per config, a
//! stereo audio input or an event input.
//!
//! Ownership: every object holds its own `Arc<FakeState>` until its
//! reference count reaches 0, and the counts live in the state, so a test
//! can read "refcounts back to 0" after the last release and dropping the
//! test's handle first cannot leave a dangling pointer. The state the
//! plugin was handed (`setState`) is owned by the state until then.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::Mutex;

pub(crate) const COMPONENT_CID: TUid = [1; 16];
pub(super) const CONTROLLER_CID: TUid = [2; 16];
/// Parameter ids, in the controller's order.
pub(super) const PARAM_IDS: [u32; 2] = [100, 200];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    /// Component, processor and controller in one object.
    Combined,
    /// The component and processor half of a split class.
    SplitComponent,
    /// The separate controller of a split class.
    SplitController,
}

pub(super) struct FakeConfig {
    pub split: bool,
    /// An audio input bus (an effect) rather than an event input (an instrument).
    pub audio_in: bool,
}

/// The buses the fake declares. Channel counts change when the host's
/// `setBusArrangements` is accepted.
#[derive(Clone, Debug, Default)]
pub(super) struct FakeLayout {
    /// Audio inputs: (channels, bus type).
    pub audio_in: Vec<(i32, i32)>,
    pub audio_out: Vec<i32>,
    pub event_in: i32,
    pub event_out: i32,
    /// `setBusArrangements` answers `kResultFalse` and changes nothing.
    pub refuse_arrangement: bool,
}

/// One audio bus as `process` saw it.
#[derive(Clone, Debug)]
pub(super) struct BusSeen {
    pub channels: i32,
    pub silence_flags: u64,
    /// Every channel pointer non-null.
    pub non_null: bool,
    /// The first samples of each channel.
    pub samples: Vec<Vec<f32>>,
}

/// Every audio bus of one `process` call.
#[derive(Clone, Debug)]
pub(super) struct BlockBuses {
    pub inputs: Vec<BusSeen>,
    pub outputs: Vec<BusSeen>,
}

/// What one `process` call carried.
#[derive(Clone, Copy, Debug)]
pub(super) struct ProcessSeen {
    pub num_samples: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    /// The bus lists and the context were non-null.
    pub lists_non_null: bool,
    /// Channels of `inputs[0]` / `outputs[0]`, read whatever the counts say.
    pub in0_channels: i32,
    pub out0_channels: i32,
    pub context: Option<ProcessContext>,
    /// `ProcessData::process_mode`.
    pub process_mode: i32,
}

/// One event of a block, as `getEvent` gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EventSeen {
    pub offset: i32,
    pub is_on: bool,
    pub channel: i16,
    pub pitch: i16,
    pub velocity: f32,
    pub flags: u16,
}

/// A block's parameter queues (id and its (offset, value) points, in the
/// list's order) and its events.
#[derive(Clone, Debug, Default)]
pub(super) struct BlockSeen {
    pub params: Vec<(u32, Vec<(i32, f64)>)>,
    pub events: Vec<EventSeen>,
}

impl BlockSeen {
    /// The points on `id`, if the block had a queue for it.
    pub(super) fn points(&self, id: u32) -> Option<&[(i32, f64)]> {
        self.params
            .iter()
            .find(|(queue_id, _)| *queue_id == id)
            .map(|(_, points)| points.as_slice())
    }
}

#[derive(Default)]
pub(super) struct FakeState {
    /// `"<object>.<call>"` per call, in order. Objects: `factory`,
    /// `component`, `processor`, `controller`.
    log: Mutex<Vec<String>>,
    /// The call named here (`"component.initialize"`, ...) returns an
    /// error instead of succeeding.
    fail: Mutex<Option<&'static str>>,
    /// References held on the component object and the controller object
    /// (the same object when combined, counted in the first).
    refs: [AtomicI32; 2],
    /// What the plugin was last handed through `setState` /
    /// `setComponentState`, and its controller state.
    pub component_state: Mutex<Vec<u8>>,
    pub controller_state: Mutex<Vec<u8>>,
    /// The controller's parameter values.
    pub values: Mutex<[f64; 2]>,
    /// The host's `IComponentHandler` as `setComponentHandler` last got it.
    handler: AtomicUsize,
    /// A plugin that is noisy while it loads (JUCE's way): during
    /// `setState` and `setActive(1)` it raises these `restartComponent`
    /// flags, and during `setState` also a `beginEdit` on the first param.
    pub restart_on_load: AtomicI32,
    pub edit_on_load: AtomicBool,
    /// Every `process` the plugin got, in order (a test reads them).
    pub processes: Mutex<Vec<ProcessSeen>>,
    /// The `process_mode` of every `setupProcessing`, in order.
    pub setup_modes: Mutex<Vec<i32>>,
    /// Makes `process` do nothing at all (no record, no allocation) and
    /// stops the call log, so a test can count the host's own allocations.
    pub quiet: AtomicBool,
    /// The declared buses (`new` derives them from the config).
    pub layout: Mutex<FakeLayout>,
    /// The arrangements the host last asked for, inputs then outputs.
    pub requested: Mutex<Vec<u64>>,
    /// Record each block's buses in `bus_blocks`.
    pub record_buses: AtomicBool,
    pub bus_blocks: Mutex<Vec<BlockBuses>>,
    /// The value the plugin writes to every output channel (None: leaves
    /// them alone).
    pub out_fill: Mutex<Option<f32>>,
    /// The plugin writes 9.0 over every input channel after reading it.
    pub scribble_inputs: AtomicBool,
    /// What `getLatencySamples` answers.
    pub latency: AtomicU32,
    /// What `getTailSamples` answers.
    pub tail: AtomicU32,
    /// A one-shot voice: each note-on, from its own frame, writes a ramp
    /// from 1.0 down to 0 over `VOICE_FRAMES` to every output channel
    /// (over anything else written there). Frames since the last note-on.
    pub voice: AtomicBool,
    voice_pos: Mutex<Option<u32>>,
    /// `restartComponent` flags the next `process` raises (once).
    pub restart_in_process: AtomicI32,
    /// What `IMidiMapping` maps on event bus 0: ((channel, controller),
    /// `ParamID`); anything else is unmapped.
    pub midi_mapping: Mutex<Vec<((i16, i16), u32)>>,
    /// `getMidiControllerAssignment` calls (not in the call log: a table
    /// is 2080 of them).
    pub midi_mapping_queries: AtomicUsize,
    /// Every parameter's `ParameterInfo.flags`.
    pub param_flags: AtomicI32,
    /// Record each block's parameter points and events in `blocks_seen`.
    pub record_midi: AtomicBool,
    pub blocks_seen: Mutex<Vec<BlockSeen>>,
    /// Every `process` copies each input event, `echo_times` times, to the
    /// host's `outputEvents` (when non-null; quiet or not, allocating
    /// nothing), as an arpeggiator with an event output bus
    /// (`FakeLayout::event_out`) sends notes. 0: echoes nothing.
    pub echo_times: AtomicUsize,
    /// Appended to every parameter title.
    pub title_suffix: Mutex<String>,
    /// A third parameter (id 300) appears in the list.
    pub extra_param: AtomicBool,
    /// What every `process` reports through the host's output parameter
    /// changes, as `(ParamID, offset, value)` points in order (quiet or
    /// not), and how many of those calls the host refused.
    pub out_points: Mutex<Vec<(u32, i32, f64)>>,
    pub out_refused: AtomicUsize,
    /// Per parameter (by index): its `stepCount`, flags added to
    /// `param_flags`, and `unitId`. A parameter past the list has none.
    pub param_presentation: Mutex<Vec<(i32, i32, i32)>>,
    /// The units `IUnitInfo` lists, as (id, parent id, name); the
    /// controller offers `IUnitInfo` only when there are some.
    pub units: Mutex<Vec<(i32, i32, &'static str)>>,
    /// `getParamStringByValue` answers "<id>=<value, 2 decimals>" and
    /// `getParamValueByString` reads that back; otherwise neither is
    /// implemented. Calls of the first are counted.
    pub value_text: AtomicBool,
    pub text_queries: AtomicUsize,
    /// The editor view (`createView`): see `FakeViewConfig`. `None`: no
    /// view. Its calls go to the call log as `view.*`.
    pub view: Mutex<Option<FakeViewConfig>>,
    /// The view's size, as `getSize` answers it.
    pub view_size: Mutex<(i32, i32)>,
    /// The size the view's content is laid out at: what `createView` made
    /// it, then every `onSize` (a JUCE editor's wrapper component follows
    /// only the host's `onSize`, not its own `resizeView`).
    pub drawn_size: Mutex<(i32, i32)>,
    /// The frame the view was handed (`setFrame`), and references held on
    /// the view.
    view_frame: AtomicUsize,
    view_refs: AtomicI32,
    split: bool,
}

/// How the fake's editor view behaves.
#[derive(Clone, Copy, Debug)]
pub(super) struct FakeViewConfig {
    /// `getSize` before any scale.
    pub size: (i32, i32),
    pub resizable: bool,
    /// Offers `IPlugViewContentScaleSupport`, and grows by the factor (a
    /// JUCE editor's way): `getSize` then answers `size` times it.
    pub content_scale: bool,
    /// `checkSizeConstraint` rounds each side down to a multiple of this.
    pub step: i32,
    /// From inside `onSize`, asks `resizeView` for 10 px more each way
    /// (logged with the frame's answer).
    pub resize_from_on_size: bool,
    /// A JUCE 8 editor's way: asks `resizeView` for its size when the
    /// content scale changes it and again from inside `attached`.
    pub juce_resize: bool,
    /// `onKeyDown` answers `kResultTrue` (a VSTGUI view using the key);
    /// otherwise `kResultFalse`, as a JUCE view always does.
    pub consumes_keys: bool,
}

impl FakeViewConfig {
    pub(super) fn resizable(size: (i32, i32)) -> Self {
        Self {
            size,
            resizable: true,
            content_scale: false,
            step: 1,
            resize_from_on_size: false,
            juce_resize: false,
            consumes_keys: false,
        }
    }

    /// A fixed-size JUCE editor (RipplerX): grows by the content scale and
    /// asks `resizeView` for it, before and from inside `attached`.
    pub(super) fn juce_fixed(size: (i32, i32)) -> Self {
        Self {
            resizable: false,
            content_scale: true,
            juce_resize: true,
            ..Self::resizable(size)
        }
    }
}

fn arrangement_for(channels: i32) -> u64 {
    match channels {
        1 => SPEAKER_ARR_MONO,
        n => (1u64 << n) - 1,
    }
}

impl FakeState {
    pub(super) fn new(config: FakeConfig) -> Arc<FakeState> {
        Arc::new(FakeState {
            split: config.split,
            layout: Mutex::new(FakeLayout {
                audio_in: if config.audio_in {
                    vec![(2, BUS_TYPE_MAIN)]
                } else {
                    Vec::new()
                },
                audio_out: vec![2],
                event_in: !config.audio_in as i32,
                event_out: 0,
                refuse_arrangement: false,
            }),
            values: Mutex::new([0.25, 0.75]),
            ..Default::default()
        })
    }

    pub(super) fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub(super) fn position(&self, call: &str) -> usize {
        self.calls()
            .iter()
            .position(|c| c == call)
            .unwrap_or_else(|| panic!("{call} not called: {:?}", self.calls()))
    }

    pub(super) fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }

    pub(super) fn set_fail(&self, call: &'static str) {
        *self.fail.lock().unwrap() = Some(call);
    }

    pub(super) fn clear_fail(&self) {
        *self.fail.lock().unwrap() = None;
    }

    /// Both objects fully released.
    pub(super) fn all_released(&self) -> bool {
        self.refs.iter().all(|r| r.load(Ordering::SeqCst) == 0)
            && self.view_refs.load(Ordering::SeqCst) == 0
    }

    /// The view asks the host's frame for `size` (`resizeView`), as a
    /// plugin resizing its own editor would; the frame's answer.
    pub(super) fn view_requests_resize(&self, size: (i32, i32)) -> TResult {
        let frame = self.view_frame.load(Ordering::SeqCst) as *mut c_void;
        assert!(!frame.is_null(), "no frame set on the view");
        unsafe { request_resize(frame, size) }
    }

    /// `resizeView` for the size `getSize` answers, logged with the
    /// frame's answer and `when`; nothing without a frame.
    unsafe fn request_own_size(&self, when: &str) {
        let frame = self.view_frame.load(Ordering::SeqCst) as *mut c_void;
        if frame.is_null() {
            return;
        }
        let size = *self.view_size.lock().unwrap();
        let answer = request_resize(frame, size);
        self.note(&format!("view.resizeView {when} = {answer}"));
    }

    /// What a noisy plugin does through the host's handler while loading.
    unsafe fn chatter(&self, during_state: bool) {
        let handler = self.handler.load(Ordering::SeqCst) as *mut c_void;
        if handler.is_null() {
            return;
        }
        let vtbl = &*(*(handler as *const *const IComponentHandlerVtbl));
        if during_state && self.edit_on_load.load(Ordering::SeqCst) {
            (vtbl.begin_edit)(handler, PARAM_IDS[0]);
        }
        let flags = self.restart_on_load.load(Ordering::SeqCst);
        if flags != 0 {
            (vtbl.restart_component)(handler, flags);
        }
    }

    /// `restartComponent(flags)` through the host's handler, as the plugin
    /// would call it (from whatever thread calls this).
    pub(super) fn request_restart(&self, flags: i32) {
        let handler = self.handler.load(Ordering::SeqCst) as *mut c_void;
        assert!(!handler.is_null(), "no handler installed");
        unsafe {
            let vtbl = &*(*(handler as *const *const IComponentHandlerVtbl));
            assert_eq!((vtbl.restart_component)(handler, flags), K_RESULT_OK);
        }
    }

    fn note(&self, call: &str) {
        if self.quiet.load(Ordering::Relaxed) {
            return;
        }
        self.log.lock().unwrap().push(call.to_string());
    }

    /// Logs `call`; the result it must return.
    fn call(&self, call: &str) -> TResult {
        self.note(call);
        if *self.fail.lock().unwrap() == Some(call) {
            K_INTERNAL_ERROR
        } else {
            K_RESULT_OK
        }
    }
}

#[repr(C)]
struct FakeObj {
    component: *const IComponentVtbl,
    processor: *const IAudioProcessorVtbl,
    controller: *const IEditControllerVtbl,
    connection: *const IConnectionPointVtbl,
    midi_mapping: *const IMidiMappingVtbl,
    unit_info: *const IUnitInfoVtbl,
    role: Role,
    state: Arc<FakeState>,
}

const PROCESSOR_OFFSET: usize = std::mem::offset_of!(FakeObj, processor);
const CONTROLLER_OFFSET: usize = std::mem::offset_of!(FakeObj, controller);
const CONNECTION_OFFSET: usize = std::mem::offset_of!(FakeObj, connection);
const MIDI_MAPPING_OFFSET: usize = std::mem::offset_of!(FakeObj, midi_mapping);
const UNIT_INFO_OFFSET: usize = std::mem::offset_of!(FakeObj, unit_info);

unsafe fn obj<'a>(this: *mut c_void, offset: usize) -> &'a FakeObj {
    &*((this as *mut u8).sub(offset) as *const FakeObj)
}

impl FakeObj {
    fn ref_slot(&self) -> &AtomicI32 {
        match self.role {
            Role::SplitController => &self.state.refs[1],
            _ => &self.state.refs[0],
        }
    }

    fn has_component(&self) -> bool {
        self.role != Role::SplitController
    }

    fn has_controller(&self) -> bool {
        self.role != Role::SplitComponent
    }
}

/// Creates the plugin's object for `role`, with one reference.
fn new_obj(state: &Arc<FakeState>, role: Role) -> *mut c_void {
    let obj = Box::new(FakeObj {
        component: &COMPONENT_VTBL,
        processor: &PROCESSOR_VTBL,
        controller: &CONTROLLER_VTBL,
        connection: &CONNECTION_VTBL,
        midi_mapping: &MIDI_MAPPING_VTBL,
        unit_info: &UNIT_INFO_VTBL,
        role,
        state: state.clone(),
    });
    obj.ref_slot().store(1, Ordering::SeqCst);
    Box::into_raw(obj) as *mut c_void
}

unsafe fn add_ref_at(this: *mut c_void, offset: usize) -> u32 {
    (obj(this, offset).ref_slot().fetch_add(1, Ordering::SeqCst) + 1) as u32
}

unsafe fn release_at(this: *mut c_void, offset: usize) -> u32 {
    let base = (this as *mut u8).sub(offset) as *mut FakeObj;
    let left = (*base).ref_slot().fetch_sub(1, Ordering::SeqCst) - 1;
    assert!(left >= 0, "fake VST3 object released too often");
    if left == 0 {
        let name = if (*base).role == Role::SplitController {
            "controller.destroyed"
        } else {
            "component.destroyed"
        };
        (*base).state.note(name);
        drop(Box::from_raw(base));
    }
    left as u32
}

/// `queryInterface` for the interface whose sub-object is at `offset`.
unsafe fn query(
    this: *mut c_void,
    offset: usize,
    iid: *const TUid,
    out: *mut *mut c_void,
) -> TResult {
    let o = obj(this, offset);
    let want = *iid;
    let base = o as *const FakeObj as *mut u8;
    let field = |off: usize| base.add(off) as *mut c_void;
    let found = if want == IID_FUNKNOWN {
        Some(this)
    } else if want == IID_ICOMPONENT && o.has_component() {
        Some(field(0))
    } else if want == IID_IAUDIO_PROCESSOR && o.has_component() {
        Some(field(PROCESSOR_OFFSET))
    } else if want == IID_IEDIT_CONTROLLER && o.has_controller() {
        Some(field(CONTROLLER_OFFSET))
    } else if want == IID_ICONNECTION_POINT && o.state.split {
        Some(field(CONNECTION_OFFSET))
    } else if want == IID_IMIDI_MAPPING && o.has_controller() {
        Some(field(MIDI_MAPPING_OFFSET))
    } else if want == IID_IUNIT_INFO
        && o.has_controller()
        && !o.state.units.lock().unwrap().is_empty()
    {
        Some(field(UNIT_INFO_OFFSET))
    } else {
        None
    };
    match found {
        Some(p) => {
            add_ref_at(this, offset);
            *out = p;
            K_RESULT_OK
        }
        None => {
            *out = std::ptr::null_mut();
            K_NO_INTERFACE
        }
    }
}

macro_rules! unknown_fns {
    ($q:ident, $a:ident, $r:ident, $off:expr) => {
        unsafe extern "C" fn $q(
            this: *mut c_void,
            iid: *const TUid,
            out: *mut *mut c_void,
        ) -> TResult {
            query(this, $off, iid, out)
        }
        unsafe extern "C" fn $a(this: *mut c_void) -> u32 {
            add_ref_at(this, $off)
        }
        unsafe extern "C" fn $r(this: *mut c_void) -> u32 {
            release_at(this, $off)
        }
    };
}
unknown_fns!(comp_qi, comp_add_ref, comp_release, 0);
unknown_fns!(proc_qi, proc_add_ref, proc_release, PROCESSOR_OFFSET);
unknown_fns!(ctrl_qi, ctrl_add_ref, ctrl_release, CONTROLLER_OFFSET);
unknown_fns!(conn_qi, conn_add_ref, conn_release, CONNECTION_OFFSET);
unknown_fns!(mm_qi, mm_add_ref, mm_release, MIDI_MAPPING_OFFSET);
unknown_fns!(ui_qi, ui_add_ref, ui_release, UNIT_INFO_OFFSET);

// ---- IMidiMapping -------------------------------------------------------

unsafe extern "C" fn mm_assignment(
    this: *mut c_void,
    bus: i32,
    channel: i16,
    controller: i16,
    id: *mut u32,
) -> TResult {
    let state = &obj(this, MIDI_MAPPING_OFFSET).state;
    state.midi_mapping_queries.fetch_add(1, Ordering::SeqCst);
    let mapping = state.midi_mapping.lock().unwrap();
    match mapping
        .iter()
        .find(|(key, _)| bus == 0 && *key == (channel, controller))
    {
        Some(&(_, param)) => {
            *id = param;
            K_RESULT_TRUE
        }
        None => K_RESULT_FALSE,
    }
}
static MIDI_MAPPING_VTBL: IMidiMappingVtbl = IMidiMappingVtbl {
    query_interface: mm_qi,
    add_ref: mm_add_ref,
    release: mm_release,
    get_midi_controller_assignment: mm_assignment,
};

// ---- IUnitInfo ----------------------------------------------------------

unsafe extern "C" fn ui_count(this: *mut c_void) -> i32 {
    obj(this, UNIT_INFO_OFFSET)
        .state
        .units
        .lock()
        .unwrap()
        .len() as i32
}
unsafe extern "C" fn ui_info(this: *mut c_void, index: i32, info: *mut UnitInfo) -> TResult {
    let units = obj(this, UNIT_INFO_OFFSET).state.units.lock().unwrap();
    let Some(&(id, parent, name)) = units.get(index as usize) else {
        return K_INVALID_ARGUMENT;
    };
    (*info).id = id;
    (*info).parent_unit_id = parent;
    write_char16(name, (*info).name.as_mut_ptr(), STRING128_LEN);
    K_RESULT_OK
}
unsafe extern "C" fn ui_none_i32(_: *mut c_void) -> i32 {
    0
}
unsafe extern "C" fn ui_unused_list_info(_: *mut c_void, _: i32, _: *mut c_void) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_name(_: *mut c_void, _: i32, _: i32, _: *mut Char16) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_info(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: *const u8,
    _: *mut Char16,
) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_has_pitch(_: *mut c_void, _: i32, _: i32) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn ui_unused_pitch(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: i16,
    _: *mut Char16,
) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_select(_: *mut c_void, _: i32) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_by_bus(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: i32,
    _: i32,
    _: *mut i32,
) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn ui_unused_program_data(
    _: *mut c_void,
    _: i32,
    _: i32,
    _: *mut c_void,
) -> TResult {
    K_NOT_IMPLEMENTED
}
static UNIT_INFO_VTBL: IUnitInfoVtbl = IUnitInfoVtbl {
    query_interface: ui_qi,
    add_ref: ui_add_ref,
    release: ui_release,
    get_unit_count: ui_count,
    get_unit_info: ui_info,
    get_program_list_count: ui_none_i32,
    get_program_list_info: ui_unused_list_info,
    get_program_name: ui_unused_name,
    get_program_info: ui_unused_info,
    has_program_pitch_names: ui_unused_has_pitch,
    get_program_pitch_name: ui_unused_pitch,
    get_selected_unit: ui_none_i32,
    select_unit: ui_unused_select,
    get_unit_by_bus: ui_unused_by_bus,
    set_unit_program_data: ui_unused_program_data,
};

/// Everything `stream` (a host `IBStream`) holds, from its start.
unsafe fn read_stream(stream: *mut c_void) -> Vec<u8> {
    let vtbl = &*(*(stream as *const *const IBStreamVtbl));
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let mut got = 0i32;
        (vtbl.read)(
            stream,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as i32,
            &mut got,
        );
        if got <= 0 {
            return out;
        }
        out.extend_from_slice(&buf[..got as usize]);
    }
}

unsafe fn write_stream(stream: *mut c_void, bytes: &[u8]) {
    let vtbl = &*(*(stream as *const *const IBStreamVtbl));
    let mut put = 0i32;
    (vtbl.write)(
        stream,
        bytes.as_ptr() as *const c_void,
        bytes.len() as i32,
        &mut put,
    );
}

// ---- IComponent -------------------------------------------------------

unsafe extern "C" fn comp_initialize(this: *mut c_void, _context: *mut c_void) -> TResult {
    obj(this, 0).state.call("component.initialize")
}
unsafe extern "C" fn comp_terminate(this: *mut c_void) -> TResult {
    obj(this, 0).state.call("component.terminate")
}
unsafe extern "C" fn comp_controller_class_id(this: *mut c_void, cid: *mut TUid) -> TResult {
    if obj(this, 0).state.split {
        *cid = CONTROLLER_CID;
        K_RESULT_OK
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn comp_set_io_mode(_: *mut c_void, _: i32) -> TResult {
    K_RESULT_OK
}
unsafe extern "C" fn comp_bus_count(this: *mut c_void, media: i32, dir: i32) -> i32 {
    let layout = obj(this, 0).state.layout.lock().unwrap();
    match (media, dir) {
        (MEDIA_TYPE_AUDIO, BUS_DIRECTION_OUTPUT) => layout.audio_out.len() as i32,
        (MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT) => layout.audio_in.len() as i32,
        (MEDIA_TYPE_EVENT, BUS_DIRECTION_INPUT) => layout.event_in,
        (MEDIA_TYPE_EVENT, BUS_DIRECTION_OUTPUT) => layout.event_out,
        _ => 0,
    }
}
unsafe extern "C" fn comp_bus_info(
    this: *mut c_void,
    media: i32,
    dir: i32,
    index: i32,
    info: *mut BusInfo,
) -> TResult {
    let layout = obj(this, 0).state.layout.lock().unwrap();
    (*info).media_type = media;
    (*info).direction = dir;
    (*info).bus_type = BUS_TYPE_MAIN;
    (*info).channel_count = match (media, dir) {
        (MEDIA_TYPE_AUDIO, BUS_DIRECTION_INPUT) => {
            (*info).bus_type = layout.audio_in[index as usize].1;
            layout.audio_in[index as usize].0
        }
        (MEDIA_TYPE_AUDIO, _) => layout.audio_out[index as usize],
        _ => 1,
    };
    K_RESULT_OK
}
unsafe extern "C" fn comp_routing(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> TResult {
    K_RESULT_FALSE
}
unsafe extern "C" fn comp_activate_bus(
    this: *mut c_void,
    media: i32,
    dir: i32,
    index: i32,
    on: TBool,
) -> TResult {
    let kind = if media == MEDIA_TYPE_AUDIO {
        "audio"
    } else {
        "event"
    };
    let side = if dir == BUS_DIRECTION_INPUT {
        "in"
    } else {
        "out"
    };
    // Bus 0 keeps the plain name; the others carry their index.
    let at = if index == 0 {
        String::new()
    } else {
        format!("#{index}")
    };
    obj(this, 0)
        .state
        .call(&format!("component.activateBus({kind}-{side}{at},{on})"))
}
unsafe extern "C" fn comp_set_active(this: *mut c_void, on: TBool) -> TResult {
    let state = &obj(this, 0).state;
    let r = state.call(&format!("component.setActive({on})"));
    if on != 0 {
        state.chatter(false);
    }
    r
}
unsafe extern "C" fn comp_set_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    let state = &obj(this, 0).state;
    let r = state.call("component.setState");
    state.chatter(true);
    *state.component_state.lock().unwrap() = read_stream(stream);
    r
}
unsafe extern "C" fn comp_get_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    let state = &obj(this, 0).state;
    let r = state.call("component.getState");
    write_stream(stream, &state.component_state.lock().unwrap());
    r
}
static COMPONENT_VTBL: IComponentVtbl = IComponentVtbl {
    query_interface: comp_qi,
    add_ref: comp_add_ref,
    release: comp_release,
    initialize: comp_initialize,
    terminate: comp_terminate,
    get_controller_class_id: comp_controller_class_id,
    set_io_mode: comp_set_io_mode,
    get_bus_count: comp_bus_count,
    get_bus_info: comp_bus_info,
    get_routing_info: comp_routing,
    activate_bus: comp_activate_bus,
    set_active: comp_set_active,
    set_state: comp_set_state,
    get_state: comp_get_state,
};

// ---- IAudioProcessor ---------------------------------------------------

unsafe extern "C" fn proc_set_bus_arrangements(
    this: *mut c_void,
    ins: *mut u64,
    num_ins: i32,
    outs: *mut u64,
    num_outs: i32,
) -> TResult {
    let state = &obj(this, PROCESSOR_OFFSET).state;
    state.note("processor.setBusArrangements");
    let mut requested = Vec::new();
    for i in 0..num_ins as usize {
        requested.push(*ins.add(i));
    }
    for i in 0..num_outs as usize {
        requested.push(*outs.add(i));
    }
    *state.requested.lock().unwrap() = requested;
    let mut layout = state.layout.lock().unwrap();
    if layout.refuse_arrangement {
        return K_RESULT_FALSE;
    }
    for (i, bus) in layout
        .audio_in
        .iter_mut()
        .enumerate()
        .take(num_ins as usize)
    {
        bus.0 = (*ins.add(i)).count_ones() as i32;
    }
    for (i, bus) in layout
        .audio_out
        .iter_mut()
        .enumerate()
        .take(num_outs as usize)
    {
        *bus = (*outs.add(i)).count_ones() as i32;
    }
    K_RESULT_OK
}
unsafe extern "C" fn proc_get_bus_arrangement(
    this: *mut c_void,
    dir: i32,
    index: i32,
    arrangement: *mut u64,
) -> TResult {
    let layout = obj(this, PROCESSOR_OFFSET).state.layout.lock().unwrap();
    let channels = if dir == BUS_DIRECTION_INPUT {
        layout.audio_in[index as usize].0
    } else {
        layout.audio_out[index as usize]
    };
    *arrangement = arrangement_for(channels);
    K_RESULT_OK
}
unsafe extern "C" fn proc_can_process(this: *mut c_void, size: i32) -> TResult {
    let r = obj(this, PROCESSOR_OFFSET)
        .state
        .call("processor.canProcessSampleSize");
    if r == K_RESULT_OK && size == SAMPLE_SIZE_32 {
        K_RESULT_TRUE
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn proc_latency(this: *mut c_void) -> u32 {
    obj(this, PROCESSOR_OFFSET)
        .state
        .latency
        .load(Ordering::SeqCst)
}
unsafe extern "C" fn proc_setup(this: *mut c_void, setup: *mut ProcessSetup) -> TResult {
    let state = &obj(this, PROCESSOR_OFFSET).state;
    state
        .setup_modes
        .lock()
        .unwrap()
        .push((*setup).process_mode);
    state.note(&format!(
        "processor.setupProcessing({})",
        (*setup).sample_rate as u32
    ));
    if *state.fail.lock().unwrap() == Some("processor.setupProcessing") {
        K_INTERNAL_ERROR
    } else {
        K_RESULT_OK
    }
}
unsafe extern "C" fn proc_set_processing(this: *mut c_void, on: TBool) -> TResult {
    // Static names: the audio thread makes this call (a suspend), and a
    // quiet fake allocates nothing.
    obj(this, PROCESSOR_OFFSET).state.call(if on != 0 {
        "processor.setProcessing(1)"
    } else {
        "processor.setProcessing(0)"
    })
}
/// Applies the block's parameter changes the way a plugin whose state is
/// its parameters does: the last point of a queue becomes the state
/// `getState` returns (the value's eight little-endian bytes).
unsafe extern "C" fn proc_process(this: *mut c_void, data: *mut ProcessData) -> TResult {
    let state = &obj(this, PROCESSOR_OFFSET).state;
    write_output_changes(state, &*data);
    echo_events(state, &*data);
    if state.quiet.load(Ordering::Relaxed) {
        return 0;
    }
    let flags = state.restart_in_process.swap(0, Ordering::SeqCst);
    if flags != 0 {
        state.request_restart(flags);
    }
    {
        let d = &*data;
        let lists_non_null = !d.inputs.is_null()
            && !d.outputs.is_null()
            && !d.input_parameter_changes.is_null()
            && !d.input_events.is_null();
        let (in0, out0) = if lists_non_null {
            ((*d.inputs).num_channels, (*d.outputs).num_channels)
        } else {
            (-1, -1)
        };
        state.processes.lock().unwrap().push(ProcessSeen {
            num_samples: d.num_samples,
            num_inputs: d.num_inputs,
            num_outputs: d.num_outputs,
            lists_non_null,
            in0_channels: in0,
            out0_channels: out0,
            context: d.process_context.as_ref().copied(),
            process_mode: d.process_mode,
        });
    }
    if state.record_buses.load(Ordering::Relaxed) || state.out_fill.lock().unwrap().is_some() {
        record_and_write_buses(state, &*data);
    }
    if state.record_midi.load(Ordering::Relaxed) {
        let block = read_block(&*data);
        state.blocks_seen.lock().unwrap().push(block);
    }
    if state.voice.load(Ordering::Relaxed) {
        play_voice(state, &*data);
    }
    let changes = (*data).input_parameter_changes;
    if !changes.is_null() {
        let vtbl = &**(changes as *const *const IParameterChangesVtbl);
        for i in 0..(vtbl.get_parameter_count)(changes) {
            let queue = (vtbl.get_parameter_data)(changes, i);
            let queue_vtbl = &**(queue as *const *const IParamValueQueueVtbl);
            let points = (queue_vtbl.get_point_count)(queue);
            if points > 0 {
                let (mut offset, mut value) = (0, 0.0);
                (queue_vtbl.get_point)(queue, points - 1, &mut offset, &mut value);
                *state.component_state.lock().unwrap() = value.to_le_bytes().to_vec();
            }
        }
    }
    state.call("processor.process")
}
/// Reports `out_points` through the host's `outputParameterChanges`, as a
/// plugin does (`addParameterData`, then `addPoint`), counting what the
/// host refuses. Allocates nothing.
unsafe fn write_output_changes(state: &FakeState, d: &ProcessData) {
    let changes = d.output_parameter_changes;
    if changes.is_null() {
        return;
    }
    let vtbl = &**(changes as *const *const IParameterChangesVtbl);
    for &(id, offset, value) in state.out_points.lock().unwrap().iter() {
        let mut queue_index = 0;
        let queue = (vtbl.add_parameter_data)(changes, &id, &mut queue_index);
        if queue.is_null() {
            state.out_refused.fetch_add(1, Ordering::SeqCst);
            continue;
        }
        let queue_vtbl = &**(queue as *const *const IParamValueQueueVtbl);
        let mut point_index = 0;
        if (queue_vtbl.add_point)(queue, offset, value, &mut point_index) != K_RESULT_OK {
            state.out_refused.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// `FakeState::echo_times`: every input event added to the output list
/// that many times, as `getEvent` gave it.
unsafe fn echo_events(state: &FakeState, d: &ProcessData) {
    let times = state.echo_times.load(Ordering::Relaxed);
    if times == 0 || d.input_events.is_null() || d.output_events.is_null() {
        return;
    }
    let input = &**(d.input_events as *const *const IEventListVtbl);
    let output = &**(d.output_events as *const *const IEventListVtbl);
    for i in 0..(input.get_event_count)(d.input_events) {
        let mut event: Event = std::mem::zeroed();
        if (input.get_event)(d.input_events, i, &mut event) != K_RESULT_OK {
            continue;
        }
        for _ in 0..times {
            (output.add_event)(d.output_events, &mut event);
        }
    }
}

/// Every parameter point and event of one block, through the host's own
/// `IParameterChanges` and `IEventList` calls.
unsafe fn read_block(d: &ProcessData) -> BlockSeen {
    let mut block = BlockSeen::default();
    let changes = d.input_parameter_changes;
    if !changes.is_null() {
        let vtbl = &**(changes as *const *const IParameterChangesVtbl);
        for i in 0..(vtbl.get_parameter_count)(changes) {
            let queue = (vtbl.get_parameter_data)(changes, i);
            let queue_vtbl = &**(queue as *const *const IParamValueQueueVtbl);
            let points = (0..(queue_vtbl.get_point_count)(queue))
                .map(|p| {
                    let (mut offset, mut value) = (0, 0.0);
                    (queue_vtbl.get_point)(queue, p, &mut offset, &mut value);
                    (offset, value)
                })
                .collect();
            block
                .params
                .push(((queue_vtbl.get_parameter_id)(queue), points));
        }
    }
    let events = d.input_events;
    if !events.is_null() {
        let vtbl = &**(events as *const *const IEventListVtbl);
        for i in 0..(vtbl.get_event_count)(events) {
            let mut event: Event = std::mem::zeroed();
            if (vtbl.get_event)(events, i, &mut event) != K_RESULT_OK {
                continue;
            }
            let is_on = event.event_type == K_NOTE_ON_EVENT;
            let (channel, pitch, velocity) = if is_on {
                let e = std::ptr::read_unaligned(event.data.bytes.as_ptr() as *const NoteOnEvent);
                (e.channel, e.pitch, e.velocity)
            } else {
                let e = std::ptr::read_unaligned(event.data.bytes.as_ptr() as *const NoteOffEvent);
                (e.channel, e.pitch, e.velocity)
            };
            block.events.push(EventSeen {
                offset: event.sample_offset,
                is_on,
                channel,
                pitch,
                velocity,
                flags: event.flags,
            });
        }
    }
    block
}

/// Reads every bus the host counted, then writes the configured output
/// and scribbles over the inputs.
unsafe fn record_and_write_buses(state: &FakeState, d: &ProcessData) {
    let n = d.num_samples.max(0) as usize;
    let look = n.min(8);
    let read = |count: i32, buses: *mut AudioBusBuffers| -> Vec<BusSeen> {
        (0..count as usize)
            .map(|i| {
                let bus = &*buses.add(i);
                let mut non_null = !bus.channel_buffers32.is_null();
                let mut samples = Vec::new();
                for c in 0..bus.num_channels.max(0) as usize {
                    let ptr = *bus.channel_buffers32.add(c);
                    non_null &= !ptr.is_null();
                    samples.push(if ptr.is_null() {
                        Vec::new()
                    } else {
                        std::slice::from_raw_parts(ptr, look).to_vec()
                    });
                }
                BusSeen {
                    channels: bus.num_channels,
                    silence_flags: bus.silence_flags,
                    non_null,
                    samples,
                }
            })
            .collect()
    };
    if state.record_buses.load(Ordering::Relaxed) {
        let block = BlockBuses {
            inputs: read(d.num_inputs, d.inputs),
            outputs: read(d.num_outputs, d.outputs),
        };
        state.bus_blocks.lock().unwrap().push(block);
    }
    if state.scribble_inputs.load(Ordering::Relaxed) {
        for i in 0..d.num_inputs as usize {
            let bus = &*d.inputs.add(i);
            for c in 0..bus.num_channels as usize {
                std::slice::from_raw_parts_mut(*bus.channel_buffers32.add(c), n).fill(9.0);
            }
        }
    }
    if let Some(value) = *state.out_fill.lock().unwrap() {
        for i in 0..d.num_outputs as usize {
            let bus = &mut *d.outputs.add(i);
            for c in 0..bus.num_channels as usize {
                std::slice::from_raw_parts_mut(*bus.channel_buffers32.add(c), n).fill(value);
            }
            bus.silence_flags = 0;
        }
    }
}
/// How long the fake's voice rings: 0.1 s at 48 kHz.
pub(super) const VOICE_FRAMES: u32 = 4800;

/// The voice (`FakeState::voice`): restarted by each note-on at its offset.
unsafe fn play_voice(state: &FakeState, d: &ProcessData) {
    let events = d.input_events;
    let mut pos = state.voice_pos.lock().unwrap();
    for frame in 0..d.num_samples.max(0) {
        if !events.is_null() {
            let vtbl = &**(events as *const *const IEventListVtbl);
            for i in 0..(vtbl.get_event_count)(events) {
                let mut event: Event = std::mem::zeroed();
                if (vtbl.get_event)(events, i, &mut event) == K_RESULT_OK
                    && event.event_type == K_NOTE_ON_EVENT
                    && event.sample_offset == frame
                {
                    *pos = Some(0);
                }
            }
        }
        let value = match *pos {
            Some(p) if p < VOICE_FRAMES => 1.0 - p as f32 / VOICE_FRAMES as f32,
            _ => 0.0,
        };
        *pos = pos.map(|p| p.saturating_add(1));
        for i in 0..d.num_outputs.max(0) as usize {
            let bus = &mut *d.outputs.add(i);
            for c in 0..bus.num_channels.max(0) as usize {
                *(*bus.channel_buffers32.add(c)).add(frame as usize) = value;
            }
            bus.silence_flags = 0;
        }
    }
}
unsafe extern "C" fn proc_tail(this: *mut c_void) -> u32 {
    obj(this, PROCESSOR_OFFSET)
        .state
        .tail
        .load(Ordering::SeqCst)
}
static PROCESSOR_VTBL: IAudioProcessorVtbl = IAudioProcessorVtbl {
    query_interface: proc_qi,
    add_ref: proc_add_ref,
    release: proc_release,
    set_bus_arrangements: proc_set_bus_arrangements,
    get_bus_arrangement: proc_get_bus_arrangement,
    can_process_sample_size: proc_can_process,
    get_latency_samples: proc_latency,
    setup_processing: proc_setup,
    set_processing: proc_set_processing,
    process: proc_process,
    get_tail_samples: proc_tail,
};

// ---- IEditController ----------------------------------------------------

fn ctrl_state<'a>(this: *mut c_void) -> &'a Arc<FakeState> {
    unsafe { &obj(this, CONTROLLER_OFFSET).state }
}
unsafe extern "C" fn ctrl_initialize(this: *mut c_void, _: *mut c_void) -> TResult {
    ctrl_state(this).call("controller.initialize")
}
unsafe extern "C" fn ctrl_terminate(this: *mut c_void) -> TResult {
    ctrl_state(this).call("controller.terminate")
}
unsafe extern "C" fn ctrl_set_component_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    let state = ctrl_state(this);
    let r = state.call("controller.setComponentState");
    let bytes = read_stream(stream);
    // The fake's parameters follow the component state: one byte each.
    if bytes.len() == 2 {
        *state.values.lock().unwrap() = [bytes[0] as f64 / 255.0, bytes[1] as f64 / 255.0];
    }
    r
}
unsafe extern "C" fn ctrl_set_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    let state = ctrl_state(this);
    let r = state.call("controller.setState");
    *state.controller_state.lock().unwrap() = read_stream(stream);
    r
}
unsafe extern "C" fn ctrl_get_state(this: *mut c_void, stream: *mut c_void) -> TResult {
    let state = ctrl_state(this);
    let r = state.call("controller.getState");
    write_stream(stream, &state.controller_state.lock().unwrap());
    r
}
unsafe extern "C" fn ctrl_param_count(this: *mut c_void) -> i32 {
    PARAM_IDS.len() as i32 + ctrl_state(this).extra_param.load(Ordering::SeqCst) as i32
}
unsafe extern "C" fn ctrl_param_info(
    this: *mut c_void,
    index: i32,
    info: *mut ParameterInfo,
) -> TResult {
    let state = ctrl_state(this);
    let id = match PARAM_IDS.get(index as usize) {
        Some(&id) => id,
        None if index == 2 && state.extra_param.load(Ordering::SeqCst) => 300,
        None => return K_INVALID_ARGUMENT,
    };
    (*info).id = id;
    let title = format!("Param {index}{}", state.title_suffix.lock().unwrap());
    for (slot, c) in (*info).title.iter_mut().zip(title.encode_utf16()) {
        *slot = c;
    }
    (*info).default_normalized_value = 0.5;
    let (step_count, flags, unit_id) = state
        .param_presentation
        .lock()
        .unwrap()
        .get(index as usize)
        .copied()
        .unwrap_or_default();
    (*info).step_count = step_count;
    (*info).unit_id = unit_id;
    (*info).flags = state.param_flags.load(Ordering::SeqCst) | flags;
    K_RESULT_OK
}
unsafe extern "C" fn ctrl_string_by_value(
    this: *mut c_void,
    id: u32,
    value: f64,
    out: *mut Char16,
) -> TResult {
    let state = ctrl_state(this);
    if !state.value_text.load(Ordering::SeqCst) {
        return K_NOT_IMPLEMENTED;
    }
    state.text_queries.fetch_add(1, Ordering::SeqCst);
    write_char16(&format!("{id}={value:.2}"), out, STRING128_LEN);
    K_RESULT_OK
}
unsafe extern "C" fn ctrl_value_by_string(
    this: *mut c_void,
    id: u32,
    text: *mut Char16,
    value: *mut f64,
) -> TResult {
    if !ctrl_state(this).value_text.load(Ordering::SeqCst) {
        return K_NOT_IMPLEMENTED;
    }
    let text = char16_to_string(std::slice::from_raw_parts(text, STRING128_LEN));
    match text
        .strip_prefix(&format!("{id}="))
        .and_then(|v| v.parse::<f64>().ok())
    {
        Some(v) => {
            *value = v;
            K_RESULT_OK
        }
        None => K_RESULT_FALSE,
    }
}
unsafe extern "C" fn ctrl_identity(_: *mut c_void, _: u32, v: f64) -> f64 {
    v
}
unsafe extern "C" fn ctrl_get_normalized(this: *mut c_void, id: u32) -> f64 {
    match PARAM_IDS.iter().position(|&p| p == id) {
        Some(i) => ctrl_state(this).values.lock().unwrap()[i],
        None => 0.0,
    }
}
unsafe extern "C" fn ctrl_set_normalized(this: *mut c_void, id: u32, v: f64) -> TResult {
    let state = ctrl_state(this);
    state.note("controller.setParamNormalized");
    match PARAM_IDS.iter().position(|&p| p == id) {
        Some(i) => {
            state.values.lock().unwrap()[i] = v;
            K_RESULT_OK
        }
        None => K_INVALID_ARGUMENT,
    }
}
unsafe extern "C" fn ctrl_set_handler(this: *mut c_void, handler: *mut c_void) -> TResult {
    ctrl_state(this)
        .handler
        .store(handler as usize, Ordering::SeqCst);
    ctrl_state(this).call(if handler.is_null() {
        "controller.setComponentHandler(null)"
    } else {
        "controller.setComponentHandler"
    })
}
unsafe extern "C" fn ctrl_create_view(this: *mut c_void, _: *const u8) -> *mut c_void {
    let state = ctrl_state(this);
    let Some(config) = *state.view.lock().unwrap() else {
        return std::ptr::null_mut();
    };
    state.note("controller.createView");
    *state.view_size.lock().unwrap() = config.size;
    *state.drawn_size.lock().unwrap() = config.size;
    state.view_refs.store(1, Ordering::SeqCst);
    Box::into_raw(Box::new(FakeView {
        view: &VIEW_VTBL,
        scale: &SCALE_VTBL,
        config,
        state: state.clone(),
    })) as *mut c_void
}

// ---- IPlugView + IPlugViewContentScaleSupport ----------------------------

#[repr(C)]
struct FakeView {
    view: *const IPlugViewVtbl,
    scale: *const IPlugViewContentScaleSupportVtbl,
    config: FakeViewConfig,
    state: Arc<FakeState>,
}

const SCALE_OFFSET: usize = std::mem::offset_of!(FakeView, scale);

unsafe fn view_at<'a>(this: *mut c_void, offset: usize) -> &'a FakeView {
    &*((this as *mut u8).sub(offset) as *const FakeView)
}

/// `resizeView(size)` on `frame`, from the view.
unsafe fn request_resize(frame: *mut c_void, size: (i32, i32)) -> TResult {
    let mut rect = ViewRect {
        left: 0,
        top: 0,
        right: size.0,
        bottom: size.1,
    };
    let vtbl = &*(*(frame as *const *const IPlugFrameVtbl));
    (vtbl.resize_view)(frame, std::ptr::null_mut(), &mut rect)
}

unsafe fn view_query(
    this: *mut c_void,
    offset: usize,
    iid: *const TUid,
    out: *mut *mut c_void,
) -> TResult {
    let v = view_at(this, offset);
    let base = v as *const FakeView as *mut u8;
    let want = *iid;
    let found = if want == IID_FUNKNOWN || want == IID_IPLUG_VIEW {
        Some(base as *mut c_void)
    } else if want == IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT && v.config.content_scale {
        Some(base.add(SCALE_OFFSET) as *mut c_void)
    } else {
        None
    };
    match found {
        Some(p) => {
            v.state.view_refs.fetch_add(1, Ordering::SeqCst);
            *out = p;
            K_RESULT_OK
        }
        None => {
            *out = std::ptr::null_mut();
            K_NO_INTERFACE
        }
    }
}
unsafe fn view_release_at(this: *mut c_void, offset: usize) -> u32 {
    let base = (this as *mut u8).sub(offset) as *mut FakeView;
    let state = view_at(this, offset).state.clone();
    let left = state.view_refs.fetch_sub(1, Ordering::SeqCst) - 1;
    assert!(left >= 0, "fake view released too often");
    if left == 0 {
        state.note("view.destroyed");
        drop(Box::from_raw(base));
    }
    left as u32
}
unsafe extern "C" fn view_qi(
    this: *mut c_void,
    iid: *const TUid,
    out: *mut *mut c_void,
) -> TResult {
    view_query(this, 0, iid, out)
}
unsafe extern "C" fn view_add_ref(this: *mut c_void) -> u32 {
    (view_at(this, 0)
        .state
        .view_refs
        .fetch_add(1, Ordering::SeqCst)
        + 1) as u32
}
unsafe extern "C" fn view_release(this: *mut c_void) -> u32 {
    view_release_at(this, 0)
}
/// Only this system's platform type is accepted, as a real plugin does.
unsafe extern "C" fn view_platform(_: *mut c_void, kind: *const u8) -> TResult {
    let ours = gui::platform_type(crate::platform::os::Os::CURRENT);
    if std::ffi::CStr::from_ptr(kind.cast()).to_bytes_with_nul() == ours {
        K_RESULT_TRUE
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn view_attached(this: *mut c_void, _: *mut c_void, kind: *const u8) -> TResult {
    if view_platform(this, kind) != K_RESULT_TRUE {
        return K_RESULT_FALSE;
    }
    let v = view_at(this, 0);
    let result = v.state.call("view.attached");
    if v.config.juce_resize {
        v.state.request_own_size("from attached");
    }
    result
}
unsafe extern "C" fn view_removed(this: *mut c_void) -> TResult {
    view_at(this, 0).state.call("view.removed")
}
unsafe extern "C" fn view_unused_wheel(_: *mut c_void, _: f32) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn view_on_key_down(
    this: *mut c_void,
    key: Char16,
    code: i16,
    modifiers: i16,
) -> TResult {
    let v = view_at(this, 0);
    v.state
        .note(&format!("view.onKeyDown({key},{code},{modifiers})"));
    if v.config.consumes_keys {
        K_RESULT_TRUE
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn view_on_key_up(
    this: *mut c_void,
    key: Char16,
    code: i16,
    modifiers: i16,
) -> TResult {
    let v = view_at(this, 0);
    v.state
        .note(&format!("view.onKeyUp({key},{code},{modifiers})"));
    if v.config.consumes_keys {
        K_RESULT_TRUE
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn view_get_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
    let state = &view_at(this, 0).state;
    state.note("view.getSize");
    let (w, h) = *state.view_size.lock().unwrap();
    *rect = ViewRect {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    K_RESULT_OK
}
unsafe extern "C" fn view_on_size(this: *mut c_void, rect: *mut ViewRect) -> TResult {
    let v = view_at(this, 0);
    let (w, h) = ((*rect).right - (*rect).left, (*rect).bottom - (*rect).top);
    v.state.note(&format!("view.onSize({w}x{h})"));
    *v.state.view_size.lock().unwrap() = (w, h);
    *v.state.drawn_size.lock().unwrap() = (w, h);
    if v.config.resize_from_on_size {
        let frame = v.state.view_frame.load(Ordering::SeqCst) as *mut c_void;
        let answer = request_resize(frame, (w + 10, h + 10));
        v.state
            .note(&format!("view.resizeView from onSize = {answer}"));
    }
    K_RESULT_OK
}
unsafe extern "C" fn view_on_focus(this: *mut c_void, focused: TBool) -> TResult {
    view_at(this, 0)
        .state
        .call(&format!("view.onFocus({focused})"))
}
unsafe extern "C" fn view_set_frame(this: *mut c_void, frame: *mut c_void) -> TResult {
    let state = &view_at(this, 0).state;
    state.view_frame.store(frame as usize, Ordering::SeqCst);
    state.call(if frame.is_null() {
        "view.setFrame(null)"
    } else {
        "view.setFrame"
    })
}
unsafe extern "C" fn view_can_resize(this: *mut c_void) -> TResult {
    if view_at(this, 0).config.resizable {
        K_RESULT_TRUE
    } else {
        K_RESULT_FALSE
    }
}
unsafe extern "C" fn view_check_constraint(this: *mut c_void, rect: *mut ViewRect) -> TResult {
    let v = view_at(this, 0);
    let step = v.config.step.max(1);
    let r = &mut *rect;
    r.right = r.left + (r.right - r.left) / step * step;
    r.bottom = r.top + (r.bottom - r.top) / step * step;
    v.state.note(&format!(
        "view.checkSizeConstraint -> {}x{}",
        r.right - r.left,
        r.bottom - r.top
    ));
    K_RESULT_TRUE
}
static VIEW_VTBL: IPlugViewVtbl = IPlugViewVtbl {
    query_interface: view_qi,
    add_ref: view_add_ref,
    release: view_release,
    is_platform_type_supported: view_platform,
    attached: view_attached,
    removed: view_removed,
    on_wheel: view_unused_wheel,
    on_key_down: view_on_key_down,
    on_key_up: view_on_key_up,
    get_size: view_get_size,
    on_size: view_on_size,
    on_focus: view_on_focus,
    set_frame: view_set_frame,
    can_resize: view_can_resize,
    check_size_constraint: view_check_constraint,
};

unsafe extern "C" fn scale_qi(
    this: *mut c_void,
    iid: *const TUid,
    out: *mut *mut c_void,
) -> TResult {
    view_query(this, SCALE_OFFSET, iid, out)
}
unsafe extern "C" fn scale_add_ref(this: *mut c_void) -> u32 {
    (view_at(this, SCALE_OFFSET)
        .state
        .view_refs
        .fetch_add(1, Ordering::SeqCst)
        + 1) as u32
}
unsafe extern "C" fn scale_release(this: *mut c_void) -> u32 {
    view_release_at(this, SCALE_OFFSET)
}
/// Grows the editor by `factor`, as a JUCE editor does: a scale only
/// changes the size it reports.
unsafe extern "C" fn scale_set(this: *mut c_void, factor: f32) -> TResult {
    let v = view_at(this, SCALE_OFFSET);
    v.state
        .note(&format!("view.setContentScaleFactor({factor})"));
    let (w, h) = v.config.size;
    *v.state.view_size.lock().unwrap() = (
        (w as f32 * factor).round() as i32,
        (h as f32 * factor).round() as i32,
    );
    if v.config.juce_resize {
        v.state.request_own_size("from setContentScaleFactor");
    }
    K_RESULT_TRUE
}
static SCALE_VTBL: IPlugViewContentScaleSupportVtbl = IPlugViewContentScaleSupportVtbl {
    query_interface: scale_qi,
    add_ref: scale_add_ref,
    release: scale_release,
    set_content_scale_factor: scale_set,
};
static CONTROLLER_VTBL: IEditControllerVtbl = IEditControllerVtbl {
    query_interface: ctrl_qi,
    add_ref: ctrl_add_ref,
    release: ctrl_release,
    initialize: ctrl_initialize,
    terminate: ctrl_terminate,
    set_component_state: ctrl_set_component_state,
    set_state: ctrl_set_state,
    get_state: ctrl_get_state,
    get_parameter_count: ctrl_param_count,
    get_parameter_info: ctrl_param_info,
    get_param_string_by_value: ctrl_string_by_value,
    get_param_value_by_string: ctrl_value_by_string,
    normalized_param_to_plain: ctrl_identity,
    plain_param_to_normalized: ctrl_identity,
    get_param_normalized: ctrl_get_normalized,
    set_param_normalized: ctrl_set_normalized,
    set_component_handler: ctrl_set_handler,
    create_view: ctrl_create_view,
};

// ---- IConnectionPoint ---------------------------------------------------

unsafe fn conn_call(this: *mut c_void, call: &str) -> TResult {
    let o = obj(this, CONNECTION_OFFSET);
    let side = if o.role == Role::SplitController {
        "controller"
    } else {
        "component"
    };
    o.state.call(&format!("{side}.{call}"))
}
unsafe extern "C" fn conn_connect(this: *mut c_void, _: *mut c_void) -> TResult {
    conn_call(this, "connect")
}
unsafe extern "C" fn conn_disconnect(this: *mut c_void, _: *mut c_void) -> TResult {
    conn_call(this, "disconnect")
}
unsafe extern "C" fn conn_notify(_: *mut c_void, _: *mut c_void) -> TResult {
    K_RESULT_OK
}
static CONNECTION_VTBL: IConnectionPointVtbl = IConnectionPointVtbl {
    query_interface: conn_qi,
    add_ref: conn_add_ref,
    release: conn_release,
    connect: conn_connect,
    disconnect: conn_disconnect,
    notify: conn_notify,
};

// ---- IPluginFactory -------------------------------------------------------

#[repr(C)]
struct FakeFactory {
    vtbl: *const IPluginFactoryVtbl,
    state: Arc<FakeState>,
}

unsafe extern "C" fn fac_qi(_: *mut c_void, _: *const TUid, _: *mut *mut c_void) -> TResult {
    K_NO_INTERFACE
}
unsafe extern "C" fn fac_ref(_: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn fac_info(_: *mut c_void, _: *mut PFactoryInfo) -> TResult {
    K_NOT_IMPLEMENTED
}
unsafe extern "C" fn fac_count(_: *mut c_void) -> i32 {
    0
}
unsafe extern "C" fn fac_class_info(_: *mut c_void, _: i32, _: *mut PClassInfo) -> TResult {
    K_INVALID_ARGUMENT
}
unsafe extern "C" fn fac_create(
    this: *mut c_void,
    cid: *const TUid,
    iid: *const TUid,
    out: *mut *mut c_void,
) -> TResult {
    let state = &(*(this as *const FakeFactory)).state;
    let role = if *cid == COMPONENT_CID {
        state.note("factory.createComponent");
        if state.split {
            Role::SplitComponent
        } else {
            Role::Combined
        }
    } else if *cid == CONTROLLER_CID && state.split {
        state.note("factory.createController");
        Role::SplitController
    } else {
        return K_INVALID_ARGUMENT;
    };
    let created = new_obj(state, role);
    // Hand out the requested interface: `query` adds its reference, then
    // the creation reference goes.
    let r = query(created, 0, iid, out);
    release_at(created, 0);
    r
}
static FACTORY_VTBL: IPluginFactoryVtbl = IPluginFactoryVtbl {
    query_interface: fac_qi,
    add_ref: fac_ref,
    release: fac_ref,
    get_factory_info: fac_info,
    count_classes: fac_count,
    get_class_info: fac_class_info,
    create_instance: fac_create,
};

/// `load_from_factory` on the fake, as `instantiate` would call it (the
/// factory is leaked, a few words: a real module's lives as long as the
/// module). The current process's own library stands in for the plugin's.
pub(super) fn load(
    state: &Arc<FakeState>,
    saved: Option<&Vst3SavedState>,
    input: BusKind,
) -> Result<LoadedVst3, String> {
    let factory = Box::into_raw(Box::new(FakeFactory {
        vtbl: &FACTORY_VTBL,
        state: state.clone(),
    })) as *mut c_void;
    let _entry = crate::plugin_library::lock_module_entry();
    unsafe {
        load_from_factory(
            Arc::new(LeakedLibrary::new(crate::platform::dylib::this())),
            factory,
            FactoryClass {
                name: "Fake",
                class_id: &COMPONENT_CID,
            },
            48_000,
            256,
            saved,
            input,
        )
    }
}

/// Module paths a fresh fake stands in for in `instantiate_as` (tests above
/// this module load through the app's own path that way). Each load gets a
/// new fake, as each load of a real module gets a new instance.
static REGISTERED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A module path every process (a sandbox's host child too) loads as a registered fake
/// that also sends each note it is handed back out (`echo_times` 1).
pub(crate) const ECHOING_NOTE_EFFECT: &str = "/nowhere/fake-echoing-note-effect.vst3";

/// A new fake for a load of `path`, if `path` was registered.
pub(super) fn registered(path: &Path) -> Option<Arc<FakeState>> {
    let registered = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    let echoing = path == Path::new(ECHOING_NOTE_EFFECT);
    (echoing || registered.iter().any(|p| p == path)).then(|| {
        let state = FakeState::new(FakeConfig {
            split: false,
            audio_in: true,
        });
        {
            let mut layout = state.layout.lock().unwrap();
            layout.event_in = 1;
            layout.event_out = 1;
        }
        if echoing {
            state.echo_times.store(1, Ordering::Relaxed);
        }
        state
    })
}

/// A module path of its own under which every load is a fake effect with
/// an event input and an event output, for a `PluginSource::Vst3` naming it.
pub(crate) fn register_note_effect() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = PathBuf::from(format!("/nowhere/fake-note-effect-{n}.vst3"));
    REGISTERED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(path.clone());
    path
}

/// A fake brought all the way up, then dropped the way a track does
/// (GUI half first, then the core).
pub(super) fn bring_up_and_drop(
    state: &Arc<FakeState>,
    saved: Option<&Vst3SavedState>,
    input: BusKind,
) -> Vec<EffectControl> {
    let loaded = load(state, saved, input).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let Vst3Parts {
        core,
        gui,
        controls,
        ..
    } = parts;
    // The audio half (the other holder of `core`) goes first, then the
    // GUI half, as `EffectSlot::processor` and `native_gui` drop.
    drop(core);
    drop(gui);
    controls
}

/// The fake's call log, for a test above this module.
pub(crate) struct FakeVst3Log(Arc<FakeState>);

impl FakeVst3Log {
    /// Its editor view's calls, in order (`controller.createView` and
    /// `view.*`).
    pub(crate) fn view_calls(&self) -> Vec<String> {
        self.0
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("view.") || c == "controller.createView")
            .collect()
    }

    /// The component state the plugin holds (what its last `setState` read).
    pub(crate) fn component_state(&self) -> Vec<u8> {
        self.0.component_state.lock().unwrap().clone()
    }
}

/// The fake as an effect with a resizable `size` editor view, brought up
/// the way `instantiate_effect` does it, for a test above this module (an
/// `EffectSlot` in the app): the processor, holding its GUI half for
/// `EffectSlot::new` to take, its controls and its call log.
pub(crate) fn fake_effect_with_view(
    size: (i32, i32),
) -> (Box<dyn Effect>, Vec<EffectControl>, FakeVst3Log) {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    *state.view.lock().unwrap() = Some(FakeViewConfig::resizable(size));
    let loaded = load(&state, None, BusKind::Audio).expect("the fake loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    let effect = Vst3Effect::assemble(
        parts.core,
        Some(parts.gui),
        48_000,
        256,
        parts.param_ids,
        parts.params,
    );
    (Box::new(effect), parts.controls, FakeVst3Log(state))
}

// ---- Tests ----------------------------------------------------------------

fn before(state: &FakeState, first: &str, second: &str) {
    assert!(
        state.position(first) < state.position(second),
        "{first} should come before {second}: {:?}",
        state.calls()
    );
}

/// The current bring-up and teardown order of a combined effect: the
/// spec's `setupProcessing`, `activateBus`, `setActive`, `setProcessing`
/// (V0), and on the way out `setProcessing(0)`, `setActive(0)`,
/// `terminate`, then the last release.
#[test]
fn a_combined_effect_is_brought_up_and_torn_down_in_spec_order() {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    let controls = bring_up_and_drop(&state, None, BusKind::Audio);
    assert_eq!(controls.len(), 2);
    before(
        &state,
        "component.initialize",
        "processor.setupProcessing(48000)",
    );
    before(
        &state,
        "processor.setupProcessing(48000)",
        "component.activateBus(audio-in,1)",
    );
    before(
        &state,
        "component.activateBus(audio-out,1)",
        "component.setActive(1)",
    );
    before(
        &state,
        "component.setActive(1)",
        "processor.setProcessing(1)",
    );
    before(&state, "processor.setProcessing(1)", "processor.process");
    assert_eq!(state.count("processor.process"), 1, "one warm-up block");
    // V2b: the GUI half shuts the processor down first (it terminates the
    // controller, same object here), so `setActive(0)` is followed by the
    // handler being cleared, not directly by `terminate`.
    let down = state.calls();
    let teardown = &down[down.len() - 5..];
    assert_eq!(
        teardown[..],
        [
            "processor.setProcessing(0)",
            "component.setActive(0)",
            "controller.setComponentHandler(null)",
            "component.terminate",
            "component.destroyed"
        ]
    );
    assert!(state.all_released(), "{:?}", state.calls());
}

#[test]
fn an_instrument_activates_its_event_input_not_an_audio_one() {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: false,
    });
    bring_up_and_drop(&state, None, BusKind::Event);
    assert_eq!(state.count("component.activateBus(event-in,1)"), 1);
    assert_eq!(state.count("component.activateBus(audio-in,1)"), 0);
    assert!(state.all_released());
}

/// A split class: the controller is its own initialized object, the two
/// are connected both ways and disconnected on the way out, and the
/// controller is terminated before its last release.
#[test]
fn a_split_class_connects_and_disconnects_and_terminates_both_halves() {
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    let controls = bring_up_and_drop(&state, None, BusKind::Audio);
    assert_eq!(controls.len(), 2);
    assert_eq!(state.count("controller.initialize"), 1);
    assert_eq!(state.count("component.connect"), 1);
    assert_eq!(state.count("controller.connect"), 1);
    assert_eq!(state.count("component.disconnect"), 1);
    assert_eq!(state.count("controller.disconnect"), 1);
    before(&state, "controller.disconnect", "controller.terminate");
    before(&state, "controller.terminate", "controller.destroyed");
    before(&state, "component.terminate", "component.destroyed");
    assert!(state.all_released(), "{:?}", state.calls());
}

/// A saved state is restored in the SDK's order, and the plugin keeps what
/// it was handed after the host's streams are gone.
#[test]
fn a_saved_state_is_restored_component_then_controller() {
    for split in [false, true] {
        let state = FakeState::new(FakeConfig {
            split,
            audio_in: true,
        });
        let saved = Vst3SavedState {
            component: vec![51, 204],
            controller: Some(vec![9, 8, 7]),
        };
        let loaded = load(&state, Some(&saved), BusKind::Audio).expect("loads");
        before(&state, "component.setState", "controller.setComponentState");
        before(
            &state,
            "controller.setComponentState",
            "controller.setState",
        );
        assert_eq!(*state.component_state.lock().unwrap(), vec![51, 204]);
        assert_eq!(*state.controller_state.lock().unwrap(), vec![9, 8, 7]);
        assert_eq!(*state.values.lock().unwrap(), [51.0 / 255.0, 204.0 / 255.0]);
        let parts = unsafe { loaded.finish(48_000, 256) };
        drop(parts);
        assert!(state.all_released(), "split={split}: {:?}", state.calls());
    }
}

/// A state loaded into a plugin that is already up goes in the same order as at bring-up,
/// the controls follow the controller, and a refusal or a foreign format says no.
#[test]
fn a_vst3_state_loads_into_the_live_instance_in_the_bring_up_order() {
    use crate::plugin_gui::NativeGui;
    use crate::plugin_source::SavedPluginState;
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    let loaded = load(&state, None, BusKind::Audio).expect("loads");
    let mut parts = unsafe { loaded.finish(48_000, 256) };
    let mark = state.calls().len();
    let saved = SavedPluginState::Vst3(Vst3SavedState {
        component: vec![51, 204],
        controller: Some(vec![9, 8, 7]),
    });
    assert!(parts.gui.load_state(&saved));
    let calls = state.calls()[mark..].to_vec();
    let position = |call: &str| calls.iter().position(|c| c == call).unwrap_or(usize::MAX);
    assert!(position("component.setState") < position("controller.setComponentState"));
    assert!(position("controller.setComponentState") < position("controller.setState"));
    assert_eq!(*state.component_state.lock().unwrap(), vec![51, 204]);
    assert_eq!(*state.controller_state.lock().unwrap(), vec![9, 8, 7]);
    assert_eq!(
        parts.gui.controls[0].value.get(),
        51.0 / 255.0,
        "controls follow"
    );

    assert!(!parts.gui.load_state(&SavedPluginState::Clap(vec![1])));
    state.set_fail("controller.setState");
    assert!(!parts.gui.load_state(&saved), "a refusal is reported");
    drop(parts);
    assert!(state.all_released());
}

/// A fresh plugin (no saved state) syncs its controller from its own
/// `getState`.
#[test]
fn a_fresh_plugin_syncs_the_controller_from_get_state() {
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    bring_up_and_drop(&state, None, BusKind::Audio);
    before(&state, "component.getState", "controller.setComponentState");
    assert_eq!(state.count("component.setState"), 0);
}

/// A failed `initialize` leaves nothing behind and is not followed by a
/// `terminate` (the spec's `terminate` pairs a successful `initialize`).
#[test]
fn a_refused_initialize_leaks_nothing_and_is_not_terminated() {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    state.set_fail("component.initialize");
    assert!(load(&state, None, BusKind::Audio).is_err());
    assert_eq!(state.count("component.terminate"), 0);
    assert_eq!(state.count("component.setActive(1)"), 0);
    assert!(state.all_released(), "{:?}", state.calls());
}

/// The position of the last `call`.
fn last(state: &FakeState, call: &str) -> usize {
    state
        .calls()
        .iter()
        .rposition(|c| c == call)
        .unwrap_or_else(|| panic!("{call} not called: {:?}", state.calls()))
}

/// V2b (was V2a's `a_late_failure_terminates_both_halves_before_releasing_
/// them`, one step): a failure injected at each step of the bring-up, in
/// both class shapes and for both input kinds, fails the load with no
/// plugin left half started: nothing leaks, the processor never starts,
/// `terminate` pairs every successful `initialize` and nothing else,
/// connections are undone before the controller goes.
#[test]
fn a_failure_injected_at_each_step_unwinds_clean() {
    // (failing call, component initialized, controller initialized)
    let steps: [(&'static str, bool, bool); 5] = [
        ("component.initialize", false, false),
        ("controller.initialize", true, false),
        ("processor.canProcessSampleSize", true, true),
        ("processor.setupProcessing", true, true),
        ("component.setActive(1)", true, true),
    ];
    for split in [false, true] {
        for input in [BusKind::Audio, BusKind::Event] {
            for (fail, component_up, controller_up) in steps {
                if fail == "controller.initialize" && !split {
                    continue; // a combined class has no separate controller to refuse
                }
                let state = FakeState::new(FakeConfig {
                    split,
                    audio_in: input == BusKind::Audio,
                });
                state.set_fail(fail);
                let err = load(&state, None, input).err();
                let what = format!("split={split} fail={fail}: {:?}", state.calls());
                assert!(err.is_some(), "{what}");
                assert!(state.all_released(), "{what}");
                assert_eq!(
                    state.count("component.terminate"),
                    component_up as usize,
                    "{what}"
                );
                if split {
                    // The controller's `terminate` pairs its own `initialize`
                    // (the failed one included in neither: it was released).
                    let controller_terminated =
                        (controller_up && fail != "controller.initialize") as usize;
                    let controller_initialized = state.count("controller.initialize");
                    assert_eq!(
                        state.count("controller.terminate"),
                        controller_terminated,
                        "{what}"
                    );
                    assert_eq!(
                        controller_initialized,
                        usize::from(controller_up || fail == "controller.initialize"),
                        "{what}"
                    );
                }
                assert_eq!(state.count("processor.setProcessing(1)"), 0, "{what}");
                assert_eq!(state.count("processor.process"), 0, "{what}");
                // Never active when it fails, so never deactivated either.
                assert_eq!(state.count("component.setActive(0)"), 0, "{what}");
                if component_up && split && fail != "controller.initialize" {
                    // Disconnected before terminated, when it got that far.
                    if state.count("controller.connect") > 0 {
                        before(&state, "controller.disconnect", "controller.terminate");
                    }
                }
            }
        }
    }
}

/// Spec order for a split class (V2b): the handler is installed and the
/// pair connected before either side sees a state or the component is
/// set up and activated.
#[test]
fn a_split_controller_is_connected_before_state_sync_and_activation() {
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    let saved = Vst3SavedState {
        component: vec![51, 204],
        controller: Some(vec![1]),
    };
    drop(load(&state, Some(&saved), BusKind::Audio).expect("loads"));
    before(
        &state,
        "controller.initialize",
        "controller.setComponentHandler",
    );
    for later in [
        "component.setState",
        "controller.setComponentState",
        "controller.setState",
        "processor.setupProcessing(48000)",
        "component.setActive(1)",
    ] {
        before(&state, "component.connect", later);
        before(&state, "controller.connect", later);
        before(&state, "controller.setComponentHandler", later);
    }
    // And a fresh plugin: connected before its state is read to sync.
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    drop(load(&state, None, BusKind::Audio).expect("loads"));
    before(&state, "component.connect", "component.getState");
}

/// A refused step of a state restore or sync is not a failed load: the
/// plugin comes up (with whatever it kept), and a refused saved state is
/// on its readouts for the loader to report (a project open's
/// `LoadWarnings`); a refused sync of a fresh plugin is nothing to report.
#[test]
fn a_refused_state_load_still_brings_the_plugin_up() {
    for fail in [
        "component.setState",
        "controller.setComponentState",
        "controller.setState",
    ] {
        let state = FakeState::new(FakeConfig {
            split: true,
            audio_in: true,
        });
        state.set_fail(fail);
        let saved = Vst3SavedState {
            component: vec![51, 204],
            controller: Some(vec![9]),
        };
        let loaded = load(&state, Some(&saved), BusKind::Audio)
            .unwrap_or_else(|e| panic!("{fail} must not fail the load: {e}"));
        assert_eq!(state.count("processor.setProcessing(1)"), 1, "{fail}");
        let parts = unsafe { loaded.finish(48_000, 256) };
        let readouts = parts.gui.readouts();
        assert!(readouts.take_saved_state_refused(), "{fail} is reported");
        assert!(!readouts.take_saved_state_refused(), "{fail}: once");
        drop(parts);
        assert!(state.all_released(), "{fail}");
    }
    // An accepted saved state reports nothing.
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    let saved = Vst3SavedState {
        component: vec![51, 204],
        controller: Some(vec![9]),
    };
    let loaded = load(&state, Some(&saved), BusKind::Audio).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    assert!(!parts.gui.readouts().take_saved_state_refused());
    drop(parts);
    // A fresh plugin whose sync is refused likewise loads, unreported.
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    state.set_fail("controller.setComponentState");
    let loaded = load(&state, None, BusKind::Audio).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    assert!(!parts.gui.readouts().take_saved_state_refused());
}

/// An empty saved component state is accepted without calling the
/// plugin with nothing.
#[test]
fn an_empty_saved_state_is_accepted_silently() {
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    let saved = Vst3SavedState {
        component: Vec::new(),
        controller: None,
    };
    drop(load(&state, Some(&saved), BusKind::Audio).expect("loads"));
    assert_eq!(state.count("component.setState"), 0);
}

/// After a project load the controls hold the plugin's real values, the
/// mirror counts them as delivered, and nothing is latched as a user
/// edit (neither by the load's own chatter nor by a mid-load `beginEdit`).
#[test]
fn controls_start_at_the_restored_values_with_no_override_latched() {
    for split in [false, true] {
        let state = FakeState::new(FakeConfig {
            split,
            audio_in: true,
        });
        state.edit_on_load.store(true, Ordering::SeqCst);
        state
            .restart_on_load
            .store(RESTART_PARAM_VALUES_CHANGED, Ordering::SeqCst);
        let saved = Vst3SavedState {
            component: vec![51, 204],
            controller: None,
        };
        let loaded = load(&state, Some(&saved), BusKind::Audio).expect("loads");
        let parts = unsafe { loaded.finish(48_000, 256) };
        for (i, want) in [51.0f32 / 255.0, 204.0 / 255.0].into_iter().enumerate() {
            let control = &parts.controls[i];
            assert!((control.value.get() - want).abs() < 1e-6, "split={split}");
            assert_eq!(parts.params.delivered(i), Some(control.value.get()));
            assert!(!control.is_automation_overridden(), "split={split} {i}");
            assert_ne!(control.value.get(), 0.5, "not the default");
        }
        drop(parts);
        assert!(state.all_released());
    }
}

/// C6: restarts a plugin raises while loading (JUCE does, from `setState`
/// and `setActive`) leave no cycle for the first frame to run: the bits a
/// deactivate/activate cycle covers are cleared, the ones the main thread
/// handles for free stay.
#[test]
fn restart_bits_raised_during_bring_up_are_cleared_when_a_cycle_covers_them() {
    let handler_flags = |parts: &Vst3Parts| {
        let handler = unsafe { &*(parts.gui.host_handler_ptr as *const HostComponentHandlerObj) };
        handler.restart_flags.load(Ordering::SeqCst)
    };
    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    state.restart_on_load.store(
        RESTART_LATENCY_CHANGED | RESTART_IO_CHANGED | RESTART_RELOAD_COMPONENT,
        Ordering::SeqCst,
    );
    let saved = Vst3SavedState {
        component: vec![1, 2],
        controller: None,
    };
    let loaded = load(&state, Some(&saved), BusKind::Audio).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    assert_eq!(handler_flags(&parts), 0);
    assert_eq!(parts.gui.readouts().attention_pending(), 0);
    drop(parts);

    let state = FakeState::new(FakeConfig {
        split: false,
        audio_in: true,
    });
    state.restart_on_load.store(
        RESTART_LATENCY_CHANGED | RESTART_PARAM_VALUES_CHANGED,
        Ordering::SeqCst,
    );
    let loaded = load(&state, Some(&saved), BusKind::Audio).expect("loads");
    let parts = unsafe { loaded.finish(48_000, 256) };
    assert_eq!(handler_flags(&parts), RESTART_PARAM_VALUES_CHANGED);
    assert_ne!(
        parts.gui.readouts().attention_pending() & crate::plugin_readouts::ATTENTION_RESTART,
        0
    );
}

/// C4: the processor stops, then deactivates, before its controller is
/// disconnected and terminated, and the component is terminated last,
/// which is the order the structure (audio half, then GUI half) can
/// actually produce.
#[test]
fn teardown_stops_the_processor_before_the_controller_goes() {
    let state = FakeState::new(FakeConfig {
        split: true,
        audio_in: true,
    });
    bring_up_and_drop(&state, None, BusKind::Audio);
    let stop = last(&state, "processor.setProcessing(0)");
    let deactivate = last(&state, "component.setActive(0)");
    assert!(stop < deactivate);
    assert!(deactivate < state.position("controller.disconnect"));
    before(&state, "controller.disconnect", "controller.terminate");
    before(&state, "controller.terminate", "component.terminate");
    before(&state, "component.terminate", "component.destroyed");
    assert_eq!(state.count("component.setActive(0)"), 1, "once, idempotent");
    assert!(state.all_released());
}
