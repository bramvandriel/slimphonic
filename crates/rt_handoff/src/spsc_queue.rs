//! `SpscQueue`: a heap-backed queue of `Copy` items for one producer and one consumer.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// A single-producer/single-consumer queue of `Copy` items whose capacity is
/// chosen at construction (allocated once, there), unlike [`crate::BoundedMpsc`]
/// whose slots live inline. `try_push` and `pop` are wait-free and never
/// allocate; a push that finds the queue full drops the item and counts it.
pub struct SpscQueue<T: Copy> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    /// Count of items ever popped; written by the consumer only.
    head: AtomicUsize,
    /// Count of items ever pushed; written by the producer only.
    tail: AtomicUsize,
    dropped: AtomicU64,
}

// SAFETY: the consumer reads only slots below `tail` (published by a release
// store) and the producer writes only slots at or above `tail` that the
// consumer has already left (`tail - head < capacity`), so no slot is touched
// by both sides at once.
unsafe impl<T: Copy + Send> Sync for SpscQueue<T> {}
unsafe impl<T: Copy + Send> Send for SpscQueue<T> {}

impl<T: Copy> SpscQueue<T> {
    /// A queue holding up to `capacity` items (at least 1).
    pub fn new(capacity: usize) -> Self {
        let slots: Vec<_> = (0..capacity.max(1))
            .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
            .collect();
        Self {
            slots: slots.into_boxed_slice(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    /// Producer: appends `item`, or drops it and counts the drop when full.
    pub fn try_push(&self, item: T) -> bool {
        let cap = self.slots.len();
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= cap {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        // SAFETY: slot `tail % cap` is free (see the `Sync` note).
        unsafe { (*self.slots[tail % cap].get()).write(item) };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    /// Consumer: the oldest item, if any.
    pub fn pop(&self) -> Option<T> {
        let cap = self.slots.len();
        let head = self.head.load(Ordering::Relaxed);
        if head == self.tail.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: slot `head % cap` was written before `tail` passed it.
        let item = unsafe { (*self.slots[head % cap].get()).assume_init() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(item)
    }

    /// Items refused so far because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn items_come_out_in_order_and_an_empty_queue_gives_none() {
        let q = SpscQueue::<u32>::new(4);
        assert_eq!(q.pop(), None);
        for i in 0..3 {
            assert!(q.try_push(i));
        }
        assert_eq!(
            (q.pop(), q.pop(), q.pop(), q.pop()),
            (Some(0), Some(1), Some(2), None)
        );
    }

    #[test]
    fn a_full_queue_refuses_and_counts_then_recovers() {
        let q = SpscQueue::<u32>::new(3);
        let pushed: Vec<bool> = (0..5).map(|i| q.try_push(i)).collect();
        assert_eq!(pushed, [true, true, true, false, false]);
        assert_eq!(q.dropped(), 2);
        assert_eq!(q.pop(), Some(0));
        assert!(q.try_push(9), "a popped slot is free again");
        assert_eq!((q.pop(), q.pop(), q.pop()), (Some(1), Some(2), Some(9)));
    }

    #[test]
    fn the_queue_survives_many_wraps_in_order() {
        let q = SpscQueue::<u64>::new(5);
        let mut next = 0;
        for round in 0..200u64 {
            for _ in 0..(round % 5) + 1 {
                assert!(q.try_push(next + 1000));
                next += 1;
            }
            for expected in (next - ((round % 5) + 1))..next {
                assert_eq!(q.pop(), Some(expected + 1000));
            }
        }
        assert_eq!(q.dropped(), 0);
    }

    #[test]
    fn items_cross_threads_in_order() {
        let q = Arc::new(SpscQueue::<u64>::new(64));
        let producer = {
            let q = q.clone();
            std::thread::spawn(move || {
                let mut i = 0u64;
                while i < 20_000 {
                    if q.try_push(i) {
                        i += 1;
                    } else {
                        std::thread::yield_now();
                    }
                }
            })
        };
        let mut expected = 0u64;
        while expected < 20_000 {
            match q.pop() {
                Some(v) => {
                    assert_eq!(v, expected);
                    expected += 1;
                }
                None => std::thread::yield_now(),
            }
        }
        producer.join().unwrap();
    }
}
