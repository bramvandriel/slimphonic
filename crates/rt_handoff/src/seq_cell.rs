use std::sync::atomic::{fence, AtomicU64, Ordering};

/// How many attempts [`SeqCell::read`] makes before giving up.
const READ_TRIES: usize = 8;

/// `N` words that one writer replaces as a whole and any number of readers
/// read as a whole (a seqlock): `write` is plain atomic stores, never waits,
/// never allocates, so the audio thread may call it every block.
///
/// There must be only one writer at a time (two would interleave their
/// stores and the sequence word would lose track of which write is in
/// flight). A reader never sees a mix of two writes: it gets either one
/// complete write or, when a write kept it from settling, no value at all
/// (`read`) or a wait for the next settled one (`read_spin`).
pub struct SeqCell<const N: usize> {
    seq: AtomicU64,
    words: [AtomicU64; N],
}

impl<const N: usize> Default for SeqCell<N> {
    fn default() -> Self {
        Self {
            seq: AtomicU64::new(0),
            words: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl<const N: usize> SeqCell<N> {
    /// Writer only: replaces all `N` words.
    pub fn write(&self, values: [u64; N]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        for (word, value) in self.words.iter().zip(values) {
            word.store(value, Ordering::Relaxed);
        }
        self.seq.store(seq + 2, Ordering::Release);
    }

    /// Writer only: what it wrote last (all zeros before the first write).
    /// Never in flight, since the writer is the one thread that could
    /// be mid-write, so no retry is needed.
    pub fn last_written(&self) -> [u64; N] {
        std::array::from_fn(|i| self.words[i].load(Ordering::Relaxed))
    }

    /// Any thread: the latest write as it was written, or `None` when a
    /// write was in flight on each of a few attempts.
    pub fn read(&self) -> Option<[u64; N]> {
        (0..READ_TRIES).find_map(|_| self.try_read())
    }

    /// Any thread: the latest write as it was written, spinning while a
    /// write is in flight. For a reader that cannot do without a value; a
    /// writer that is always writing starves it.
    pub fn read_spin(&self) -> [u64; N] {
        loop {
            if let Some(values) = self.try_read() {
                return values;
            }
            std::hint::spin_loop();
        }
    }

    fn try_read(&self) -> Option<[u64; N]> {
        let before = self.seq.load(Ordering::Acquire);
        if before & 1 == 1 {
            return None;
        }
        let values = self.last_written();
        fence(Ordering::Acquire);
        (self.seq.load(Ordering::Relaxed) == before).then_some(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_write_is_read_back_whole() {
        let cell = SeqCell::<3>::default();
        assert_eq!(cell.read(), Some([0, 0, 0]));
        cell.write([1, 2, 3]);
        assert_eq!(cell.read(), Some([1, 2, 3]));
        assert_eq!(cell.read_spin(), [1, 2, 3]);
        assert_eq!(cell.last_written(), [1, 2, 3]);
    }

    #[test]
    fn a_reader_racing_a_writer_never_sees_a_mix_of_two_writes() {
        const N: usize = 8;
        let cell = Arc::new(SeqCell::<N>::default());
        let writer = {
            let cell = cell.clone();
            std::thread::spawn(move || {
                for i in 1..=200_000u64 {
                    cell.write([i; N]);
                }
            })
        };
        let mut last = 0;
        for _ in 0..200_000 {
            let values = cell.read_spin();
            assert!(
                values.iter().all(|v| *v == values[0]),
                "torn read {values:?}"
            );
            assert!(values[0] >= last, "went back from {last} to {}", values[0]);
            last = values[0];
        }
        writer.join().unwrap();
        assert_eq!(cell.read(), Some([200_000; N]));
    }

    #[test]
    fn a_bounded_read_gives_up_while_a_write_is_in_flight() {
        let cell = SeqCell::<2>::default();
        cell.write([5, 5]);
        // A write that has begun and not finished: the sequence word is odd.
        cell.seq.store(3, Ordering::Relaxed);
        assert_eq!(cell.read(), None);
        cell.seq.store(4, Ordering::Release);
        assert_eq!(cell.read(), Some([5, 5]));
    }

    #[test]
    fn write_and_read_allocate_nothing() {
        let cell = SeqCell::<4>::default();
        let allocs = alloc_counter::thread_alloc_count();
        cell.write([1, 2, 3, 4]);
        assert_eq!(cell.read(), Some([1, 2, 3, 4]));
        assert_eq!(cell.last_written(), [1, 2, 3, 4]);
        assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    }
}
