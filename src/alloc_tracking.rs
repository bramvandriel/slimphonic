//! A `#[cfg(test)]`-only counting global allocator, so
//! tests can prove a hot path doesn't allocate or free.
//! Wraps `System` and just counts. Thread-local, not a global atomic:
//! `cargo test` runs tests concurrently, so a global counter would see
//! every other test's allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static THREAD_DEALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// This thread's allocation count; call once before a measurement window
/// (forcing the lazy init outside it) and once after.
pub(crate) fn thread_alloc_count() -> usize {
    THREAD_ALLOC_COUNT.with(|c| c.get())
}

/// This thread's deallocation count (a `realloc` counts as an allocation
/// only); use like `thread_alloc_count`.
pub(crate) fn thread_dealloc_count() -> usize {
    THREAD_DEALLOC_COUNT.with(|c| c.get())
}

pub(crate) struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        THREAD_DEALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
        System.realloc(ptr, layout, new_size)
    }
}
