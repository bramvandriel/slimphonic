//! Poison-tolerant `Mutex` access.
//!
//! `audio::render_in_blocks` wraps every audio block in `catch_unwind` so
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

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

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

/// The same poison tolerance for `RwLock` (the per-track buffers the
/// graph hands between tracks). `Err(WouldBlock)` only when another
/// thread holds a conflicting guard.
pub trait RwLockIgnorePoison<T> {
    // The blocking pair is for tests; the product only try-locks.
    #[cfg_attr(not(test), allow(dead_code))]
    fn read_ignore_poison(&self) -> RwLockReadGuard<'_, T>;
    #[cfg_attr(not(test), allow(dead_code))]
    fn write_ignore_poison(&self) -> RwLockWriteGuard<'_, T>;
    fn try_read_ignore_poison(&self) -> Result<RwLockReadGuard<'_, T>, WouldBlock>;
    fn try_write_ignore_poison(&self) -> Result<RwLockWriteGuard<'_, T>, WouldBlock>;
}

impl<T> RwLockIgnorePoison<T> for RwLock<T> {
    fn read_ignore_poison(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_ignore_poison(&self) -> RwLockWriteGuard<'_, T> {
        self.write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn try_read_ignore_poison(&self) -> Result<RwLockReadGuard<'_, T>, WouldBlock> {
        match self.try_read() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => Err(WouldBlock),
        }
    }

    fn try_write_ignore_poison(&self) -> Result<RwLockWriteGuard<'_, T>, WouldBlock> {
        match self.try_write() {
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

    fn poisoned_rwlock() -> Arc<RwLock<u32>> {
        let l = Arc::new(RwLock::new(7));
        let l2 = l.clone();
        let _ = std::thread::spawn(move || {
            let _guard = l2.write().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(l.is_poisoned());
        l
    }

    #[test]
    fn a_poisoned_rwlock_still_reads_and_writes() {
        let l = poisoned_rwlock();
        assert_eq!(*l.read_ignore_poison(), 7);
        *l.write_ignore_poison() = 8;
        assert_eq!(*l.try_read_ignore_poison().unwrap(), 8);
        *l.try_write_ignore_poison().unwrap() = 9;
        assert_eq!(*l.read_ignore_poison(), 9);
    }

    #[test]
    fn try_read_and_try_write_report_contention_not_poison() {
        let l = poisoned_rwlock();
        let reader = l.read_ignore_poison();
        assert!(l.try_read_ignore_poison().is_ok());
        assert_eq!(l.try_write_ignore_poison().err(), Some(WouldBlock));
        drop(reader);
        let writer = l.write_ignore_poison();
        assert_eq!(l.try_read_ignore_poison().err(), Some(WouldBlock));
        drop(writer);
    }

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

/// A mutex the audio thread locks to render: `TrackHandle::instrument`,
/// `EffectChain::slots` and `EffectSlot::processor`. Everything else the
/// GUI hands the audio thread goes through `published::Published`, so
/// these are the only locks two threads share, and the type makes the two
/// allowed uses explicit:
/// - `try_lock_audio`: the audio thread (or a thread standing in for it
///   while nothing renders, inside `as_audio_thread`). Never waits.
/// - `lock_structural`: the GUI, to add, remove or replace what's inside.
///
/// Under `cfg(test)` both are counted per thread (see `test_counters`), so
/// a test can prove a GUI path takes neither.
pub struct AudioMutex<T>(Mutex<T>);

impl<T> AudioMutex<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    /// The audio thread's only access. `Err(WouldBlock)` means the GUI is
    /// mid-swap: skip this block's use, never wait.
    pub fn try_lock_audio(&self) -> Result<MutexGuard<'_, T>, WouldBlock> {
        #[cfg(test)]
        test_counters::note_audio_access();
        self.0.try_lock_ignore_poison()
    }

    /// The GUI's only access, for add/remove/replace. Hold it only for a
    /// pointer swap: never call plugin code or do I/O while holding this,
    /// since the audio thread loses the block for as long as it's held.
    /// Drop whatever was swapped out after the guard.
    pub fn lock_structural(&self) -> StructuralGuard<'_, T> {
        #[cfg(test)]
        test_counters::note_structural_lock();
        StructuralGuard(self.0.lock_ignore_poison())
    }

    /// Tests only: holds the lock the way a busy audio thread would,
    /// uncounted.
    #[cfg(test)]
    pub fn lock_for_test(&self) -> MutexGuard<'_, T> {
        self.0.lock_ignore_poison()
    }
}

/// `AudioMutex::lock_structural`'s guard. Under `cfg(test)` it marks the
/// thread as holding a structural lock, which the CLAP host callbacks
/// check (plugin code must never run under one).
pub struct StructuralGuard<'a, T>(MutexGuard<'a, T>);

impl<T> std::ops::Deref for StructuralGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::DerefMut for StructuralGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

#[cfg(test)]
impl<T> Drop for StructuralGuard<'_, T> {
    fn drop(&mut self) {
        test_counters::STRUCTURAL_HELD.with(|held| held.set(held.get() - 1));
    }
}

/// Runs `f` as the audio thread: the real callback, or a thread standing
/// in for it while nothing renders (`run_as_audio_role`, an offline param
/// delivery, a test harness render). Only affects the `cfg(test)` counters.
pub fn as_audio_thread<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(test)]
    let _scope = test_counters::AudioScope::enter();
    let _depth = AudioDepth::enter();
    f()
}

thread_local! {
    static AUDIO_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Restores the depth on exit, a panic included.
struct AudioDepth;
impl AudioDepth {
    fn enter() -> Self {
        AUDIO_DEPTH.with(|d| d.set(d.get() + 1));
        AudioDepth
    }
}
impl Drop for AudioDepth {
    fn drop(&mut self) {
        AUDIO_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Whether this thread is inside `as_audio_thread`: what `clap.thread-check`'s
/// `is_audio_thread` answers.
pub fn is_audio_thread() -> bool {
    AUDIO_DEPTH.with(|d| d.get()) > 0
}

/// Per-thread counts of `AudioMutex` use, for the lock-discipline tests.
#[cfg(test)]
pub mod test_counters {
    use std::cell::Cell;

    thread_local! {
        static IN_AUDIO_SCOPE: Cell<u32> = const { Cell::new(0) };
        /// `try_lock_audio` calls outside `as_audio_thread`.
        static AUDIO_ACCESS_OUTSIDE_SCOPE: Cell<usize> = const { Cell::new(0) };
        /// `lock_structural` calls.
        static STRUCTURAL_LOCKS: Cell<usize> = const { Cell::new(0) };
        /// Structural guards alive on this thread.
        pub(super) static STRUCTURAL_HELD: Cell<u32> = const { Cell::new(0) };
        /// Plugin code (a host callback, or a plugin being destroyed) that
        /// ran while this thread held a structural lock.
        static PLUGIN_CODE_UNDER_STRUCTURAL: Cell<usize> = const { Cell::new(0) };
    }

    /// Called from the CLAP host's callbacks and `ClapPluginCore::drop`.
    pub fn note_plugin_code() {
        if structural_held() {
            PLUGIN_CODE_UNDER_STRUCTURAL.with(|c| c.set(c.get() + 1));
        }
    }

    /// How many times plugin code ran under a structural lock on this
    /// thread so far.
    pub fn plugin_code_under_structural() -> usize {
        PLUGIN_CODE_UNDER_STRUCTURAL.with(|c| c.get())
    }

    pub(super) struct AudioScope;
    impl AudioScope {
        pub(super) fn enter() -> Self {
            IN_AUDIO_SCOPE.with(|s| s.set(s.get() + 1));
            AudioScope
        }
    }
    impl Drop for AudioScope {
        fn drop(&mut self) {
            IN_AUDIO_SCOPE.with(|s| s.set(s.get() - 1));
        }
    }

    pub(super) fn note_audio_access() {
        if IN_AUDIO_SCOPE.with(|s| s.get()) == 0 {
            AUDIO_ACCESS_OUTSIDE_SCOPE.with(|c| c.set(c.get() + 1));
        }
    }

    pub(super) fn note_structural_lock() {
        STRUCTURAL_LOCKS.with(|c| c.set(c.get() + 1));
        STRUCTURAL_HELD.with(|held| held.set(held.get() + 1));
    }

    /// `(try_lock_audio outside the audio scope, lock_structural)` on this
    /// thread so far.
    pub fn snapshot() -> (usize, usize) {
        (
            AUDIO_ACCESS_OUTSIDE_SCOPE.with(|c| c.get()),
            STRUCTURAL_LOCKS.with(|c| c.get()),
        )
    }

    /// Whether this thread holds a structural lock right now.
    pub fn structural_held() -> bool {
        STRUCTURAL_HELD.with(|held| held.get()) > 0
    }
}
