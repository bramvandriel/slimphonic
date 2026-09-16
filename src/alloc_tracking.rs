//! A `#[cfg(test)]`-only counting global allocator -- exists purely so
//! `effects::sidechain_tests` can *prove*, not just assert by
//! inspection, that `EffectChain::process`'s own sidechain resolution
//! no longer allocates a fresh `Vec` per call once its scratch buffer
//! has already grown to the right size. Never compiled into a real
//! build: this whole module is declared `#[cfg(test)]` at the `mod`
//! site in `main.rs`. Wraps `System` (the same allocator every non-test
//! build already uses) rather than replacing its behavior -- just
//! counts calls.
//!
//! **Thread-local, not a single shared atomic** -- `cargo test` runs
//! tests concurrently by default, so a plain global counter picks up
//! every *other* test's own allocations happening on other threads at
//! the same time, not just the one test actually measuring itself.
//! A thread-local counter only ever sees allocations from the thread
//! that's actually running the test that reads it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// This thread's own allocation count so far — call once before a
/// measurement window (forcing this thread-local's own lazy
/// initialization to happen *before* the window starts, not
/// counted as part of it) and once after, and compare the two.
pub(crate) fn thread_alloc_count() -> usize {
    THREAD_ALLOC_COUNT.with(|c| c.get())
}

pub(crate) struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.realloc(ptr, layout, new_size)
    }
}
