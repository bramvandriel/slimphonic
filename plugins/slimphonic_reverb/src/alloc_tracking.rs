//! A `#[cfg(test)]`-only counting global allocator, so a test can prove
//! the processing thread neither allocates nor frees. Copied from the
//! main app's own `src/alloc_tracking.rs` rather than shared -- this is a
//! separate Cargo workspace (every bundled plugin is), so there's nothing
//! to import it from. Wraps `System` and just counts. Thread-local, not a
//! global atomic: `cargo test` runs tests concurrently, so a global
//! counter would see every other test's allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static THREAD_FREE_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// This thread's allocation count; call once before a measurement window
/// (forcing the lazy init outside it) and once after.
pub(crate) fn thread_alloc_count() -> usize {
    THREAD_ALLOC_COUNT.with(|c| c.get())
}

/// This thread's deallocation count, like `thread_alloc_count`.
pub(crate) fn thread_free_count() -> usize {
    THREAD_FREE_COUNT.with(|c| c.get())
}

pub(crate) struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        THREAD_FREE_COUNT.with(|c| c.set(c.get() + 1));
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        THREAD_FREE_COUNT.with(|c| c.set(c.get() + 1));
        System.realloc(ptr, layout, new_size)
    }
}
