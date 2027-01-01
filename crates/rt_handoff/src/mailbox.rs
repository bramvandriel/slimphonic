//! `Mailbox<T>`: a single-slot handoff of owned values from one producer
//! thread to the real-time audio thread, with a return path.

use std::marker::PhantomData;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

/// Hands owned values from a producer (normally the main thread) to one
/// consumer (the audio thread) so that the consumer never allocates and
/// never frees:
/// - the producer [`offer`](Self::offer)s a `Box<T>`; an older offer the
///   consumer never took is dropped right there, on the producer;
/// - the consumer [`take`](Self::take)s it and, once it has installed the
///   new value, [`retire`](Self::retire)s the one it replaced;
/// - the producer [`collect_retired`](Self::collect_retired)s and drops
///   that on its own thread.
///
/// Two `AtomicPtr` slots, each owning at most one boxed value:
/// - `incoming` changes hands only through `swap`, so every pointer put
///   there is taken out exactly once: by `take`, by the next `offer`, or
///   by `Drop`.
/// - `retired`: only the consumer ever stores a non-null pointer into it
///   (`retire`), and only the producer ever swaps it back to null
///   (`collect_retired`). `take` refuses while `retired` is still full,
///   so `retire` (called only right after a successful `take`) always
///   finds it empty and never has to free anything itself. The cost: a
///   new offer waits until the producer has collected the previous
///   retiree.
///
/// Orderings: `AcqRel` on every `swap`, so the value's contents are
/// visible to whoever receives the pointer; `Acquire` on `take`'s null
/// check, pairing with `collect_retired`'s swap; `Release` in `retire`,
/// pairing with `collect_retired`'s swap.
pub struct Mailbox<T> {
    incoming: AtomicPtr<T>,
    retired: AtomicPtr<T>,
    _owns: PhantomData<Box<T>>,
}

// Values move between threads (they're created on one and dropped on
// another), which is exactly `T: Send`; the slots themselves are atomics.
unsafe impl<T: Send> Send for Mailbox<T> {}
unsafe impl<T: Send> Sync for Mailbox<T> {}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Mailbox<T> {
    pub fn new() -> Self {
        Self {
            incoming: AtomicPtr::new(ptr::null_mut()),
            retired: AtomicPtr::new(ptr::null_mut()),
            _owns: PhantomData,
        }
    }

    /// Producer: makes `value` the next one `take` returns, dropping an
    /// older offer that was never taken.
    pub fn offer(&self, value: Box<T>) {
        let previous = self.incoming.swap(Box::into_raw(value), Ordering::AcqRel);
        if !previous.is_null() {
            // SAFETY: a pointer in `incoming` came from `Box::into_raw` and
            // the swap removed it, so this is its only owner.
            drop(unsafe { Box::from_raw(previous) });
        }
    }

    /// Consumer: the pending offer, if any, and only while the previous
    /// retiree has been collected (so the following `retire` can't have
    /// to free one). Wait-free; allocates and frees nothing.
    pub fn take(&self) -> Option<Box<T>> {
        if !self.retired.load(Ordering::Acquire).is_null() {
            return None;
        }
        let value = self.incoming.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: as in `offer`, the swap made this the only owner.
        (!value.is_null()).then(|| unsafe { Box::from_raw(value) })
    }

    /// Whether an offer waits to be taken. Wait-free.
    pub fn has_offer(&self) -> bool {
        !self.incoming.load(Ordering::Acquire).is_null()
    }

    /// Consumer: whether the last retired value has been collected, so a `retire` that follows
    /// no `take` has room. Once true it stays true until this thread retires. Wait-free.
    pub fn can_retire(&self) -> bool {
        self.retired.load(Ordering::Acquire).is_null()
    }

    /// Consumer: hands back the value a successful `take` replaced, to be
    /// dropped by `collect_retired`. Call only right after a successful
    /// `take`, which guaranteed `retired` was empty, or after `can_retire` said so.
    pub fn retire(&self, old: Box<T>) {
        debug_assert!(
            self.retired.load(Ordering::Relaxed).is_null(),
            "retire without a preceding successful take"
        );
        self.retired.store(Box::into_raw(old), Ordering::Release);
    }

    /// Producer: drops the retired value, if any, on this thread.
    pub fn collect_retired(&self) {
        let old = self.retired.swap(ptr::null_mut(), Ordering::AcqRel);
        if !old.is_null() {
            // SAFETY: only `retire` stores here, from `Box::into_raw`, and
            // the swap made this the only owner.
            drop(unsafe { Box::from_raw(old) });
        }
    }
}

impl<T> Drop for Mailbox<T> {
    fn drop(&mut self) {
        for slot in [&mut self.incoming, &mut self.retired] {
            let value = *slot.get_mut();
            if !value.is_null() {
                // SAFETY: `&mut self`, so no other thread holds the mailbox;
                // the pointer came from `Box::into_raw`.
                drop(unsafe { Box::from_raw(value) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;

    /// A value that counts how many of its kind are alive and carries a
    /// checksum of its sequence number.
    struct Tracked {
        seq: u64,
        check: u64,
        live: Arc<AtomicUsize>,
    }

    fn checksum(seq: u64) -> u64 {
        seq.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17) ^ 0xA5A5
    }

    impl Tracked {
        fn new(seq: u64, live: &Arc<AtomicUsize>) -> Box<Self> {
            live.fetch_add(1, Ordering::Relaxed);
            Box::new(Self {
                seq,
                check: checksum(seq),
                live: live.clone(),
            })
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.live.fetch_sub(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn take_waits_for_the_previous_retiree_to_be_collected() {
        let live = Arc::new(AtomicUsize::new(0));
        let mailbox = Mailbox::new();
        assert!(mailbox.take().is_none(), "nothing offered yet");

        mailbox.offer(Tracked::new(1, &live));
        mailbox.offer(Tracked::new(2, &live));
        assert_eq!(
            live.load(Ordering::Relaxed),
            1,
            "an untaken offer is replaced and dropped"
        );

        let first = mailbox.take().expect("offered");
        assert_eq!(first.seq, 2);
        assert!(mailbox.take().is_none(), "taken once");

        mailbox.retire(first);
        mailbox.offer(Tracked::new(3, &live));
        assert!(mailbox.take().is_none(), "the retiree is still uncollected");
        mailbox.collect_retired();
        assert_eq!(live.load(Ordering::Relaxed), 1);
        let third = mailbox.take().expect("now it goes through");
        assert_eq!(third.seq, 3);
        mailbox.retire(third);

        mailbox.offer(Tracked::new(4, &live));
        drop(mailbox);
        assert_eq!(live.load(Ordering::Relaxed), 0, "Drop frees both slots");
    }

    /// 100 000 offers against a consumer that takes, checks and retires:
    /// every value arrives intact and in order, and nothing leaks.
    #[test]
    fn two_threads_hand_over_100k_values_intact_and_leak_nothing() {
        const COUNT: u64 = 100_000;
        let live = Arc::new(AtomicUsize::new(0));
        let mailbox = Arc::new(Mailbox::<Tracked>::new());
        let consumer_done = Arc::new(AtomicBool::new(false));
        let consumer = {
            let (mailbox, done) = (mailbox.clone(), consumer_done.clone());
            std::thread::spawn(move || {
                let mut current: Option<Box<Tracked>> = None;
                let mut received = 0u64;
                loop {
                    if let Some(new) = mailbox.take() {
                        assert_eq!(new.check, checksum(new.seq), "value arrived intact");
                        if let Some(old) = &current {
                            assert!(new.seq > old.seq, "never an older value");
                        }
                        received += 1;
                        let last = new.seq == COUNT - 1;
                        if let Some(old) = current.replace(new) {
                            mailbox.retire(old);
                        }
                        if last {
                            break;
                        }
                    }
                    std::hint::spin_loop();
                }
                done.store(true, Ordering::Release);
                (current, received)
            })
        };
        for seq in 0..COUNT {
            mailbox.offer(Tracked::new(seq, &live));
            mailbox.collect_retired();
        }
        while !consumer_done.load(Ordering::Acquire) {
            mailbox.collect_retired();
            std::hint::spin_loop();
        }
        let (current, received) = consumer.join().unwrap();
        assert!(received > 0);
        assert_eq!(current.as_ref().map(|c| c.seq), Some(COUNT - 1));
        drop(current);
        mailbox.collect_retired();
        drop(mailbox);
        assert_eq!(
            live.load(Ordering::Relaxed),
            0,
            "every value was freed once"
        );
    }

    #[test]
    fn take_and_retire_neither_allocate_nor_free() {
        let live = Arc::new(AtomicUsize::new(0));
        let mailbox = Mailbox::new();
        mailbox.offer(Tracked::new(1, &live));
        let installed = mailbox.take().expect("offered");
        mailbox.offer(Tracked::new(2, &live));

        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        let new = mailbox.take().expect("offered");
        mailbox.retire(installed);
        let none_while_uncollected = mailbox.take();
        let after = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );

        assert_eq!(
            before, after,
            "(allocations, deallocations) on the consumer side"
        );
        assert!(none_while_uncollected.is_none());
        mailbox.collect_retired();
        drop(new);
        assert_eq!(live.load(Ordering::Relaxed), 0);
    }
}
