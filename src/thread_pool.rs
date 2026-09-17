//! A small, fixed-size worker thread pool — the host side of `clap.
//! thread-pool`. A plugin implementing it can call `host.thread_pool.
//! request_exec(num_tasks)` from inside its own `process()` to fan
//! heavy per-block work (typically per-voice synthesis) across threads
//! instead of running it serially on the audio thread alone; this pool
//! is what actually executes it — see `clap_host.rs`'s own `host_
//! thread_pool_request_exec`.
//!
//! Deliberately hand-rolled (no `rayon`/`threadpool` crate — this
//! project's own minimal-dependency convention) but genuinely
//! persistent: workers are spawned once, lazily, on first use, and
//! parked on a `Condvar` between jobs rather than spawned fresh per
//! call — spawning an OS thread from inside a real-time audio callback
//! is itself not real-time-safe, and `request_exec` is only ever
//! reachable from inside a hosted plugin's own `process()` call, i.e.
//! from the audio thread.
//!
//! One pool, shared by every hosted plugin instance, sized once from
//! `std::thread::available_parallelism()`. Safe as a *shared* pool
//! specifically because this host only ever has one plugin's own
//! `process()` in flight at a time — `audio::mix_callback`'s own
//! per-track loop calls each track's instrument/effects strictly in
//! sequence, never concurrently — so `execute` itself is never actually
//! called from two threads at once in practice, even though its own
//! locking would serialize that correctly (one job live at a time) if
//! it ever were.

use crate::lock::LockIgnorePoison;
use clap_abi::ClapPlugin;
use std::sync::{Arc, Condvar, Mutex};

struct State {
    exec: Option<unsafe extern "C" fn(*const ClapPlugin, u32)>,
    plugin_ptr: usize,
    num_tasks: u32,
    next_index: u32,
    remaining: u32,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
}

pub struct ThreadPool {
    shared: Arc<Shared>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl ThreadPool {
    /// `available_parallelism() - 1` workers (the calling/audio thread
    /// itself is the `- 1`: it always pitches in as an extra worker in
    /// `execute` rather than sitting idle, so it doesn't need its own
    /// dedicated worker thread too) — at least 1 regardless, so a
    /// single-core box still gets a genuinely working (if not actually
    /// parallel) pool rather than none at all.
    pub fn new() -> Self {
        let worker_count = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1);
        let shared = Arc::new(Shared { state: Mutex::new(State { exec: None, plugin_ptr: 0, num_tasks: 0, next_index: 0, remaining: 0, shutdown: false }), cv: Condvar::new() });
        let workers = (0..worker_count)
            .map(|i| {
                let shared = shared.clone();
                std::thread::Builder::new()
                    .name(format!("clap-thread-pool-{i}"))
                    .spawn(move || {
                        // The real-time audio thread can block on this
                        // worker (`ThreadPool::execute`'s `cv.wait_
                        // while`), so a plain `SCHED_OTHER` worker is a
                        // priority-inversion hazard: under contention the
                        // scheduler is free to starve it while the
                        // real-time thread sits waiting. Raise it to the
                        // same priority class the audio callback thread
                        // itself uses, via the same mechanism — see
                        // `raise_thread_priority_sync`'s own doc comment
                        // for why doing this synchronously here (rather
                        // than off-thread and async, the way the audio
                        // callback thread's own escalation has to be) is
                        // fine for a worker: it has no deadline until its
                        // first task arrives.
                        crate::audio::raise_thread_priority_sync(crate::audio::current_thread_id(), "clap.thread-pool worker");
                        crate::audio::enable_flush_denormals();
                        worker_loop(&shared)
                    })
                    .expect("failed to spawn a clap.thread-pool worker thread")
            })
            .collect();
        Self { shared, workers }
    }

    /// Runs `exec(plugin_ptr, i)` for every `i in 0..num_tasks`, spread
    /// across this pool's own worker threads plus the calling thread
    /// itself, and blocks until every one has completed — the exact
    /// contract `clap_host_thread_pool::request_exec` promises a
    /// calling plugin. `plugin_ptr`/`exec` cross into worker threads as
    /// a plain integer and function pointer; safe here specifically
    /// because `clap.thread-pool`'s own contract requires the plugin to
    /// make `exec` itself safe to call from any thread, for any
    /// `task_index`, for the duration of this one call.
    pub fn execute(&self, plugin_ptr: *const ClapPlugin, exec: unsafe extern "C" fn(*const ClapPlugin, u32), num_tasks: u32) {
        if num_tasks == 0 {
            return;
        }
        {
            let mut state = self.shared.state.lock_ignore_poison();
            state.exec = Some(exec);
            state.plugin_ptr = plugin_ptr as usize;
            state.num_tasks = num_tasks;
            state.next_index = 0;
            state.remaining = num_tasks;
        }
        self.shared.cv.notify_all();

        // The calling (audio) thread pitches in as an extra worker
        // rather than blocking idle the whole time.
        run_available_tasks(&self.shared);

        let state = self.shared.state.lock_ignore_poison();
        let _state = self.shared.cv.wait_while(state, |s| s.remaining > 0).unwrap();
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock_ignore_poison();
            state.shutdown = true;
        }
        self.shared.cv.notify_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

/// Claims and runs whatever tasks are still unclaimed in the current
/// job, one at a time, until none remain — shared by both the worker
/// threads' own loop and `execute`'s own "help out while waiting" pass,
/// so there's exactly one place that implements the claim-run-report
/// sequence.
fn run_available_tasks(shared: &Shared) {
    loop {
        let claimed = {
            let mut state = shared.state.lock_ignore_poison();
            if state.next_index < state.num_tasks {
                let i = state.next_index;
                state.next_index += 1;
                Some((state.plugin_ptr, state.exec, i))
            } else {
                None
            }
        };
        let Some((plugin_ptr, exec, i)) = claimed else { break };
        if let Some(exec) = exec {
            unsafe { exec(plugin_ptr as *const ClapPlugin, i) };
        }
        let mut state = shared.state.lock_ignore_poison();
        state.remaining -= 1;
        if state.remaining == 0 {
            shared.cv.notify_all();
        }
    }
}

fn worker_loop(shared: &Arc<Shared>) {
    loop {
        {
            let mut state = shared.state.lock_ignore_poison();
            while state.next_index >= state.num_tasks && !state.shutdown {
                state = shared.cv.wait(state).unwrap();
            }
            if state.shutdown {
                return;
            }
        }
        run_available_tasks(shared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A real `exec` needs a `*const ClapPlugin`, but nothing in this
    /// module ever dereferences it — it's opaque cargo the plugin's own
    /// callback interprets — so tests can pass a bogus non-null pointer
    /// and have `exec` recover a real Rust reference from it via a
    /// different route (a static, here) instead.
    static HITS: AtomicU32 = AtomicU32::new(0);
    static SEEN_MASK: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());
    /// `cargo test` runs tests in parallel by default; every test below
    /// shares the two statics above (a real `exec` callback can't
    /// capture per-test context — it's a plain C-ABI function pointer,
    /// same constraint a real plugin's own callback has), so each test
    /// takes this lock first to force them to run one at a time instead
    /// of stomping on each other's counters.
    static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe extern "C" fn counting_exec(_plugin: *const ClapPlugin, task_index: u32) {
        HITS.fetch_add(1, Ordering::SeqCst);
        let mut seen = SEEN_MASK.lock_ignore_poison();
        if (task_index as usize) < seen.len() {
            seen[task_index as usize] = true;
        }
    }

    #[test]
    fn every_task_index_runs_exactly_once() {
        let _guard = TEST_SERIAL.lock_ignore_poison();
        HITS.store(0, Ordering::SeqCst);
        *SEEN_MASK.lock_ignore_poison() = vec![false; 37];
        let pool = ThreadPool::new();
        pool.execute(std::ptr::null(), counting_exec, 37);
        assert_eq!(HITS.load(Ordering::SeqCst), 37, "every task should run exactly once");
        assert!(SEEN_MASK.lock_ignore_poison().iter().all(|&seen| seen), "every task index 0..37 should have been seen");
    }

    #[test]
    fn zero_tasks_returns_immediately_without_panicking() {
        let _guard = TEST_SERIAL.lock_ignore_poison();
        let pool = ThreadPool::new();
        pool.execute(std::ptr::null(), counting_exec, 0);
    }

    #[test]
    fn the_pool_can_run_several_jobs_in_a_row() {
        let _guard = TEST_SERIAL.lock_ignore_poison();
        HITS.store(0, Ordering::SeqCst);
        let pool = ThreadPool::new();
        for _ in 0..5 {
            *SEEN_MASK.lock_ignore_poison() = vec![false; 10];
            pool.execute(std::ptr::null(), counting_exec, 10);
            assert!(SEEN_MASK.lock_ignore_poison().iter().all(|&seen| seen));
        }
        assert_eq!(HITS.load(Ordering::SeqCst), 50);
    }
}
