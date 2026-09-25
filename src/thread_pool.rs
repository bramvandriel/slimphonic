//! A small, fixed-size worker thread pool — the host side of `clap.
//! thread-pool`. A plugin implementing it can call `host.thread_pool.
//! request_exec(num_tasks)` from inside its own `process()` to fan
//! heavy per-block work (typically per-voice synthesis) across threads;
//! this pool executes it — see `clap_host.rs`'s
//! `host_thread_pool_request_exec`.
//!
//! Hand-rolled (no `rayon`/`threadpool` crate, per this project's
//! minimal-dependency convention) and persistent: workers are spawned
//! once, lazily, and parked between jobs. `execute` is called from the
//! audio thread, so its own path takes no lock: the job is published
//! through atomics, sleeping workers are woken with `Thread::unpark`,
//! tasks are claimed with `fetch_add`, and the caller spin-waits (with
//! `spin_loop` hints, yielding after a while) for the last task instead
//! of blocking on a condvar. Workers run at the audio thread's own
//! real-time priority so the wait can't be starved by ordinary threads.
//!
//! One pool, shared by every hosted plugin instance. Safe as a shared
//! pool because `audio::mix_callback` runs each plugin's `process()`
//! strictly in sequence, so only one job is ever live.

use clap_abi::ClapPlugin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

struct Shared {
    /// Bumped once per job; a worker sleeps until it changes.
    generation: AtomicU32,
    exec: AtomicUsize,
    plugin_ptr: AtomicUsize,
    num_tasks: AtomicU32,
    next_index: AtomicU32,
    remaining: AtomicU32,
    shutdown: AtomicBool,
}

pub struct ThreadPool {
    shared: Arc<Shared>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

/// Each worker asks RealtimeKit for real-time priority, and rtkit's
/// limits are per *user*, shared with PipeWire and every other audio app:
/// by default at most 25 real-time threads per user, and at most 25
/// requests per 20 s burst (that burst limit was hit in practice when every
/// pool asked for one worker per core: rtkit then denied requests,
/// PipeWire clients' included, for ~20 s). A handful of workers is also
/// all `clap.thread-pool` users (per-voice synthesis) gain from at DAW
/// scale, so the pool stays small; with the calling audio thread helping,
/// a job runs on at most 5 threads.
const MAX_WORKERS: usize = 4;

pub(crate) fn worker_count_for(available_parallelism: usize) -> usize {
    available_parallelism
        .saturating_sub(1)
        .clamp(1, MAX_WORKERS)
}

impl ThreadPool {
    /// `min(available_parallelism() - 1, MAX_WORKERS)` workers (the
    /// calling thread pitches in as one more), at least 1 so a
    /// single-core box still gets a working pool.
    pub fn new() -> Self {
        let worker_count = worker_count_for(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2),
        );
        let shared = Arc::new(Shared {
            generation: AtomicU32::new(0),
            exec: AtomicUsize::new(0),
            plugin_ptr: AtomicUsize::new(0),
            num_tasks: AtomicU32::new(0),
            next_index: AtomicU32::new(0),
            remaining: AtomicU32::new(0),
            shutdown: AtomicBool::new(false),
        });
        let workers = (0..worker_count)
            .map(|i| {
                let shared = shared.clone();
                std::thread::Builder::new()
                    .name(format!("clap-thread-pool-{i}"))
                    .spawn(move || {
                        // Same real-time class as the audio thread: it waits
                        // on these workers, so an ordinary-priority worker
                        // would be a priority-inversion hazard.
                        let _rt = crate::rt_priority::raise_current_thread_priority(
                            crate::rt_priority::RtRole::PoolWorker,
                        );
                        crate::rt_priority::enable_flush_denormals();
                        worker_loop(&shared)
                    })
                    .expect("failed to spawn a clap.thread-pool worker thread")
            })
            .collect();
        Self { shared, workers }
    }

    /// Runs `exec(plugin_ptr, i)` for every `i in 0..num_tasks` across
    /// the workers plus the calling thread, returning once all have
    /// completed — the contract `clap_host_thread_pool::request_exec`
    /// promises. `plugin_ptr`/`exec` cross threads as plain integers;
    /// `clap.thread-pool` requires the plugin to make `exec` safe to
    /// call from any thread for the duration of this call.
    pub fn execute(
        &self,
        plugin_ptr: *const ClapPlugin,
        exec: unsafe extern "C" fn(*const ClapPlugin, u32),
        num_tasks: u32,
    ) {
        if num_tasks == 0 {
            return;
        }
        let s = &*self.shared;
        s.exec.store(exec as usize, Ordering::Relaxed);
        s.plugin_ptr.store(plugin_ptr as usize, Ordering::Relaxed);
        s.next_index.store(0, Ordering::Relaxed);
        s.remaining.store(num_tasks, Ordering::Relaxed);
        // `num_tasks` last, with Release: a worker that sees it non-zero
        // sees the whole job. `generation` wakes anyone parked.
        s.num_tasks.store(num_tasks, Ordering::Release);
        s.generation.fetch_add(1, Ordering::Release);
        for w in &self.workers {
            w.thread().unpark();
        }

        run_available_tasks(s);

        let mut spins = 0u32;
        while s.remaining.load(Ordering::Acquire) > 0 {
            if spins < 2000 {
                std::hint::spin_loop();
                spins += 1;
            } else {
                std::thread::yield_now();
            }
        }
        s.num_tasks.store(0, Ordering::Release);
    }
}

impl ThreadPool {
    #[cfg(test)]
    pub(crate) fn worker_count(&self) -> usize {
        self.workers.len()
    }
}

impl Drop for ThreadPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.generation.fetch_add(1, Ordering::Release);
        for w in &self.workers {
            w.thread().unpark();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

/// Claims and runs unclaimed tasks of the current job until none remain
/// — shared by the workers and by `execute`'s own "help while waiting".
fn run_available_tasks(s: &Shared) {
    let num_tasks = s.num_tasks.load(Ordering::Acquire);
    if num_tasks == 0 {
        return;
    }
    let exec = s.exec.load(Ordering::Relaxed);
    let plugin_ptr = s.plugin_ptr.load(Ordering::Relaxed) as *const ClapPlugin;
    loop {
        let i = s.next_index.fetch_add(1, Ordering::AcqRel);
        if i >= num_tasks {
            break;
        }
        // Reconstructed from the integer stored in `execute`.
        let exec: unsafe extern "C" fn(*const ClapPlugin, u32) =
            unsafe { std::mem::transmute(exec) };
        unsafe { exec(plugin_ptr, i) };
        s.remaining.fetch_sub(1, Ordering::AcqRel);
    }
}

fn worker_loop(shared: &Arc<Shared>) {
    let mut seen = shared.generation.load(Ordering::Acquire);
    loop {
        while shared.generation.load(Ordering::Acquire) == seen
            && !shared.shutdown.load(Ordering::Acquire)
        {
            std::thread::park();
        }
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        seen = shared.generation.load(Ordering::Acquire);
        run_available_tasks(shared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn worker_count_is_one_less_than_the_cores_capped_at_four() {
        assert_eq!(worker_count_for(1), 1);
        assert_eq!(worker_count_for(2), 1);
        assert_eq!(worker_count_for(4), 3);
        assert_eq!(worker_count_for(5), 4);
        assert_eq!(worker_count_for(16), 4);
    }

    /// A real `exec` needs a `*const ClapPlugin`, but nothing here
    /// dereferences it, so tests pass null and record through statics
    /// (a C-ABI function pointer can't capture per-test context).
    static HITS: AtomicU32 = AtomicU32::new(0);
    static SEEN_MASK: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());
    /// Tests run in parallel by default and share the statics above.
    static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    unsafe extern "C" fn counting_exec(_plugin: *const ClapPlugin, task_index: u32) {
        HITS.fetch_add(1, Ordering::SeqCst);
        let mut seen = SEEN_MASK.lock().unwrap_or_else(|e| e.into_inner());
        if (task_index as usize) < seen.len() {
            seen[task_index as usize] = true;
        }
    }

    #[test]
    fn every_task_index_runs_exactly_once() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        HITS.store(0, Ordering::SeqCst);
        *SEEN_MASK.lock().unwrap() = vec![false; 37];
        let pool = ThreadPool::new();
        pool.execute(std::ptr::null(), counting_exec, 37);
        assert_eq!(
            HITS.load(Ordering::SeqCst),
            37,
            "every task should run exactly once"
        );
        assert!(
            SEEN_MASK.lock().unwrap().iter().all(|&seen| seen),
            "every task index 0..37 should have been seen"
        );
    }

    #[test]
    fn zero_tasks_returns_immediately_without_panicking() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        pool.execute(std::ptr::null(), counting_exec, 0);
    }

    #[test]
    fn the_pool_can_run_several_jobs_in_a_row() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        HITS.store(0, Ordering::SeqCst);
        let pool = ThreadPool::new();
        for _ in 0..5 {
            *SEEN_MASK.lock().unwrap() = vec![false; 10];
            pool.execute(std::ptr::null(), counting_exec, 10);
            assert!(SEEN_MASK.lock().unwrap().iter().all(|&seen| seen));
        }
        assert_eq!(HITS.load(Ordering::SeqCst), 50);
    }

    #[test]
    fn many_small_jobs_back_to_back_never_lose_a_task() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        HITS.store(0, Ordering::SeqCst);
        *SEEN_MASK.lock().unwrap() = Vec::new();
        let pool = ThreadPool::new();
        for _ in 0..500 {
            pool.execute(std::ptr::null(), counting_exec, 3);
        }
        assert_eq!(HITS.load(Ordering::SeqCst), 1500);
    }
}
