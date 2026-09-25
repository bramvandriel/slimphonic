//! `SpscRing`: the wait-free sample ring.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A single-producer/single-consumer ring of interleaved `f32` samples:
/// wait-free on both sides, fixed capacity (allocated once, in `new`), so
/// neither `push` nor `pop` ever allocates, frees or blocks. One slot is
/// always left empty so "full" and "empty" read apart without a separate
/// counter. For example: a capture thread pushing input audio that the
/// audio callback pops.
pub struct SpscRing {
    slots: Box<[UnsafeCell<f32>]>,
    /// Next slot to read; written by the consumer only.
    head: AtomicUsize,
    /// Next slot to write; written by the producer only.
    tail: AtomicUsize,
}

// The consumer only reads slots strictly below `tail`, the producer only
// writes slots at or above `tail` and never catches up to `head`, so no
// slot is ever touched by both sides at once.
unsafe impl Sync for SpscRing {}
unsafe impl Send for SpscRing {}

impl SpscRing {
    /// `capacity` in samples; at least 2 (one always stays empty).
    pub fn new(capacity: usize) -> Self {
        let slots: Vec<UnsafeCell<f32>> =
            (0..capacity.max(2)).map(|_| UnsafeCell::new(0.0)).collect();
        Self {
            slots: slots.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Producer: appends as much of `samples` as fits, returning how many
    /// it took. The caller decides what to do with the rest (drop it and
    /// count an overrun, or retry after a short sleep).
    pub fn push(&self, samples: &[f32]) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Relaxed);
        let free = cap - 1 - (tail.wrapping_sub(head) % cap);
        let n = samples.len().min(free);
        for (i, &v) in samples[..n].iter().enumerate() {
            // SAFETY: slot `(tail + i) % cap` is at or above `tail`,
            // which only this producer ever writes.
            unsafe { *self.slots[(tail + i) % cap].get() = v };
        }
        self.tail.store(tail.wrapping_add(n), Ordering::Release);
        n
    }

    /// Consumer: moves up to `out.len()` samples into `out`, returning
    /// how many were available. Fewer than requested (including zero) is
    /// a normal "nothing queued yet" -- callers on the audio thread treat
    /// a full miss as a silent block, exactly like a `try_lock` miss.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) % cap;
        let n = out.len().min(available);
        for (i, slot) in out[..n].iter_mut().enumerate() {
            // SAFETY: slot `(head + i) % cap` is strictly below `tail`,
            // which the producer no longer touches.
            *slot = unsafe { *self.slots[(head + i) % cap].get() };
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    /// Consumer: drops up to `n` queued samples unread, returning how
    /// many went. How a monitor consumer that fell behind (a muted track
    /// skips its pops) catches back up instead of playing stale audio.
    pub fn discard(&self, n: usize) -> usize {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) % cap;
        let n = n.min(available);
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    /// Samples queued but not yet popped.
    pub fn queued(&self) -> usize {
        let cap = self.slots.len();
        self.tail
            .load(Ordering::Acquire)
            .wrapping_sub(self.head.load(Ordering::Acquire))
            % cap
    }

    /// Usable capacity (one less than the slot count).
    pub fn capacity(&self) -> usize {
        self.slots.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_push_pop_round_trips_and_reports_queued() {
        let ring = SpscRing::new(8);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0]), 3);
        assert_eq!(ring.queued(), 3);
        let mut out = [0.0; 2];
        assert_eq!(ring.pop(&mut out), 2);
        assert_eq!(out, [1.0, 2.0]);
        assert_eq!(ring.queued(), 1);
    }

    #[test]
    fn ring_discard_skips_unread_samples_in_order() {
        let ring = SpscRing::new(8);
        ring.push(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(ring.discard(3), 3);
        let mut out = [0.0; 2];
        assert_eq!(ring.pop(&mut out), 1);
        assert_eq!(out[0], 4.0);
        assert_eq!(ring.discard(5), 0, "nothing left to drop");
    }

    #[test]
    fn ring_push_past_capacity_only_takes_what_fits() {
        // Capacity 4 usable (one slot always stays empty out of 5).
        let ring = SpscRing::new(5);
        assert_eq!(ring.capacity(), 4);
        assert_eq!(ring.push(&[1.0, 2.0, 3.0, 4.0, 5.0]), 4);
        assert_eq!(ring.queued(), 4);
    }

    #[test]
    fn ring_survives_many_wraps_without_losing_samples() {
        let ring = SpscRing::new(16);
        let mut next_pushed = 0.0f32;
        let mut next_popped = 0.0f32;
        for _ in 0..500 {
            let batch: Vec<f32> = (0..5).map(|i| next_pushed + i as f32).collect();
            next_pushed += 5.0;
            let mut pushed_at = 0;
            while pushed_at < batch.len() {
                pushed_at += ring.push(&batch[pushed_at..]);
                let mut out = [0.0; 3];
                let n = ring.pop(&mut out);
                for &v in &out[..n] {
                    assert_eq!(v, next_popped);
                    next_popped += 1.0;
                }
            }
        }
    }
}
