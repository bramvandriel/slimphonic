//! The one id source: every track, library clip, clip instance and effect slot takes its id
//! from `new_id`. An id is random, below 2^53 (`app_project_io::MAX_SAVED_ID`: exact in an
//! `f64`, `+ 1` never wraps) and never 0, so two machines adding to one project do not
//! collide, and an id once made is never renumbered. Tests get a per-thread counter from 0
//! instead, so a test reads its ids; `use_random_ids_on_this_thread` switches one to the real
//! source.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
thread_local! {
    /// The next test id; `None`: use the production source on this thread.
    static TEST_NEXT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(Some(0)) };
}

#[cfg(test)]
pub(crate) fn use_random_ids_on_this_thread() {
    TEST_NEXT.with(|n| n.set(None));
}

/// How many ids this thread's test source has handed out.
#[cfg(test)]
pub(crate) fn test_ids_made() -> u64 {
    TEST_NEXT.with(|n| n.get().expect("the test source counts"))
}

/// A new id: random in production, a plain count in tests.
pub(crate) fn new_id() -> u64 {
    #[cfg(test)]
    if let Some(next) = TEST_NEXT.with(|n| n.get()) {
        TEST_NEXT.with(|n| n.set(Some(next + 1)));
        return next;
    }
    random_id()
}

/// A new song's id (`project::pieces::Song::project_id`). Random in tests too: a test's
/// first track still gets id 0.
pub(crate) fn new_project_id() -> u64 {
    random_id()
}

pub(crate) fn random_id() -> u64 {
    static STATE: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    let mut hasher = STATE.build_hasher();
    hasher.write_u64(DRAWS.fetch_add(1, Ordering::Relaxed));
    (hasher.finish() & ((1 << 53) - 1)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_test_source_counts_from_zero() {
        assert_eq!((new_id(), new_id(), new_id()), (0, 1, 2));
    }

    #[test]
    fn random_ids_are_below_two_to_the_53rd_never_zero_and_do_not_repeat() {
        use_random_ids_on_this_thread();
        let mut made = HashSet::new();
        for _ in 0..5000 {
            let id = new_id();
            assert!(id != 0 && id < 1 << 53, "{id}");
            assert!(made.insert(id), "{id} handed out twice");
        }
    }
}
