use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Slot<T> {
    /// Vyukov's bounded-queue sequence: `== position` when free for the
    /// producer claiming `position`, `== position + 1` once written.
    sequence: AtomicUsize,
    value: UnsafeCell<MaybeUninit<T>>,
}

/// A bounded multi-producer queue of `Copy` items (Vyukov's array queue) with
/// a capacity of `N` fixed at compile time: producers claim a slot with one
/// compare-exchange and publish it with a release store, so any number of
/// threads may push at once and none ever waits on another. A push never
/// allocates; one that finds the queue full drops the item and counts it.
/// Built `const`, so a process-wide instance is a plain static.
pub struct BoundedMpsc<T: Copy, const N: usize> {
    slots: [Slot<T>; N],
    enqueue_pos: AtomicUsize,
    dequeue_pos: AtomicUsize,
    dropped: AtomicUsize,
}

// SAFETY: a slot's value is written only by the producer that claimed it and
// read only by the consumer that claimed it, each ordered by the slot's
// `sequence` (release store, acquire load).
unsafe impl<T: Copy + Send, const N: usize> Sync for BoundedMpsc<T, N> {}

impl<T: Copy, const N: usize> BoundedMpsc<T, N> {
    /// Vyukov's queue tells a full slot from a free one by sequence numbers
    /// that need two slots to differ, so `N` below 2 is refused at compile time.
    ///
    /// ```
    /// use rt_handoff::BoundedMpsc;
    /// static QUEUE: BoundedMpsc<u32, 2> = BoundedMpsc::new();
    /// ```
    ///
    /// ```compile_fail
    /// use rt_handoff::BoundedMpsc;
    /// static QUEUE: BoundedMpsc<u32, 1> = BoundedMpsc::new();
    /// ```
    pub const fn new() -> Self {
        const { assert!(N >= 2, "a queue needs at least two slots") };
        let mut slots = [const {
            Slot {
                sequence: AtomicUsize::new(0),
                value: UnsafeCell::new(MaybeUninit::uninit()),
            }
        }; N];
        let mut i = 0;
        while i < N {
            slots[i].sequence = AtomicUsize::new(i);
            i += 1;
        }
        Self {
            slots,
            enqueue_pos: AtomicUsize::new(0),
            dequeue_pos: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
        }
    }

    /// Queues `item`; `false`, and counted, when the queue is full. Lock-free
    /// (the claim may retry), allocation-free: safe on the audio thread.
    pub fn try_push(&self, item: T) -> bool {
        let mut pos = self.enqueue_pos.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos % N];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = seq as isize - pos as isize;
            if diff == 0 {
                match self.enqueue_pos.compare_exchange_weak(
                    pos,
                    pos + 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // SAFETY: this producer alone owns the slot until
                        // the release store below.
                        unsafe { (*slot.value.get()).write(item) };
                        slot.sequence.store(pos + 1, Ordering::Release);
                        return true;
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return false;
            } else {
                pos = self.enqueue_pos.load(Ordering::Relaxed);
            }
        }
    }

    /// The oldest item, if any (each producer's items come out in the order
    /// it pushed them).
    pub fn pop(&self) -> Option<T> {
        let mut pos = self.dequeue_pos.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos % N];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = seq as isize - (pos + 1) as isize;
            if diff == 0 {
                match self.dequeue_pos.compare_exchange_weak(
                    pos,
                    pos + 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // SAFETY: published by the acquire load above, and
                        // this consumer alone owns it until the store below.
                        let item = unsafe { (*slot.value.get()).assume_init() };
                        slot.sequence.store(pos + N, Ordering::Release);
                        return Some(item);
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                return None;
            } else {
                pos = self.dequeue_pos.load(Ordering::Relaxed);
            }
        }
    }

    /// Items dropped on a full queue since the last call.
    pub fn take_dropped(&self) -> usize {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}

impl<T: Copy, const N: usize> Default for BoundedMpsc<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn items_come_out_in_order() {
        let q = BoundedMpsc::<u32, 4>::new();
        assert!(q.pop().is_none());
        for i in 0..3 {
            assert!(q.try_push(i));
        }
        assert_eq!(
            (q.pop(), q.pop(), q.pop(), q.pop()),
            (Some(0), Some(1), Some(2), None)
        );
    }

    #[test]
    fn a_full_queue_drops_and_counts_then_recovers() {
        let q = BoundedMpsc::<u32, 4>::new();
        let pushed: Vec<bool> = (0..7).map(|i| q.try_push(i)).collect();
        assert_eq!(pushed, [true, true, true, true, false, false, false]);
        assert_eq!(q.take_dropped(), 3);
        assert_eq!(q.take_dropped(), 0);
        for i in 0..4 {
            assert_eq!(q.pop(), Some(i));
        }
        assert!(q.pop().is_none());
        for i in 10..14 {
            assert!(q.try_push(i), "slots are reusable after a drain");
        }
        assert_eq!(q.pop(), Some(10));
    }

    #[test]
    fn several_producers_keep_their_own_order() {
        const PRODUCERS: u32 = 4;
        const PER: u32 = 2_000;
        let q = Arc::new(BoundedMpsc::<(u32, u32), 64>::new());
        let handles: Vec<_> = (0..PRODUCERS)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for i in 0..PER {
                        while !q.try_push((t, i)) {
                            std::thread::yield_now();
                        }
                    }
                })
            })
            .collect();
        let mut next = [0u32; PRODUCERS as usize];
        let mut total = 0;
        while total < PRODUCERS * PER {
            match q.pop() {
                Some((t, i)) => {
                    assert_eq!(i, next[t as usize], "producer {t} out of order");
                    next[t as usize] += 1;
                    total += 1;
                }
                None => std::thread::yield_now(),
            }
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(q.pop().is_none());
    }

    #[test]
    fn push_and_pop_do_not_allocate() {
        let q = Box::new(BoundedMpsc::<[u8; 32], 8>::new());
        let (allocs, frees) = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        for round in 0..20u8 {
            for i in 0..10 {
                q.try_push([round + i; 32]); // two of ten find it full
            }
            while q.pop().is_some() {}
        }
        assert_eq!(alloc_counter::thread_alloc_count(), allocs);
        assert_eq!(alloc_counter::thread_free_count(), frees);
        assert_eq!(q.take_dropped(), 40);
    }
}
