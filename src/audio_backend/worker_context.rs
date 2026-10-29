//! What a backend hands the engine so helper threads (the thread pool's
//! workers) can join the stream's real-time class, the way Ardour's
//! backends do: the worker calls `join` on its own thread, `leave` when
//! the stream it joined is gone. A new stream carries a newer
//! `generation`, which tells every worker to rejoin.

use crate::platform::rt::RtOutcome;
use crate::rt_priority::{keep_or_raise_current_thread_priority, RtRegistration, RtRole};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerContextKind {
    /// Ask the OS for real-time scheduling (`platform::rt`).
    LinuxRt,
    /// Tests: real time is a per-thread flag, never a real request.
    Test,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkerContext {
    pub(crate) generation: u64,
    pub(crate) kind: WorkerContextKind,
    /// Test knob: `join` reports a refusal.
    #[cfg(test)]
    fail_join: bool,
    /// Test knob: counts the joins that had to raise the thread, as
    /// `keep_or_raise_current_thread_priority` would ask RealtimeKit.
    #[cfg(test)]
    raise_requests: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
}

/// The generation of the next opened stream; 0 is the pool's initial
/// context, so every stream's is newer.
pub(crate) fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    /// The calling worker's registry entry while it is joined, so `leave`
    /// can undo exactly what `join` recorded.
    static JOINED: RefCell<Option<RtRegistration>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static TEST_JOINED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The generation the calling thread last joined as a `Test` context.
#[cfg(test)]
pub(crate) fn test_joined_generation() -> Option<u64> {
    TEST_JOINED.with(std::cell::Cell::get)
}

impl WorkerContext {
    pub(crate) fn new(generation: u64, kind: WorkerContextKind) -> Self {
        Self {
            generation,
            kind,
            #[cfg(test)]
            fail_join: false,
            #[cfg(test)]
            raise_requests: None,
        }
    }

    /// A test context that counts, in `counter`, the joins that raised a
    /// thread which was not real-time already.
    #[cfg(test)]
    pub(crate) fn counting_test(
        generation: u64,
        counter: std::sync::Arc<std::sync::atomic::AtomicU32>,
    ) -> Self {
        Self {
            raise_requests: Some(counter),
            ..Self::new(generation, WorkerContextKind::Test)
        }
    }

    /// What a pool starts with, before any stream has published one.
    pub(crate) fn platform_default() -> Self {
        let kind = if cfg!(test) {
            WorkerContextKind::Test
        } else {
            WorkerContextKind::LinuxRt
        };
        Self::new(0, kind)
    }

    /// A test context whose `join` always fails.
    #[cfg(test)]
    pub(crate) fn failing_test(generation: u64) -> Self {
        Self {
            fail_join: true,
            ..Self::new(generation, WorkerContextKind::Test)
        }
    }

    /// Requests the real-time class for the calling thread (the
    /// `AudioWorker` request, recorded in the registry until `leave`).
    /// Blocks on D-Bus; never call it inside a graph session.
    pub(crate) fn join(&self) -> RtOutcome {
        let registration = match self.kind {
            WorkerContextKind::LinuxRt => {
                keep_or_raise_current_thread_priority(RtRole::AudioWorker)
            }
            WorkerContextKind::Test => return self.join_test(),
        };
        let outcome = registration.outcome().clone();
        JOINED.with(|joined| *joined.borrow_mut() = Some(registration));
        outcome
    }

    fn join_test(&self) -> RtOutcome {
        #[cfg(test)]
        {
            if self.fail_join {
                crate::platform::rt::set_simulated_realtime(false);
                return RtOutcome::Normal {
                    reason: "test join refused".to_string(),
                };
            }
            if !crate::platform::rt::is_current_thread_realtime() {
                if let Some(counter) = &self.raise_requests {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            }
            crate::platform::rt::set_simulated_realtime(true);
            TEST_JOINED.with(|joined| joined.set(Some(self.generation)));
            RtOutcome::Fifo(1)
        }
        #[cfg(not(test))]
        RtOutcome::Normal {
            reason: "test context outside a test build".to_string(),
        }
    }

    /// Undoes `join` on the calling thread.
    pub(crate) fn leave(&self) {
        JOINED.with(|joined| *joined.borrow_mut() = None);
        #[cfg(test)]
        {
            // Like the real `leave`, the thread keeps its class.
            TEST_JOINED.with(|joined| joined.set(None));
        }
    }
}
