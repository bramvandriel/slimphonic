//! The input/output event lists handed to `process` and `flush`.

use super::*;

/// The input-event buffer for one `process()` call: heterogeneous events
/// as raw bytes in one arena (every CLAP event starts with a
/// `ClapEventHeader`). Never mutated once handed to the plugin, so the
/// pointers stay valid.
#[derive(Default)]
pub(super) struct EventList {
    arena: Vec<u8>,
    offsets: Vec<usize>,
}

/// The largest event this host ever queues, for pre-sizing `EventList`.
const MAX_QUEUED_EVENT_SIZE: usize = {
    let sizes = [
        std::mem::size_of::<ClapEventTransport>(),
        std::mem::size_of::<ClapEventParamValue>(),
        std::mem::size_of::<ClapEventNote>(),
        std::mem::size_of::<ClapEventNoteExpression>(),
        std::mem::size_of::<ClapEventMidi>(),
    ];
    let mut max = 0;
    let mut i = 0;
    while i < sizes.len() {
        if sizes[i] > max {
            max = sizes[i];
        }
        i += 1;
    }
    // Rounded up: each push may add up to EVENT_ALIGN - 1 bytes of padding.
    max.next_multiple_of(EVENT_ALIGN)
};

/// Every event starts on this boundary: the structs hold `f64`/`i64` fields, and a plugin
/// reads them through a typed pointer (misaligned, that is undefined behaviour).
const EVENT_ALIGN: usize = 8;

/// Events per block a plugin's lists are sized for beyond three per param
/// (gesture begin, value, end): notes, MIDI and the transport. More only grows the list once.
pub(super) const EVENT_HEADROOM: usize = 512;

/// An effect's event list: three events per param and the headroom, plus
/// the room for a block's notes when it has a note port.
pub(super) fn effect_event_list(params: usize, has_note_port: bool) -> EventList {
    let notes = if has_note_port {
        crate::note_input::NOTE_EVENT_ROOM
    } else {
        0
    };
    EventList::with_capacity(params * 3 + EVENT_HEADROOM + notes)
}

impl EventList {
    /// Room for `events` events, so a block's pushes don't grow it on the
    /// audio thread.
    pub(super) fn with_capacity(events: usize) -> Self {
        Self {
            arena: Vec::with_capacity(events * MAX_QUEUED_EVENT_SIZE),
            offsets: Vec::with_capacity(events),
        }
    }

    pub(super) fn push<T>(&mut self, event: T) {
        // Padding keeps each event aligned (a 20-byte gesture would otherwise misalign
        // everything after it); the arena base is the allocator's, at least 8-aligned.
        let offset = self.arena.len().next_multiple_of(EVENT_ALIGN);
        self.arena.resize(offset, 0);
        let bytes = unsafe {
            std::slice::from_raw_parts(&event as *const T as *const u8, std::mem::size_of::<T>())
        };
        self.arena.extend_from_slice(bytes);
        self.offsets.push(offset);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    /// Clears for reuse, keeping capacity (no per-block allocation).
    pub(super) fn clear(&mut self) {
        self.arena.clear();
        self.offsets.clear();
    }
}

pub(super) unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    let ctx = (*list).ctx as *const EventList;
    (*ctx).offsets.len() as u32
}
pub(super) unsafe extern "C" fn events_get(
    list: *const ClapInputEvents,
    index: u32,
) -> *const ClapEventHeader {
    let ctx: &EventList = &*((*list).ctx as *const EventList);
    match ctx.offsets.get(index as usize) {
        Some(&offset) => ctx.arena.as_ptr().add(offset) as *const ClapEventHeader,
        None => std::ptr::null(),
    }
}
/// What `out_events_try_push` reads through `ClapOutputEvents::ctx`, built on the stack for
/// one `process` or `flush` call: the instance's readouts (param changes, and every note for
/// `PluginReadouts::note_out`, the sandbox child's sink) and, for an effect with a note
/// output, the slot's list the notes are collected in. Either pointer may be null.
pub(super) struct OutputContext {
    readouts: *const crate::plugin_readouts::PluginReadouts,
    notes: *mut crate::note_log::NoteList,
}

impl OutputContext {
    /// Param changes and notes go to `readouts`; notes also to `notes` when given.
    pub(super) fn new(
        readouts: &crate::plugin_readouts::PluginReadouts,
        notes: Option<&mut crate::note_log::NoteList>,
    ) -> Self {
        Self {
            readouts,
            notes: notes.map_or(std::ptr::null_mut(), |list| list as *mut _),
        }
    }

    /// Everything the plugin sends is dropped: a warm-up or probe call nobody reads.
    pub(super) fn discard() -> Self {
        Self {
            readouts: std::ptr::null(),
            notes: std::ptr::null_mut(),
        }
    }

    /// The output list for the plugin call; valid while `self` and what it points at are.
    pub(super) fn events(&self) -> ClapOutputEvents {
        ClapOutputEvents {
            ctx: self as *const Self as *mut c_void,
            try_push: out_events_try_push,
        }
    }
}

/// `ctx` is an `OutputContext`. A plugin-originated
/// parameter change (a knob dragged in its native GUI, a context-menu
/// action) only queues the param's id (`PluginReadouts::param_changed`,
/// wait-free); the value itself is read back on the main thread by
/// `SlimphonicApp::poll_plugin_params`, which reads just that param, so a
/// drag costs one read per frame rather than a pass over every param.
/// The value and the plugin's gesture state go to `PluginReadouts::param_value_event`
/// too: while an automation adjusts the param, only an edit inside a gesture counts.
/// Notes and MIDI go to the context's note list, when it has one, and to
/// `PluginReadouts::note_out`; note-end and other events are discarded.
pub(super) unsafe extern "C" fn out_events_try_push(
    list: *const ClapOutputEvents,
    event: *const ClapEventHeader,
) -> bool {
    if list.is_null() || event.is_null() {
        return true;
    }
    let ctx = (*list).ctx as *const OutputContext;
    if ctx.is_null() {
        return true;
    }
    let ctx = &*ctx;
    let header = &*event;
    if header.space_id != CLAP_CORE_EVENT_SPACE_ID {
        return true;
    }
    let readouts = ctx.readouts.as_ref();
    match header.event_type {
        CLAP_EVENT_PARAM_VALUE => {
            let Some(readouts) = readouts else {
                return true;
            };
            if header.size as usize >= std::mem::size_of::<ClapEventParamValue>() {
                let event = &*(event as *const ClapEventParamValue);
                readouts.param_changed(event.param_id);
                readouts.param_value_event(event.param_id, event.value);
            } else {
                readouts.mark_params_dirty();
            }
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END
            if header.size as usize >= std::mem::size_of::<ClapEventParamGesture>() =>
        {
            if let Some(readouts) = readouts {
                readouts.param_gesture_event(
                    (*(event as *const ClapEventParamGesture)).param_id,
                    header.event_type == CLAP_EVENT_PARAM_GESTURE_BEGIN,
                );
            }
        }
        _ => {
            if let Some(event) = super::note_events::tap_of_output_event(header) {
                if let Some(notes) = ctx.notes.as_mut() {
                    notes.push(event);
                }
                if let Some(readouts) = readouts {
                    readouts.note_out(&event);
                }
            }
        }
    }
    true
}
