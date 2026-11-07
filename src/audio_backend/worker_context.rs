//! What a backend hands the engine so helper threads (the thread pool's
//! workers) can join the stream's real-time class, the way Ardour's
//! backends do: the worker calls `join` on its own thread, `leave` when
//! the stream it joined is gone. A new stream carries a newer
//! `generation`, which tells every worker to rejoin.

use crate::platform::rt::RtOutcome;
use crate::rt_priority::{keep_or_raise_current_thread_priority, RtRegistration, RtRole};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// The priority a backend's callback thread settled at, written once after its first
/// callback (JACK) and read by the workers' `join` and the engine's graph cap.
#[derive(Debug, Default)]
pub(crate) struct CallbackPriority {
    value: AtomicU32,
    settled: AtomicBool,
}

/// What a `CallbackPriority` says right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallbackPriorityState {
    /// The callback has not been raised (or refused) yet.
    Pending,
    /// Settled real-time at this priority.
    Known(u32),
    /// Settled, and the callback is not real-time.
    NotRealtime,
}

impl CallbackPriority {
    /// Records the settled priority (0 = not real-time). A change after this costs the
    /// workers one rejoin generation (`AudioEngine::republish_worker_context`), and each
    /// worker that must change class one RealtimeKit action (25 per 20 s per user).
    pub(crate) fn settle(&self, priority: u32) {
        self.value.store(priority, Ordering::Relaxed);
        self.settled.store(true, Ordering::Release);
    }

    pub(crate) fn state(&self) -> CallbackPriorityState {
        if !self.settled.load(Ordering::Acquire) {
            return CallbackPriorityState::Pending;
        }
        match self.value.load(Ordering::Relaxed) {
            0 => CallbackPriorityState::NotRealtime,
            p => CallbackPriorityState::Known(p),
        }
    }

    /// The exact priority to ask, if one is settled and real-time.
    fn exact(&self) -> Option<u32> {
        Some(self.value.load(Ordering::Relaxed)).filter(|&p| p != 0)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum WorkerContextKind {
    /// Ask the OS for real-time scheduling (`platform::rt`). `priority` 0
    /// 0 means the role's own constants (`RtRole::requested_priority`); a
    /// non-zero value is asked exactly, on both tiers. A backend whose
    /// workers must match its callback's priority (JACK) writes it after its
    /// first callback, once the context is already published; a worker real-time
    /// at another priority then asks again on its next join.
    Realtime { priority: Arc<CallbackPriority> },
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

#[cfg(test)]
mod tests;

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

impl WorkerContextKind {
    /// What a backend that does not choose its workers' priority uses.
    pub(crate) fn realtime() -> Self {
        WorkerContextKind::Realtime {
            priority: Arc::new(CallbackPriority::default()),
        }
    }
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
            WorkerContextKind::realtime()
        };
        Self::new(0, kind)
    }

    /// The exact priority to ask, if a backend set one (0 = none).
    fn priority_hint(&self) -> Option<u32> {
        match &self.kind {
            WorkerContextKind::Realtime { priority } => priority.exact(),
            WorkerContextKind::Test => None,
        }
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
        if matches!(self.kind, WorkerContextKind::Test) {
            return self.join_test();
        }
        // Drop the earlier registration first: the registry keeps one entry
        // per thread, and the old guard's drop would remove the new one.
        JOINED.with(|joined| joined.borrow_mut().take());
        let registration =
            keep_or_raise_current_thread_priority(RtRole::AudioWorker, self.priority_hint());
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
            RtOutcome::fifo(1)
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
