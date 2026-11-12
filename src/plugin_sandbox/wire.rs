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

/// One call's worth of work: `frames` frames at ring position `start`, then `spin_ns` of
/// busy-waiting that stands in for the plugin's own time.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Job {
    pub seq: u64,
    pub start: u64,
    pub frames: u32,
    pub spin_ns: u32,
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
/// and length, and the length of the piece that wraps to the ring's start.
pub(crate) fn ring_pieces(start: u64, frames: usize) -> (usize, usize, usize) {
    let at = (start % RING_FRAMES as u64) as usize;
    let first = frames.min(RING_FRAMES - at);
    (at, first, frames - first)
}

impl Block {
    pub(crate) fn done_end(&self) -> u64 {
        self.done_end.load(Ordering::Acquire)
    }

    pub(crate) fn done_seq(&self) -> u64 {
        self.done_seq.load(Ordering::Acquire)
    }

    /// App: copies `input` (`CHANNELS` samples a frame) to the input ring at `start` and posts
    /// the job. Returns its seq, or `None` (posting nothing) when the ring or the job table
    /// would overrun what the child has not finished.
    #[cfg_attr(not(test), allow(dead_code))] // the proxy's audio call (sandbox unit U2a)
    pub(crate) fn post(&self, start: u64, input: &[f32], spin_ns: u32) -> Option<u64> {
        let frames = input.len() / CHANNELS;
        let seq = self.posted.load(Ordering::Relaxed) + 1;
        if start + frames as u64 > self.done_end() + RING_FRAMES as u64
            || seq - self.done_seq() > JOBS as u64
        {
            return None;
        }
        let (at, first, _) = ring_pieces(start, frames);
        let ring = self.input.get().cast::<f32>();
        // SAFETY: both pieces lie inside the ring; the child reads these frames only after
        // the Release store of `posted` below.
        unsafe {
            std::ptr::copy_nonoverlapping(
                input.as_ptr(),
                ring.add(at * CHANNELS),
                first * CHANNELS,
            );
            std::ptr::copy_nonoverlapping(
                input.as_ptr().add(first * CHANNELS),
                ring,
                (frames - first) * CHANNELS,
            );
            *self.jobs[(seq - 1) as usize % JOBS].get() = Job {
                seq,
                start,
                frames: frames as u32,
                spin_ns,
            };
        }
        self.posted.store(seq, Ordering::Release);
        self.bell.ring();
        Some(seq)
    }

    /// App: copies output frames `[start, start + out.len() / CHANNELS)` into `out`. The caller
    /// has seen `done_end` pass them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn read_output(&self, start: u64, out: &mut [f32]) {
        let frames = out.len() / CHANNELS;
        let (at, first, _) = ring_pieces(start, frames);
        let ring = self.output.get().cast::<f32>();
        // SAFETY: both pieces lie inside the ring.
        unsafe {
            std::ptr::copy_nonoverlapping(
                ring.add(at * CHANNELS),
                out.as_mut_ptr(),
                first * CHANNELS,
            );
            std::ptr::copy_nonoverlapping(
                ring,
                out.as_mut_ptr().add(first * CHANNELS),
                (frames - first) * CHANNELS,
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

    /// Child: copies the job's input frames to the same output frames (the skeleton's stand-in
    /// for processing), then publishes the job as finished.
    pub(crate) fn echo(&self, job: &Job) {
        let frames = (job.frames as usize).min(RING_FRAMES);
        let (at, first, _) = ring_pieces(job.start, frames);
        let (input, output) = (
            self.input.get().cast::<f32>(),
            self.output.get().cast::<f32>(),
        );
        // SAFETY: both pieces lie inside both rings; the app wrote the input before posting and
        // reads the output only after the Release store of `done_end` below.
        unsafe {
            std::ptr::copy_nonoverlapping(
                input.add(at * CHANNELS),
                output.add(at * CHANNELS),
                first * CHANNELS,
            );
            std::ptr::copy_nonoverlapping(input, output, (frames - first) * CHANNELS);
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
