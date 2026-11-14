//! The host objects `process()` gets: parameter changes, the event list,
//! and the in-memory state stream.

use super::*;
use crate::plugin_source::MAX_PLUGIN_STATE_BYTES;

// Host-implemented `IParameterChanges`/`IParamValueQueue`, in both
// directions: the input list the host fills before `process`, and the
// output list the plugin fills during it (`ParamChangesObj::for_output`).
// `add_ref`/`release` are no-op stubs: these objects live only for one
// `process()` call, owned by Rust, never retained by the plugin.

/// Points one parameter's queue carries per block. Past it the queue's
/// last point takes each later point's offset and value, so the block
/// still ends on the latest value.
pub(super) const MAX_POINTS_PER_QUEUE: usize = 64;

/// MIDI-driven points (CC, pitch bend) one block carries in all; an
/// instrument drops (and counts) the ones past it.
pub(super) const MIDI_POINT_CAPACITY: usize = 1024;

/// One point of a block's parameter changes: `index` into the instance's
/// parameter list, `seq` the order it was pushed in (host values first),
/// which keeps the sort total.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ParamPoint {
    pub(super) index: u32,
    pub(super) offset: i32,
    pub(super) seq: u32,
    pub(super) value: f64,
}

/// One parameter's points: a range of its `ParamChangesObj`'s pool. An
/// output queue (`writable`) owns one slot of it and keeps only the latest
/// point the plugin adds, as JUCE's host does: the host reads the last
/// value, nothing else.
#[repr(C)]
pub(super) struct ParamValueQueueObj {
    pub(super) vtbl: *const IParamValueQueueVtbl,
    pub(super) param_id: u32,
    points: *mut ParamPoint,
    len: usize,
    writable: bool,
}

impl ParamValueQueueObj {
    /// This queue's points, in offset order.
    pub(super) fn points(&self) -> &[ParamPoint] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: a range of the owning `ParamChangesObj`'s pool, which
        // isn't touched again until the next block rebuilds the queues.
        unsafe { std::slice::from_raw_parts(self.points, self.len) }
    }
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
unsafe extern "C" fn pvq_get_point_count(this: *mut c_void) -> i32 {
    clap_abi::ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        (*(this as *mut ParamValueQueueObj)).len as i32
    })
}
unsafe extern "C" fn pvq_get_point(
    this: *mut c_void,
    index: i32,
    sample_offset: *mut i32,
    value: *mut f64,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if this.is_null() || index < 0 {
            return K_INVALID_ARGUMENT;
        }
        let q = &*(this as *mut ParamValueQueueObj);
        let Some(point) = q.points().get(index as usize) else {
            return K_INVALID_ARGUMENT;
        };
        if !sample_offset.is_null() {
            *sample_offset = point.offset;
        }
        if !value.is_null() {
            *value = point.value;
        }
        K_RESULT_OK
    })
}
/// The plugin's point on an output queue: it replaces the queue's one
/// point (`index` 0). An input queue refuses; a non-finite value is refused.
unsafe extern "C" fn pvq_add_point(
    this: *mut c_void,
    sample_offset: i32,
    value: f64,
    index: *mut i32,
) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if !index.is_null() {
            *index = 0;
        }
        if this.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let q = &mut *(this as *mut ParamValueQueueObj);
        if !q.writable {
            return K_NOT_IMPLEMENTED;
        }
        if !value.is_finite() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: a writable queue's own slot of its list's pool.
        let point = &mut *q.points;
        point.offset = sample_offset;
        point.value = value;
        q.len = 1;
        K_RESULT_OK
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

/// A block's `IParameterChanges`: one queue per changed parameter, every
/// point in one shared pool (one parameter's points contiguous), both
/// sized at construction so a block never grows them.
#[repr(C)]
pub(super) struct ParamChangesObj {
    pub(super) vtbl: *const IParameterChangesVtbl,
    pub(super) queues: Vec<ParamValueQueueObj>,
    points: Vec<ParamPoint>,
    /// Points that didn't fit (the pool full, or folded into a full
    /// queue's last point), and output queues refused (an id not in the
    /// list), since construction.
    overflowed: u64,
    /// An output list's own (empty for an input list, whose `add*` calls
    /// are refused): `(ParamID, param index)` sorted by id, and per param
    /// index the queue `addParameterData` gave it this block.
    output_ids: Box<[(u32, u32)]>,
    output_queue_of: Box<[u32]>,
}

/// `ParamChangesObj::output_queue_of`: no queue yet this block.
const NO_QUEUE: u32 = u32::MAX;

impl ParamChangesObj {
    /// Room for one host value per parameter plus `midi_points`.
    pub(super) fn new(param_count: usize, midi_points: usize) -> Self {
        ParamChangesObj {
            vtbl: &PARAM_CHANGES_VTBL,
            queues: Vec::with_capacity(param_count),
            points: Vec::with_capacity(param_count + midi_points),
            overflowed: 0,
            output_ids: Box::new([]),
            output_queue_of: Box::new([]),
        }
    }

    /// The list the plugin reports its own parameter changes in
    /// (`ProcessData::outputParameterChanges`): at most one queue per
    /// parameter in `param_ids` (one pool slot each, so it never grows);
    /// an id not among them is refused.
    pub(super) fn for_output(param_ids: &[u32]) -> Self {
        let mut output_ids: Vec<(u32, u32)> = param_ids
            .iter()
            .enumerate()
            .map(|(index, &id)| (id, index as u32))
            .collect();
        output_ids.sort_unstable();
        ParamChangesObj {
            output_ids: output_ids.into_boxed_slice(),
            output_queue_of: vec![NO_QUEUE; param_ids.len()].into_boxed_slice(),
            ..Self::new(param_ids.len(), 0)
        }
    }

    /// `addParameterData` on an output list: the queue for `id` (a new one,
    /// with no point yet, the first time this block), by index; `None`
    /// (counted) for an id not in the list. Never allocates.
    fn output_queue(&mut self, id: u32) -> Option<usize> {
        let Ok(found) = self.output_ids.binary_search_by_key(&id, |&(id, _)| id) else {
            self.overflowed += 1;
            return None;
        };
        let index = self.output_ids[found].1;
        let queue = self.output_queue_of[index as usize];
        if queue != NO_QUEUE {
            return Some(queue as usize);
        }
        // One queue and one slot per parameter: the room is always there.
        if self.queues.len() == self.queues.capacity()
            || self.points.len() == self.points.capacity()
        {
            self.overflowed += 1;
            return None;
        }
        self.points.push(ParamPoint {
            index,
            offset: 0,
            seq: 0,
            value: f64::NAN,
        });
        // SAFETY: the slot just pushed; the pool never reallocates.
        let slot = unsafe { self.points.as_mut_ptr().add(self.points.len() - 1) };
        self.queues.push(ParamValueQueueObj {
            vtbl: &PARAM_VALUE_QUEUE_VTBL,
            param_id: id,
            points: slot,
            len: 0,
            writable: true,
        });
        let queue = self.queues.len() - 1;
        self.output_queue_of[index as usize] = queue as u32;
        Some(queue)
    }

    /// Each output queue's `ParamID`, parameter index and the value of its
    /// point, in the order the plugin added them; a queue it added no point
    /// to is left out.
    pub(super) fn output_values(&self) -> impl Iterator<Item = (u32, usize, f64)> + '_ {
        self.queues.iter().filter_map(|q| {
            let point = q.points().last()?;
            Some((q.param_id, point.index as usize, point.value))
        })
    }

    /// Empties an output list for the next block.
    pub(super) fn clear_output(&mut self) {
        for point in &self.points {
            if let Some(queue) = self.output_queue_of.get_mut(point.index as usize) {
                *queue = NO_QUEUE;
            }
        }
        self.clear();
    }

    /// Starts a block: no queues, no points.
    fn clear(&mut self) {
        self.queues.clear();
        self.points.clear();
    }

    /// Adds a point for parameter `index` at `offset`; at one offset the
    /// one pushed last wins. `false` (counted) when the pool is full.
    pub(super) fn push_point(&mut self, index: usize, offset: i32, value: f64) -> bool {
        if self.points.len() == self.points.capacity() {
            self.overflowed += 1;
            return false;
        }
        self.points.push(ParamPoint {
            index: index as u32,
            offset,
            seq: self.points.len() as u32,
            value,
        });
        true
    }

    /// Points that didn't fit, since construction.
    pub(super) fn overflowed(&self) -> u64 {
        self.overflowed
    }

    /// Groups the points into queues: sorted by parameter, offset and push
    /// order (`sort_unstable`, no allocation), one point per offset (the
    /// last pushed), at most `MAX_POINTS_PER_QUEUE` per queue (the last
    /// taking any later one), compacted in place; then one queue per
    /// parameter, addressed by its `ParamID`.
    fn finish(&mut self, param_ids: &[u32]) {
        self.points
            .sort_unstable_by_key(|p| (p.index, p.offset, p.seq));
        let mut write = 0;
        let mut queue_start = 0;
        for read in 0..self.points.len() {
            let point = self.points[read];
            if write > queue_start && self.points[write - 1].index == point.index {
                let last = &mut self.points[write - 1];
                let full = write - queue_start == MAX_POINTS_PER_QUEUE;
                if last.offset == point.offset || full {
                    if last.offset != point.offset {
                        self.overflowed += 1;
                    }
                    *last = point;
                    continue;
                }
            } else {
                queue_start = write;
            }
            self.points[write] = point;
            write += 1;
        }
        self.points.truncate(write);
        let base = self.points.as_mut_ptr();
        let mut start = 0;
        while start < self.points.len() {
            let index = self.points[start].index;
            let len = self.points[start..]
                .iter()
                .take_while(|p| p.index == index)
                .count();
            if let Some(&param_id) = param_ids.get(index as usize) {
                if self.queues.len() < self.queues.capacity() {
                    self.queues.push(ParamValueQueueObj {
                        vtbl: &PARAM_VALUE_QUEUE_VTBL,
                        param_id,
                        // SAFETY: `start < len()`, inside the pool.
                        points: unsafe { base.add(start) },
                        len,
                        writable: false,
                    });
                }
            }
            start += len;
        }
    }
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
/// An output list's queue for `*id` (`ParamChangesObj::output_queue`); an
/// input list refuses, as does an output list for an id not its plugin's.
unsafe extern "C" fn pc_add_parameter_data(
    this: *mut c_void,
    id: *const u32,
    index: *mut i32,
) -> *mut c_void {
    clap_abi::ffi_guard(std::ptr::null_mut(), || {
        if !index.is_null() {
            *index = -1;
        }
        if this.is_null() || id.is_null() {
            return std::ptr::null_mut();
        }
        let obj = &mut *(this as *mut ParamChangesObj);
        let Some(queue) = obj.output_queue(*id) else {
            return std::ptr::null_mut();
        };
        if !index.is_null() {
            *index = queue as i32;
        }
        &mut obj.queues[queue] as *mut ParamValueQueueObj as *mut c_void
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
        let Some(end) = s
            .pos
            .checked_add(n)
            .filter(|&e| e <= MAX_PLUGIN_STATE_BYTES)
        else {
            return K_INVALID_ARGUMENT;
        };
        if n > 0 {
            let src = std::slice::from_raw_parts(buffer as *const u8, n);
            if end > s.data.len() {
                s.data.resize(end, 0);
            }
            s.data[s.pos..end].copy_from_slice(src);
        }
        s.pos = end;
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
            0 => Some(pos),                              // kIBSeekSet
            1 => (s.pos as i64).checked_add(pos),        // kIBSeekCur
            2 => (s.data.len() as i64).checked_add(pos), // kIBSeekEnd
            _ => return K_INVALID_ARGUMENT,
        };
        // A position past the cap would make the next write resize without bound.
        let Some(new_pos) = new_pos.filter(|&p| (0..=MAX_PLUGIN_STATE_BYTES as i64).contains(&p))
        else {
            return K_INVALID_ARGUMENT;
        };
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
/// keeps same-offset events in queue order; `velocity` is a note-off's
/// release velocity too; `live` sets `kIsLive`.
#[derive(Clone, Copy)]
pub(super) struct QueuedNote {
    pub(super) offset: u32,
    pub(super) seq: u32,
    pub(super) channel: u8,
    pub(super) note: u8,
    pub(super) velocity: u8,
    pub(super) is_on: bool,
    pub(super) live: bool,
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
    let Some(note) = obj.notes.get(index as usize) else {
        return K_INVALID_ARGUMENT;
    };
    std::ptr::write(out, note.to_event());
    K_RESULT_OK
}
/// An input list: the plugin's output events go to a `NoteOutListObj`, and only a MIDI
/// effect's `process` gets one.
unsafe extern "C" fn el_add_event(_this: *mut c_void, _event: *mut Event) -> TResult {
    K_NOT_IMPLEMENTED
}

/// The one mapping between this host's notes and VST3's, both ways: a `TapEvent` (velocity
/// 0..=127, the session's) and a VST3 `Event` (velocity 0..=1) meet in a `QueuedNote`.
impl QueuedNote {
    /// A note-on or note-off of the session as a queued note; any other event is `None`.
    /// `seq` keeps same-offset events in the order given.
    pub(super) fn from_tap(event: &crate::note_log::TapEvent, seq: u32) -> Option<Self> {
        use crate::note_log::TapKind;
        let is_on = match event.kind {
            TapKind::NoteOn => true,
            TapKind::NoteOff => false,
            _ => return None,
        };
        Some(QueuedNote {
            offset: event.offset_frames,
            seq,
            channel: event.channel & 0x0F,
            note: event.key,
            velocity: event.a.clamp(0.0, 127.0) as u8,
            is_on,
            live: false,
        })
    }

    /// The session's event for this note, at its offset.
    pub(super) fn to_tap(self) -> crate::note_log::TapEvent {
        use crate::note_log::{TapEvent, TapKind};
        let kind = if self.is_on {
            TapKind::NoteOn
        } else {
            TapKind::NoteOff
        };
        TapEvent::new(
            kind,
            self.note,
            self.channel,
            self.velocity as f32,
            self.offset,
        )
    }

    /// The VST3 event `getEvent` copies out.
    fn to_event(self) -> Event {
        let channel = (self.channel & 0x0F) as i16;
        let velocity = self.velocity.min(127) as f32 / 127.0;
        let (event_type, data) = if self.is_on {
            (
                K_NOTE_ON_EVENT,
                EventData::note_on(NoteOnEvent {
                    channel,
                    pitch: self.note as i16,
                    tuning: 0.0,
                    velocity,
                    length: 0,
                    note_id: -1,
                }),
            )
        } else {
            (
                K_NOTE_OFF_EVENT,
                EventData::note_off(NoteOffEvent {
                    channel,
                    pitch: self.note as i16,
                    velocity,
                    note_id: -1,
                    tuning: 0.0,
                }),
            )
        };
        Event {
            bus_index: 0,
            sample_offset: self.offset as i32,
            ppq_position: 0.0,
            flags: if self.live { EVENT_FLAG_IS_LIVE } else { 0 },
            event_type,
            data,
        }
    }

    /// A note-on or note-off a plugin sent on event bus 0, read back as `to_event` writes
    /// one; any other event is `None`. Its offset is clamped to `0..=last_frame`. Never
    /// live: `kIsLive` from a plugin is ignored.
    fn from_event(event: &Event, last_frame: u32) -> Option<Self> {
        if event.bus_index != 0 {
            return None;
        }
        let bytes = event.data.bytes.as_ptr();
        // SAFETY: both note structs fit the 24-byte union and are plain data.
        let (is_on, channel, pitch, velocity) = match event.event_type {
            K_NOTE_ON_EVENT => {
                let e = unsafe { std::ptr::read_unaligned(bytes as *const NoteOnEvent) };
                (true, e.channel, e.pitch, e.velocity)
            }
            K_NOTE_OFF_EVENT => {
                let e = unsafe { std::ptr::read_unaligned(bytes as *const NoteOffEvent) };
                (false, e.channel, e.pitch, e.velocity)
            }
            _ => return None,
        };
        Some(QueuedNote {
            offset: (event.sample_offset.max(0) as u32).min(last_frame),
            seq: 0,
            channel: channel.clamp(0, 15) as u8,
            note: pitch.clamp(0, 127) as u8,
            velocity: (velocity.clamp(0.0, 1.0) * 127.0).round() as u8,
            is_on,
            live: false,
        })
    }
}

pub(super) static EVENT_LIST_VTBL: IEventListVtbl = IEventListVtbl {
    query_interface: el_query_interface,
    add_ref: el_add_ref,
    release: el_release,
    get_event_count: el_get_event_count,
    get_event: el_get_event,
    add_event: el_add_event,
};

/// Host-implemented output `IEventList` (`ProcessData::outputEvents`) of an effect loaded as
/// a MIDI effect: every note-on and note-off the plugin adds on event bus 0 goes into
/// `notes` as the session's event; other events are accepted and dropped. `notes` is
/// preallocated (or `NoteList::default()`, which refuses everything), so `add_event` never
/// allocates; a full list counts what it refuses. Owned by the audio half, boxed so the
/// pointer `process` hands out stays put.
#[repr(C)]
pub(super) struct NoteOutListObj {
    vtbl: *const IEventListVtbl,
    pub(super) notes: crate::note_log::NoteList,
    /// The block's last frame; a later offset is clamped to it.
    pub(super) last_frame: u32,
}

impl NoteOutListObj {
    pub(super) fn new(notes: crate::note_log::NoteList) -> Self {
        NoteOutListObj {
            vtbl: &NOTE_OUT_LIST_VTBL,
            notes,
            last_frame: 0,
        }
    }

    /// The pointer `ProcessData::outputEvents` takes.
    pub(super) fn as_ptr(&mut self) -> *mut c_void {
        self as *mut Self as *mut c_void
    }
}

/// The plugin writes, never reads, an output list.
unsafe extern "C" fn note_out_get_event_count(_this: *mut c_void) -> i32 {
    0
}
unsafe extern "C" fn note_out_get_event(_this: *mut c_void, _: i32, _: *mut Event) -> TResult {
    K_INVALID_ARGUMENT
}
unsafe extern "C" fn note_out_add_event(this: *mut c_void, event: *mut Event) -> TResult {
    clap_abi::ffi_guard(K_INTERNAL_ERROR, || {
        if this.is_null() || event.is_null() {
            return K_INVALID_ARGUMENT;
        }
        let obj = &mut *(this as *mut NoteOutListObj);
        if let Some(note) = QueuedNote::from_event(&*event, obj.last_frame) {
            obj.notes.push(note.to_tap());
        }
        K_RESULT_OK
    })
}

static NOTE_OUT_LIST_VTBL: IEventListVtbl = IEventListVtbl {
    query_interface: el_query_interface,
    add_ref: el_add_ref,
    release: el_release,
    get_event_count: note_out_get_event_count,
    get_event: note_out_get_event,
    add_event: note_out_add_event,
};

/// One audio half's two parameter lists, both sized at load: the host's
/// changes going in (`input`, plus room for `midi_points`) and the
/// plugin's own coming out (`output`, `ParamChangesObj::for_output`).
pub(super) struct ParamLists {
    pub(super) input: Box<ParamChangesObj>,
    pub(super) output: Box<ParamChangesObj>,
}

impl ParamLists {
    pub(super) fn new(param_ids: &[u32], midi_points: usize) -> Self {
        Self {
            input: Box::new(ParamChangesObj::new(param_ids.len(), midi_points)),
            output: Box::new(ParamChangesObj::for_output(param_ids)),
        }
    }

    /// Points `data` at both lists.
    pub(super) fn attach(&mut self, data: &mut ProcessData) {
        data.input_parameter_changes = self.input.as_mut() as *mut ParamChangesObj as *mut c_void;
        data.output_parameter_changes = self.output.as_mut() as *mut ParamChangesObj as *mut c_void;
    }
}

/// What the processor last reported through its output parameter changes,
/// per param index, for the main thread to adopt (`Vst3Gui::
/// adopt_plugin_param_value`): the controller never sees it, and the id
/// alone (`PluginReadouts::param_changed`, which puts the param ahead of
/// the round-robin poll) carries no value. Shared by both halves through
/// `Vst3Core`; the audio half writes, the main thread takes.
pub(super) struct ProcessorOutput {
    /// The last value per param; NaN when none is waiting.
    values: Box<[AtomicF32]>,
    /// The instance's `ParamID`s, by param index, for an output list of
    /// its own (`Vst3Core::warm_up`).
    param_ids: Box<[u32]>,
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
}

impl ProcessorOutput {
    pub(super) fn new(
        param_ids: &[u32],
        readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    ) -> Self {
        Self {
            values: param_ids.iter().map(|_| AtomicF32::new(f32::NAN)).collect(),
            param_ids: param_ids.into(),
            readouts,
        }
    }

    /// An output list for these params (one per call, not for the audio
    /// thread).
    pub(super) fn new_list(&self) -> ParamChangesObj {
        ParamChangesObj::for_output(&self.param_ids)
    }

    /// After `process`: keeps each output queue's value (a non-finite one
    /// is ignored), queues its id for the main thread's next read, and
    /// empties the list for the next block. Audio half; never allocates.
    pub(super) fn collect(&self, output: &mut ParamChangesObj) {
        for (id, index, value) in output.output_values() {
            let Some(slot) = self.values.get(index) else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            slot.set(value.clamp(0.0, 1.0) as f32);
            self.readouts.param_changed(id);
        }
        output.clear_output();
    }

    /// The instance's readouts (the GUI half's), for the audio half's
    /// "sleeping" flag.
    pub(super) fn readouts(&self) -> &crate::plugin_readouts::PluginReadouts {
        &self.readouts
    }

    /// The value waiting for param `index`, taken. Main thread.
    pub(super) fn take(&self, index: usize) -> Option<f32> {
        let value = self.values.get(index)?.swap(f32::NAN);
        value.is_finite().then_some(value)
    }
}

/// Fills `changes` with every pending param (`ParamMirror::
/// queue_pending`; one point at offset 0 per changed param). The caller
/// commits after `process` (`ParamMirror::commit`).
pub(super) fn push_param_changes(
    changes: &mut ParamChangesObj,
    param_ids: &[u32],
    params: &ParamMirror,
    serial: u64,
    in_flight: &mut InFlight,
) {
    push_param_changes_with(changes, param_ids, params, serial, in_flight, |_| {});
}

/// `push_param_changes`, with `more` adding its own points (an
/// instrument's MIDI) after the host values, so at one offset its point
/// wins.
pub(super) fn push_param_changes_with(
    changes: &mut ParamChangesObj,
    param_ids: &[u32],
    params: &ParamMirror,
    serial: u64,
    in_flight: &mut InFlight,
    more: impl FnOnce(&mut ParamChangesObj),
) {
    changes.clear();
    // VST3 has no gesture events; the edges are ignored.
    params.queue_pending(in_flight, serial, |event| {
        if let ParamEvent::Value(i, value) = event {
            changes.push_point(i, 0, value as f64);
        }
    });
    more(changes);
    changes.finish(param_ids);
}

/// The `ProcessContext` a block carries, from the same `MusicalFields` the
/// CLAP transport event reads (engine beats are the quarter notes the format
/// counts in, and a bar is the meter's true length in them). `playhead_samples` is the
/// song position in samples; `continuousTimeSamples` is the engine's
/// never-rewinding frame clock. `systemTime` is set only when the engine
/// supplies one (`system_time_ns` != 0: every engine block), with its valid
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
        // The cycle's bounds are valid whenever there is one; it is
        // active only while the engine wraps (not while a take records).
        (
            m.loop_end_beats > m.loop_start_beats,
            PROCESS_CONTEXT_CYCLE_VALID,
        ),
        (m.looping, PROCESS_CONTEXT_CYCLE_ACTIVE),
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
    lists: &mut ParamLists,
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
    // Not a block: a flush hears no heard value, the next block sends it again.
    push_param_changes(&mut lists.input, param_ids, params, 0, in_flight);
    if !lists.input.queues.is_empty() {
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
        // A MIDI effect's event output is on, so its list is never null; what a zero-sample
        // call sends is nobody's block and is dropped (an empty list refuses, never allocates).
        let mut discard = NoteOutListObj::new(crate::note_log::NoteList::default());
        let output_events = if core.input == BusKind::MidiEffect {
            discard.as_ptr()
        } else {
            std::ptr::null_mut()
        };
        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: 0,
            num_inputs: 0,
            num_outputs: 0,
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: std::ptr::null_mut(),
            output_parameter_changes: std::ptr::null_mut(),
            input_events: events as *mut EventListObj as *mut c_void,
            output_events,
            process_context: &mut ctx,
        };
        lists.attach(&mut data);
        unsafe { core.process(&mut data) };
        core.processor_out.collect(&mut lists.output);
    }
    params.commit(in_flight);
    core.param_delivery.acknowledge(request);
}
