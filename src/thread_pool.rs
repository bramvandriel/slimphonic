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
//! tasks are claimed by compare-exchange on a (generation, index) word
//! (see `Shared::next`), and the caller spin-waits (with
//! `spin_loop` hints, yielding after a while) for the last task instead
//! of blocking on a condvar. Workers run at the audio thread's own
//! real-time priority so the wait can't be starved by ordinary threads.
//!
//! One pool, shared by every hosted plugin instance. Safe as a shared
//! pool because `audio::mix_callback` runs each plugin's `process()`
//! strictly in sequence, so only one job is ever live.

use clap_abi::ClapPlugin;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// `Shared::next`'s index while no job accepts claims.
const CLOSED: u32 = u32::MAX;

fn pack(generation: u32, index: u32) -> u64 {
    ((generation as u64) << 32) | index as u64
}

fn index_of(next: u64) -> u32 {
    next as u32
}

fn generation_of(next: u64) -> u32 {
    (next >> 32) as u32
}

/// The job descriptor and its claim word.
///
/// **The claim protocol.** `next` packs `(generation, index)`; an index
/// of `CLOSED` means no job accepts claims. `execute`:
/// 1. stores `(g+1, CLOSED)`, then a Release fence, so the descriptor
///    writes below can't become visible before CLOSED (the seqlock
///    pattern);
/// 2. writes `exec`, `plugin_ptr`, `num_tasks` and `remaining`;
/// 3. opens the job with a Release store of `(g+1, 0)`;
/// 4. wakes the workers, helps, and waits for `remaining == 0`;
/// 5. stores `(g+1, CLOSED)` again.
///
/// A claim (a worker, or the helping caller) loads `cur = next` (Acquire)
/// and stops if it is CLOSED; loads the descriptor, then an Acquire
/// fence; then compare-exchanges `cur -> cur + 1`, retrying from the
/// load on failure. It runs task `index` only if `index < num_tasks`.
///
/// Why a claimed task always runs with its own job's descriptor: a
/// successful exchange from `cur` proves `next` still held `cur`, so no
/// newer `execute` had stored its CLOSED yet. Every `execute` stores
/// CLOSED before touching the descriptor, and the fence pair guarantees
/// that a claimer that read any of the newer descriptor values also sees
/// that CLOSED store, so its exchange from the stale `cur` fails. The
/// generation in the high bits makes ABA impossible. (The old protocol,
/// a separate `fetch_add` index reset per job, let a worker preempted
/// between loading job N's descriptor and its `fetch_add` claim index 0
/// of job N+1 and run it with plugin N's `exec`.)
struct Shared {
    /// Bumped once per job; a worker parks until it changes.
    generation: AtomicU32,
    /// See the protocol above.
    next: AtomicU64,
    exec: AtomicUsize,
    plugin_ptr: AtomicUsize,
    num_tasks: AtomicU32,
    remaining: AtomicU32,
    /// A job is in flight. A second concurrent `execute` (never expected:
    /// `mix_callback` runs plugins one at a time) runs inline instead.
    busy: AtomicBool,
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
            next: AtomicU64::new(pack(0, CLOSED)),
            exec: AtomicUsize::new(0),
            plugin_ptr: AtomicUsize::new(0),
            num_tasks: AtomicU32::new(0),
            remaining: AtomicU32::new(0),
            busy: AtomicBool::new(false),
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
        if s.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // Touches no shared state: the in-flight job owns it.
            for i in 0..num_tasks {
                unsafe { exec(plugin_ptr, i) };
            }
            return;
        }
        // See `Shared` for the protocol these steps implement.
        let generation = generation_of(s.next.load(Ordering::Relaxed)).wrapping_add(1);
        s.next.store(pack(generation, CLOSED), Ordering::Relaxed);
        fence(Ordering::Release);
        s.exec.store(exec as usize, Ordering::Relaxed);
        s.plugin_ptr.store(plugin_ptr as usize, Ordering::Relaxed);
        s.num_tasks.store(num_tasks, Ordering::Relaxed);
        s.remaining.store(num_tasks, Ordering::Relaxed);
        s.next.store(pack(generation, 0), Ordering::Release);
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
        s.next.store(pack(generation, CLOSED), Ordering::Release);
        s.busy.store(false, Ordering::Release);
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
/// See `Shared` for the claim protocol.
fn run_available_tasks(s: &Shared) {
    loop {
        #[cfg(test)]
        tests::maybe_yield_before_claim();
        let cur = s.next.load(Ordering::Acquire);
        let index = index_of(cur);
        if index == CLOSED {
            return;
        }
        let exec = s.exec.load(Ordering::Relaxed);
        let plugin_ptr = s.plugin_ptr.load(Ordering::Relaxed) as *const ClapPlugin;
        let num_tasks = s.num_tasks.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        if s.next
            .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            continue;
        }
        if index >= num_tasks {
            return;
        }
        // Reconstructed from the integer stored in `execute`.
        let exec: unsafe extern "C" fn(*const ClapPlugin, u32) =
            unsafe { std::mem::transmute(exec) };
        unsafe { exec(plugin_ptr, index) };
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

    /// Set by the stress test: claimers randomly yield before claiming,
    /// which widens the window the old protocol's race needed.
    static YIELD_BEFORE_CLAIM: AtomicBool = AtomicBool::new(false);

    pub(super) fn maybe_yield_before_claim() {
        if !YIELD_BEFORE_CLAIM.load(Ordering::Relaxed) {
            return;
        }
        thread_local! {
            static SEED: std::cell::Cell<u32> = const { std::cell::Cell::new(0x9E37_79B9) };
        }
        let roll = SEED.with(|seed| {
            let mut x = seed.get();
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            seed.set(x);
            x
        });
        if roll.is_multiple_of(3) {
            std::thread::yield_now();
        }
    }

    /// Two fake plugins: each `exec` checks it was handed its own
    /// plugin and counts `(plugin, index)` runs.
    const STRESS_MAX_TASKS: usize = 8;
    static PLUGIN_A: u8 = 0;
    static PLUGIN_B: u8 = 0;
    static RUNS: [[AtomicU32; STRESS_MAX_TASKS]; 2] =
        [const { [const { AtomicU32::new(0) }; STRESS_MAX_TASKS] }; 2];
    static WRONG_PLUGIN: AtomicU32 = AtomicU32::new(0);

    unsafe extern "C" fn exec_a(plugin: *const ClapPlugin, index: u32) {
        if !std::ptr::eq(plugin as *const u8, &PLUGIN_A) {
            WRONG_PLUGIN.fetch_add(1, Ordering::SeqCst);
        }
        RUNS[0][index as usize].fetch_add(1, Ordering::SeqCst);
    }
    unsafe extern "C" fn exec_b(plugin: *const ClapPlugin, index: u32) {
        if !std::ptr::eq(plugin as *const u8, &PLUGIN_B) {
            WRONG_PLUGIN.fetch_add(1, Ordering::SeqCst);
        }
        RUNS[1][index as usize].fetch_add(1, Ordering::SeqCst);
    }

    /// Step 4.4: 100 000 jobs alternating between two plugins, with
    /// claimers yielding at random: every job runs each of its indices
    /// exactly once, always with its own plugin.
    #[test]
    fn alternating_jobs_never_run_a_task_with_the_other_plugin_s_exec() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for plugin in &RUNS {
            for count in plugin {
                count.store(0, Ordering::SeqCst);
            }
        }
        WRONG_PLUGIN.store(0, Ordering::SeqCst);
        YIELD_BEFORE_CLAIM.store(true, Ordering::Relaxed);
        let pool = ThreadPool::new();
        let mut expected = [[0u32; STRESS_MAX_TASKS]; 2];
        for job in 0..100_000u32 {
            let tasks = 1 + job % STRESS_MAX_TASKS as u32;
            let (p, plugin, exec) = if job % 2 == 0 {
                (
                    0,
                    &PLUGIN_A,
                    exec_a as unsafe extern "C" fn(*const ClapPlugin, u32),
                )
            } else {
                (
                    1,
                    &PLUGIN_B,
                    exec_b as unsafe extern "C" fn(*const ClapPlugin, u32),
                )
            };
            pool.execute(plugin as *const u8 as *const ClapPlugin, exec, tasks);
            for count in expected[p].iter_mut().take(tasks as usize) {
                *count += 1;
            }
        }
        YIELD_BEFORE_CLAIM.store(false, Ordering::Relaxed);
        drop(pool);
        assert_eq!(
            WRONG_PLUGIN.load(Ordering::SeqCst),
            0,
            "ran with the other plugin"
        );
        for p in 0..2 {
            for i in 0..STRESS_MAX_TASKS {
                assert_eq!(
                    RUNS[p][i].load(Ordering::SeqCst),
                    expected[p][i],
                    "plugin {p} index {i}"
                );
            }
        }
    }

    /// A second `execute` while a job is in flight runs its tasks inline,
    /// without touching the in-flight job.
    #[test]
    fn a_reentrant_execute_runs_inline() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        HITS.store(0, Ordering::SeqCst);
        *SEEN_MASK.lock().unwrap() = vec![false; 5];
        let pool = ThreadPool::new();
        pool.shared.busy.store(true, Ordering::SeqCst);
        pool.execute(std::ptr::null(), counting_exec, 5);
        assert_eq!(HITS.load(Ordering::SeqCst), 5);
        assert!(SEEN_MASK.lock().unwrap().iter().all(|&seen| seen));
        assert_eq!(index_of(pool.shared.next.load(Ordering::SeqCst)), CLOSED);
        pool.shared.busy.store(false, Ordering::SeqCst);
    }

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

    /// Each task's work in `bench_thread_pool_coordination`, in ns.
    static SPIN_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    unsafe extern "C" fn spinning_exec(_plugin: *const ClapPlugin, _task_index: u32) {
        let until = std::time::Duration::from_nanos(SPIN_NS.load(Ordering::Relaxed));
        let start = std::time::Instant::now();
        while start.elapsed() < until {
            std::hint::spin_loop();
        }
    }

    /// What a synth would pay to render its voices as `clap.thread-pool`
    /// tasks: one job per 256-frame block (5.33 ms apart, the workers
    /// parked in between, as they are between real blocks), 8 or 16 tasks
    /// of a voice's work each, against the same work run inline. Prints the
    /// median and worst wall time per block over 400 blocks.
    /// `cargo test --release bench_thread_pool_coordination -- --ignored
    /// --nocapture --test-threads=1` (test builds keep the workers at
    /// normal priority).
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture"]
    fn bench_thread_pool_coordination() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        println!(
            "[bench] thread pool, {} workers + the caller, µs per block (median / worst of 400)",
            pool.worker_count()
        );
        for tasks in [8u32, 16] {
            for work_us in [0u64, 6, 25, 110] {
                SPIN_NS.store(work_us * 1000, Ordering::Relaxed);
                let mut pooled = Vec::with_capacity(400);
                let mut inline = Vec::with_capacity(400);
                for _ in 0..400 {
                    std::thread::sleep(std::time::Duration::from_micros(5333));
                    let start = std::time::Instant::now();
                    pool.execute(std::ptr::null(), spinning_exec, tasks);
                    pooled.push(start.elapsed().as_secs_f64() * 1e6);
                    let start = std::time::Instant::now();
                    for i in 0..tasks {
                        unsafe { spinning_exec(std::ptr::null(), i) };
                    }
                    inline.push(start.elapsed().as_secs_f64() * 1e6);
                }
                let stats = |v: &mut Vec<f64>| {
                    v.sort_by(f64::total_cmp);
                    (v[v.len() / 2], v[v.len() - 1])
                };
                let (pm, pw) = stats(&mut pooled);
                let (im, iw) = stats(&mut inline);
                println!(
                    "[bench] {tasks:>2} tasks of {work_us:>3} µs: pooled {pm:>7.1} / {pw:>7.1}, \
                     inline {im:>7.1} / {iw:>7.1}"
                );
            }
        }
    }
    /// How long a sleeping worker takes to notice a wake-up, for a parked,
    /// a spinning and a `Condvar`-waiting thread, at the cadence of a
    /// 64-, 256- and 512-frame block at 48 kHz. These are ordinary test
    /// threads, not real-time ones: a granted `SCHED_FIFO` priority makes
    /// the real numbers better, never worse. The power profile is read from
    /// sysfs (the tree names `Command` in one file only).
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture"]
    fn bench_worker_wake_latency() {
        use std::sync::{Condvar, Mutex};
        use std::time::{Duration, Instant};
        const ROUNDS: usize = 2000;
        #[derive(Clone, Copy)]
        enum Mode {
            Park,
            Spin,
            Condvar,
        }
        struct Chan {
            /// Stamp in ns since `epoch`, plus one; 0 = nothing pending.
            stamp: AtomicU64,
            /// Latency of the last wake, ns; written by the waiter.
            seen: AtomicU64,
            done: AtomicBool,
            lock: Mutex<()>,
            cv: Condvar,
        }
        let profile = std::fs::read_to_string("/sys/firmware/acpi/platform_profile")
            .unwrap_or_else(|_| "unknown".into());
        println!(
            "[bench] wake latency, ns; power profile: {}",
            profile.trim()
        );
        for mode in [Mode::Park, Mode::Spin, Mode::Condvar] {
            for frames in [64u64, 256, 512] {
                let epoch = Instant::now();
                let chan = Arc::new(Chan {
                    stamp: AtomicU64::new(0),
                    seen: AtomicU64::new(u64::MAX),
                    done: AtomicBool::new(false),
                    lock: Mutex::new(()),
                    cv: Condvar::new(),
                });
                let waiter = {
                    let chan = Arc::clone(&chan);
                    std::thread::spawn(move || loop {
                        let stamp = match mode {
                            Mode::Park => loop {
                                let s = chan.stamp.load(Ordering::Acquire);
                                if s != 0 || chan.done.load(Ordering::Acquire) {
                                    break s;
                                }
                                std::thread::park();
                            },
                            Mode::Spin => loop {
                                let s = chan.stamp.load(Ordering::Acquire);
                                if s != 0 || chan.done.load(Ordering::Acquire) {
                                    break s;
                                }
                                std::hint::spin_loop();
                            },
                            Mode::Condvar => {
                                let mut guard = chan.lock.lock().unwrap();
                                loop {
                                    let s = chan.stamp.load(Ordering::Acquire);
                                    if s != 0 || chan.done.load(Ordering::Acquire) {
                                        break s;
                                    }
                                    guard = chan.cv.wait(guard).unwrap();
                                }
                            }
                        };
                        if stamp == 0 {
                            return;
                        }
                        let now = epoch.elapsed().as_nanos() as u64;
                        chan.seen
                            .store(now.saturating_sub(stamp - 1), Ordering::Release);
                        chan.stamp.store(0, Ordering::Release);
                    })
                };
                let period = Duration::from_nanos(frames * 1_000_000_000 / 48_000);
                let mut lat = Vec::with_capacity(ROUNDS);
                for _ in 0..ROUNDS {
                    std::thread::sleep(period);
                    chan.seen.store(u64::MAX, Ordering::Relaxed);
                    let stamp = epoch.elapsed().as_nanos() as u64 + 1;
                    match mode {
                        Mode::Park => {
                            chan.stamp.store(stamp, Ordering::Release);
                            waiter.thread().unpark();
                        }
                        Mode::Spin => chan.stamp.store(stamp, Ordering::Release),
                        Mode::Condvar => {
                            let _guard = chan.lock.lock().unwrap();
                            chan.stamp.store(stamp, Ordering::Release);
                            chan.cv.notify_one();
                        }
                    }
                    while chan.seen.load(Ordering::Acquire) == u64::MAX {
                        std::hint::spin_loop();
                    }
                    lat.push(chan.seen.load(Ordering::Acquire));
                }
                {
                    let _guard = chan.lock.lock().unwrap();
                    chan.done.store(true, Ordering::Release);
                    chan.cv.notify_one();
                }
                waiter.thread().unpark();
                waiter.join().unwrap();
                lat.sort_unstable();
                let name = match mode {
                    Mode::Park => "park   ",
                    Mode::Spin => "spin   ",
                    Mode::Condvar => "condvar",
                };
                println!(
                    "[bench] {name} {frames:>3} frames: median {:>7} p99 {:>7} worst {:>8}",
                    lat[lat.len() / 2],
                    lat[lat.len() * 99 / 100],
                    lat[lat.len() - 1]
                );
            }
        }
    }
}
