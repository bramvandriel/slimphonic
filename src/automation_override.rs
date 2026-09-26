//! The automation-override epoch: when the user takes a parameter over
//! (a knob, a plugin's own GUI, a hardware controller), automation leaves
//! it alone for the rest of that pass through the song.
//!
//! One counter, advanced only by the audio callback at a loop wrap, at a
//! Stop reset and when playback starts. A parameter is overridden while
//! its latch (the epoch stored when the user touched it) equals the
//! current epoch, so every override ends at once in O(1), without the
//! audio thread visiting a single control.
//!
//! Process-global rather than an `Arc` on `AudioEngine`: an
//! `EffectControl` is built in dozens of places (every plugin host, every
//! bundled panel's tests) long before it is attached to a track, and the
//! widgets that latch it only ever hold the control. There is exactly one
//! engine per process. Tests get their own counter per thread, so parallel
//! `MixHarness` runs (which render and latch on the test's own thread)
//! never advance each other's epoch.
//!
//! Relaxed ordering throughout: the audio thread is the only writer, and a
//! latch that reads the epoch a moment stale can only land exactly at a
//! reset boundary, where it is indistinguishable from the user letting go
//! a moment earlier.

use std::sync::atomic::{AtomicU64, Ordering};

/// A latch value that never matches the current epoch.
pub const NOT_OVERRIDDEN: u64 = u64::MAX;

#[cfg(not(test))]
static EPOCH: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static EPOCH: AtomicU64 = const { AtomicU64::new(0) };
}

fn with_epoch<R>(f: impl FnOnce(&AtomicU64) -> R) -> R {
    #[cfg(not(test))]
    return f(&EPOCH);
    #[cfg(test)]
    return EPOCH.with(f);
}

/// The current pass's epoch, for a latch or a comparison.
pub fn current() -> u64 {
    with_epoch(|e| e.load(Ordering::Relaxed))
}

/// Audio thread only: ends every override (a loop wrap, a Stop reset, a
/// fresh Play).
pub fn advance() {
    with_epoch(|e| e.fetch_add(1, Ordering::Relaxed));
}

/// Whether `latch` holds the current pass.
pub fn is_current(latch: u64) -> bool {
    latch == current()
}
