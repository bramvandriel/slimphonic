//! The block the app and a plugin host child share (`docs/plugin-hosting.md`, sandbox): two
//! rings of audio, the job descriptors that say which frames to process, and the words each side
//! publishes. Every field has one writer; a word the other side reads is an atomic published
//! with Release and read with Acquire, and so is everything written before it.
//!
//! Zero bytes are a valid, idle block, which is what a fresh memfd holds.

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

const RING_SAMPLES: usize = RING_FRAMES * CHANNELS;

/// `Job::flags`: reset the plugin before this job's frames (`Effect::reset`).
pub(crate) const JOB_RESET: u32 = 1;

/// One call's worth of work: `frames` frames at ring position `start`. With no plugin hosted
/// the child echoes them, then busy-waits `spin_ns`, standing in for a plugin's own time (the
/// benchmark).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub seq: u64,
    pub start: u64,
    pub frames: u32,
    pub spin_ns: u32,
    /// `JOB_RESET`.
    pub flags: u32,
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
    jobs: [UnsafeCell<Job>; JOBS],
    input: UnsafeCell<[f32; RING_SAMPLES]>,
    output: UnsafeCell<[f32; RING_SAMPLES]>,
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

    /// App: copies `input` (`CHANNELS` samples a frame) to the input ring at `start` and posts
    /// the job. Returns its seq, or `None` (posting nothing) when the ring or the job table
    /// would overrun what the child has not finished.
    pub(crate) fn post(&self, start: u64, input: &[f32], spin_ns: u32, flags: u32) -> Option<u64> {
        let frames = input.len() / CHANNELS;
        let seq = self.posted.load(Ordering::Relaxed) + 1;
        // Clamped: no child finishes frames not yet posted, and a wild word must not let a
        // post overwrite input the child still reads.
        let done_end = self.done_end().min(start);
        if start + frames as u64 > done_end + RING_FRAMES as u64
            || seq - self.done_seq() > JOBS as u64
        {
            return None;
        }
        // SAFETY: the child reads these frames and the descriptor only after the Release
        // store of `posted` below, and has finished with the ring frames they overwrite (the
        // check above).
        unsafe {
            copy_ring(
                self.input.get().cast(),
                start,
                input.as_ptr().cast_mut(),
                frames * CHANNELS,
                Direction::IntoRing,
            );
            *self.jobs[(seq - 1) as usize % JOBS].get() = Job {
                seq,
                start,
                frames: frames as u32,
                spin_ns,
                flags,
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
