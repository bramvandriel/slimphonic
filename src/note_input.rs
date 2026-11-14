//! A slot's incoming notes, on the slot's own clock. The notes another
//! track sends are logged after its MIDI effects, `source_late` frames
//! behind the song (the latency of the MIDI chains they went through,
//! `TrackHandle::copy_note_log`); the audio the slot processes at that
//! point of its chain is `slot_late` frames behind the song (the same
//! number `Effect::set_transport` is shifted by and the sidechain tap is
//! aligned to). So each note waits `slot_late - source_late` frames in a
//! preallocated queue that spans blocks and is handed to the plugin when
//! its frame comes: a note the source plays at song frame F reaches the
//! slot with the slot's audio of F, as its sidechain does. Audio, sidechain
//! and notes then coincide however long the chains are. A source later than
//! the slot is the sidechain's case (`EffectChain::align_sidechain`): the
//! notes wait nothing, arrive as late as they are, and the block counts in
//! `sidechain_misaligned_blocks`.
//!
//! Anything that breaks the line between the song and the slot's clock
//! (stop, seek, panic, a source change, a latency change on either side, a
//! bypass or a route going away) empties the queue and ends the notes the
//! plugin holds, so none is stuck and none arrives out of place.

use crate::note_log::{TapEvent, TapKind, NOTE_LOG_ROOM};
use crate::plugin_sleep::HeldNotes;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// Notes waiting for their frame, per slot; more are dropped and counted
/// (`DropoutCounters::midi_events_dropped`). 3000 frames of delay at a
/// dense 16th-note stream is far below it.
pub const NOTE_DELAY_CAPACITY: usize = 4096;

/// Events one block hands the plugin; a due event past it is dropped and
/// counted. Matches what a note-port effect's event list is sized for.
pub const NOTE_BLOCK_CAPACITY: usize = 1024;

/// The notes an instrument can hold at once: 16 channels of 128 keys, the
/// size `HeldNotes` tracks. Every one of them can need a release in a block.
pub const HELD_NOTE_SLOTS: usize = 16 * 128;

/// Room for a block's events: the capacity for everything plus the
/// releases that always get through.
pub const NOTE_EVENT_ROOM: usize = NOTE_BLOCK_CAPACITY + HELD_NOTE_SLOTS;

/// Expression traffic (bends, pressure, CCs, curve points) stops this many
/// events below a queue's capacity, so a burst of it at a loop wrap never
/// crowds out the note-ons that follow.
pub const NOTE_RESERVE: usize = 256;

/// What an event is worth to a full queue (`admit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventClass {
    /// Ends sound (see `is_release_midi`): always taken.
    Release,
    /// Starts a note.
    Note,
    /// Bends, pressure, CCs and note expressions: the first to go.
    Expression,
}

/// The one admission rule of every note queue: a release is taken while the
/// queue holds fewer than `cap + HELD_NOTE_SLOTS` (so a full block never
/// leaves a note hanging), a note-on below `cap`, an expression below
/// `cap - NOTE_RESERVE`. `cap` is the named capacity the queue was built for,
/// never `Vec::capacity()`, which may be larger; storage is `cap +
/// HELD_NOTE_SLOTS`.
pub fn admit(len: usize, cap: usize, class: EventClass) -> bool {
    match class {
        EventClass::Release => len < cap + HELD_NOTE_SLOTS,
        EventClass::Note => len < cap,
        EventClass::Expression => len < cap.saturating_sub(NOTE_RESERVE),
    }
}

/// The class of a raw MIDI message.
pub fn class_of_midi(data: [u8; 3]) -> EventClass {
    if is_release_midi(data) {
        EventClass::Release
    } else if data[0] & 0xF0 == 0x90 {
        EventClass::Note
    } else {
        EventClass::Expression
    }
}

/// The class of a logged event.
pub fn class_of_tap(event: &TapEvent) -> EventClass {
    match event.kind {
        TapKind::NoteOff => EventClass::Release,
        TapKind::NoteOn => EventClass::Note,
        TapKind::ControlChange if is_release_cc(event.key, event.a as u8) => EventClass::Release,
        TapKind::ControlChange | TapKind::Expression(_) | TapKind::PitchBend => {
            EventClass::Expression
        }
    }
}

/// Whether a raw MIDI message ends sound: note-off, note-on with velocity 0,
/// sustain off (CC 64 below 64), all sound off (CC 120), all notes off (CC 123).
pub fn is_release_midi(data: [u8; 3]) -> bool {
    match data[0] & 0xF0 {
        0x80 => true,
        0x90 => data[2] == 0,
        0xB0 => is_release_cc(data[1], data[2]),
        _ => false,
    }
}

/// `is_release_midi` for a control change.
pub fn is_release_cc(cc: u8, value: u8) -> bool {
    (cc == 64 && value < 64) || cc == 120 || cc == 123
}

/// What `NoteInput::block` needs to know about the block and the slot.
pub struct NoteBlock {
    /// The track the slot takes notes from, if any.
    pub source: Option<u64>,
    /// Bumped whenever the pick changed (`EffectSlot::midi_epoch`).
    pub pick_epoch: u32,
    /// The slot's lateness against the song, the value the chain also
    /// shifts the transport by.
    pub slot_late: u32,
    /// The engine's monotonic output frame at the block's start.
    pub frame_clock: u64,
    pub frames: usize,
    pub playing: bool,
    /// Changes on a Stop or a panic.
    pub epoch: u64,
    /// A seek was applied at the start of this block.
    pub seeked: bool,
    /// The slot is bypassed: nothing is delivered.
    pub bypassed: bool,
}

pub struct NoteInput {
    /// `(frame the note is due at, the note)`, in due order: blocks arrive
    /// in order and the delay is constant between flushes.
    queue: VecDeque<(u64, TapEvent)>,
    held: HeldNotes,
    /// The source's block, copied.
    scratch: Vec<TapEvent>,
    /// What this block hands the plugin.
    due: Vec<TapEvent>,
    /// The next block ends every held note first.
    release_pending: bool,
    last: Option<Seen>,
    /// The source's lateness in the last block it was read.
    source_late: u32,
}

/// What the previous block looked like, to notice a break.
struct Seen {
    source: Option<u64>,
    pick_epoch: u32,
    slot_late: u32,
    playing: bool,
    epoch: u64,
}

impl NoteInput {
    pub fn new() -> Self {
        NoteInput {
            queue: VecDeque::with_capacity(NOTE_DELAY_CAPACITY + HELD_NOTE_SLOTS),
            held: HeldNotes::default(),
            scratch: Vec::with_capacity(NOTE_LOG_ROOM),
            due: Vec::with_capacity(NOTE_EVENT_ROOM),
            release_pending: false,
            last: None,
            source_late: 0,
        }
    }

    /// Whether anything is queued or held: a slot with no source still
    /// has to run its last block to end its notes.
    pub fn busy(&self) -> bool {
        self.release_pending || self.held.any() || !self.queue.is_empty()
    }

    /// Drops what is queued and has the next block end the held notes.
    pub fn flush(&mut self) {
        self.queue.clear();
        self.release_pending = self.held.any();
    }

    /// One block: reads the source through `lookup` (fills the scratch it
    /// is given with the source's block and returns how late its notes are
    /// against the song, `None` when it could not), queues it on the slot's
    /// clock and returns what falls due in this block, offsets relative to
    /// its start, in time order. A source later than the slot counts one in
    /// `misaligned`.
    pub fn block(
        &mut self,
        b: &NoteBlock,
        lookup: &mut dyn FnMut(u64, &mut Vec<TapEvent>) -> Option<u32>,
        dropped: &AtomicU64,
        misaligned: &AtomicU64,
    ) -> &[TapEvent] {
        let mut read = None;
        if let (Some(source), false) = (b.source, b.bypassed) {
            self.scratch.clear();
            read = lookup(source, &mut self.scratch);
        }
        let broke = self.last.as_ref().is_some_and(|last| {
            b.seeked
                || last.epoch != b.epoch
                || last.pick_epoch != b.pick_epoch
                || last.slot_late != b.slot_late
                || last.source != b.source
                || (last.playing && !b.playing)
                || read.is_some_and(|late| late != self.source_late)
        });
        self.last = Some(Seen {
            source: b.source,
            pick_epoch: b.pick_epoch,
            slot_late: b.slot_late,
            playing: b.playing,
            epoch: b.epoch,
        });
        if broke {
            self.flush();
        }

        if let Some(source_late) = read {
            self.source_late = source_late;
            if source_late > b.slot_late {
                misaligned.fetch_add(1, Ordering::Relaxed);
            }
            let shift = b.frame_clock + b.slot_late.saturating_sub(source_late) as u64;
            for event in &self.scratch {
                if admit(self.queue.len(), NOTE_DELAY_CAPACITY, class_of_tap(event)) {
                    self.queue
                        .push_back((shift + event.offset_frames as u64, *event));
                } else {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        } else {
            // Gone, muted, unrouted, unlistened or bypassed.
            self.flush();
        }

        self.due.clear();
        if self.release_pending {
            self.release_pending = false;
            self.held.drain(|channel, key| {
                if !admit(self.due.len(), NOTE_BLOCK_CAPACITY, EventClass::Release) {
                    return;
                }
                self.due.push(TapEvent::release(channel, key));
            });
        }
        let block_end = b.frame_clock + b.frames as u64;
        let last_offset = b.frames.saturating_sub(1) as u32;
        while let Some(&(due, event)) = self.queue.front() {
            if due >= block_end {
                break;
            }
            self.queue.pop_front();
            if !admit(self.due.len(), NOTE_BLOCK_CAPACITY, class_of_tap(&event)) {
                dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            // Overdue (the slot was busy last block) lands on the first frame.
            let offset = (due.saturating_sub(b.frame_clock) as u32).min(last_offset);
            match event.kind {
                TapKind::NoteOn => self.held.note_on(event.channel, event.key),
                // The end of a note a flush already ended is not sent.
                TapKind::NoteOff if !self.held.is_held(event.channel, event.key) => continue,
                TapKind::NoteOff => self.held.note_off(event.channel, event.key),
                _ => {}
            }
            // The source's flags are its own stage's; this slot reads none.
            self.due.push(TapEvent {
                offset_frames: offset,
                flags: 0,
                ..event
            });
        }
        &self.due
    }
}
