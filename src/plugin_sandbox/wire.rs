//! The block the app and a plugin host child share (`docs/plugin-hosting.md`, sandbox): the
//! input, sidechain and output rings of audio, the ring of notes going in, the job descriptors
//! that say which frames to process and what the child replays before them, and the words each
//! side publishes. Every field has one writer; a word the other side reads is an atomic published
//! with Release and read with Acquire, and so is everything written before it.
//!
//! Zero bytes are a valid, idle block, which is what a fresh memfd holds.

use crate::instrument::TransportInfo;
use crate::midi_clip::NoteExpressionKind;
use crate::note_log::{TapEvent, TapKind};
use crate::platform::doorbell::Doorbell;
use crate::platform::shm::SharedMemory;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering};

/// Frames in each audio ring: the most the app may run ahead of the child.
pub(crate) const RING_FRAMES: usize = 32768;
/// Interleaved channels of the rings.
pub(crate) const CHANNELS: usize = 2;
/// Job descriptors: enough to cover a full ring at 16-frame calls.
pub(crate) const JOBS: usize = 2048;

/// Events in the ring of notes going in: a block's worth (`NOTE_EVENT_ROOM`) always fits.
pub(crate) const IN_EVENTS: usize = 4 * crate::note_input::NOTE_BLOCK_CAPACITY;

const RING_SAMPLES: usize = RING_FRAMES * CHANNELS;

/// `Job::flags`: reset the plugin before this job's frames (`Effect::reset`).
pub(crate) const JOB_RESET: u32 = 1;
/// `Job::flags`: call `set_transport` with the job's copy first.
pub(crate) const JOB_TRANSPORT: u32 = 2;
/// `Job::flags`: call `set_notes` with the job's events first.
pub(crate) const JOB_NOTES: u32 = 4;
/// `Job::flags`: the sidechain ring holds the job's frames (`process_with_sidechain`'s `Some`).
pub(crate) const JOB_SIDECHAIN: u32 = 8;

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
    /// `JOB_RESET`, `JOB_TRANSPORT`, `JOB_NOTES`, `JOB_SIDECHAIN`.
    pub flags: u32,
    /// The job's events: `events` of them from event-ring position `events_start`.
    pub events: u32,
    pub events_start: u64,
    /// `set_transport`'s arguments.
    pub playhead_samples: u64,
    pub transport: TransportInfo,
}

/// What a post carries besides its frames (`Block::post`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Replay<'a> {
    /// `JOB_RESET`, `JOB_TRANSPORT`, `JOB_NOTES`; `post` adds `JOB_SIDECHAIN`.
    pub flags: u32,
    pub transport: TransportInfo,
    pub playhead_samples: u64,
    /// As long as the input; only its first `input.len()` samples are sent.
    pub sidechain: Option<&'a [f32]>,
    pub notes: &'a [TapEvent],
}

/// A `TapEvent` as it crosses the block: plain numbers, so the side reading it checks them
/// (`tap`) instead of trusting an enum written by the other process. The notes a plugin sends
/// back (a later unit) will use it too, in a ring of their own.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct WireEvent {
    /// `TapKind`: 0 note on, 1 note off, 2 controller, 3 pitch bend, 4 + the index in
    /// `NoteExpressionKind::ALL` an expression.
    kind: u32,
    key: u8,
    channel: u8,
    note_id: i32,
    a: f32,
    b: f32,
    offset_frames: u32,
}

impl WireEvent {
    fn of(event: &TapEvent) -> Self {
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
            note_id: event.note_id,
            a: event.a,
            b: event.b,
            offset_frames: event.offset_frames,
        }
    }

    /// The event, `None` for a kind no side writes.
    fn tap(&self) -> Option<TapEvent> {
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
    /// The event-ring position the next post's events start at (app writes).
    in_events_end: AtomicU64,
    /// Events before this position have been replayed (child writes, before `done_seq`).
    in_events_done: AtomicU64,
    jobs: [UnsafeCell<Job>; JOBS],
    input: UnsafeCell<[f32; RING_SAMPLES]>,
    sidechain: UnsafeCell<[f32; RING_SAMPLES]>,
    output: UnsafeCell<[f32; RING_SAMPLES]>,
    in_events: [UnsafeCell<WireEvent>; IN_EVENTS],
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
    #[cfg(test)]
    pub(crate) fn posted(&self) -> u64 {
        self.posted.load(Ordering::Acquire)
    }

    /// App: copies `input` (`CHANNELS` samples a frame), the sidechain and the notes to their
    /// rings at `start` and posts the job. Returns its seq, or `None` (posting nothing) when a
    /// ring or the job table would overrun what the child has not finished.
    pub(crate) fn post(
        &self,
        start: u64,
        input: &[f32],
        spin_ns: u32,
        replay: &Replay,
    ) -> Option<u64> {
        let frames = input.len() / CHANNELS;
        let seq = self.posted.load(Ordering::Relaxed) + 1;
        let events_start = self.in_events_end.load(Ordering::Relaxed);
        // Clamped: no child finishes frames or events not yet posted, and a wild word must not
        // let a post overwrite what the child still reads.
        let done_end = self.done_end().min(start);
        let events_done = self
            .in_events_done
            .load(Ordering::Acquire)
            .min(events_start);
        if start + frames as u64 > done_end + RING_FRAMES as u64
            || seq - self.done_seq() > JOBS as u64
            || events_start + replay.notes.len() as u64 > events_done + IN_EVENTS as u64
        {
            return None;
        }
        let mut flags = replay.flags;
        // SAFETY: the child reads these frames, events and the descriptor only after the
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
            for (i, event) in replay.notes.iter().enumerate() {
                let at = (events_start + i as u64) % IN_EVENTS as u64;
                *self.in_events[at as usize].get() = WireEvent::of(event);
            }
            *self.jobs[(seq - 1) as usize % JOBS].get() = Job {
                seq,
                start,
                frames: frames as u32,
                spin_ns,
                flags,
                events: replay.notes.len() as u32,
                events_start,
                playhead_samples: replay.playhead_samples,
                transport: replay.transport,
            };
        }
        self.in_events_end
            .store(events_start + replay.notes.len() as u64, Ordering::Relaxed);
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

    /// Child: replaces `into` with a posted job's events, as many as it has room for (it never
    /// grows); an event of a kind no app writes is left out.
    pub(crate) fn read_events(&self, job: &Job, into: &mut Vec<TapEvent>) {
        into.clear();
        let count = (job.events as usize).min(IN_EVENTS).min(into.capacity());
        for i in 0..count as u64 {
            let at = (job.events_start + i) % IN_EVENTS as u64;
            // SAFETY: the app wrote the job's events before posting it, and does not overwrite
            // them before `in_events_done` passes them.
            if let Some(event) = unsafe { (*self.in_events[at as usize].get()).tap() } {
                into.push(event);
            }
        }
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
        self.in_events_done
            .store(job.events_start + u64::from(job.events), Ordering::Release);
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
