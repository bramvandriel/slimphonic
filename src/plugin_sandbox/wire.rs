//! The block the app and a plugin host child share (`docs/plugin-hosting.md`, sandbox): the
//! input, sidechain and output rings of audio, the rings of notes and parameter values going in,
//! the job descriptors that say which frames to process and what the child replays before them,
//! the rings of the plugin's own parameter edits and notes coming back, and the words each side
//! publishes. Every field has one writer; a word the other side reads is an atomic published
//! with Release and read with Acquire, and so is everything written before it.
//!
//! Zero bytes are a valid, idle block, which is what a fresh memfd holds.

use crate::instrument::TransportInfo;
use crate::midi_clip::NoteExpressionKind;
use crate::note_log::{TapEvent, TapKind};
use crate::platform::doorbell::Doorbell;
use crate::platform::shm::SharedMemory;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Frames in each audio ring: the most the app may run ahead of the child.
pub(crate) const RING_FRAMES: usize = 32768;
/// Interleaved channels of the rings.
pub(crate) const CHANNELS: usize = 2;
/// Job descriptors: enough to cover a full ring at 16-frame calls.
pub(crate) const JOBS: usize = 2048;

/// Events in the ring of notes going in: a block's worth (`NOTE_EVENT_ROOM`) always fits.
pub(crate) const IN_EVENTS: usize = 4 * crate::note_input::NOTE_BLOCK_CAPACITY;
/// Entries in the ring of parameter values going in: a walk sends at most three per parameter
/// (`ParamMirror::queue_pending`), so a plugin moving more than a third of this many at once
/// waits for the child to catch up, as a full ring of notes does.
pub(crate) const IN_PARAMS: usize = 16384;
/// Entries in the ring of the plugin's own edits coming back, drained every GUI frame.
pub(crate) const OUT_EDITS: usize = 1024;
/// Entries in the ring of the notes the plugin sends back, drained by the proxy every call.
pub(crate) const OUT_NOTES: usize = IN_EVENTS;

const RING_SAMPLES: usize = RING_FRAMES * CHANNELS;

/// `Job::flags`: reset the plugin before this job's frames (`Effect::reset`).
pub(crate) const JOB_RESET: u32 = 1;
/// `Job::flags`: call an effect's `set_transport` with the job's copy first (an instrument
/// renders every job with it).
pub(crate) const JOB_TRANSPORT: u32 = 2;
/// `Job::flags`: call an effect's `set_notes` with the job's events first (an instrument's are
/// replayed in every job).
pub(crate) const JOB_NOTES: u32 = 4;
/// `Job::flags`: the sidechain ring holds the job's frames (`process_with_sidechain`'s `Some`).
pub(crate) const JOB_SIDECHAIN: u32 = 8;
/// `Job::flags`: no frames; the parameters are delivered without processing
/// (`Effect::deliver_pending_params`): a skipped slot, a save with no stream.
pub(crate) const JOB_FLUSH_ONLY: u32 = 16;
/// `Job::flags`: calls before this one were never posted (the rings were full), so the notes
/// they carried are lost: the child ends every note the plugin holds and resets it first.
pub(crate) const JOB_DISCONTINUITY: u32 = 32;

/// One call's worth of work: `frames` frames at ring position `start`, and what the effect was
/// handed before them, replayed in the in-process order: `set_transport`, `set_notes`, then
/// `process_with_sidechain`. With no plugin hosted the child echoes the frames, then
/// busy-waits `spin_ns`, standing in for a plugin's own time (the benchmark).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub seq: u64,
    pub start: u64,
    pub frames: u32,
    pub spin_ns: u32,
    /// `JOB_RESET`, `JOB_TRANSPORT`, `JOB_NOTES`, `JOB_SIDECHAIN`, `JOB_FLUSH_ONLY`,
    /// `JOB_DISCONTINUITY`.
    pub flags: u32,
    /// The job's events: `events` of them from event-ring position `events_start`.
    pub events: u32,
    pub events_start: u64,
    /// The job's parameter values, written into the child's controls before anything else:
    /// `params` of them from parameter-ring position `params_start`.
    pub params: u32,
    pub params_start: u64,
    /// `set_transport`'s arguments.
    pub playhead_samples: u64,
    pub transport: TransportInfo,
}

/// What a post carries besides its frames (`Block::post`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Replay<'a> {
    /// `JOB_RESET`, `JOB_TRANSPORT`, `JOB_NOTES`, `JOB_DISCONTINUITY`; `post` adds
    /// `JOB_SIDECHAIN`.
    pub flags: u32,
    pub transport: TransportInfo,
    pub playhead_samples: u64,
    /// As long as the input; only its first `input.len()` samples are sent.
    pub sidechain: Option<&'a [f32]>,
    pub notes: &'a [WireEvent],
    pub params: &'a [WireParam],
}

/// `WireParam::kind`: the control's value.
pub(crate) const PARAM_VALUE: u32 = 0;
/// `WireParam::kind`: what an adjustment lane makes of the control in the job's block
/// (`HeardSlot::stamp` with the job's `block_serial`); the value stays the base. Sent in every
/// job whose block the lane stamps, so the child's stamps lapse when the app's do.
pub(crate) const PARAM_HEARD: u32 = 1;
/// `WireParam::kind`: the user took (`GESTURE_BEGIN`) or let go of the control.
pub(crate) const PARAM_GESTURE_BEGIN: u32 = 2;
pub(crate) const PARAM_GESTURE_END: u32 = 3;

/// One thing the app's parameter walk sends a control in the child (`ParamEvent`, with a heard
/// value told apart from the value).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WireParam {
    pub kind: u32,
    /// The control's index; the child checks it against its controls.
    pub index: u32,
    pub value: f32,
}

/// `WireEdit::kind`: the plugin moved the control to `value` itself.
pub(crate) const EDIT_VALUE: u32 = 0;
/// `WireEdit::kind`: the plugin's GUI took (`EDIT_GESTURE_BEGIN`) or let go of the control.
pub(crate) const EDIT_GESTURE_BEGIN: u32 = 1;
pub(crate) const EDIT_GESTURE_END: u32 = 2;
/// `WireEdit::kind`: the plugin re-declared its controls (`clap.params` rescan); the app asks
/// for them again.
pub(crate) const EDIT_CONTROLS: u32 = 3;

/// One edit the plugin made itself, tagged with the seq of the newest job whose values the
/// child had written into its controls when it saw the edit: the app adopts it only if it sent
/// nothing for that control since.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WireEdit {
    pub seq: u64,
    pub kind: u32,
    pub index: u32,
    pub value: f32,
}

/// A ring of `N` plain records between the two processes, one writer and one reader: the
/// writer publishes how far it has written (`end`), the reader how far it has read (`done`).
/// Positions only grow; a side reading the other's word clamps it, so a wild word costs
/// records, never a write past what the other side still reads.
#[repr(C)]
struct Ring<T, const N: usize> {
    end: AtomicU64,
    done: AtomicU64,
    slots: [UnsafeCell<T>; N],
}

impl<T: Copy, const N: usize> Ring<T, N> {
    /// Writer: where `count` more records would start, if they fit beside the unread ones.
    fn room_for(&self, count: usize) -> Option<u64> {
        let end = self.end.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Acquire).min(end);
        (end + count as u64 <= done + N as u64).then_some(end)
    }

    /// Writer: stores `items` from position `at` (from `room_for`) and publishes them.
    ///
    /// # Safety
    /// The reader does not read these slots before the Release store of `end` (or of a word
    /// published after it), and has read what they held (`room_for`).
    unsafe fn write(&self, at: u64, items: impl ExactSizeIterator<Item = T>) {
        let count = items.len() as u64;
        for (i, item) in items.enumerate() {
            *self.slots[((at + i as u64) % N as u64) as usize].get() = item;
        }
        self.end.store(at + count, Ordering::Release);
    }

    /// Reader: the record at position `at`.
    ///
    /// # Safety
    /// The writer published `at` (an `end` or a job read with Acquire covers it) and does not
    /// overwrite it before `done` passes it.
    unsafe fn read(&self, at: u64) -> T {
        *self.slots[(at % N as u64) as usize].get()
    }

    /// Reader: the positions published and not read yet, clamped to one ring.
    fn unread(&self) -> std::ops::Range<u64> {
        let done = self.done.load(Ordering::Relaxed);
        let end = self.end.load(Ordering::Acquire);
        done..end.clamp(done, done + N as u64)
    }

    /// Reader: everything before `done` has been read.
    fn finish_to(&self, done: u64) {
        self.done.store(done, Ordering::Release);
    }
}

/// A `TapEvent` as it crosses the block: plain numbers, so the side reading it checks them
/// (`tap`) instead of trusting an enum written by the other process. The notes going in and
/// the notes the plugin sends back (`WireNote`) both cross as these.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct WireEvent {
    /// `TapKind`: 0 note on, 1 note off, 2 controller, 3 pitch bend, 4 + the index in
    /// `NoteExpressionKind::ALL` an expression.
    kind: u32,
    key: u8,
    channel: u8,
    /// Played by a person just now (`Instrument::note_on_at`'s `live`): 1, else 0.
    live: u8,
    note_id: i32,
    a: f32,
    b: f32,
    offset_frames: u32,
}

impl WireEvent {
    pub(crate) fn of(event: &TapEvent, live: bool) -> Self {
        let kind = match event.kind {
            TapKind::NoteOn => 0,
            TapKind::NoteOff => 1,
            TapKind::ControlChange => 2,
            TapKind::PitchBend => 3,
            TapKind::Expression(kind) => {
                4 + NoteExpressionKind::ALL
                    .iter()
                    .position(|k| *k == kind)
                    .unwrap_or(0) as u32
            }
        };
        Self {
            kind,
            key: event.key,
            channel: event.channel,
            live: u8::from(live),
            note_id: event.note_id,
            a: event.a,
            b: event.b,
            offset_frames: event.offset_frames,
        }
    }

    /// The event, `None` for a kind no side writes.
    pub(crate) fn tap(&self) -> Option<TapEvent> {
        let kind = match self.kind {
            0 => TapKind::NoteOn,
            1 => TapKind::NoteOff,
            2 => TapKind::ControlChange,
            3 => TapKind::PitchBend,
            n => TapKind::Expression(*NoteExpressionKind::ALL.get((n - 4) as usize)?),
        };
        Some(TapEvent {
            kind,
            key: self.key,
            channel: self.channel,
            note_id: self.note_id,
            a: self.a,
            b: self.b,
            offset_frames: self.offset_frames,
        })
    }

    pub(crate) fn live(&self) -> bool {
        self.live != 0
    }
}

/// A note the plugin sent, at ring position `frame`: the output frame it goes with.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct WireNote {
    pub frame: u64,
    pub event: WireEvent,
}

#[repr(C)]
pub(crate) struct Block {
    /// Rung by the app after every post; the child sleeps on it.
    pub bell: Doorbell,
    /// Rung by the child after every finished job; an offline render sleeps on it.
    pub result_bell: Doorbell,
    /// The newest job's seq (app writes). Seqs count from 1.
    posted: AtomicU64,
    /// The newest finished job's seq (child writes, after `done_end`).
    done_seq: AtomicU64,
    /// Frames before this position are in the output ring (child writes).
    done_end: AtomicU64,
    /// The child is gone (app writes, `mark_dead`): nothing it owes will come.
    dead: AtomicBool,
    jobs: [UnsafeCell<Job>; JOBS],
    input: UnsafeCell<[f32; RING_SAMPLES]>,
    sidechain: UnsafeCell<[f32; RING_SAMPLES]>,
    output: UnsafeCell<[f32; RING_SAMPLES]>,
    /// The notes going in (app writes; the child finishes a job's range with the job).
    in_events: Ring<WireEvent, IN_EVENTS>,
    /// The parameter values going in, the same way.
    in_params: Ring<WireParam, IN_PARAMS>,
    /// The plugin's own edits coming back (the child's main thread writes, the GUI reads).
    out_edits: Ring<WireEdit, OUT_EDITS>,
    /// The notes the plugin sends back (the child's audio thread writes, the proxy reads).
    out_notes: Ring<WireNote, OUT_NOTES>,
    /// The events the hosted instrument refused for want of room, and the notes it sent that
    /// found the ring full, since the load (child writes).
    dropped_events: AtomicU64,
}

/// Where `frames` frames starting at ring position `start` lie: the first piece's ring frame
/// and length, and the length of the piece that wraps to the ring's start. Never more than one
/// ring, whatever a caller asks.
fn ring_pieces(start: u64, frames: usize) -> (usize, usize, usize) {
    let frames = frames.min(RING_FRAMES);
    let at = (start % RING_FRAMES as u64) as usize;
    let first = frames.min(RING_FRAMES - at);
    (at, first, frames - first)
}

/// Which way `copy_ring` copies.
#[derive(Clone, Copy)]
enum Direction {
    IntoRing,
    OutOfRing,
}

/// Copies `len / CHANNELS` frames between the `len` samples at `samples` and `ring` at ring
/// position `start`, in the two pieces the ring's end cuts them into.
///
/// # Safety
/// `ring` points at a whole ring, `samples` at `len` samples (only read when copying into the
/// ring), and the frames copied are the caller's under the post/finish protocol (the module
/// doc).
unsafe fn copy_ring(ring: *mut f32, start: u64, samples: *mut f32, len: usize, way: Direction) {
    let (at, first, rest) = ring_pieces(start, len / CHANNELS);
    let pieces = [
        (ring.add(at * CHANNELS), samples, first * CHANNELS),
        (ring, samples.add(first * CHANNELS), rest * CHANNELS),
    ];
    for (in_ring, outside, count) in pieces {
        match way {
            Direction::IntoRing => std::ptr::copy_nonoverlapping(outside, in_ring, count),
            Direction::OutOfRing => std::ptr::copy_nonoverlapping(in_ring, outside, count),
        }
    }
}

impl Block {
    pub(crate) fn done_end(&self) -> u64 {
        self.done_end.load(Ordering::Acquire)
    }

    pub(crate) fn done_seq(&self) -> u64 {
        self.done_seq.load(Ordering::Acquire)
    }

    /// The newest posted job's seq.
    pub(crate) fn posted(&self) -> u64 {
        self.posted.load(Ordering::Acquire)
    }

    /// App: the child died or was killed. Every wait on it ends at once, now and later, and
    /// the proxy stops posting.
    pub(crate) fn mark_dead(&self) {
        self.dead.store(true, Ordering::Release);
        self.result_bell.ring();
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Acquire)
    }

    /// Waits, at most `timeout`, until the child has finished job `seq`; whether it has.
    pub(crate) fn wait_done(&self, seq: u64, timeout: Duration) -> bool {
        self.wait_until(timeout, || self.done_seq() >= seq)
    }

    /// Waits, at most `timeout`, until the child has finished every frame before `end`; whether
    /// it has. An offline render's wait (`Pipeline`).
    pub(crate) fn wait_done_end(&self, end: u64, timeout: Duration) -> bool {
        self.wait_until(timeout, || self.done_end() >= end)
    }

    /// The bell wakes one sleeper, so each sleep is short: another waiter costs a slice, not the
    /// whole timeout.
    fn wait_until(&self, timeout: Duration, done: impl Fn() -> bool) -> bool {
        let until = Instant::now() + timeout;
        loop {
            let seen = self.result_bell.value();
            if done() {
                return true;
            }
            if self.is_dead() {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.result_bell
                .wait(seen, left.min(Duration::from_millis(10)));
        }
    }

    /// App: copies `input` (`CHANNELS` samples a frame), the sidechain, the notes and the
    /// parameter values to their rings at `start` and posts the job. Returns its seq, or `None`
    /// (posting nothing) when a ring or the job table would overrun what the child has not
    /// finished.
    pub(crate) fn post(
        &self,
        start: u64,
        input: &[f32],
        spin_ns: u32,
        replay: &Replay,
    ) -> Option<u64> {
        let frames = input.len() / CHANNELS;
        let seq = self.posted.load(Ordering::Relaxed) + 1;
        // Clamped: no child finishes frames not yet posted, and a wild word must not let a post
        // overwrite what the child still reads.
        let done_end = self.done_end().min(start);
        let (Some(events_start), Some(params_start)) = (
            self.in_events.room_for(replay.notes.len()),
            self.in_params.room_for(replay.params.len()),
        ) else {
            return None;
        };
        if start + frames as u64 > done_end + RING_FRAMES as u64
            || seq - self.done_seq().min(seq - 1) > JOBS as u64
        {
            return None;
        }
        let mut flags = replay.flags;
        // SAFETY: the child reads these frames, records and the descriptor only after the
        // Release store of `posted` below, and has finished with the ring slots they overwrite
        // (the checks above).
        unsafe {
            copy_ring(
                self.input.get().cast(),
                start,
                input.as_ptr().cast_mut(),
                frames * CHANNELS,
                Direction::IntoRing,
            );
            if let Some(sidechain) = replay.sidechain {
                flags |= JOB_SIDECHAIN;
                copy_ring(
                    self.sidechain.get().cast(),
                    start,
                    sidechain.as_ptr().cast_mut(),
                    sidechain.len().min(frames * CHANNELS),
                    Direction::IntoRing,
                );
            }
            self.in_events
                .write(events_start, replay.notes.iter().copied());
            self.in_params
                .write(params_start, replay.params.iter().copied());
            *self.jobs[(seq - 1) as usize % JOBS].get() = Job {
                seq,
                start,
                frames: frames as u32,
                spin_ns,
                flags,
                events: replay.notes.len() as u32,
                events_start,
                params: replay.params.len() as u32,
                params_start,
                playhead_samples: replay.playhead_samples,
                transport: replay.transport,
            };
        }
        self.posted.store(seq, Ordering::Release);
        self.bell.ring();
        Some(seq)
    }

    /// App: copies output frames `[start, start + out.len() / CHANNELS)` into `out`. The caller
    /// has seen `done_end` pass them.
    pub(crate) fn read_output(&self, start: u64, out: &mut [f32]) {
        // SAFETY: the child wrote these frames before its Release store of `done_end`.
        unsafe {
            copy_ring(
                self.output.get().cast(),
                start,
                out.as_mut_ptr(),
                out.len(),
                Direction::OutOfRing,
            );
        }
    }

    /// Child: the oldest job not yet finished, if any.
    pub(crate) fn next_job(&self) -> Option<Job> {
        let done = self.done_seq.load(Ordering::Relaxed);
        if self.posted.load(Ordering::Acquire) <= done {
            return None;
        }
        // SAFETY: the Acquire above saw `posted`, so the descriptor was written before it, and
        // the app does not reuse the slot until `done_seq` passes this job.
        Some(unsafe { *self.jobs[done as usize % JOBS].get() })
    }

    /// Child: copies the input frames `[start, start + into.len() / CHANNELS)` of a posted job
    /// into `into`.
    pub(crate) fn read_input(&self, start: u64, into: &mut [f32]) {
        // SAFETY: the app wrote these frames before posting the job, and does not overwrite
        // them before `done_end` passes them.
        unsafe {
            copy_ring(
                self.input.get().cast(),
                start,
                into.as_mut_ptr(),
                into.len(),
                Direction::OutOfRing,
            );
        }
    }

    /// Child: copies the sidechain frames `[start, start + into.len() / CHANNELS)` of a posted
    /// job (`JOB_SIDECHAIN`) into `into`.
    pub(crate) fn read_sidechain(&self, start: u64, into: &mut [f32]) {
        // SAFETY: as `read_input`.
        unsafe {
            copy_ring(
                self.sidechain.get().cast(),
                start,
                into.as_mut_ptr(),
                into.len(),
                Direction::OutOfRing,
            );
        }
    }

    /// Child: each of a posted job's events, in order, with whether it was played live; an
    /// event of a kind no app writes is left out.
    pub(crate) fn read_events(&self, job: &Job, mut f: impl FnMut(TapEvent, bool)) {
        for i in 0..u64::from(job.events).min(IN_EVENTS as u64) {
            // SAFETY: the app wrote the job's events before posting it, and does not overwrite
            // them before `finish` passes them.
            let event = unsafe { self.in_events.read(job.events_start + i) };
            if let Some(tap) = event.tap() {
                f(tap, event.live());
            }
        }
    }

    /// Child: each of a posted job's parameter values, in the order the app's walk sent them.
    pub(crate) fn read_params(&self, job: &Job, mut f: impl FnMut(WireParam)) {
        for i in 0..u64::from(job.params).min(IN_PARAMS as u64) {
            // SAFETY: as `read_events`.
            f(unsafe { self.in_params.read(job.params_start + i) });
        }
    }

    /// Child's main thread: queues `edits` for the app, all or none; `false` when they do not
    /// fit.
    pub(crate) fn push_edits(&self, edits: &[WireEdit]) -> bool {
        let Some(at) = self.out_edits.room_for(edits.len()) else {
            return false;
        };
        // SAFETY: the app reads the slots only after this publishes them, and has read what
        // they held (`room_for`).
        unsafe { self.out_edits.write(at, edits.iter().copied()) };
        true
    }

    /// How many edits the child has queued that the app has not taken.
    #[cfg(test)]
    pub(crate) fn edits_waiting(&self) -> u64 {
        let unread = self.out_edits.unread();
        unread.end - unread.start
    }

    /// App's GUI thread: the oldest edit the child queued, if any.
    pub(crate) fn take_edit(&self) -> Option<WireEdit> {
        let at = self.out_edits.unread().next()?;
        // SAFETY: published by `push_edit` (the Acquire in `unread`); not overwritten before
        // `finish_to` below passes it.
        let edit = unsafe { self.out_edits.read(at) };
        self.out_edits.finish_to(at + 1);
        Some(edit)
    }

    /// Child's audio thread: a note the plugin sent with output frame `frame`; `false` (and
    /// counted as dropped) when the ring is full.
    pub(crate) fn push_note(&self, frame: u64, event: &TapEvent) -> bool {
        let Some(at) = self.out_notes.room_for(1) else {
            self.add_dropped_events(1);
            return false;
        };
        let note = WireNote {
            frame,
            event: WireEvent::of(event, false),
        };
        // SAFETY: as `push_edits`.
        unsafe { self.out_notes.write(at, std::iter::once(note)) };
        true
    }

    /// App's audio thread: hands `f` each note the plugin sent with an output frame before
    /// `end`, oldest first; one for a later frame stays.
    pub(crate) fn take_notes(&self, end: u64, mut f: impl FnMut(u64, TapEvent)) {
        for at in self.out_notes.unread() {
            // SAFETY: published by `push_note` (the Acquire in `unread`); not overwritten
            // before `finish_to` passes it.
            let note = unsafe { self.out_notes.read(at) };
            if note.frame >= end {
                break;
            }
            if let Some(event) = note.event.tap() {
                f(note.frame, event);
            }
            self.out_notes.finish_to(at + 1);
        }
    }

    /// Child: `n` more events dropped (`dropped_events`).
    pub(crate) fn add_dropped_events(&self, n: u64) {
        if n > 0 {
            self.dropped_events.fetch_add(n, Ordering::Release);
        }
    }

    /// App: the events the child dropped since the load (`dropped_events`); a wild child's
    /// word only grows what the app reports.
    pub(crate) fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Acquire)
    }

    /// Child: writes `samples` as the output frames at `start`, before `finish` publishes them.
    pub(crate) fn write_output(&self, start: u64, samples: &[f32]) {
        // SAFETY: the app reads these frames only after the Release store of `done_end` in
        // `finish`, and has stopped reading the ring frames they overwrite (a ring behind).
        unsafe {
            copy_ring(
                self.output.get().cast(),
                start,
                samples.as_ptr().cast_mut(),
                samples.len(),
                Direction::IntoRing,
            );
        }
    }

    /// Child: publishes `job` as finished (after its output is in the ring).
    pub(crate) fn finish(&self, job: &Job) {
        self.done_end
            .store(job.start + job.frames as u64, Ordering::Release);
        self.in_events
            .finish_to(job.events_start + u64::from(job.events));
        self.in_params
            .finish_to(job.params_start + u64::from(job.params));
        self.done_seq.store(job.seq, Ordering::Release);
        self.result_bell.ring();
    }
}

/// A mapped `Block`.
pub(crate) struct Wire(SharedMemory);

// SAFETY: every shared field of `Block` is an atomic or follows the post/finish protocol above
// between the one app thread that posts and the one child thread that finishes.
unsafe impl Send for Wire {}
unsafe impl Sync for Wire {}

impl Wire {
    /// The bytes a mapping must have.
    pub(crate) const BYTES: usize = size_of::<Block>();

    pub(crate) fn new(memory: SharedMemory) -> std::io::Result<Self> {
        if memory.len() < Self::BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the shared block is smaller than the wire format",
            ));
        }
        Ok(Self(memory))
    }
}

impl std::ops::Deref for Wire {
    type Target = Block;

    fn deref(&self) -> &Block {
        // SAFETY: the mapping is page-aligned, at least `BYTES` long and all-zero or valid.
        unsafe { &*self.0.as_ptr().cast::<Block>() }
    }
}
