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
//! A slot whose editor window is open while the transport is stopped also takes the
//! notes played live (computer keyboard, MIDI device): they wait in a second queue
//! (`take_live`), due at `frame_clock + slot_late` plus the offset a live event gets
//! (`LiveTiming`), and the drain merges both queues in due order. Cable and live notes
//! share one `HeldNotes`: on the same channel and key the first note-off ends both.
//!
//! A key played live is ended too when the cable that took it is lost or changed, the same
//! way a cable's note is (no hung note). When play starts, the live queue is emptied and the
//! live keys still held end in that block, before anything else: the GUI's own note-offs
//! arrive blocks later (its live override ends a frame after the start) and find nothing held,
//! so they cannot start a linger or a latch in the song that a plugin cleared at the start.
//!
//! Anything that breaks the line between the song and the slot's clock
//! (stop, seek, panic, a source change, a latency change on either side, a
//! bypass or a route going away) empties the queue and ends the notes the
//! plugin holds, so none is stuck and none arrives out of place.

use crate::live_events::{LiveEventQueue, LiveTiming};
use crate::note_log::{TapEvent, TapKind, NOTE_LOG_ROOM};
use crate::note_queue::{admit, class_of_tap, EventClass, HELD_NOTE_SLOTS};
use crate::plugin_sleep::HeldNotes;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// Notes waiting for their frame, per slot; more are dropped and counted
/// (`DropoutCounters::midi_events_dropped`). 3000 frames of delay at a
/// dense 16th-note stream is far below it.
pub const NOTE_DELAY_CAPACITY: usize = 4096;

/// Live notes waiting for their frame, per slot: a block's worth at most, since they
/// wait only `slot_late` frames; more are dropped and counted.
pub const LIVE_DELAY_CAPACITY: usize = 1024;

/// Events one block hands the plugin; a due event past it is dropped and
/// counted. Matches what a note-port effect's event list is sized for.
pub const NOTE_BLOCK_CAPACITY: usize = 1024;

/// Room for a block's events: the capacity for everything plus the
/// releases that always get through.
pub const NOTE_EVENT_ROOM: usize = NOTE_BLOCK_CAPACITY + HELD_NOTE_SLOTS;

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
    /// The live notes, in due order too (`take_live`).
    live: VecDeque<(u64, TapEvent)>,
    held: HeldNotes,
    /// The keys of `held` that came from the live queue, ended when play starts.
    live_held: HeldNotes,
    /// A note from the cable is held, so a vanished source has notes to end.
    cable_notes: bool,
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
            live: VecDeque::with_capacity(LIVE_DELAY_CAPACITY + HELD_NOTE_SLOTS),
            held: HeldNotes::default(),
            live_held: HeldNotes::default(),
            cable_notes: false,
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
        self.release_pending || self.held.any() || !self.queue.is_empty() || !self.live.is_empty()
    }

    /// Drops what is queued, cable and live, and has the next block end the held notes.
    pub fn flush(&mut self) {
        self.queue.clear();
        self.live.clear();
        self.live_held.clear();
        self.cable_notes = false;
        self.release_pending = self.held.any();
    }

    /// The cable went away (no source, muted, unrouted): its queue goes and its held notes
    /// end; live notes in flight are not the cable's.
    fn drop_cable(&mut self) {
        if self.cable_notes {
            self.flush();
        } else {
            self.queue.clear();
        }
    }

    /// Audio thread: moves what was played live into this slot's queue (call before `block`).
    /// Only notes are taken; a bend or controller means nothing to an effect. Nothing
    /// allocates: the queue was sized for the cap and the releases that always get through.
    pub fn take_live(
        &mut self,
        queue: &LiveEventQueue,
        timing: &LiveTiming,
        frame_clock: u64,
        slot_late: u32,
        dropped: &AtomicU64,
    ) {
        let base = frame_clock + slot_late as u64;
        while let Some((event, t_ns, _)) = queue.pop_timed() {
            let tap = event.tap(timing.offset(t_ns), 0);
            if !matches!(tap.kind, TapKind::NoteOn | TapKind::NoteOff) {
                continue;
            }
            if admit(self.live.len(), LIVE_DELAY_CAPACITY, class_of_tap(&tap)) {
                self.live.push_back((base + tap.offset_frames as u64, tap));
            } else {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The earlier of the two queues' fronts when it falls before `block_end`; the cable
    /// first on a tie. Also says whether it came from the cable.
    fn pop_due(&mut self, block_end: u64) -> Option<(u64, TapEvent, bool)> {
        let cable = self.queue.front().map(|e| e.0);
        let live = self.live.front().map(|e| e.0);
        let from_cable = match (cable, live) {
            (Some(c), Some(l)) => c <= l,
            (c, _) => c.is_some(),
        };
        let queue = if from_cable {
            &mut self.queue
        } else {
            &mut self.live
        };
        if queue.front()?.0 >= block_end {
            return None;
        }
        let (due, event) = queue.pop_front()?;
        Some((due, event, from_cable))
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
        let starts = self.last.as_ref().is_some_and(|last| !last.playing) && b.playing;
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
            self.drop_cable();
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
        if starts {
            self.live.clear();
            self.live_held.drain(|channel, key| {
                if self.held.is_held(channel, key) {
                    self.held.note_off(channel, key);
                    if admit(self.due.len(), NOTE_BLOCK_CAPACITY, EventClass::Release) {
                        self.due.push(TapEvent::release(channel, key));
                    }
                }
            });
        }
        let block_end = b.frame_clock + b.frames as u64;
        let last_offset = b.frames.saturating_sub(1) as u32;
        while let Some((due, event, from_cable)) = self.pop_due(block_end) {
            if !admit(self.due.len(), NOTE_BLOCK_CAPACITY, class_of_tap(&event)) {
                dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            // Overdue (the slot was busy last block) lands on the first frame.
            let offset = (due.saturating_sub(b.frame_clock) as u32).min(last_offset);
            match event.kind {
                TapKind::NoteOn => {
                    self.cable_notes |= from_cable;
                    // A live key and a cable key on one channel and key share one `held`
                    // entry, so the play-start drain ends the cable's note too (the
                    // documented "first off ends both"); a cable on at the start block's
                    // first frame comes after that off and sounds.
                    if !from_cable {
                        self.live_held.note_on(event.channel, event.key);
                    }
                    self.held.note_on(event.channel, event.key)
                }
                // The end of a note a flush already ended is not sent.
                TapKind::NoteOff if !self.held.is_held(event.channel, event.key) => continue,
                TapKind::NoteOff => {
                    self.live_held.note_off(event.channel, event.key);
                    self.held.note_off(event.channel, event.key)
                }
                _ => {}
            }
            // The source's flags are its own stage's; this slot reads none.
            self.due.push(TapEvent {
                offset_frames: offset,
                flags: 0,
                ..event
            });
        }
        // With nothing held the cable has nothing left to end.
        self.cable_notes &= self.held.any();
        &self.due
    }
}
