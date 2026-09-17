//! Poison-tolerant `Mutex` access.
//!
//! `audio::build_stream` wraps every audio callback in `catch_unwind` so
//! one panicking block doesn't kill the stream. A panic that unwinds
//! through a live `MutexGuard` poisons that mutex, and from then on a
//! plain `try_lock()` returns `Err(Poisoned)` forever — indistinguishable
//! from "busy", so the callback would silently skip the poisoned state
//! (the whole track list, in the worst case) on every later block, and
//! the next GUI-side `.lock().unwrap()` would abort the app. Poisoning
//! protects against *inconsistent* data, but every mutex in this
//! codebase guards data whose every intermediate state is valid audio
//! state, so recovering the guard is always the right call.
//!
//! Every lock site in `src/` goes through this trait instead of
//! `.lock().unwrap()`/`.try_lock()` directly.

use std::sync::{Mutex, MutexGuard, TryLockError};

/// Returned by [`LockIgnorePoison::try_lock_ignore_poison`] when the
/// lock is held by another thread — the only remaining failure mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WouldBlock;

pub trait LockIgnorePoison<T> {
    /// Blocking lock; a poisoned mutex yields its guard as if it were
    /// healthy.
    fn lock_ignore_poison(&self) -> MutexGuard<'_, T>;
    /// Non-blocking lock; `Err(WouldBlock)` only when another thread
    /// holds it, never because of poisoning.
    fn try_lock_ignore_poison(&self) -> Result<MutexGuard<'_, T>, WouldBlock>;
}

impl<T> LockIgnorePoison<T> for Mutex<T> {
    fn lock_ignore_poison(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn try_lock_ignore_poison(&self) -> Result<MutexGuard<'_, T>, WouldBlock> {
        match self.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => Err(WouldBlock),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn poisoned_mutex() -> Arc<Mutex<u32>> {
        let m = Arc::new(Mutex::new(7));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _guard = m2.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(m.is_poisoned());
        m
    }

    #[test]
    fn blocking_lock_recovers_a_poisoned_mutex() {
        let m = poisoned_mutex();
        assert_eq!(*m.lock_ignore_poison(), 7);
    }

    #[test]
    fn try_lock_recovers_a_poisoned_mutex_but_still_reports_contention() {
        let m = poisoned_mutex();
        assert_eq!(*m.try_lock_ignore_poison().unwrap(), 7);
        let held = m.lock_ignore_poison();
        assert_eq!(m.try_lock_ignore_poison().err(), Some(WouldBlock));
        drop(held);
    }
}
