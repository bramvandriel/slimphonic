//! A counting global allocator for tests, so a test can prove a hot path
//! neither allocates nor frees. Wraps `System` and just counts, per
//! thread: `cargo test` runs tests concurrently, so a global counter
//! would see every other test's allocations.
//!
//! Test-only by convention: each user takes it as a dev-dependency and
//! installs it in two lines,
//!
//! ```ignore
//! #[cfg(test)]
//! #[global_allocator]
//! static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;
//! ```
//!
//! Read a counter once before a measurement window (forcing its lazy
//! init outside it) and once after.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
    static REALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn bump(counter: &'static std::thread::LocalKey<Cell<usize>>) {
    counter.with(|c| c.set(c.get() + 1));
}

/// This thread's allocations, a `realloc` included (it may allocate).
pub fn thread_alloc_count() -> usize {
    ALLOCS.with(|c| c.get()) + thread_realloc_count()
}

/// This thread's frees, a `realloc` included (it may free the old block).
pub fn thread_free_count() -> usize {
    FREES.with(|c| c.get()) + thread_realloc_count()
}

/// This thread's `realloc` calls alone.
pub fn thread_realloc_count() -> usize {
    REALLOCS.with(|c| c.get())
}

/// The allocator to install as `#[global_allocator]`.
pub struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump(&ALLOCS);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        bump(&FREES);
        System.dealloc(ptr, layout);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump(&REALLOCS);
        System.realloc(ptr, layout, new_size)
    }
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> (usize, usize, usize) {
        (
            thread_alloc_count(),
            thread_free_count(),
            thread_realloc_count(),
        )
    }

    #[test]
    fn counts_allocations_frees_and_reallocs_on_this_thread() {
        let before = counts();
        let mut v: Vec<u8> = Vec::with_capacity(4);
        let after_alloc = counts();
        assert_eq!(after_alloc.0, before.0 + 1);
        assert_eq!(after_alloc.1, before.1);
        v.reserve_exact(4096);
        let after_realloc = counts();
        assert_eq!(after_realloc.2, before.2 + 1);
        assert_eq!(
            after_realloc.0,
            before.0 + 2,
            "a realloc counts as an allocation"
        );
        assert_eq!(after_realloc.1, before.1 + 1, "and as a free");
        drop(v);
        assert_eq!(counts().1, before.1 + 2);
    }

    #[test]
    fn other_threads_are_not_counted() {
        let before = counts();
        std::thread::spawn(|| {
            for _ in 0..1000 {
                drop(vec![0u8; 64]);
            }
        })
        .join()
        .unwrap();
        let after = counts();
        // Spawning and joining allocate a little on this thread; the
        // child's thousand vectors must not show up here.
        assert!(after.0 - before.0 < 100, "{before:?} -> {after:?}");
        assert!(after.1 - before.1 < 100, "{before:?} -> {after:?}");
    }

    #[test]
    fn no_activity_counts_nothing() {
        let before = counts();
        let x = 1 + 1;
        assert_eq!(x, 2);
        assert_eq!(counts(), before);
    }
}
