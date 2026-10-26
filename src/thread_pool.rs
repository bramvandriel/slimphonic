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
//! One pool, shared by every hosted plugin instance and by the mixer's
//! task graph. One job at a time, `execute` or `run_dag`, guarded by
//! `busy`; anything that arrives meanwhile runs inline on its caller.
//!
//! `run_dag` runs a small graph of dependent tasks over the caller and up
//! to `k` workers (see `DagState` for the hand-out protocol).

use clap_abi::ClapPlugin;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    dag: DagState,
    #[cfg(test)]
    probe: Probe,
}

/// The longest graph `run_dag` hands out in parallel; a larger one runs
/// serially on the caller.
pub(crate) const MAX_DAG_TASKS: usize = 256;

/// An empty slot of a ready array.
const NONE: u32 = u32::MAX;

/// A graph of tasks `0..n`: `in_degree[i]` predecessors still to finish
/// before `i` may start, `successors[i]` the tasks that wait on `i`.
/// `seed_order` lists the tasks with in-degree 0, in the order they are
/// offered; a `caller_only` task never leaves the calling thread. The graph
/// must be acyclic, or `run_dag` never returns.
// Until the mixer uses it (the next unit).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Dag<'a> {
    pub(crate) in_degree: &'a [u32],
    pub(crate) successors: &'a [Vec<usize>],
    pub(crate) caller_only: &'a [bool],
    pub(crate) seed_order: &'a [usize],
}

/// A task of a `run_dag` panicked; the unclaimed ones were skipped.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panicked;

/// Everything a worker reads outside a task lives here, in the heap, never
/// in `run_dag`'s stack frame.
///
/// **The hand-out protocol.** `claim` packs `(generation, index)` like
/// `Shared::next`, with the same CLOSED / fence-pair argument: `run_dag`
/// stores `(g+1, CLOSED)`, a Release fence, writes the descriptor
/// (`n`, `k`, the job pointers), resets `pending` and both ready arrays and
/// seeds them, then opens with a Release store of `(g+1, 0)`. A claimer
/// loads `claim`, the entry `ready[index]` and the descriptor, then an
/// Acquire fence, then compare-exchanges the index up; success proves the
/// descriptor and entry belong to the run it loaded the generation of.
///
/// A finished task decrements each successor's `pending` (AcqRel); the one
/// that reaches 0 publishes it: a slot reserved with `fetch_add` on a tail
/// and a Release store into the (caller-only or general) ready array, whose
/// empty slots hold `NONE`. Only then does the finishing task count itself
/// in `finished`, so `finished == n` means every task ran. The caller
/// closes `claim` after that, so a late worker can claim nothing of a
/// finished run, and the job pointers are never read after `run_dag`
/// returns.
struct DagState {
    claim: AtomicU64,
    n: AtomicU32,
    /// Workers with slot above this stay out of the run.
    k: AtomicU32,
    dag_ptr: AtomicUsize,
    /// The two words of the `&dyn Fn` fat pointer.
    task_data: AtomicUsize,
    task_vtable: AtomicUsize,
    pending: [AtomicU32; MAX_DAG_TASKS],
    ready: [AtomicU32; MAX_DAG_TASKS],
    ready_tail: AtomicU32,
    caller_ready: [AtomicU32; MAX_DAG_TASKS],
    caller_tail: AtomicU32,
    /// Read only by the caller.
    caller_head: AtomicU32,
    /// Tasks taken by anyone; workers park once it reaches `n`.
    claimed: AtomicU32,
    finished: AtomicU32,
    abort: AtomicBool,
}

impl DagState {
    fn new() -> Self {
        Self {
            claim: AtomicU64::new(pack(0, CLOSED)),
            n: AtomicU32::new(0),
            k: AtomicU32::new(0),
            dag_ptr: AtomicUsize::new(0),
            task_data: AtomicUsize::new(0),
            task_vtable: AtomicUsize::new(0),
            pending: [const { AtomicU32::new(0) }; MAX_DAG_TASKS],
            ready: [const { AtomicU32::new(NONE) }; MAX_DAG_TASKS],
            ready_tail: AtomicU32::new(0),
            caller_ready: [const { AtomicU32::new(NONE) }; MAX_DAG_TASKS],
            caller_tail: AtomicU32::new(0),
            caller_head: AtomicU32::new(0),
            claimed: AtomicU32::new(0),
            finished: AtomicU32::new(0),
            abort: AtomicBool::new(false),
        }
    }
}

/// What tests read back from the pool.
#[cfg(test)]
#[derive(Default)]
struct Probe {
    /// Workers unparked by `run_dag`.
    wakes: AtomicU32,
    /// Workers inside `park` right now.
    parked_now: AtomicU32,
    /// Spin or yield rounds of a worker waiting for work in a graph run.
    worker_spins: AtomicU32,
    /// Allocations and frees on each worker (index = slot - 1) while it ran
    /// graph tasks.
    worker_allocs: [AtomicUsize; MAX_WORKERS],
    worker_frees: [AtomicUsize; MAX_WORKERS],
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
/// PipeWire clients' included, for ~20 s). So the pool stays small; with
/// the calling audio thread helping, a job runs on at most 7 threads.
const MAX_WORKERS: usize = 6;

/// Two performance cores stay free of real-time work (the GUI, plugin
/// windows, MIDI), at least one worker so a small box still gets a pool.
pub(crate) fn pool_size_for(performance_cores: usize) -> usize {
    performance_cores.saturating_sub(2).clamp(1, MAX_WORKERS)
}

impl ThreadPool {
    /// `pool_size_for(performance cores)` workers (the calling thread
    /// pitches in as one more).
    pub fn new() -> Self {
        let worker_count = pool_size_for(crate::platform::cpu::performance_cores());
        let shared = Arc::new(Shared {
            generation: AtomicU32::new(0),
            next: AtomicU64::new(pack(0, CLOSED)),
            exec: AtomicUsize::new(0),
            plugin_ptr: AtomicUsize::new(0),
            num_tasks: AtomicU32::new(0),
            remaining: AtomicU32::new(0),
            busy: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            dag: DagState::new(),
            #[cfg(test)]
            probe: Probe::default(),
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
                            crate::rt_priority::RtRole::AudioWorker,
                        );
                        crate::rt_priority::enable_flush_denormals();
                        worker_loop(&shared, i + 1)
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

/// The job pointers of one graph run, valid while its `run_dag` is on the
/// stack.
#[derive(Clone, Copy)]
struct JobPtrs {
    dag: *const Dag<'static>,
    task: *const (dyn Fn(usize, usize) + Sync),
}

const _: () = assert!(
    std::mem::size_of::<*const (dyn Fn(usize, usize) + Sync)>() == 2 * std::mem::size_of::<usize>()
);

/// Spin 2000 times, then yield: caller and workers share one real-time
/// priority, and an equal-priority spinner is never preempted.
fn spin_or_yield(spins: &mut u32) {
    if *spins < 2000 {
        std::hint::spin_loop();
        *spins += 1;
    } else {
        std::thread::yield_now();
    }
}

enum Claim {
    Task(usize, JobPtrs),
    /// Lost the exchange; look again.
    Retry,
    /// Nothing ready right now.
    Empty,
    /// No run is open, or it is not the one this thread joined.
    Over,
}

impl ThreadPool {
    /// Runs every task of `dag` once, each after all its predecessors, on
    /// the caller (slot 0) and up to `k` workers (slots `1..=k`);
    /// `task(index, slot)`. Returns after every task is done or skipped:
    /// `Err` if one panicked (the unclaimed ones are skipped, the pool is
    /// clean for the next run). With `k == 0`, a graph over `MAX_DAG_TASKS`
    /// or another job in flight, everything runs serially on the caller in
    /// a topological order, waking nobody; a plugin's `request_exec`
    /// arriving while a graph runs executes inline for the same reason.
    // Until the mixer uses it (the next unit).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn run_dag(
        &self,
        k: usize,
        dag: &Dag,
        task: &(dyn Fn(usize, usize) + Sync),
    ) -> Result<(), Panicked> {
        let n = dag.in_degree.len();
        debug_assert!(dag.successors.len() == n && dag.caller_only.len() == n);
        debug_assert_eq!(
            dag.seed_order.len(),
            dag.in_degree.iter().filter(|&&d| d == 0).count()
        );
        let k = k.min(self.workers.len());
        if n == 0 {
            return Ok(());
        }
        let s = &*self.shared;
        if k == 0
            || n > MAX_DAG_TASKS
            || s.busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return run_serial(dag, task);
        }
        let d = &s.dag;
        let generation = generation_of(d.claim.load(Ordering::Relaxed)).wrapping_add(1);
        d.claim.store(pack(generation, CLOSED), Ordering::Relaxed);
        fence(Ordering::Release);
        // Lifetimes erased: the join guard keeps this frame alive until
        // every claimed task is done.
        let job = JobPtrs {
            dag: dag as *const Dag as *const Dag<'static>,
            task: unsafe {
                std::mem::transmute::<
                    *const (dyn Fn(usize, usize) + Sync + '_),
                    *const (dyn Fn(usize, usize) + Sync + 'static),
                >(task)
            },
        };
        let [data, vtable]: [usize; 2] = unsafe { std::mem::transmute(job.task) };
        d.n.store(n as u32, Ordering::Relaxed);
        d.k.store(k as u32, Ordering::Relaxed);
        d.dag_ptr.store(job.dag as usize, Ordering::Relaxed);
        d.task_data.store(data, Ordering::Relaxed);
        d.task_vtable.store(vtable, Ordering::Relaxed);
        for i in 0..n {
            d.pending[i].store(dag.in_degree[i], Ordering::Relaxed);
            d.ready[i].store(NONE, Ordering::Relaxed);
            d.caller_ready[i].store(NONE, Ordering::Relaxed);
        }
        d.ready_tail.store(0, Ordering::Relaxed);
        d.caller_tail.store(0, Ordering::Relaxed);
        d.caller_head.store(0, Ordering::Relaxed);
        d.claimed.store(0, Ordering::Relaxed);
        d.finished.store(0, Ordering::Relaxed);
        d.abort.store(false, Ordering::Relaxed);
        for &t in dag.seed_order {
            publish(d, dag, t);
        }
        d.claim.store(pack(generation, 0), Ordering::Release);
        s.generation.fetch_add(1, Ordering::Release);
        let mut guard = JoinGuard {
            shared: s,
            generation,
            n: n as u32,
            job,
            armed: true,
        };
        for w in self.workers.iter().take(k) {
            #[cfg(test)]
            s.probe.wakes.fetch_add(1, Ordering::Relaxed);
            w.thread().unpark();
        }
        if guard.finish() {
            Err(Panicked)
        } else {
            Ok(())
        }
    }
}

/// Waits for a graph run to end, whether `run_dag` returns or unwinds.
/// Its `Drop` sets `abort` first, so no user code runs while it drains, and
/// holds nothing that can panic (a panic while unwinding aborts the
/// process).
struct JoinGuard<'a> {
    shared: &'a Shared,
    generation: u32,
    n: u32,
    job: JobPtrs,
    armed: bool,
}

impl JoinGuard<'_> {
    /// The caller's share of the run, then the wait; true if a task panicked.
    fn finish(&mut self) -> bool {
        drive_as_caller(self.shared, self.generation, self.n, self.job);
        let panicked = self.shared.dag.abort.load(Ordering::Acquire);
        self.close();
        self.armed = false;
        panicked
    }

    fn close(&self) {
        let s = self.shared;
        s.dag
            .claim
            .store(pack(self.generation, CLOSED), Ordering::Release);
        s.busy.store(false, Ordering::Release);
    }
}

impl Drop for JoinGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.shared.dag.abort.store(true, Ordering::Release);
            drive_as_caller(self.shared, self.generation, self.n, self.job);
            self.close();
        }
    }
}

/// Reserves a slot in the right ready array and stores the task there.
fn publish(d: &DagState, dag: &Dag, t: usize) {
    if dag.caller_only[t] {
        let i = d.caller_tail.fetch_add(1, Ordering::Relaxed) as usize;
        d.caller_ready[i].store(t as u32, Ordering::Release);
    } else {
        let i = d.ready_tail.fetch_add(1, Ordering::Relaxed) as usize;
        d.ready[i].store(t as u32, Ordering::Release);
    }
}

/// Claims the next general ready task of the run `my_generation`, for the
/// thread with `slot`. See `DagState`.
fn try_claim(d: &DagState, slot: usize, my_generation: u32) -> Claim {
    #[cfg(test)]
    tests::maybe_yield_before_claim();
    let cur = d.claim.load(Ordering::Acquire);
    let index = index_of(cur);
    if index == CLOSED || generation_of(cur) != my_generation {
        return Claim::Over;
    }
    let n = d.n.load(Ordering::Relaxed);
    let k = d.k.load(Ordering::Relaxed);
    if index >= n {
        return Claim::Empty;
    }
    let entry = d.ready[index as usize].load(Ordering::Acquire);
    if entry == NONE {
        return Claim::Empty;
    }
    let dag = d.dag_ptr.load(Ordering::Relaxed) as *const Dag<'static>;
    let data = d.task_data.load(Ordering::Relaxed);
    let vtable = d.task_vtable.load(Ordering::Relaxed);
    fence(Ordering::Acquire);
    if slot as u32 > k {
        return Claim::Over;
    }
    if d.claim
        .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Claim::Retry;
    }
    d.claimed.fetch_add(1, Ordering::AcqRel);
    // Reconstructed from the words stored in `run_dag`.
    let task = unsafe {
        std::mem::transmute::<[usize; 2], *const (dyn Fn(usize, usize) + Sync)>([data, vtable])
    };
    Claim::Task(entry as usize, JobPtrs { dag, task })
}

/// Runs task `t` (unless the run is aborted), then releases its successors
/// and counts it finished, last, so `finished == n` means all are done.
fn run_one(s: &Shared, t: usize, slot: usize, job: JobPtrs) {
    let d = &s.dag;
    let (dag, task) = unsafe { (&*job.dag, &*job.task) };
    #[cfg(test)]
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    if !d.abort.load(Ordering::Acquire) && catch_unwind(AssertUnwindSafe(|| task(t, slot))).is_err()
    {
        d.abort.store(true, Ordering::Release);
    }
    for &succ in &dag.successors[t] {
        if d.pending[succ].fetch_sub(1, Ordering::AcqRel) == 1 {
            publish(d, dag, succ);
        }
    }
    #[cfg(test)]
    if slot > 0 {
        s.probe.worker_allocs[slot - 1].fetch_add(
            alloc_counter::thread_alloc_count() - before.0,
            Ordering::Relaxed,
        );
        s.probe.worker_frees[slot - 1].fetch_add(
            alloc_counter::thread_free_count() - before.1,
            Ordering::Relaxed,
        );
    }
    d.finished.fetch_add(1, Ordering::AcqRel);
}

/// The caller's loop: caller-only tasks first (nobody else can run them),
/// then general ones, then waiting for the last to finish.
fn drive_as_caller(s: &Shared, generation: u32, n: u32, job: JobPtrs) {
    let d = &s.dag;
    let mut spins = 0;
    loop {
        let head = d.caller_head.load(Ordering::Relaxed) as usize;
        if head < n as usize {
            let t = d.caller_ready[head].load(Ordering::Acquire);
            if t != NONE {
                d.caller_head.store(head as u32 + 1, Ordering::Relaxed);
                d.claimed.fetch_add(1, Ordering::AcqRel);
                run_one(s, t as usize, 0, job);
                spins = 0;
                continue;
            }
        }
        match try_claim(d, 0, generation) {
            Claim::Task(t, _) => {
                run_one(s, t, 0, job);
                spins = 0;
                continue;
            }
            Claim::Retry => continue,
            Claim::Empty | Claim::Over => {}
        }
        if d.finished.load(Ordering::Acquire) >= n {
            return;
        }
        spin_or_yield(&mut spins);
    }
}

/// A worker's share of the open run: claim and run while unclaimed tasks
/// remain, spinning with yields in between, and return (to park) once all
/// are claimed.
fn drive_as_worker(s: &Shared, slot: usize) {
    let d = &s.dag;
    let cur = d.claim.load(Ordering::Acquire);
    if index_of(cur) == CLOSED {
        return;
    }
    let my_generation = generation_of(cur);
    let mut spins = 0;
    loop {
        match try_claim(d, slot, my_generation) {
            Claim::Task(t, job) => {
                run_one(s, t, slot, job);
                spins = 0;
            }
            Claim::Retry => {}
            Claim::Over => return,
            Claim::Empty => {
                if d.claimed.load(Ordering::Acquire) >= d.n.load(Ordering::Relaxed) {
                    return;
                }
                #[cfg(test)]
                s.probe.worker_spins.fetch_add(1, Ordering::Relaxed);
                spin_or_yield(&mut spins);
            }
        }
    }
}

/// The serial path: seed order first, then successors as they become
/// ready. Allocates only for a graph over `MAX_DAG_TASKS`.
fn run_serial(dag: &Dag, task: &(dyn Fn(usize, usize) + Sync)) -> Result<(), Panicked> {
    let n = dag.in_degree.len();
    let mut stack = [0u32; 2 * MAX_DAG_TASKS];
    let mut heap;
    let buf: &mut [u32] = if n <= MAX_DAG_TASKS {
        &mut stack[..2 * n]
    } else {
        heap = vec![0u32; 2 * n];
        &mut heap
    };
    let (pending, queue) = buf.split_at_mut(n);
    pending.copy_from_slice(dag.in_degree);
    let mut tail = 0;
    for &t in dag.seed_order {
        queue[tail] = t as u32;
        tail += 1;
    }
    let mut head = 0;
    while head < tail {
        let t = queue[head] as usize;
        head += 1;
        if catch_unwind(AssertUnwindSafe(|| task(t, 0))).is_err() {
            return Err(Panicked);
        }
        for &succ in &dag.successors[t] {
            pending[succ] -= 1;
            if pending[succ] == 0 {
                queue[tail] = succ as u32;
                tail += 1;
            }
        }
    }
    Ok(())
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

/// A parked real-time thread that never blocks for long eats its
/// `RLIMIT_RTTIME` budget, so a worker that has not truly slept for this
/// long sleeps with a timeout instead.
const MUST_SLEEP_AFTER: Duration = Duration::from_millis(20);
/// A `park` shorter than this returned at once (a stale unpark token).
const TRULY_SLEPT: Duration = Duration::from_micros(200);
const FORCED_SLEEP: Duration = Duration::from_micros(10);

fn worker_loop(shared: &Arc<Shared>, slot: usize) {
    let mut seen = shared.generation.load(Ordering::Acquire);
    let mut last_true_sleep = Instant::now();
    loop {
        while shared.generation.load(Ordering::Acquire) == seen
            && !shared.shutdown.load(Ordering::Acquire)
        {
            #[cfg(test)]
            shared.probe.parked_now.fetch_add(1, Ordering::SeqCst);
            let before = Instant::now();
            if before.duration_since(last_true_sleep) >= MUST_SLEEP_AFTER {
                std::thread::park_timeout(FORCED_SLEEP);
                last_true_sleep = Instant::now();
            } else {
                std::thread::park();
                let now = Instant::now();
                if now.duration_since(before) >= TRULY_SLEPT {
                    last_true_sleep = now;
                }
            }
            #[cfg(test)]
            shared.probe.parked_now.fetch_sub(1, Ordering::SeqCst);
        }
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        seen = shared.generation.load(Ordering::Acquire);
        run_available_tasks(shared);
        drive_as_worker(shared, slot);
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
    fn pool_size_follows_performance_cores() {
        assert_eq!(pool_size_for(0), 1);
        assert_eq!(pool_size_for(1), 1);
        assert_eq!(pool_size_for(3), 1);
        assert_eq!(pool_size_for(4), 2);
        assert_eq!(pool_size_for(8), 6);
        assert_eq!(pool_size_for(32), 6);
    }

    /// A random acyclic graph (edges only run from lower to higher index),
    /// shaped by `shape`: 0 random, 1 a chain, 2 fan-out, 3 fan-in, 4 diamonds.
    struct TestDag {
        in_degree: Vec<u32>,
        successors: Vec<Vec<usize>>,
        predecessors: Vec<Vec<usize>>,
        caller_only: Vec<bool>,
        seed_order: Vec<usize>,
    }

    fn xorshift(x: &mut u64) -> u64 {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        *x
    }

    fn random_dag(seed: &mut u64, n: usize, shape: u64) -> TestDag {
        let mut edges = std::collections::BTreeSet::new();
        for j in 1..n {
            match shape {
                1 => {
                    edges.insert((j - 1, j));
                }
                2 => {
                    edges.insert((0, j));
                }
                3 if j == n - 1 => {
                    for i in 0..j {
                        edges.insert((i, j));
                    }
                }
                4 if j % 3 == 0 => {
                    edges.insert((j - 2, j));
                    edges.insert((j - 3, j));
                }
                4 => {
                    edges.insert((j - j % 3, j));
                }
                0 => {
                    for _ in 0..1 + xorshift(seed) % 3 {
                        if !xorshift(seed).is_multiple_of(4) {
                            edges.insert((xorshift(seed) as usize % j, j));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut dag = TestDag {
            in_degree: vec![0; n],
            successors: vec![Vec::new(); n],
            predecessors: vec![Vec::new(); n],
            caller_only: (0..n).map(|_| xorshift(seed).is_multiple_of(5)).collect(),
            seed_order: Vec::new(),
        };
        for (a, b) in edges {
            dag.in_degree[b] += 1;
            dag.successors[a].push(b);
            dag.predecessors[b].push(a);
        }
        dag.seed_order = (0..n).filter(|&i| dag.in_degree[i] == 0).collect();
        if xorshift(seed).is_multiple_of(2) {
            dag.seed_order.reverse();
        }
        dag
    }

    impl TestDag {
        fn as_dag(&self) -> Dag<'_> {
            Dag {
                in_degree: &self.in_degree,
                successors: &self.successors,
                caller_only: &self.caller_only,
                seed_order: &self.seed_order,
            }
        }
    }

    /// Runs `dag` and returns how many tasks broke a rule: ran twice, ran
    /// before a predecessor was done, a caller-only one off the caller, or a
    /// slot above `k`. Also checks every task ran.
    fn violations_of_one_run(pool: &ThreadPool, k: usize, dag: &TestDag) -> u32 {
        let n = dag.in_degree.len();
        let done: Vec<AtomicBool> = (0..n).map(|_| AtomicBool::new(false)).collect();
        let bad = AtomicU32::new(0);
        let result = pool.run_dag(k, &dag.as_dag(), &|i, slot| {
            if dag.predecessors[i]
                .iter()
                .any(|&p| !done[p].load(Ordering::Acquire))
                || (dag.caller_only[i] && slot != 0)
                || slot > k
                || done[i].swap(true, Ordering::AcqRel)
            {
                bad.fetch_add(1, Ordering::Relaxed);
            }
        });
        assert_eq!(result, Ok(()));
        assert!(
            done.iter().all(|d| d.load(Ordering::Acquire)),
            "a task never ran"
        );
        bad.load(Ordering::Relaxed)
    }

    #[test]
    fn a_dag_runs_every_task_once_after_its_predecessors() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        for round in 0..300u64 {
            let n = 1 + xorshift(&mut seed) as usize % 64;
            let dag = random_dag(&mut seed, n, round % 5);
            for k in 0..=3 {
                assert_eq!(
                    violations_of_one_run(&pool, k, &dag),
                    0,
                    "round {round} n {n} k {k}"
                );
            }
        }
    }

    #[test]
    fn twenty_thousand_dag_runs_with_yields_lose_nothing() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        YIELD_BEFORE_CLAIM.store(true, Ordering::Relaxed);
        let pool = ThreadPool::new();
        let mut seed = 0x0DDB_A11C_AFE5_EED1u64;
        let dags: Vec<TestDag> = (0..40)
            .map(|i| {
                let n = 2 + xorshift(&mut seed) as usize % 30;
                random_dag(&mut seed, n, i % 5)
            })
            .collect();
        for run in 0..20_000usize {
            let bad = violations_of_one_run(&pool, 1 + run % 3, &dags[run % dags.len()]);
            if bad != 0 {
                YIELD_BEFORE_CLAIM.store(false, Ordering::Relaxed);
                panic!("run {run}: {bad} violations");
            }
        }
        YIELD_BEFORE_CLAIM.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_panicking_task_returns_err_and_the_next_run_is_clean() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 0xFEED_FACE_CAFE_BEEFu64;
        let dag = random_dag(&mut seed, 40, 0);
        for k in 0..=3 {
            let result = pool.run_dag(k, &dag.as_dag(), &|i, _| {
                if i == 7 {
                    // No panic hook output.
                    std::panic::resume_unwind(Box::new("boom"));
                }
            });
            assert_eq!(result, Err(Panicked), "k {k}");
            assert_eq!(violations_of_one_run(&pool, k, &dag), 0, "k {k}");
        }
    }

    static EXEC_THREADS: std::sync::Mutex<Vec<std::thread::ThreadId>> =
        std::sync::Mutex::new(Vec::new());

    unsafe extern "C" fn thread_recording_exec(_plugin: *const ClapPlugin, _index: u32) {
        EXEC_THREADS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(std::thread::current().id());
    }

    #[test]
    fn request_exec_during_a_dag_runs_inline() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        EXEC_THREADS.lock().unwrap().clear();
        let ran_on: std::sync::Mutex<Option<std::thread::ThreadId>> = std::sync::Mutex::new(None);
        let in_degree = [0u32, 1];
        let successors = [vec![1], vec![]];
        let dag = Dag {
            in_degree: &in_degree,
            successors: &successors,
            caller_only: &[false, false],
            seed_order: &[0],
        };
        let result = pool.run_dag(2, &dag, &|i, _| {
            if i == 0 {
                *ran_on.lock().unwrap() = Some(std::thread::current().id());
                pool.execute(std::ptr::null(), thread_recording_exec, 6);
            }
        });
        assert_eq!(result, Ok(()));
        let threads = EXEC_THREADS.lock().unwrap();
        assert_eq!(threads.len(), 6);
        let me = ran_on.lock().unwrap().unwrap();
        assert!(threads.iter().all(|&t| t == me), "all tasks inline");
        assert!(!pool.shared.busy.load(Ordering::SeqCst));
    }

    #[test]
    fn a_second_run_dag_while_busy_runs_serially_on_its_caller() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 99;
        let dag = random_dag(&mut seed, 30, 0);
        pool.shared.busy.store(true, Ordering::SeqCst);
        assert_eq!(violations_of_one_run(&pool, 3, &dag), 0);
        assert_eq!(pool.shared.probe.wakes.load(Ordering::SeqCst), 0);
        pool.shared.busy.store(false, Ordering::SeqCst);
    }

    #[test]
    fn a_graph_over_the_task_cap_runs_serially() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 5;
        let dag = random_dag(&mut seed, MAX_DAG_TASKS + 20, 0);
        assert_eq!(violations_of_one_run(&pool, 0, &dag), 0);
        assert_eq!(violations_of_one_run(&pool, 3, &dag), 0);
        assert_eq!(pool.shared.probe.wakes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn k_zero_wakes_no_worker() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 77;
        let dag = random_dag(&mut seed, 20, 0);
        assert_eq!(violations_of_one_run(&pool, 0, &dag), 0);
        assert_eq!(pool.shared.probe.wakes.load(Ordering::SeqCst), 0);
        let k = pool.worker_count().min(2);
        assert_eq!(violations_of_one_run(&pool, k, &dag), 0);
        assert_eq!(pool.shared.probe.wakes.load(Ordering::SeqCst), k as u32);
    }

    #[test]
    fn workers_park_once_every_task_is_claimed() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let k = pool.worker_count().min(3);
        // A few quick tasks, then a long caller-only one that waits for the test.
        let n = 6;
        let in_degree = vec![0u32; n];
        let successors = vec![Vec::new(); n];
        let mut caller_only = vec![false; n];
        caller_only[n - 1] = true;
        let seed_order: Vec<usize> = (0..n).collect();
        let dag = Dag {
            in_degree: &in_degree,
            successors: &successors,
            caller_only: &caller_only,
            seed_order: &seed_order,
        };
        let release = AtomicBool::new(false);
        let long_started = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let runner = scope.spawn(|| {
                pool.run_dag(k, &dag, &|i, _| {
                    if i == n - 1 {
                        long_started.store(true, Ordering::SeqCst);
                        while !release.load(Ordering::SeqCst) {
                            std::thread::yield_now();
                        }
                    }
                })
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            // Every worker starts parked, so wait for the run to have claimed
            // everything before taking "all parked" to mean they went back.
            while !long_started.load(Ordering::SeqCst)
                || pool.shared.dag.claimed.load(Ordering::SeqCst) < n as u32
                || pool.shared.probe.parked_now.load(Ordering::SeqCst) != pool.worker_count() as u32
            {
                if Instant::now() >= deadline {
                    release.store(true, Ordering::SeqCst);
                    panic!(
                        "workers never parked: {} of {}, claimed {}",
                        pool.shared.probe.parked_now.load(Ordering::SeqCst),
                        pool.worker_count(),
                        pool.shared.dag.claimed.load(Ordering::SeqCst)
                    );
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let spins = pool.shared.probe.worker_spins.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            let spun = pool.shared.probe.worker_spins.load(Ordering::SeqCst) - spins;
            let parked = pool.shared.probe.parked_now.load(Ordering::SeqCst);
            // Released first, so a failure cannot leave the scope waiting.
            release.store(true, Ordering::SeqCst);
            assert!(long_started.load(Ordering::SeqCst));
            assert_eq!(spun, 0, "a worker kept spinning");
            assert_eq!(parked, pool.worker_count() as u32);
            assert_eq!(runner.join().unwrap(), Ok(()));
        });
    }

    #[test]
    fn dag_tasks_allocate_and_free_nothing_on_workers() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 4242;
        let dag = random_dag(&mut seed, 48, 0);
        for _ in 0..500 {
            assert_eq!(violations_of_one_run(&pool, 3, &dag), 0);
        }
        for w in 0..MAX_WORKERS {
            assert_eq!(pool.shared.probe.worker_allocs[w].load(Ordering::SeqCst), 0);
            assert_eq!(pool.shared.probe.worker_frees[w].load(Ordering::SeqCst), 0);
        }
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
