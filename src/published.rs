//! `Published<T>`: a value the GUI builds and the audio thread reads every
//! block, handed over through an `rt_handoff::Mailbox`, so neither thread
//! ever holds a lock the other one needs.
//!
//! - The GUI side keeps `shadow`, the last value it published: for its own
//!   reads, for skipping a republish of an unchanged value, and for
//!   editing in place (`edit`). The audio thread never touches it.
//! - The audio thread keeps `current`, the value in use. Its `Mutex` only
//!   makes the type `Sync`: only the thread rendering (the audio callback,
//!   or a test standing in for it) ever locks it, so its `try_lock` never
//!   misses.
//! - `refresh`, once per block before any read, installs a pending value
//!   and retires the one it replaced; the retired value is dropped on the
//!   GUI thread by `collect_retired`, so the audio thread neither
//!   allocates nor frees.

use crate::lock::LockIgnorePoison;
use rt_handoff::Mailbox;
use std::sync::{Mutex, MutexGuard};

pub struct Published<T> {
    mailbox: Mailbox<T>,
    /// Audio thread only: the value in use.
    current: Mutex<Box<T>>,
    /// GUI only: the value last published.
    shadow: Mutex<T>,
    /// How many values were published, for tests that an edit reaches the
    /// audio thread in one piece.
    #[cfg(test)]
    offers: std::sync::atomic::AtomicUsize,
}

impl<T: Clone + Send> Published<T> {
    pub fn new(initial: T) -> Self {
        Self {
            mailbox: Mailbox::new(),
            current: Mutex::new(Box::new(initial.clone())),
            shadow: Mutex::new(initial),
            #[cfg(test)]
            offers: Default::default(),
        }
    }

    /// How many values were published so far.
    #[cfg(test)]
    pub fn offer_count(&self) -> usize {
        self.offers.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// GUI: publishes `fresh` unless `same(last published, fresh)`. The
    /// GUI rebuilds some of these every frame; an unchanged one costs a
    /// comparison and nothing else.
    pub fn publish_if_changed(&self, fresh: T, same: impl Fn(&T, &T) -> bool) {
        let mut shadow = self.shadow.lock_ignore_poison();
        if same(&shadow, &fresh) {
            return;
        }
        self.offer(&mut shadow, fresh);
    }

    /// GUI: publishes `fresh`.
    pub fn publish(&self, fresh: T) {
        let mut shadow = self.shadow.lock_ignore_poison();
        self.offer(&mut shadow, fresh);
    }

    /// GUI: edits the last published value in place and publishes the
    /// result. Returns what `f` returned.
    pub fn edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut shadow = self.shadow.lock_ignore_poison();
        let result = f(&mut shadow);
        let fresh = shadow.clone();
        self.offer(&mut shadow, fresh);
        result
    }

    /// GUI: a view of the value last published (not necessarily in use by
    /// the audio thread yet).
    pub fn with_published<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.shadow.lock_ignore_poison())
    }

    /// Collects the previous retiree first, so `take` isn't refused
    /// because of one the GUI hasn't picked up yet; then stores and offers.
    /// Whatever this replaces (an older, never-taken offer, the old shadow)
    /// is dropped here, on the GUI thread.
    fn offer(&self, shadow: &mut T, fresh: T) {
        #[cfg(test)]
        self.offers
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.mailbox.collect_retired();
        *shadow = fresh.clone();
        self.mailbox.offer(Box::new(fresh));
    }

    /// GUI, once per frame: drops a value the audio thread replaced.
    pub fn collect_retired(&self) {
        self.mailbox.collect_retired();
    }

    /// Audio thread, once per block before any read: installs a pending
    /// value, if any, and retires the one it replaced. Returns whether it
    /// installed one. Allocates and frees nothing.
    pub fn refresh(&self) -> bool {
        let Ok(mut current) = self.current.try_lock_ignore_poison() else {
            return false;
        };
        let Some(fresh) = self.mailbox.take() else {
            return false;
        };
        let old = std::mem::replace(&mut *current, fresh);
        self.mailbox.retire(old);
        true
    }

    /// Audio thread: the value in use. `None` only if another reader on
    /// the rendering thread holds it (never across threads).
    pub fn current(&self) -> Option<MutexGuard<'_, Box<T>>> {
        self.current.try_lock_ignore_poison().ok()
    }

    /// Whether a panic while reading `current` poisoned it (which
    /// `current` then ignores).
    #[cfg(test)]
    pub fn current_is_poisoned(&self) -> bool {
        self.current.is_poisoned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_value_reaches_the_reader_after_refresh() {
        let p = Published::new(vec![1]);
        p.publish(vec![2]);
        assert_eq!(**p.current().unwrap(), vec![1], "not before refresh");
        assert!(p.refresh());
        assert_eq!(**p.current().unwrap(), vec![2]);
        assert!(!p.refresh(), "nothing pending");
    }

    #[test]
    fn an_unchanged_value_is_not_republished() {
        let p = Published::new(vec![1]);
        p.publish_if_changed(vec![1], |a, b| a == b);
        assert!(!p.refresh());
        p.publish_if_changed(vec![3], |a, b| a == b);
        assert!(p.refresh());
        assert_eq!(**p.current().unwrap(), vec![3]);
    }

    /// Two publishes in a row with no GUI frame between them: the second
    /// collects the first one's retiree itself, so it isn't held back.
    #[test]
    fn back_to_back_publishes_each_land_without_a_collect_in_between() {
        let p = Published::new(0u32);
        for n in 1..=5 {
            p.publish(n);
            assert!(p.refresh(), "publish {n} lands");
            assert_eq!(**p.current().unwrap(), n);
        }
    }

    #[test]
    fn edit_changes_the_published_copy_and_publishes_it() {
        let p = Published::new(vec![1, 2]);
        let len = p.edit(|v| {
            v.push(3);
            v.len()
        });
        assert_eq!(len, 3);
        assert_eq!(p.with_published(|v| v.clone()), vec![1, 2, 3]);
        assert!(p.refresh());
        assert_eq!(**p.current().unwrap(), vec![1, 2, 3]);
    }
}
