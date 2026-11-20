//! A track's MIDI effects stage: the notes `render_track` would send the
//! instrument (live keys and the clips') collected into a list, run through
//! the track's MIDI effects chain, and only then played and written to the
//! note log, so the instrument, a MIDI route and a MIDI Output Bus all hear
//! the notes after the MIDI effects. It runs where the notes are fed today
//! (under the instrument lock, in a frozen block, in a block whose lock was
//! missed), since the live-key ring has one consumer, whoever holds that lock.

use super::*;
use crate::effects::ChainBlock;
use crate::note_log::{NoteList, TapEvent, TapKind};

/// The stage's lists and silent buffer, one per task scratch (so per
/// thread slot, never per track), allocated once.
pub(super) struct MidiStageScratch {
    /// The block's notes as fed, then the merged result.
    collected: Vec<TapEvent>,
    /// The notes through the chain; the chain's output afterwards.
    chain: NoteList,
    /// The list the chain's slots alternate with.
    spare: NoteList,
    /// The notes flagged `BYPASS`, around the chain.
    bypassed: NoteList,
    /// What each slot processes, its audio discarded.
    silence: Vec<f32>,
}

impl MidiStageScratch {
    pub(super) fn new() -> Self {
        Self {
            collected: Vec::with_capacity(note_log::NOTE_LOG_ROOM),
            chain: NoteList::preallocated(),
            spare: NoteList::preallocated(),
            bypassed: NoteList::preallocated(),
            silence: Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * MAX_GRAPH_CHANNELS),
        }
    }

    /// The list `process_collected` reads: what a test hands the stage directly.
    #[cfg(test)]
    pub(super) fn collected_mut(&mut self) -> &mut Vec<TapEvent> {
        &mut self.collected
    }
}

/// 16 channels times 128 keys, one bit each.
const HELD_WORDS: usize = 16 * 128 / 64;

/// Events a `NoteDelayLine` holds, allocated once. A release is taken while fewer are queued,
/// a note-on below `DELAY_NOTE_ROOM`, an expression or controller below
/// `DELAY_EXPRESSION_ROOM`; a refused event is counted in `midi_events_dropped`. The line holds
/// one latency's worth of notes, a few thousand frames at most.
pub(super) const NOTE_DELAY_ROOM: usize = 1024;
const DELAY_NOTE_ROOM: usize = NOTE_DELAY_ROOM - 256;
const DELAY_EXPRESSION_ROOM: usize = DELAY_NOTE_ROOM - crate::note_input::NOTE_RESERVE;

/// Pending work a line does at its next use (`NoteDelayLine::actions`).
const CLEAR: u8 = 1;
const FLUSH: u8 = 2;
const DROP_GROUP_ONS: u8 = 4;

/// The block a `NoteDelayLine::pass` runs in.
pub(super) struct LineBlock {
    /// The block's first output frame (`TransportInfo::frame_clock`).
    pub(super) start: u64,
    pub(super) frames: usize,
    /// A seek was applied at the block's start.
    pub(super) seeked: bool,
}

/// One queued event and the output frame it is due at.
#[derive(Clone, Copy)]
struct Delayed {
    due: u64,
    event: TapEvent,
}

/// Notes held back by a latency they go around, so they reach the instrument when the notes
/// through the latent path do: a cross-block queue on the engine's output frame clock
/// (`TransportInfo::frame_clock`), in due order, stable at one frame. A note never passes a
/// queued event of its own key, so when the latency falls the new notes wait behind the old
/// ones and an off never overtakes its on. Overdue events (blocks the line missed) land on the
/// next block's first frame.
pub(super) struct NoteDelayLine {
    /// Audio-thread only: the thread that renders the track (the pre-pass for a Group). The
    /// GUI never takes it; a reset asks through `actions`.
    queue: Mutex<Vec<Delayed>>,
    /// Some event is queued (false: none), so a track without latency checks one flag a block.
    queued: AtomicBool,
    /// `CLEAR`, `FLUSH`, `DROP_GROUP_ONS`, done at the line's next use.
    actions: AtomicU8,
}

/// The key a note event belongs to: notes, their offs and their expressions keep their order.
fn note_key(event: &TapEvent) -> Option<(u8, u8)> {
    match event.kind {
        TapKind::NoteOn | TapKind::NoteOff | TapKind::Expression(_) => {
            Some((event.channel & 15, event.key & 127))
        }
        TapKind::ControlChange | TapKind::PitchBend => None,
    }
}

impl NoteDelayLine {
    pub(super) fn new() -> Self {
        Self {
            queue: Mutex::new(Vec::with_capacity(NOTE_DELAY_ROOM)),
            queued: AtomicBool::new(false),
            actions: AtomicU8::new(0),
        }
    }

    /// Whether some event is queued.
    pub(super) fn is_queued(&self) -> bool {
        self.queued.load(Ordering::Relaxed)
    }

    /// Whether a block with `delay` must go through the line: a delay, or events still queued.
    pub(super) fn engaged(&self, delay: u32) -> bool {
        delay > 0 || self.is_queued()
    }

    /// Any thread: everything queued is dropped at the line's next use (Stop, a panic, back from
    /// a freeze: the instrument was reset, so nothing queued may sound).
    pub(super) fn request_clear(&self) {
        self.actions.fetch_or(CLEAR, Ordering::Relaxed);
    }

    /// Everything queued goes out at frame 0 of the next `flush` (the stage stopped running,
    /// so its path holds nothing back any more).
    fn request_flush(&self) {
        if self.is_queued() {
            self.actions.fetch_or(FLUSH, Ordering::Relaxed);
        }
    }

    /// The queued note-ons and expressions that came from a Group's output are dropped at the
    /// line's next use: the link went, and the keys it held were ended at once.
    fn request_drop_group_ons(&self) {
        if self.is_queued() {
            self.actions.fetch_or(DROP_GROUP_ONS, Ordering::Relaxed);
        }
    }

    fn flush_requested(&self) -> bool {
        self.actions.load(Ordering::Relaxed) & FLUSH != 0
    }

    /// The pending `CLEAR` and `DROP_GROUP_ONS`, under the lock.
    fn apply_actions(&self, queue: &mut Vec<Delayed>) {
        let actions = self.actions.swap(0, Ordering::Relaxed);
        if actions & CLEAR != 0 {
            queue.clear();
        }
        if actions & DROP_GROUP_ONS != 0 {
            queue.retain(|d| d.event.flags & TapEvent::GROUP == 0 || ends_sound(&d.event));
        }
        // A flush asked for is done by `flush`, which every block that holds the instrument
        // runs before the line is passed.
        if actions & FLUSH != 0 && !queue.is_empty() {
            self.actions.fetch_or(FLUSH, Ordering::Relaxed);
        }
    }

    /// One block: `events` (time order, offsets into the block) go in `delay` frames late; see
    /// `pass_with`.
    pub(super) fn pass(
        &self,
        events: impl Iterator<Item = TapEvent>,
        delay: u32,
        block: &LineBlock,
        dropouts: &DropoutCounters,
        out: impl FnMut(TapEvent),
    ) {
        self.pass_with(
            block,
            dropouts,
            |push| {
                for event in events {
                    push(event, delay);
                }
            },
            out,
        );
    }

    /// One block: `push` hands the line its events (time order, offsets into the block), each
    /// through the pusher it is given with its own delay in frames; the pusher answers the
    /// output frame the event is due at, later than asked when a queued event of its key is
    /// due later, `None` when refused. Then what falls due in this block comes out through
    /// `out`, in due order with offsets into it. After a seek (`LineBlock::seeked`) the queued
    /// note-ons of the song before it are dropped (their offs still come; a held live key is no
    /// song time and keeps its on). A busy queue (a scheduling bug) passes the pushed events
    /// undelayed, due where they arrive, and counts `graph_buffer_miss`. The pusher is a
    /// `&mut dyn FnMut` so a caller can push from a loop of its own without allocating.
    pub(super) fn pass_with(
        &self,
        block: &LineBlock,
        dropouts: &DropoutCounters,
        push: impl FnOnce(&mut dyn FnMut(TapEvent, u32) -> Option<u64>),
        mut out: impl FnMut(TapEvent),
    ) {
        let LineBlock {
            start,
            frames,
            seeked,
        } = *block;
        let Ok(mut queue) = self.queue.try_lock_ignore_poison() else {
            DropoutCounters::add(&dropouts.graph_buffer_miss, 1);
            push(&mut |event, _| {
                out(event);
                Some(start + u64::from(event.offset_frames))
            });
            return;
        };
        self.apply_actions(&mut queue);
        if seeked {
            queue.retain(|d| d.event.kind != TapKind::NoteOn || d.event.is_live());
        }
        let mut dropped = 0;
        push(&mut |event, delay| {
            let due = start + u64::from(event.offset_frames) + u64::from(delay);
            let due = insert(&mut queue, Delayed { due, event });
            if due.is_none() {
                dropped += 1;
            }
            due
        });
        let end = start + frames as u64;
        let ready = queue.iter().take_while(|d| d.due < end).count();
        for d in queue.drain(..ready) {
            // Overdue (the line was not passed in a block) lands on the first frame.
            let offset = d.due.saturating_sub(start) as u32;
            out(TapEvent {
                offset_frames: offset,
                ..d.event
            });
        }
        self.queued.store(!queue.is_empty(), Ordering::Relaxed);
        DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
    }

    /// When a flush was asked for (`request_flush`): everything queued out through `out` at
    /// frame 0, in queue order. A busy queue keeps the request for the next block.
    fn flush(&self, mut out: impl FnMut(TapEvent)) {
        if !self.flush_requested() {
            return;
        }
        let Ok(mut queue) = self.queue.try_lock_ignore_poison() else {
            return;
        };
        self.apply_actions(&mut queue);
        self.actions.fetch_and(!FLUSH, Ordering::Relaxed);
        for d in queue.drain(..) {
            out(TapEvent {
                offset_frames: 0,
                ..d.event
            });
        }
        self.queued.store(false, Ordering::Relaxed);
    }

    /// What ends sound goes out through `out` at frame 0, the rest is dropped, as the chain's
    /// own notes end and its plugins are reset (`StageDelays::release_into`).
    fn release(&self, mut out: impl FnMut(TapEvent)) {
        if !self.is_queued() {
            self.actions.store(0, Ordering::Relaxed);
            return;
        }
        let Ok(mut queue) = self.queue.try_lock_ignore_poison() else {
            return;
        };
        self.actions.store(0, Ordering::Relaxed);
        for d in queue.drain(..) {
            if ends_sound(&d.event) {
                out(TapEvent {
                    offset_frames: 0,
                    ..d.event
                });
            }
        }
        self.queued.store(false, Ordering::Relaxed);
    }
}

/// Whether `event` ends sound: a note-off, a sustain release, all sound or notes off.
fn ends_sound(event: &TapEvent) -> bool {
    crate::note_input::class_of_tap(event) == crate::note_input::EventClass::Release
}

/// Puts `d` into `queue` (due order) after every event due at or before it, never before a
/// queued event of its own key (it is then due with that one); the frame it is due at, `None`
/// when the room for its class is gone.
fn insert(queue: &mut Vec<Delayed>, mut d: Delayed) -> Option<u64> {
    let room = match crate::note_input::class_of_tap(&d.event) {
        crate::note_input::EventClass::Release => NOTE_DELAY_ROOM,
        crate::note_input::EventClass::Note => DELAY_NOTE_ROOM,
        crate::note_input::EventClass::Expression => DELAY_EXPRESSION_ROOM,
    };
    if queue.len() >= room.min(queue.capacity()) {
        return None;
    }
    let key = note_key(&d.event);
    let mut at = queue.len();
    // With a steady latency the loop ends at once: blocks and offsets only grow.
    while at > 0 && queue[at - 1].due > d.due {
        if key.is_some() && note_key(&queue[at - 1].event) == key {
            d.due = queue[at - 1].due;
            break;
        }
        at -= 1;
    }
    while at < queue.len() && queue[at].due <= d.due {
        at += 1;
    }
    queue.insert(at, d);
    Some(d.due)
}

/// A track's three delay lines (`NoteDelayLine`).
pub(super) struct StageDelays {
    /// A Group member's own notes (its clips and keys), by the Group chain's latency, before
    /// they meet the Group's output, which that chain delayed as much.
    pub(super) own: NoteDelayLine,
    /// The notes that go around this track's MIDI chain (`BYPASS`), by the chain's latency,
    /// before they merge with its output.
    pub(super) bypass: NoteDelayLine,
    /// The live keys held back until they are due (Play helpers), before anything else hears
    /// them.
    pub(super) hold: LiveHold,
}

impl StageDelays {
    fn new() -> Self {
        Self {
            own: NoteDelayLine::new(),
            bypass: NoteDelayLine::new(),
            hold: LiveHold::new(),
        }
    }

    pub(super) fn lines(&self) -> [&NoteDelayLine; 3] {
        [&self.own, &self.bypass, &self.hold.line]
    }

    /// Whether any line holds something.
    pub(super) fn is_queued(&self) -> bool {
        self.lines().iter().any(|line| line.is_queued())
    }

    /// A muted, frozen or reset track, holding `instrument`: each line's releases to it at
    /// frame 0, the rest dropped (`NoteDelayLine::release`). A busy line is left to the next
    /// block (muted, frozen) or to the `CLEAR` a reset also asks for.
    pub(super) fn release_into(&self, mut instrument: Option<&mut dyn Instrument>) {
        for line in self.lines() {
            line.release(|event| {
                if let Some(instrument) = instrument.as_deref_mut() {
                    event.replay(instrument, event.is_live());
                }
            });
        }
    }
}

/// A track's live keys held back until they are due (Play helpers' Grid assist), with the shift
/// each key's last note-on got, so its off and its per-note expressions follow by as much and
/// the note keeps its length. Touched only by the live ring's consumer
/// (`TrackHandle::drain_live_events_filtered`), so loads and stores, never a read-modify-write.
pub(super) struct LiveHold {
    pub(super) line: NoteDelayLine,
    /// Per (channel, key) in `held_index`'s layout: the frames the key's last note-on came out
    /// later than it arrived; 0 when it sounded at once or was refused.
    shift: [AtomicU32; 16 * 128],
}

impl LiveHold {
    fn new() -> Self {
        Self {
            line: NoteDelayLine::new(),
            shift: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }

    fn shift_of(&self, event: &TapEvent) -> &AtomicU32 {
        &self.shift[held_index(event.channel, event.key)]
    }

    /// Whether this block's live events go through the line: a rule holds note-ons (`rule`),
    /// or the line still holds some.
    pub(super) fn engaged(&self, rule: bool) -> bool {
        rule || self.line.is_queued()
    }

    /// `event` goes out at once, the line not engaged: a note-on's key has no shift, so a
    /// shift left by a path that never read it (Stop, a mute, a render) cannot delay its off.
    pub(super) fn sent_at_once(&self, event: &TapEvent) {
        if event.kind == TapKind::NoteOn {
            self.shift_of(event).store(0, Ordering::Relaxed);
        }
    }

    /// Pushes `event` (arrived at `start` plus its offset) into the line through `push`. `held`
    /// is the rule's delay for an event the rule times (`Some`: a device's note-on, a latch
    /// release's off). A note-on goes `held` frames late (0 when `None`), noting the shift the
    /// line answered (later behind a queued event of its key); an off by `held`, else by its
    /// key's shift, ending that shift either way; an expression by its key's shift; a
    /// controller or a pitch bend at once, so the due order keeps them in time order with the
    /// notes.
    pub(super) fn push(
        &self,
        push: &mut dyn FnMut(TapEvent, u32) -> Option<u64>,
        event: TapEvent,
        held: Option<u32>,
        start: u64,
    ) {
        let shift = self.shift_of(&event);
        match event.kind {
            TapKind::NoteOn => {
                let arrival = start + u64::from(event.offset_frames);
                // A refused note-on never sounds, so its off goes out undelayed.
                let got = push(event, held.unwrap_or(0)).map_or(0, |due| {
                    u32::try_from(due.saturating_sub(arrival)).unwrap_or(u32::MAX)
                });
                shift.store(got, Ordering::Relaxed);
            }
            TapKind::NoteOff => {
                let delay = shift.load(Ordering::Relaxed);
                shift.store(0, Ordering::Relaxed);
                push(event, held.unwrap_or(delay));
            }
            TapKind::Expression(_) => {
                push(event, shift.load(Ordering::Relaxed));
            }
            TapKind::ControlChange | TapKind::PitchBend => {
                push(event, 0);
            }
        }
    }

    /// A block that plays no live input (a render, a frozen track): what the line holds back
    /// ends, its releases to `sink` at frame 0, its note-ons dropped.
    pub(super) fn release_into(&self, mut sink: Option<&mut dyn Instrument>) {
        self.line.release(|event| {
            if let Some(sink) = sink.as_deref_mut() {
                event.send(sink);
            }
        });
    }
}

/// Per track, which (channel, key) the stage's output holds on the instrument, by path: the
/// chain's output, or a note flagged `BYPASS` that went around it. An off from one path is
/// swallowed while the other path holds the key, so the other note keeps sounding; the
/// chain's keys are force-ended wherever the chain's plugins stop being called or are reset,
/// since the off they would have sent never comes. Written by the audio thread that renders
/// the track (and by `TrackHandle::reset_offline`, which holds the instrument as it does);
/// the GUI only raises `forget`.
pub(super) struct HeldNotes {
    chain: [AtomicU64; HELD_WORDS],
    bypass: [AtomicU64; HELD_WORDS],
    /// Some bit of `chain` may be set (false: none is), so a track without a chain checks
    /// one flag a block.
    chain_any: AtomicBool,
    bypass_any: AtomicBool,
    /// The chain's keys are to be ended at the next block that holds the instrument.
    force_due: AtomicBool,
    /// Raised by the GUI when the instrument is replaced or restarts: it holds nothing now,
    /// so both sets are cleared at the next block that holds the instrument.
    forget: AtomicBool,
    /// `EffectChain::note_shape` as the last block that ran the stage found it.
    shape: AtomicU64,
    /// On a member of a Group with a MIDI chain: the keys its instrument holds from the Group's
    /// output (`group_out`), as fed to it. An off from the Group passes only for a key held so,
    /// so an instrument that never got the on (linked late, swapped, reset) gets no stale off,
    /// and the keys still held end when the link goes (`relink`) or the member is muted.
    group: [AtomicU64; HELD_WORDS],
    /// Of `group`, the keys whose note goes around this member's chain (`BYPASS`): their offs
    /// reach the instrument around it, so ending one is never left to the chain's force-end.
    /// Not `bypass`, which the stage forgets whenever it stops (every muted block, before the
    /// instrument's lock is taken).
    group_around: [AtomicU64; HELD_WORDS],
    group_any: AtomicBool,
    /// The Group (its id; 0: none) whose output the last block fed to the instrument came from.
    group_link: AtomicU64,
    /// The notes held back by a latency they go around, kept with the keys since every event
    /// that ends or forgets those (a reset, the stage stopping, a link gone) acts on them too.
    pub(super) delays: StageDelays,
    /// On a Group whose output its members play: the notes that output holds sounding, for a
    /// member that comes back to chase.
    pub(super) sounding: SoundingNotes,
}

/// On a Group whose output its members play (`group_out`): the notes that output holds
/// sounding after the last block the pre-pass ran, per (channel, key) in `held_bit`'s layout,
/// with what a member needs to start one again: its velocity, whether it goes around the chains
/// (`BYPASS`) and whether a person plays it (`LIVE`, never chased, as a member's own live keys
/// are not re-fired on unmute). A member back from a mute or a freeze starts each such note it
/// does not hold at frame 0 (`chase`), as `schedule_segment`'s catch-up restarts its own clips.
///
/// One writer, the Group's pre-pass (`fold`, and a reset of the Group, which `catch_up` applies
/// there), before `group_out`'s write guard is released; a member reads it later in the same
/// block, after reading `group_out` (that lock's acquire, and the graph's hand-out of the
/// member's task, order the writes before the read). Atomics all the same, as `HeldNotes`'s
/// are: a reset the pre-pass could not take is acknowledged by the Group's own task, which may
/// run beside a member's.
pub(super) struct SoundingNotes {
    on: [AtomicU64; HELD_WORDS],
    bypass: [AtomicU64; HELD_WORDS],
    live: [AtomicU64; HELD_WORDS],
    /// Keys whose note-on came in the block `serial` names: a member takes those from
    /// `group_out` itself, so a chase never doubles one.
    fresh: [AtomicU64; HELD_WORDS],
    velocity: [AtomicU8; 16 * 128],
    /// Some bit of `on` may be set.
    any: AtomicBool,
    /// Some bit of `fresh` may be set.
    fresh_any: AtomicBool,
    /// The block whose events were folded in last (0: none): a chase trusts only this block's.
    serial: AtomicU64,
}

impl SoundingNotes {
    fn new() -> Self {
        Self {
            on: std::array::from_fn(|_| AtomicU64::new(0)),
            bypass: std::array::from_fn(|_| AtomicU64::new(0)),
            live: std::array::from_fn(|_| AtomicU64::new(0)),
            fresh: std::array::from_fn(|_| AtomicU64::new(0)),
            velocity: std::array::from_fn(|_| AtomicU8::new(0)),
            any: AtomicBool::new(false),
            fresh_any: AtomicBool::new(false),
            serial: AtomicU64::new(0),
        }
    }

    /// The pre-pass, once per block it writes `group_out` (`serial`: the block's): that
    /// block's events, in time order, update the record.
    pub(super) fn fold(&self, events: &[TapEvent], serial: u64) {
        if self.fresh_any.swap(false, Ordering::Relaxed) {
            for word in &self.fresh {
                word.store(0, Ordering::Relaxed);
            }
        }
        // One writer, so a load and a store, never a locked read-modify-write.
        let set = |words: &[AtomicU64; HELD_WORDS], word: usize, bit: u64, on: bool| {
            let held = words[word].load(Ordering::Relaxed);
            words[word].store(if on { held | bit } else { held & !bit }, Ordering::Relaxed);
        };
        for event in events {
            let (word, bit) = held_bit(event.channel, event.key);
            match event.kind {
                TapKind::NoteOn => {
                    set(&self.on, word, bit, true);
                    set(&self.fresh, word, bit, true);
                    set(&self.bypass, word, bit, event.is_bypass());
                    set(&self.live, word, bit, event.is_live());
                    self.velocity[held_index(event.channel, event.key)]
                        .store(event.a as u8, Ordering::Relaxed);
                    self.any.store(true, Ordering::Relaxed);
                    self.fresh_any.store(true, Ordering::Relaxed);
                }
                TapKind::NoteOff => set(&self.on, word, bit, false),
                _ => {}
            }
        }
        self.serial.store(serial, Ordering::Relaxed);
    }

    /// Nothing sounds (the Group was reset, or feeds no member and so keeps no record).
    pub(super) fn forget(&self) {
        if self.any.swap(false, Ordering::Relaxed) {
            for word in &self.on {
                word.store(0, Ordering::Relaxed);
            }
        }
    }

    /// A member coming back, in block `serial`: `start(note_on)` at frame 0 for each note that
    /// sounded before this block and still does, and no person plays, with its velocity and
    /// `BYPASS` as the Group's output had it. `false`, starting nothing, when the pre-pass did
    /// not fold this block (its lock missed): the record may be behind, so the member chases at
    /// the next block instead.
    pub(super) fn chase(&self, serial: u64, mut start: impl FnMut(TapEvent)) -> bool {
        if self.serial.load(Ordering::Relaxed) != serial {
            return false;
        }
        if !self.any.load(Ordering::Relaxed) {
            return true;
        }
        for word in 0..HELD_WORDS {
            let mut keys = self.on[word].load(Ordering::Relaxed)
                & !self.live[word].load(Ordering::Relaxed)
                & !self.fresh[word].load(Ordering::Relaxed);
            let bypass = self.bypass[word].load(Ordering::Relaxed);
            while keys != 0 {
                let shift = keys.trailing_zeros();
                keys &= keys - 1;
                let index = word * 64 + shift as usize;
                let velocity = self.velocity[index].load(Ordering::Relaxed);
                let (channel, key) = ((index / 128) as u8, (index % 128) as u8);
                let event = TapEvent::new(TapKind::NoteOn, key, channel, f32::from(velocity), 0);
                start(if bypass & (1 << shift) != 0 {
                    event.with_flag(TapEvent::BYPASS)
                } else {
                    event
                });
            }
        }
        true
    }
}

/// Where a (channel, key) bit lives.
fn held_bit(channel: u8, key: u8) -> (usize, u64) {
    let index = held_index(channel, key);
    (index / 64, 1 << (index % 64))
}

/// The (channel, key) slot `held_bit` puts in its word.
fn held_index(channel: u8, key: u8) -> usize {
    usize::from(channel & 15) * 128 + usize::from(key & 127)
}

impl HeldNotes {
    pub(super) fn new() -> Self {
        Self {
            chain: std::array::from_fn(|_| AtomicU64::new(0)),
            bypass: std::array::from_fn(|_| AtomicU64::new(0)),
            chain_any: AtomicBool::new(false),
            bypass_any: AtomicBool::new(false),
            force_due: AtomicBool::new(false),
            forget: AtomicBool::new(false),
            shape: AtomicU64::new(0),
            group: std::array::from_fn(|_| AtomicU64::new(0)),
            group_around: std::array::from_fn(|_| AtomicU64::new(0)),
            group_any: AtomicBool::new(false),
            group_link: AtomicU64::new(0),
            delays: StageDelays::new(),
            sounding: SoundingNotes::new(),
        }
    }

    /// Notes `event` on its path and says whether it reaches the instrument and the log:
    /// everything does but an off for a key the other path still holds.
    fn passes(&self, event: &TapEvent) -> bool {
        let (word, bit) = held_bit(event.channel, event.key);
        let (mine, mine_any, other) = if event.is_bypass() {
            (&self.bypass, &self.bypass_any, &self.chain)
        } else {
            (&self.chain, &self.chain_any, &self.bypass)
        };
        // One writer, so a load and a store, never a locked read-modify-write.
        let held = mine[word].load(Ordering::Relaxed);
        match event.kind {
            TapKind::NoteOn => {
                mine[word].store(held | bit, Ordering::Relaxed);
                mine_any.store(true, Ordering::Relaxed);
                true
            }
            TapKind::NoteOff => {
                mine[word].store(held & !bit, Ordering::Relaxed);
                other[word].load(Ordering::Relaxed) & bit == 0
            }
            _ => true,
        }
    }

    /// Once a block, before the stage's site: the chain's keys are due to end when the stage
    /// does not run (the chain is off or empty) or the chain's shape changed since the last
    /// block that ran it (`EffectChain::note_shape`: a slot added, removed, moved, replaced,
    /// bypassed or back, a plugin restarted). `serial`: the block's.
    pub(super) fn note_block(&self, chain: &EffectChain, runs: bool, serial: u64) {
        if !runs {
            self.stage_stops();
            return;
        }
        if let Some(shape) = chain.note_shape(serial) {
            if self.shape.load(Ordering::Relaxed) != shape {
                self.shape.store(shape, Ordering::Relaxed);
                self.end_chain_keys();
            }
        }
    }

    /// The stage does not run this block (the chain is off or empty, the track muted or
    /// frozen with no listener): the chain's keys are due to end, and the bypass path's are
    /// forgotten, since their offs now reach the instrument without the stage. The notes the
    /// bypass path still holds back go out at frame 0 with the next `service`, ons and offs in
    /// order, so none is lost (a muted track releases them first: `StageDelays::release_into`).
    pub(super) fn stage_stops(&self) {
        self.end_chain_keys();
        self.delays.bypass.request_flush();
        if self.bypass_any.load(Ordering::Relaxed) {
            self.bypass_any.store(false, Ordering::Relaxed);
            for word in &self.bypass {
                word.store(0, Ordering::Relaxed);
            }
        }
    }

    /// The chain's keys are due to end at the next block that holds the instrument.
    fn end_chain_keys(&self) {
        if self.chain_any.load(Ordering::Relaxed) {
            self.force_due.store(true, Ordering::Relaxed);
        }
    }

    /// The instrument was reset (Stop, a panic, back from a freeze): its own reset silenced
    /// it, the bypass path's keys are forgotten, and the chain's are ended explicitly at the
    /// next block that holds it (a reset alone did not silence every plugin). Nothing held back
    /// may sound after it: every delay line is emptied.
    pub(super) fn instrument_reset(&self) {
        self.stage_stops();
        self.clear_group_keys();
        // On a Group, its output's notes end with the reset, unsent.
        self.sounding.forget();
        for line in self.delays.lines() {
            line.request_clear();
        }
    }

    /// GUI: the instrument was replaced or restarted, so it holds nothing.
    pub(super) fn request_forget(&self) {
        self.forget.store(true, Ordering::Relaxed);
    }

    /// Whether `service` has anything to do.
    pub(super) fn needs_service(&self) -> bool {
        self.force_due.load(Ordering::Relaxed)
            || self.forget.load(Ordering::Relaxed)
            || self.delays.bypass.flush_requested()
    }

    /// In a block that holds the instrument (`instrument` `None`: the track has none), before
    /// its notes are fed: a requested forget clears both sets; a due force-end sends a
    /// note-off at frame 0 for each key the chain's output holds (and the bypass path does
    /// not) to the instrument and `log`, and clears the chain's set; then a flush of the bypass
    /// line (`stage_stops`) sends what it held back, at frame 0. Returns the events the log
    /// refused, for `midi_events_dropped`.
    pub(super) fn service(
        &self,
        mut instrument: Option<&mut dyn Instrument>,
        mut log: Option<&mut Vec<TapEvent>>,
    ) -> u32 {
        // Most blocks: two loads.
        if !self.needs_service() {
            return 0;
        }
        if self.forget.swap(false, Ordering::Relaxed) {
            for word in self.chain.iter().chain(&self.bypass) {
                word.store(0, Ordering::Relaxed);
            }
            self.chain_any.store(false, Ordering::Relaxed);
            self.bypass_any.store(false, Ordering::Relaxed);
            self.force_due.store(false, Ordering::Relaxed);
            self.clear_group_keys();
        }
        let mut dropped = 0;
        if !self.force_due.swap(false, Ordering::Relaxed) {
            self.flush_bypass_line(instrument, log, &mut dropped);
            return dropped;
        }
        self.chain_any.store(false, Ordering::Relaxed);
        for (word, (chain, bypass)) in self.chain.iter().zip(&self.bypass).enumerate() {
            let mut keys = chain.swap(0, Ordering::Relaxed) & !bypass.load(Ordering::Relaxed);
            while keys != 0 {
                let index = word * 64 + keys.trailing_zeros() as usize;
                keys &= keys - 1;
                let off = TapEvent::release((index / 128) as u8, (index % 128) as u8);
                if let Some(instrument) = instrument.as_deref_mut() {
                    off.replay(instrument, false);
                }
                if let Some(log) = log.as_deref_mut() {
                    if !note_log::push_admitted(log, off) {
                        dropped += 1;
                    }
                }
            }
        }
        self.flush_bypass_line(instrument, log, &mut dropped);
        dropped
    }

    /// `service`'s flush of the bypass line: each event to `instrument` and `log` as the stage
    /// would replay it, with its own flags.
    fn flush_bypass_line(
        &self,
        mut instrument: Option<&mut dyn Instrument>,
        mut log: Option<&mut Vec<TapEvent>>,
        dropped: &mut u32,
    ) {
        self.delays.bypass.flush(|event| {
            if let Some(instrument) = instrument.as_deref_mut() {
                event.replay(instrument, event.is_live());
            }
            if let Some(log) = log.as_deref_mut() {
                if !note_log::push_admitted(log, event) {
                    *dropped += 1;
                }
            }
        });
    }

    /// Notes `event`, from the Group's output, on its way to this member's instrument and says
    /// whether it goes on: everything does but an off for a key the Group's output does not
    /// hold here.
    pub(super) fn admits_from_group(&self, event: &TapEvent) -> bool {
        let (word, bit) = held_bit(event.channel, event.key);
        let held = self.group[word].load(Ordering::Relaxed);
        let around = self.group_around[word].load(Ordering::Relaxed);
        match event.kind {
            TapKind::NoteOn => {
                self.group[word].store(held | bit, Ordering::Relaxed);
                self.group_around[word].store(
                    if event.is_bypass() {
                        around | bit
                    } else {
                        around & !bit
                    },
                    Ordering::Relaxed,
                );
                self.group_any.store(true, Ordering::Relaxed);
                true
            }
            TapKind::NoteOff => {
                self.group[word].store(held & !bit, Ordering::Relaxed);
                self.group_around[word].store(around & !bit, Ordering::Relaxed);
                held & bit != 0
            }
            _ => true,
        }
    }

    /// Whether the Group's output holds `key` here (channel 0, where scheduled notes sit) on
    /// `around` this member's chain (`None`: the path does not matter, the chain not running).
    pub(super) fn group_holds_on_path(&self, key: u8, around: Option<bool>) -> bool {
        let (word, bit) = held_bit(0, key);
        self.group[word].load(Ordering::Relaxed) & bit != 0
            && around
                .is_none_or(|a| (self.group_around[word].load(Ordering::Relaxed) & bit != 0) == a)
    }

    /// In a block that feeds the instrument: `link` is the Group whose output it plays now (its
    /// id; 0: none). `true` when that is another than last block's: the caller then ends each
    /// key held from the old one (`TrackHandle::end_group_keys`), since the old Group's offs no
    /// longer come here; the old Group's note-ons the bypass line still holds back are dropped,
    /// so none sounds after its off.
    pub(super) fn relink(&self, link: u64) -> bool {
        let changed = self.group_link.swap(link, Ordering::Relaxed) != link;
        if changed {
            self.delays.bypass.request_drop_group_ons();
        }
        changed
    }

    /// Whether some key may be held from the Group.
    pub(super) fn holds_group_keys(&self) -> bool {
        self.group_any.load(Ordering::Relaxed)
    }

    /// Ends every key held from the Group: `off(channel, key, around)` for each (`around`: its
    /// note went around this member's chain), and the set cleared.
    pub(super) fn end_group_keys(&self, mut off: impl FnMut(u8, u8, bool)) {
        if !self.group_any.swap(false, Ordering::Relaxed) {
            return;
        }
        for (word, (bits, around)) in self.group.iter().zip(&self.group_around).enumerate() {
            let mut keys = bits.swap(0, Ordering::Relaxed);
            let around = around.swap(0, Ordering::Relaxed);
            while keys != 0 {
                let shift = keys.trailing_zeros();
                keys &= keys - 1;
                let index = word * 64 + shift as usize;
                off(
                    (index / 128) as u8,
                    (index % 128) as u8,
                    around & (1 << shift) != 0,
                );
            }
        }
    }

    /// The instrument holds nothing from the Group any more (reset, replaced, restarted).
    fn clear_group_keys(&self) {
        self.end_group_keys(|_, _, _| {});
    }

    /// Whether the instrument holds `key` on `channel` from the Group's output.
    pub(super) fn group_holds(&self, channel: u8, key: u8) -> bool {
        let (word, bit) = held_bit(channel, key);
        self.group[word].load(Ordering::Relaxed) & bit != 0
    }

    /// Tests: whether the chain's output holds `key` on `channel`.
    #[cfg(test)]
    pub(super) fn chain_holds(&self, channel: u8, key: u8) -> bool {
        let (word, bit) = held_bit(channel, key);
        self.chain[word].load(Ordering::Relaxed) & bit != 0
    }
}

/// Whether the stage runs for `chain` this block: it holds a slot and is on.
/// For an empty chain this is one relaxed load and one branch.
pub(super) fn runs(chain: &EffectChain) -> bool {
    chain.has_slots() && chain.is_enabled()
}

/// The stage: `feed` sends the block's notes into a collecting sink (no
/// instrument), and `process_collected` does the rest.
pub(super) fn run(
    chain: &EffectChain,
    scratch: &mut MidiStageScratch,
    feed: impl FnOnce(&mut dyn Instrument),
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    block: &StageBlock,
    dropouts: &DropoutCounters,
) {
    scratch.collected.clear();
    let mut sink = RecordingSink::new(None, &mut scratch.collected);
    feed(&mut sink);
    DropoutCounters::add(&dropouts.midi_events_dropped, sink.dropped);
    note_log::sort_by_offset(&mut scratch.collected);
    process_collected(chain, scratch, instrument, log, block, dropouts);
}

/// What a track without a running chain does with notes from two sources (its own and its
/// Group's): `feed` collects them, they are put in time order (at one frame in the order
/// fed) and replayed into `instrument` with their own `LIVE` flag and written to `log`. No
/// chain, so `HeldNotes` is not consulted.
pub(super) fn replay_in_order(
    scratch: &mut MidiStageScratch,
    feed: impl FnOnce(&mut dyn Instrument),
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    dropouts: &DropoutCounters,
) {
    scratch.collected.clear();
    let mut sink = RecordingSink::new(None, &mut scratch.collected);
    feed(&mut sink);
    let mut dropped = sink.dropped;
    note_log::sort_by_offset(&mut scratch.collected);
    let (mut instrument, mut log) = (instrument, log);
    for &event in scratch.collected.iter() {
        if let Some(instrument) = instrument.as_deref_mut() {
            event.replay(instrument, event.is_live());
        }
        if let Some(log) = log.as_deref_mut() {
            if !note_log::push_admitted(log, event) {
                dropped += 1;
            }
        }
    }
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
}

/// One block as the stage sees it.
pub(super) struct StageBlock<'a> {
    pub(super) chain: ChainBlock<'a>,
    pub(super) channels: usize,
    pub(super) panic_generation: u64,
    /// The track's held keys, which the replay keeps and consults, and its delay lines.
    pub(super) held: &'a HeldNotes,
    /// A seek was applied at this block's start (`NoteDelayLine::pass`).
    pub(super) seeked: bool,
}

/// `scratch.collected` (time order) split on `BYPASS`: the rest runs
/// through `chain`, the bypassing notes are held back by the chain's latency
/// (`StageDelays::bypass`; with none and nothing queued they go as they are),
/// the two are merged in time order (at one frame the
/// chain's output first), and each event is replayed into `instrument`
/// with its own `LIVE` flag and written to `log`, when there are those,
/// unless it is an off `HeldNotes` swallows.
pub(super) fn process_collected(
    chain: &EffectChain,
    scratch: &mut MidiStageScratch,
    instrument: Option<&mut dyn Instrument>,
    log: Option<&mut Vec<TapEvent>>,
    block: &StageBlock,
    dropouts: &DropoutCounters,
) {
    let MidiStageScratch {
        collected,
        chain: notes,
        spare,
        bypassed,
        silence,
    } = scratch;
    notes.clear();
    bypassed.clear();
    for &event in collected.iter() {
        if event.is_bypass() {
            bypassed.push(event);
        } else {
            notes.push(event);
        }
    }
    chain.apply_panic(block.panic_generation);
    silence.clear();
    silence.resize(block.chain.frames * block.channels, 0.0);
    let missed = chain.process_notes(notes, spare, silence, block.channels, &block.chain);
    DropoutCounters::add(&dropouts.lost_effect_lock, missed);

    let mut dropped = notes.take_dropped() + spare.take_dropped() + bypassed.take_dropped();
    collected.clear();
    for &event in notes.events() {
        if !note_log::push_admitted(collected, event) {
            dropped += 1;
        }
    }
    // The chain's slots delayed its notes by their latency (the number compensation counts),
    // so the notes around it wait as long.
    let line = &block.held.delays.bypass;
    let delay = chain.total_latency_samples();
    let mut merge = |event| {
        if !note_log::push_admitted(collected, event) {
            dropped += 1;
        }
    };
    if line.engaged(delay) {
        line.pass(
            bypassed.events().iter().copied(),
            delay,
            &LineBlock {
                start: block.chain.transport.frame_clock,
                frames: block.chain.frames,
                seeked: block.seeked,
            },
            dropouts,
            &mut merge,
        );
    } else {
        bypassed.events().iter().copied().for_each(&mut merge);
    }
    note_log::sort_by_offset(collected);
    let (mut instrument, mut log) = (instrument, log);
    for &event in collected.iter() {
        if !block.held.passes(&event) {
            continue;
        }
        if let Some(instrument) = instrument.as_deref_mut() {
            event.replay(instrument, event.is_live());
        }
        if let Some(log) = log.as_deref_mut() {
            if !note_log::push_admitted(log, event) {
                dropped += 1;
            }
        }
    }
    DropoutCounters::add(&dropouts.midi_events_dropped, dropped);
}
