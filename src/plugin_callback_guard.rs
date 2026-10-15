//! The guard every format-neutral host callback goes through: "is this
//! the main thread?" with a once-only, non-allocating warning when it is
//! not, plus the `ffi_guard` panic catch. The caller keeps the policy
//! (CLAP refuses a wrong-thread `[main-thread]` call, another callback
//! may accept it): the gate only answers and reports.

use crate::plugin_log::{LogName, LogQueue};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;

/// Up to `N` distinct keys, remembered as nonzero 64-bit hashes in a fixed
/// table of atomics, so recording one neither allocates nor locks (the
/// caller may be the audio thread). A full table reports nothing further;
/// a hash collision only costs a line.
pub(crate) struct OnceSet<const N: usize> {
    seen: [AtomicU64; N],
}

impl<const N: usize> OnceSet<N> {
    pub(crate) fn new() -> Self {
        Self {
            seen: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Records `key`; `true` the first time it is seen (and the table had
    /// room).
    pub(crate) fn first(&self, key: &[u8]) -> bool {
        let hash = key_hash(key);
        for slot in &self.seen {
            match slot.compare_exchange(0, hash, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(existing) if existing == hash => return false,
                Err(_) => {}
            }
        }
        false
    }
}

/// FNV-1a, never 0 (an empty slot).
fn key_hash(key: &[u8]) -> u64 {
    let hash = key.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    hash.max(1)
}

/// How many distinct callbacks one plugin instance is warned about.
pub(crate) const WARN_SLOTS: usize = 64;

/// A plugin instance's off-thread warnings already given, one per callback.
pub(crate) type WarnedCallbacks = OnceSet<WARN_SLOTS>;

/// A borrowed view of one plugin instance's main-thread rule: the thread
/// it was built on, where to report, under which name, and what was
/// already reported.
pub(crate) struct ThreadGate<'a> {
    pub(crate) main: ThreadId,
    pub(crate) log: &'a LogQueue,
    pub(crate) name: &'a LogName,
    pub(crate) warned: &'a WarnedCallbacks,
}

impl ThreadGate<'_> {
    /// `true` on the main thread. Elsewhere `false`, and the first time
    /// per `what` a static warning is queued from a stack buffer (that
    /// thread may be the audio thread, so nothing allocates).
    pub(crate) fn check(&self, what: &'static str) -> bool {
        if std::thread::current().id() == self.main {
            return true;
        }
        if self.warned.first(what.as_bytes()) {
            self.log.warn_off_main_thread(self.name, what);
        }
        false
    }
}

/// A host object's main-thread rule, owned: the thread it was built on,
/// where its warnings go, under which name, and what was already
/// reported. Fixed at construction, so a callback may read it while the
/// main thread holds the rest of the object.
pub(crate) struct CallbackGuard {
    pub(crate) main: ThreadId,
    pub(crate) log: &'static LogQueue,
    pub(crate) name: LogName,
    pub(crate) warned: WarnedCallbacks,
}

impl CallbackGuard {
    /// Built on the calling thread, which becomes the main thread;
    /// warnings go to `plugin_log::GLOBAL_LOG` under `name`.
    pub(crate) fn new(name: &str) -> Self {
        Self {
            main: std::thread::current().id(),
            log: &crate::plugin_log::GLOBAL_LOG,
            name: LogName::new(name),
            warned: WarnedCallbacks::new(),
        }
    }

    pub(crate) fn gate(&self) -> ThreadGate<'_> {
        ThreadGate {
            main: self.main,
            log: self.log,
            name: &self.name,
            warned: &self.warned,
        }
    }

    /// Queues `msg` at `severity` (a `CLAP_LOG_*`) the first time `key` is
    /// seen (any thread; nothing allocates).
    pub(crate) fn log_once(&self, severity: i32, key: &[u8], msg: &[u8]) {
        if self.warned.first(key) {
            self.log.push(severity, &self.name, msg);
        }
    }
}

/// What a guarded callback does when it arrives off the main thread.
pub(crate) enum OffMainThread<R> {
    /// Runs it anyway (the state it touches is all atomic).
    Accept,
    /// Answers this instead of running it.
    Refuse(R),
}

/// Runs `f` under `clap_abi::ffi_guard` (a panic would abort the process
/// at the `extern "C"` boundary), warning the first time per `what` that
/// it comes from another thread; `off_main` says whether such a call
/// still runs. `panicked` if `f` panics.
pub(crate) fn guarded<R>(
    gate: &ThreadGate,
    what: &'static str,
    off_main: OffMainThread<R>,
    panicked: R,
    f: impl FnOnce() -> R,
) -> R {
    clap_abi::ffi_guard(panicked, || match (gate.check(what), off_main) {
        (true, _) | (false, OffMainThread::Accept) => f(),
        (false, OffMainThread::Refuse(refused)) => refused,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_gate<R>(f: impl FnOnce(&ThreadGate, &'static LogQueue) -> R) -> R {
        let queue: &'static LogQueue = Box::leak(Box::new(LogQueue::new()));
        let name = LogName::new("Gate Test");
        let warned = WarnedCallbacks::new();
        let gate = ThreadGate {
            main: std::thread::current().id(),
            log: queue,
            name: &name,
            warned: &warned,
        };
        f(&gate, queue)
    }

    fn drain(queue: &LogQueue) -> usize {
        std::iter::from_fn(|| queue.pop()).count()
    }

    #[test]
    fn once_set_reports_each_key_once_and_stops_when_full() {
        let set = OnceSet::<2>::new();
        assert!(set.first(b"a"));
        assert!(!set.first(b"a"));
        assert!(set.first(b"b"));
        assert!(!set.first(b"c"), "a full table says nothing more");
    }

    #[test]
    fn the_main_thread_passes_through_without_a_warning() {
        with_gate(|gate, queue| {
            assert_eq!(guarded(gate, "cb", OffMainThread::Refuse(-1), -2, || 7), 7);
            assert_eq!(drain(queue), 0);
        });
    }

    #[test]
    fn another_thread_is_refused_with_one_warning_per_callback_and_no_allocation() {
        with_gate(|gate, queue| {
            let (allocs, refused) = std::thread::scope(|s| {
                s.spawn(|| {
                    let before = alloc_counter::thread_alloc_count();
                    let a = guarded(gate, "cb_a", OffMainThread::Refuse(-1), -2, || 7);
                    let b = guarded(gate, "cb_a", OffMainThread::Refuse(-1), -2, || 7);
                    let c = guarded(gate, "cb_b", OffMainThread::Refuse(-1), -2, || 7);
                    (alloc_counter::thread_alloc_count() - before, [a, b, c])
                })
                .join()
                .unwrap()
            });
            assert_eq!(refused, [-1; 3]);
            assert_eq!(allocs, 0);
            assert_eq!(drain(queue), 2, "cb_a once, cb_b once");
        });
    }

    #[test]
    fn an_accepting_callback_runs_on_another_thread_with_one_warning() {
        with_gate(|gate, queue| {
            let ran = std::thread::scope(|s| {
                s.spawn(|| [0, 1].map(|_| guarded(gate, "cb", OffMainThread::Accept, -2, || 7)))
                    .join()
                    .unwrap()
            });
            assert_eq!(ran, [7, 7]);
            assert_eq!(drain(queue), 1);
        });
    }

    #[test]
    fn a_panic_is_caught_and_reported_as_the_panicked_value() {
        with_gate(|gate, _| {
            let r = guarded(gate, "cb", OffMainThread::Refuse(-1), -2, || -> i32 {
                panic!("inside a plugin")
            });
            assert_eq!(r, -2);
        });
    }
}
