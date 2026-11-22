//! Events waiting for an absolute frame: a fixed-capacity queue in the order they were pushed
//! (callers push in frame order), so a block cut anywhere applies them on the same frames. The
//! storage is allocated once in `new`; nothing after that allocates.

/// What a full queue does with the newest event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// Forget it: the event could not be acted on in time anyway.
    Drop,
    /// Let it replace the payload of the last one, which keeps its frame: the newest value of
    /// a lane wins.
    Fold,
    /// Hand it back to the caller, who decides.
    Reject,
}

pub struct FrameQueue<T, const N: usize> {
    items: Box<[(u64, T)]>,
    head: usize,
    len: usize,
    overflow: Overflow,
}

impl<T: Copy + Default, const N: usize> FrameQueue<T, N> {
    pub(crate) fn new(overflow: Overflow) -> Self {
        Self {
            items: vec![(0, T::default()); N].into_boxed_slice(),
            head: 0,
            len: 0,
            overflow,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Queues `item` for `frame`. Only with `Overflow::Reject` and a full queue is the item
    /// given back.
    pub(crate) fn push(&mut self, frame: u64, item: T) -> Option<T> {
        if self.len == N {
            match self.overflow {
                Overflow::Drop => {}
                Overflow::Fold => self.items[(self.head + N - 1) % N].1 = item,
                Overflow::Reject => return Some(item),
            }
            return None;
        }
        self.items[(self.head + self.len) % N] = (frame, item);
        self.len += 1;
        None
    }

    /// The oldest event waiting, not removed.
    pub(crate) fn front(&self) -> Option<(u64, T)> {
        (self.len > 0).then(|| self.items[self.head])
    }

    /// The frame of the oldest event waiting.
    pub(crate) fn next_frame(&self) -> Option<u64> {
        self.front().map(|(frame, _)| frame)
    }

    /// Removes the oldest event.
    pub(crate) fn pop(&mut self) -> Option<(u64, T)> {
        let e = self.front()?;
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(e)
    }

    /// The oldest event if it is due before `end`, removed.
    pub(crate) fn pop_before(&mut self, end: u64) -> Option<(u64, T)> {
        self.next_frame().filter(|&f| f < end)?;
        self.pop()
    }
}
