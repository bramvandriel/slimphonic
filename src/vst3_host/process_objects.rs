//! The host objects `process()` gets: parameter changes, the event list,
//! and the in-memory state stream.

use super::*;

// Host-implemented `IParameterChanges`/`IParamValueQueue`. `add_ref`/
// `release` are no-op stubs: these objects live only for one `process()`
// call, owned by Rust, never retained by the plugin.

#[repr(C)]
pub(super) struct ParamValueQueueObj {
    pub(super) vtbl: *const IParamValueQueueVtbl,
    pub(super) param_id: u32,
    pub(super) value: f64,
}

unsafe extern "C" fn pvq_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
}
unsafe extern "C" fn pvq_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pvq_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pvq_get_parameter_id(this: *mut c_void) -> u32 {
    clap_abi::ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        (*(this as *mut ParamValueQueueObj)).param_id
    })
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
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if index != 0 || this.is_null() {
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
    })
}
unsafe extern "C" fn pvq_add_point(
    _this: *mut c_void,
    _sample_offset: i32,
    _value: f64,
    index: *mut i32,
) -> TResult {
    // Plugin -> host direction only; never attached by this host.
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if !index.is_null() {
            *index = 0;
        }
        K_NOT_IMPLEMENTED
    })
}

pub(super) static PARAM_VALUE_QUEUE_VTBL: IParamValueQueueVtbl = IParamValueQueueVtbl {
    query_interface: pvq_query_interface,
    add_ref: pvq_add_ref,
    release: pvq_release,
    get_parameter_id: pvq_get_parameter_id,
    get_point_count: pvq_get_point_count,
    get_point: pvq_get_point,
    add_point: pvq_add_point,
};

#[repr(C)]
pub(super) struct ParamChangesObj {
    pub(super) vtbl: *const IParameterChangesVtbl,
    pub(super) queues: Vec<ParamValueQueueObj>,
}

unsafe extern "C" fn pc_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
}
unsafe extern "C" fn pc_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pc_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn pc_get_parameter_count(this: *mut c_void) -> i32 {
    clap_abi::ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        (*(this as *mut ParamChangesObj)).queues.len() as i32
    })
}
unsafe extern "C" fn pc_get_parameter_data(this: *mut c_void, index: i32) -> *mut c_void {
    clap_abi::ffi_guard(std::ptr::null_mut(), || {
        if this.is_null() || index < 0 {
            return std::ptr::null_mut();
        }
        let obj = &mut *(this as *mut ParamChangesObj);
        match obj.queues.get_mut(index as usize) {
            Some(q) => q as *mut ParamValueQueueObj as *mut c_void,
            None => std::ptr::null_mut(),
        }
    })
}
unsafe extern "C" fn pc_add_parameter_data(
    _this: *mut c_void,
    _id: *const u32,
    index: *mut i32,
) -> *mut c_void {
    clap_abi::ffi_guard(std::ptr::null_mut(), || {
        if !index.is_null() {
            *index = -1;
        }
        std::ptr::null_mut()
    })
}

pub(super) static PARAM_CHANGES_VTBL: IParameterChangesVtbl = IParameterChangesVtbl {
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
pub(super) struct MemBStreamObj {
    pub(super) vtbl: *const IBStreamVtbl,
    pub(super) data: Vec<u8>,
    pub(super) pos: usize,
}

impl MemBStreamObj {
    /// A stream over `data`, positioned at 0: each state call gets a fresh one.
    pub(super) fn new(data: Vec<u8>) -> Self {
        Self {
            vtbl: &MEM_BSTREAM_VTBL,
            data,
            pos: 0,
        }
    }
}

unsafe extern "C" fn bs_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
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
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if buffer.is_null() && num_bytes > 0 {
            return K_INVALID_ARGUMENT;
        }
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
    })
}
unsafe extern "C" fn bs_write(
    this: *mut c_void,
    buffer: *const c_void,
    num_bytes: i32,
    num_bytes_written: *mut i32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if buffer.is_null() && num_bytes > 0 {
            return K_INVALID_ARGUMENT;
        }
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
    })
}
unsafe extern "C" fn bs_seek(this: *mut c_void, pos: i64, mode: i32, result: *mut i64) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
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
    })
}
unsafe extern "C" fn bs_tell(this: *mut c_void, pos: *mut i64) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        let s = &*(this as *mut MemBStreamObj);
        if !pos.is_null() {
            *pos = s.pos as i64;
        }
        K_RESULT_OK
    })
}

pub(super) static MEM_BSTREAM_VTBL: IBStreamVtbl = IBStreamVtbl {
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
pub(super) struct QueuedNote {
    pub(super) offset: u32,
    pub(super) seq: u32,
    pub(super) note: u8,
    pub(super) velocity: u8,
    pub(super) is_on: bool,
}

#[repr(C)]
pub(super) struct EventListObj {
    pub(super) vtbl: *const IEventListVtbl,
    pub(super) notes: Vec<QueuedNote>,
}

unsafe extern "C" fn el_query_interface(
    _this: *mut c_void,
    _iid: *const TUid,
    obj: *mut *mut c_void,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if obj.is_null() {
            return K_INVALID_ARGUMENT;
        }
        *obj = std::ptr::null_mut();
        K_NO_INTERFACE
    })
}
unsafe extern "C" fn el_add_ref(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn el_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "C" fn el_get_event_count(this: *mut c_void) -> i32 {
    clap_abi::ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        (*(this as *mut EventListObj)).notes.len() as i32
    })
}
unsafe extern "C" fn el_get_event(this: *mut c_void, index: i32, out: *mut Event) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || el_get_event_body(this, index, out))
}
unsafe fn el_get_event_body(this: *mut c_void, index: i32, out: *mut Event) -> TResult {
    if out.is_null() || this.is_null() || index < 0 {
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

pub(super) static EVENT_LIST_VTBL: IEventListVtbl = IEventListVtbl {
    query_interface: el_query_interface,
    add_ref: el_add_ref,
    release: el_release,
    get_event_count: el_get_event_count,
    get_event: el_get_event,
    add_event: el_add_event,
};

/// Fills `changes` with every pending param (`ParamMirror::
/// queue_pending`; block-granular, one point at offset 0 per changed
/// param). The caller commits after `process` (`ParamMirror::commit`).
pub(super) fn push_param_changes(
    changes: &mut ParamChangesObj,
    param_ids: &[u32],
    params: &ParamMirror,
    in_flight: &mut InFlight,
) {
    changes.queues.clear();
    // VST3 has no gesture events; the edges are ignored.
    params.queue_pending(in_flight, |event| {
        if let ParamEvent::Value(i, value) = event {
            changes.queues.push(ParamValueQueueObj {
                vtbl: &PARAM_VALUE_QUEUE_VTBL,
                param_id: param_ids[i],
                value: value as f64,
            });
        }
    });
}

/// The `ProcessContext` a block carries, from the same `MusicalFields` the
/// CLAP transport event reads (engine beats are the quarter notes the format
/// counts in, and a bar is the meter's true length in them). `playhead_samples` is the
/// song position in samples; `continuousTimeSamples` is the engine's
/// never-rewinding frame clock. `systemTime` is set only when the engine
/// supplies one (`system_time_ns` != 0; it doesn't yet), with its valid
/// flag. Pure arithmetic, no allocation.
pub(super) fn process_context(
    transport: &TransportInfo,
    playhead_samples: u64,
    sample_rate: f64,
) -> ProcessContext {
    let m = transport.musical_fields();
    let mut state = PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
        | PROCESS_CONTEXT_BAR_POSITION_VALID
        | PROCESS_CONTEXT_CONT_TIME_VALID;
    for (on, flag) in [
        (m.playing, PROCESS_CONTEXT_PLAYING),
        (m.recording, PROCESS_CONTEXT_RECORDING),
        (
            m.looping,
            PROCESS_CONTEXT_CYCLE_ACTIVE | PROCESS_CONTEXT_CYCLE_VALID,
        ),
        (m.tempo_bpm > 0.0, PROCESS_CONTEXT_TEMPO_VALID),
        (
            m.time_sig_num > 0 && m.time_sig_den > 0,
            PROCESS_CONTEXT_TIME_SIG_VALID,
        ),
        (m.system_time_ns != 0, PROCESS_CONTEXT_SYSTEM_TIME_VALID),
    ] {
        if on {
            state |= flag;
        }
    }
    ProcessContext {
        state,
        sample_rate,
        project_time_samples: playhead_samples as i64,
        system_time: m.system_time_ns,
        continuous_time_samples: m.frame_clock as i64,
        project_time_music: m.song_pos_beats,
        bar_position_music: m.bar_start_beats,
        cycle_start_music: m.loop_start_beats,
        cycle_end_music: m.loop_end_beats,
        tempo: m.tempo_bpm,
        time_sig_numerator: m.time_sig_num.min(i32::MAX as u32) as i32,
        time_sig_denominator: m.time_sig_den.min(i32::MAX as u32) as i32,
        ..Default::default()
    }
}

/// A zero-sample `process` that hands the plugin its pending param changes
/// when no audio block does (a bypassed slot, a muted track, a save with no
/// stream). Both bus lists point at real `AudioBusBuffers` with zero
/// channels, and every list is non-null (StyleGuideAndTips section 12:
/// u-he's plugins read `inputs[0]` whatever `numInputs` says). Does nothing
/// while the plugin may not be called (the audio half asks its restart gate
/// before it calls this); commits and acknowledges the way a
/// real block does. Audio role only.
pub(super) fn flush_params(
    core: &Vst3Core,
    changes: &mut ParamChangesObj,
    events: &mut EventListObj,
    param_ids: &[u32],
    params: &ParamMirror,
    in_flight: &mut InFlight,
    sample_rate: f64,
) {
    let request = core.param_delivery.requested();
    if !core.may_call_plugin() {
        core.param_delivery.acknowledge(request);
        return;
    }
    push_param_changes(changes, param_ids, params, in_flight);
    if !changes.queues.is_empty() {
        let mut no_channels: [*mut f32; 1] = [std::ptr::null_mut()];
        let mut in_bus = AudioBusBuffers {
            num_channels: 0,
            silence_flags: 0,
            channel_buffers32: no_channels.as_mut_ptr(),
        };
        let mut out_bus = AudioBusBuffers {
            num_channels: 0,
            silence_flags: 0,
            channel_buffers32: no_channels.as_mut_ptr(),
        };
        let mut ctx = ProcessContext {
            sample_rate,
            ..Default::default()
        };
        events.notes.clear();
        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: 0,
            num_inputs: 0,
            num_outputs: 0,
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: changes as *mut ParamChangesObj as *mut c_void,
            output_parameter_changes: std::ptr::null_mut(),
            input_events: events as *mut EventListObj as *mut c_void,
            output_events: std::ptr::null_mut(),
            process_context: &mut ctx,
        };
        unsafe { core.process(&mut data) };
    }
    params.commit(in_flight);
    core.param_delivery.acknowledge(request);
}
