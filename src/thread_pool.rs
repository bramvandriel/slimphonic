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

use crate::audio_backend::worker_context::WorkerContext;
use crate::lock::LockIgnorePoison;
use clap_abi::ClapPlugin;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod hand_out;
#[cfg(slimphonic_loom)]
mod loom_model;
pub(crate) use hand_out::MAX_DAG_TASKS;
use hand_out::{drive_as_caller, drive_as_worker, open_run, DagState, JobPtrs};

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
/// generation in the high bits makes ABA impossible. (A separate `fetch_add`
/// index reset per job would let a worker preempted between loading job
/// N's descriptor and its `fetch_add` claim index 0 of job N+1 and run it
/// with plugin N's `exec`.)
struct Shared {
    /// Bumped once per job; a worker parks until it changes.
    generation: AtomicU32,
    /// See the protocol above.
    next: AtomicU64,
    exec: AtomicUsize,
    plugin_ptr: AtomicUsize,
    num_tasks: AtomicU32,
    remaining: AtomicU32,
    /// A job is in flight. A second concurrent `execute` (two plugins'
    /// `request_exec` on different graph workers) runs inline instead.
    busy: AtomicBool,
    shutdown: AtomicBool,
    dag: DagState,
    /// The context workers join, set by the engine when a stream opens.
    /// Only workers read it, after they park and outside any session, so
    /// the lock never sits on the callback's path; the generation beside
    /// it is the lock-free "is mine stale" check.
    context: Mutex<WorkerContext>,
    context_generation: AtomicU64,
    /// Slots up to this number may ask for real-time; the rest never do.
    wanted_realtime: AtomicUsize,
    /// Per worker (slot - 1): the generation it joined and its state,
    /// packed by `pack_slot`. One word, so `run_dag` never reads a state
    /// from one join and a generation from another.
    slots: [AtomicU64; MAX_WORKERS],
    /// The late-wake check (plan decision 19): a graph run's invited workers
    /// should arrive within `late_after_ns` (0: unchecked) of `woken_at_ns`
    /// (ns since `epoch`); those that did set their bit in `on_time`.
    epoch: Instant,
    woken_at_ns: AtomicU64,
    late_after_ns: AtomicU64,
    on_time: AtomicU64,
    /// Per worker (slot - 1): when it arrived for the current graph run, ns
    /// since `epoch` (0: not yet), for the cause log.
    arrived_ns: [AtomicU64; MAX_WORKERS],
    /// The workers the last graph run invited, one bit per worker.
    last_invited: AtomicU64,
    /// The last graph run had an invited worker arrive late.
    last_run_late: AtomicBool,
    /// Tests: worker 1 sleeps this long (ns) after waking for a graph run.
    #[cfg(test)]
    delay_first_worker_ns: AtomicU64,
}

impl Shared {
    fn now_ns(&self) -> u64 {
        self.epoch.elapsed().as_nanos() as u64
    }

    /// A worker woken for graph run `run` (the `generation` it saw): on time
    /// unless the check is off, it came later than `late_after_ns`, or the
    /// pool has moved on to another run, whose wake time it must not be
    /// judged against.
    fn note_arrival(&self, slot: usize, run: u32) {
        #[cfg(test)]
        if slot == 1 {
            let delay = self.delay_first_worker_ns.load(Ordering::Relaxed);
            if delay > 0 {
                std::thread::sleep(Duration::from_nanos(delay));
            }
        }
        let now = self.now_ns();
        self.arrived_ns[slot - 1].store(now.max(1), Ordering::Relaxed);
        let late_after = self.late_after_ns.load(Ordering::Relaxed);
        if late_after == 0 {
            return;
        }
        let woken_at = self.woken_at_ns.load(Ordering::Acquire);
        if self.generation.load(Ordering::Acquire) == run
            && now.saturating_sub(woken_at) <= late_after
        {
            self.on_time.fetch_or(1 << (slot - 1), Ordering::AcqRel);
        }
    }
}

/// A worker's state in its `Shared::slots` word. Only `SLOT_READY` with the
/// current context generation is invited to a graph run.
const SLOT_REJOINING: u64 = 0;
const SLOT_READY: u64 = 1;
/// Never granted real-time, or demoted since; stays so until the next
/// context generation.
const SLOT_NOT_REALTIME: u64 = 2;

fn pack_slot(generation: u64, state: u64) -> u64 {
    (generation << 2) | state
}

fn slot_is_ready(word: u64, context_generation: u64) -> bool {
    word == pack_slot(context_generation, SLOT_READY)
}

/// A graph of tasks `0..n`: `in_degree[i]` predecessors still to finish
/// before `i` may start, `successors[i]` the tasks that wait on `i`.
/// `seed_order` lists the tasks with in-degree 0, in the order they are
/// offered; a `caller_only` task never leaves the calling thread. The graph
/// must be acyclic, or `run_dag` never returns.
pub(crate) struct Dag<'a> {
    pub(crate) in_degree: &'a [u32],
    pub(crate) successors: &'a [Vec<usize>],
    pub(crate) caller_only: &'a [bool],
    pub(crate) seed_order: &'a [usize],
}

/// A task of a `run_dag` panicked; the unclaimed ones were skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Panicked;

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
pub(crate) const MAX_WORKERS: usize = 6;

/// Two performance cores stay free of real-time work (the GUI, plugin
/// windows, MIDI), at least one worker so a small box still gets a pool.
pub(crate) fn pool_size_for(performance_cores: usize) -> usize {
    performance_cores.saturating_sub(2).clamp(1, MAX_WORKERS)
}

impl ThreadPool {
    /// `pool_size_for(performance cores)` workers (the calling thread
    /// pitches in as one more).
    pub fn new() -> Self {
        Self::with_context(WorkerContext::platform_default())
    }

    /// A pool whose workers start in `context`.
    fn with_context(context: WorkerContext) -> Self {
        Self::with_context_and_workers(
            context,
            pool_size_for(crate::platform::cpu::performance_cores()),
        )
    }

    /// Tests: worker `i` (0-based) counts as not real-time in the current
    /// context, as a failed join or a demotion leaves it, so a run invites
    /// the workers after it.
    #[cfg(test)]
    pub(crate) fn leave_out_worker(&self, i: usize) {
        self.wait_until_joined();
        let generation = self.shared.context_generation.load(Ordering::Acquire);
        self.shared.slots[i].store(pack_slot(generation, SLOT_NOT_REALTIME), Ordering::Release);
    }

    /// A test pool with exactly `workers` (at most `MAX_WORKERS`) workers.
    #[cfg(test)]
    pub(crate) fn with_workers(workers: usize) -> Self {
        Self::with_context_and_workers(WorkerContext::platform_default(), workers)
    }

    fn with_context_and_workers(context: WorkerContext, worker_count: usize) -> Self {
        debug_assert!(worker_count <= MAX_WORKERS);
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
            context_generation: AtomicU64::new(context.generation),
            // A real pool asks for nothing until the mixer says how many it can use.
            wanted_realtime: AtomicUsize::new(if cfg!(test) { usize::MAX } else { 0 }),
            context: Mutex::new(context),
            slots: std::array::from_fn(|_| AtomicU64::new(pack_slot(0, SLOT_REJOINING))),
            epoch: Instant::now(),
            woken_at_ns: AtomicU64::new(0),
            late_after_ns: AtomicU64::new(0),
            on_time: AtomicU64::new(0),
            arrived_ns: std::array::from_fn(|_| AtomicU64::new(0)),
            last_invited: AtomicU64::new(0),
            last_run_late: AtomicBool::new(false),
            #[cfg(test)]
            delay_first_worker_ns: AtomicU64::new(0),
        });
        let workers = (0..worker_count)
            .map(|i| {
                let shared = shared.clone();
                // no settings on this thread: runs plugin work only
                std::thread::Builder::new()
                    .name(format!("clap-thread-pool-{i}"))
                    .spawn(move || {
                        crate::rt_priority::enable_flush_denormals();
                        worker_loop(&shared, i + 1)
                    })
                    .expect("failed to spawn a clap.thread-pool worker thread")
            })
            .collect();
        let pool = Self { shared, workers };
        // Tests assume the workers are in from the start; a real pool
        // never waits for the D-Bus round trips of the first joins.
        #[cfg(test)]
        pool.wait_until_joined();
        pool
    }

    /// Publishes the context of a newly opened stream and wakes every
    /// worker to rejoin it. Call it from the GUI or engine thread, outside
    /// a graph run: a worker woken inside one still claims nothing until
    /// its rejoin is done, but the join (a D-Bus round trip) is slow.
    /// Workers not yet through the rejoin are not invited to graphs.
    pub(crate) fn set_worker_context(&self, context: WorkerContext) {
        let s = &*self.shared;
        {
            let mut current = s.context.lock_ignore_poison();
            // Streams of two engines can publish out of order.
            if context.generation <= current.generation {
                return;
            }
            // Inside the lock, so a worker that reads the new context
            // also finds this generation.
            s.context_generation
                .store(context.generation, Ordering::Release);
            *current = context;
        }
        s.generation.fetch_add(1, Ordering::Release);
        for w in &self.workers {
            w.thread().unpark();
        }
    }

    /// How many workers (the first `n` slots) may ask for real-time: the
    /// mixer's need, so the real-time allowance goes to threads it can use.
    /// A change makes every worker rejoin.
    pub(crate) fn set_wanted_realtime(&self, n: usize) {
        if self.shared.wanted_realtime.swap(n, Ordering::AcqRel) != n {
            self.rejoin_workers();
        }
    }

    /// The workers that should be real-time: the wanted count, within the pool.
    pub(crate) fn wanted_realtime(&self) -> usize {
        self.shared
            .wanted_realtime
            .load(Ordering::Acquire)
            .min(self.workers.len())
    }

    /// Publishes the current context again under a new generation, so every
    /// worker rejoins and a refused one asks again.
    pub(crate) fn rejoin_workers(&self) {
        let mut context = self.shared.context.lock_ignore_poison().clone();
        // Streams draw from the same counter, so this stays below theirs to come.
        context.generation =
            crate::audio_backend::worker_context::next_generation().max(context.generation + 1);
        self.set_worker_context(context);
    }

    /// After a Stop: asks again for the workers RealtimeKit refused. Never
    /// while playing (a join is a D-Bus round trip); true if it did.
    pub(crate) fn retry_refused_realtime(&self, playing: bool) -> bool {
        if playing || self.real_time_workers() >= self.wanted_realtime() {
            return false;
        }
        self.rejoin_workers();
        true
    }

    /// Workers that are real-time in the current context: the ones
    /// `run_dag` may invite.
    pub(crate) fn real_time_workers(&self) -> usize {
        let generation = self.shared.context_generation.load(Ordering::Acquire);
        self.shared.slots[..self.workers.len()]
            .iter()
            .filter(|slot| slot_is_ready(slot.load(Ordering::Acquire), generation))
            .count()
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
                crate::lock::as_audio_thread(|| unsafe { exec(plugin_ptr, i) });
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
        // Only real-time workers run plugin tasks (a priority inversion for
        // the waiting caller otherwise); with none ready the caller runs all.
        let context = s.context_generation.load(Ordering::Acquire);
        for (w, slot) in self.workers.iter().zip(&s.slots) {
            if slot_is_ready(slot.load(Ordering::Acquire), context) {
                #[cfg(test)]
                s.dag.probe.exec_wakes.fetch_add(1, Ordering::Relaxed);
                w.thread().unpark();
            }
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
    /// Runs every task of `dag` once, each after all its predecessors, on
    /// the caller (slot 0) and up to `k` workers (slots `1..=k`);
    /// `task(index, slot)`. Returns after every task is done or skipped:
    /// `Err` if one panicked (the unclaimed ones are skipped, the pool is
    /// clean for the next run). With `k == 0`, a graph over `MAX_DAG_TASKS`
    /// or another job in flight, everything runs serially on the caller in
    /// a topological order, waking nobody; a plugin's `request_exec`
    /// arriving while a graph runs executes inline for the same reason.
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
        s.last_run_late.store(false, Ordering::Relaxed);
        s.last_invited.store(0, Ordering::Relaxed);
        let invited = self.invite(k);
        if invited == 0
            || n > MAX_DAG_TASKS
            || s.busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return run_serial(dag, task);
        }
        s.on_time.store(0, Ordering::Relaxed);
        s.last_invited.store(invited, Ordering::Relaxed);
        for arrived in &s.arrived_ns {
            arrived.store(0, Ordering::Relaxed);
        }
        let woken_at = s.now_ns();
        s.woken_at_ns.store(woken_at, Ordering::Release);
        let (generation, job) = open_run(&s.dag, invited, dag, task);
        s.generation.fetch_add(1, Ordering::Release);
        let mut guard = JoinGuard {
            shared: s,
            generation,
            n: n as u32,
            job,
            armed: true,
        };
        for (i, w) in self.workers.iter().enumerate() {
            if invited >> i & 1 == 1 {
                #[cfg(test)]
                s.dag.probe.wakes.fetch_add(1, Ordering::Relaxed);
                w.thread().unpark();
            }
        }
        let panicked = guard.finish();
        // A worker not here yet is late only once the run outlasted the limit;
        // a run that ended sooner cannot tell.
        let late_after = s.late_after_ns.load(Ordering::Relaxed);
        if late_after > 0 && s.now_ns().saturating_sub(woken_at) > late_after {
            let missing = invited & !s.on_time.load(Ordering::Acquire);
            s.last_run_late.store(missing != 0, Ordering::Relaxed);
        }
        if panicked {
            Err(Panicked)
        } else {
            Ok(())
        }
    }

    /// How long after a graph run's wake its workers count as late; 0 turns
    /// the check off.
    pub(crate) fn set_late_after_ns(&self, ns: u64) {
        self.shared.late_after_ns.store(ns, Ordering::Relaxed);
    }

    /// Whether the last `run_dag` had an invited worker arrive late.
    pub(crate) fn last_run_was_late(&self) -> bool {
        self.shared.last_run_late.load(Ordering::Relaxed)
    }

    /// After `run_dag` returns: how many workers the last graph run invited,
    /// and in `out` each worker's arrival in ns after the run's wake
    /// (`u32::MAX` if it was not invited or had not arrived). Never allocates.
    pub(crate) fn last_run_arrivals(&self, out: &mut [u32; MAX_WORKERS]) -> usize {
        let s = &*self.shared;
        let invited = s.last_invited.load(Ordering::Relaxed);
        let woken_at = s.woken_at_ns.load(Ordering::Acquire);
        for (i, slot) in out.iter_mut().enumerate() {
            let arrived = s.arrived_ns[i].load(Ordering::Relaxed);
            *slot = if invited >> i & 1 == 1 && arrived != 0 {
                arrived
                    .saturating_sub(woken_at)
                    .min(u64::from(u32::MAX - 1)) as u32
            } else {
                u32::MAX
            };
        }
        invited.count_ones() as usize
    }

    /// Tests: worker 1 sleeps `delay` after every wake for a graph run.
    #[cfg(test)]
    pub(crate) fn delay_first_worker(&self, delay: Duration) {
        self.shared
            .delay_first_worker_ns
            .store(delay.as_nanos() as u64, Ordering::Relaxed);
    }
}

impl ThreadPool {
    /// The bitmask (bit = slot - 1) of up to `k` workers that are real-time
    /// in the current context.
    fn invite(&self, k: usize) -> u64 {
        let generation = self.shared.context_generation.load(Ordering::Acquire);
        let mut mask = 0;
        let mut chosen = 0;
        for (i, slot) in self.shared.slots[..self.workers.len()].iter().enumerate() {
            if chosen == k {
                break;
            }
            if slot_is_ready(slot.load(Ordering::Acquire), generation) {
                mask |= 1 << i;
                chosen += 1;
            }
        }
        mask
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
        drive_as_caller(&self.shared.dag, self.generation, self.n, self.job);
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
            drive_as_caller(&self.shared.dag, self.generation, self.n, self.job);
            self.close();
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
    pub(crate) fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Workers unparked by graph runs so far.
    #[cfg(test)]
    pub(crate) fn probe_wakes(&self) -> u32 {
        self.shared.dag.probe.wakes.load(Ordering::SeqCst)
    }

    /// Allocations and frees each worker made while running graph tasks.
    #[cfg(test)]
    pub(crate) fn probe_worker_allocs_and_frees(&self) -> (usize, usize) {
        let p = &self.shared.dag.probe;
        (
            p.worker_allocs
                .iter()
                .map(|a| a.load(Ordering::SeqCst))
                .sum(),
            p.worker_frees
                .iter()
                .map(|a| a.load(Ordering::SeqCst))
                .sum(),
        )
    }

    /// Whether a graph run or a plugin job is in flight.
    #[cfg(test)]
    pub(crate) fn probe_busy(&self) -> bool {
        self.shared.busy.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn worker_context_generation(&self) -> u64 {
        self.shared.context_generation.load(Ordering::Acquire)
    }

    /// Until no worker is mid-join (a bounded wait, for a stuck worker).
    #[cfg(test)]
    fn wait_until_joined(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            // Every worker has rejoined the current generation: a worker that
            // has not noticed it yet still shows its old, settled word.
            let generation = self.shared.context_generation.load(Ordering::Acquire);
            let settled = self.shared.slots[..self.workers.len()].iter().all(|slot| {
                let word = slot.load(Ordering::Acquire);
                word & 3 != SLOT_REJOINING && word >> 2 == generation
            });
            if settled {
                return;
            }
            std::thread::yield_now();
        }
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
        crate::lock::as_audio_thread(|| unsafe { exec(plugin_ptr, index) });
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
    let mut joined = None;
    // Joins the current context before the first park.
    refresh_membership(shared, slot, &mut joined);
    let mut seen = shared.generation.load(Ordering::Acquire);
    let mut last_true_sleep = Instant::now();
    loop {
        while shared.generation.load(Ordering::Acquire) == seen
            && !shared.shutdown.load(Ordering::Acquire)
        {
            #[cfg(test)]
            shared.dag.probe.parked_now.fetch_add(1, Ordering::SeqCst);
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
            shared.dag.probe.parked_now.fetch_sub(1, Ordering::SeqCst);
        }
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        seen = shared.generation.load(Ordering::Acquire);
        let ready = refresh_membership(shared, slot, &mut joined);
        if ready {
            run_available_tasks(shared);
            shared.note_arrival(slot, seen);
            drive_as_worker(&shared.dag, slot);
            // A demotion during the run shows before the next one invites us.
            refresh_membership(shared, slot, &mut joined);
        }
    }
    if let Some(context) = joined {
        context.leave();
    }
    crate::platform::rt::demote_current_thread();
}

/// Brings this worker's slot word up to date, outside any graph run: joins
/// the pool's current context if it is newer than the one joined (leaving
/// the old), else checks the thread is still real-time. True if the worker
/// may take graph tasks.
fn refresh_membership(shared: &Shared, slot: usize, joined: &mut Option<WorkerContext>) -> bool {
    let word = &shared.slots[slot - 1];
    let wanted = shared.context_generation.load(Ordering::Acquire);
    if joined.as_ref().is_none_or(|c| c.generation != wanted) {
        // Asked before `leave`: a test context's leave clears the flag.
        let was_realtime = crate::platform::rt::is_current_thread_realtime();
        let old = word.load(Ordering::Relaxed) >> 2;
        word.store(pack_slot(old, SLOT_REJOINING), Ordering::Release);
        if let Some(old) = joined.take() {
            old.leave();
        }
        let context = shared.context.lock_ignore_poison().clone();
        // A failed join counts as not real-time; a slot the mixer cannot use never asks.
        let state = if slot > shared.wanted_realtime.load(Ordering::Acquire) {
            // Only here and at exit: `leave` runs on every rejoin, and a
            // demotion there would make each one a RealtimeKit request.
            if was_realtime {
                crate::platform::rt::demote_current_thread();
            }
            SLOT_NOT_REALTIME
        } else if context.join().is_realtime() {
            SLOT_READY
        } else {
            SLOT_NOT_REALTIME
        };
        word.store(pack_slot(context.generation, state), Ordering::Release);
        *joined = Some(context);
        return state == SLOT_READY;
    }
    let current = word.load(Ordering::Relaxed);
    if current & 3 == SLOT_READY && !crate::platform::rt::is_current_thread_realtime() {
        word.store(
            pack_slot(current >> 2, SLOT_NOT_REALTIME),
            Ordering::Release,
        );
        return false;
    }
    current & 3 == SLOT_READY
}

/// Tests of other modules: workers yield at random before claiming, which
/// widens the windows a hand-out race needs.
#[cfg(test)]
pub(crate) fn inject_yields_before_claims(on: bool) {
    tests::YIELD_BEFORE_CLAIM.store(on, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Set by the stress test: claimers randomly yield before claiming,
    /// which widens the window the old protocol's race needed.
    pub(super) static YIELD_BEFORE_CLAIM: AtomicBool = AtomicBool::new(false);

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

    #[test]
    fn a_worker_arriving_for_an_earlier_run_is_not_credited_on_time_for_the_current_one() {
        let pool = ThreadPool::with_workers(1);
        let s = &*pool.shared;
        s.late_after_ns.store(u64::MAX / 2, Ordering::Relaxed);
        let run = s.generation.load(Ordering::Acquire);
        s.note_arrival(1, run);
        assert_eq!(s.on_time.load(Ordering::Acquire), 1, "its own run: on time");
        // The next run opened and cleared the bits; the worker still comes for the old one.
        s.on_time.store(0, Ordering::Relaxed);
        s.generation.fetch_add(1, Ordering::Release);
        s.note_arrival(1, run);
        assert_eq!(
            s.on_time.load(Ordering::Acquire),
            0,
            "another run: not credited"
        );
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
        assert_eq!(pool.shared.dag.probe.wakes.load(Ordering::SeqCst), 0);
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
        assert_eq!(pool.shared.dag.probe.wakes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn k_zero_wakes_no_worker() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let mut seed = 77;
        let dag = random_dag(&mut seed, 20, 0);
        assert_eq!(violations_of_one_run(&pool, 0, &dag), 0);
        assert_eq!(pool.shared.dag.probe.wakes.load(Ordering::SeqCst), 0);
        let k = pool.worker_count().min(2);
        assert_eq!(violations_of_one_run(&pool, k, &dag), 0);
        assert_eq!(pool.shared.dag.probe.wakes.load(Ordering::SeqCst), k as u32);
    }

    #[test]
    fn a_worker_that_wakes_past_the_limit_marks_the_run_late() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::with_workers(2);
        pool.set_late_after_ns(10_000_000);
        // Eight 4 ms tasks: the run outlasts the 10 ms limit either way.
        let spin = Duration::from_millis(4);
        run_wide(&pool, 1, 8, spin, &|_, _| {});
        assert!(
            !pool.last_run_was_late(),
            "a worker that wakes at once is on time"
        );
        pool.delay_first_worker(Duration::from_millis(30));
        run_wide(&pool, 1, 8, spin, &|_, _| {});
        assert!(pool.last_run_was_late(), "worker 1 slept 30 ms");
        pool.set_late_after_ns(0);
        run_wide(&pool, 1, 8, spin, &|_, _| {});
        assert!(!pool.last_run_was_late(), "the check is off");
        pool.delay_first_worker(Duration::ZERO);
    }

    #[test]
    fn the_pool_reports_each_invited_workers_arrival_after_a_run() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::with_workers(3);
        let mut arrivals = [0u32; MAX_WORKERS];
        run_wide(&pool, 2, 8, Duration::from_millis(4), &|_, _| {});
        assert_eq!(pool.last_run_arrivals(&mut arrivals), 2);
        let arrived = arrivals.iter().filter(|&&a| a != u32::MAX).count();
        assert_eq!(arrived, 2, "the two invited workers arrived: {arrivals:?}");
        run_wide(&pool, 0, 8, Duration::ZERO, &|_, _| {});
        assert_eq!(pool.last_run_arrivals(&mut arrivals), 0);
        assert!(arrivals.iter().all(|&a| a == u32::MAX), "none invited");
    }

    #[test]
    fn a_run_shorter_than_the_limit_is_never_late() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::with_workers(2);
        pool.set_late_after_ns(50_000_000);
        pool.delay_first_worker(Duration::from_millis(5));
        run_wide(&pool, 1, 2, Duration::ZERO, &|_, _| {});
        assert!(
            !pool.last_run_was_late(),
            "ended before the limit: cannot tell"
        );
        pool.delay_first_worker(Duration::ZERO);
    }

    /// Runs `n` independent tasks over up to `k` workers; each spins about
    /// `spin` first so the workers get a chance to claim some.
    fn run_wide(
        pool: &ThreadPool,
        k: usize,
        n: usize,
        spin: Duration,
        body: &(dyn Fn(usize, usize) + Sync),
    ) {
        let in_degree = vec![0u32; n];
        let successors = vec![Vec::new(); n];
        let caller_only = vec![false; n];
        let seed_order: Vec<usize> = (0..n).collect();
        let dag = Dag {
            in_degree: &in_degree,
            successors: &successors,
            caller_only: &caller_only,
            seed_order: &seed_order,
        };
        let result = pool.run_dag(k, &dag, &|i, slot| {
            let start = Instant::now();
            while start.elapsed() < spin {
                std::hint::spin_loop();
            }
            body(i, slot);
        });
        assert_eq!(result, Ok(()));
    }

    fn wait_for(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn only_the_wanted_workers_ask_for_real_time() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::with_workers(4);
        assert_eq!(pool.real_time_workers(), 4);
        pool.set_wanted_realtime(2);
        wait_for("two workers to stay real-time", || {
            pool.real_time_workers() == 2
        });
        assert_eq!(pool.wanted_realtime(), 2);
        let generation = pool.worker_context_generation();
        pool.set_wanted_realtime(2);
        assert_eq!(pool.worker_context_generation(), generation, "unchanged");
        pool.set_wanted_realtime(100);
        wait_for("every worker to ask", || pool.real_time_workers() == 4);
        assert_eq!(pool.wanted_realtime(), 4, "within the pool");
    }

    #[test]
    fn a_wanted_change_does_not_re_request_realtime_for_kept_workers() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let requests = Arc::new(AtomicU32::new(0));
        let pool = ThreadPool::with_context_and_workers(
            WorkerContext::counting_test(1, requests.clone()),
            4,
        );
        wait_for("four workers to join", || pool.real_time_workers() == 4);
        assert_eq!(requests.load(Ordering::SeqCst), 4);
        for wanted in [2, 3, 4] {
            pool.set_wanted_realtime(wanted);
            wait_for("the wanted workers to be ready", || {
                pool.real_time_workers() == wanted
            });
            pool.wait_until_joined();
        }
        // 4 -> 2 asks nobody; 2 -> 3 and 3 -> 4 one worker each.
        assert_eq!(requests.load(Ordering::SeqCst), 4 + 1 + 1);
        let before = requests.load(Ordering::SeqCst);
        pool.set_wanted_realtime(2);
        wait_for("two workers to stay ready", || {
            pool.real_time_workers() == 2
        });
        pool.rejoin_workers();
        pool.rejoin_workers();
        wait_for("the rejoins to settle", || pool.real_time_workers() == 2);
        pool.wait_until_joined();
        assert_eq!(requests.load(Ordering::SeqCst), before, "kept workers");
    }

    #[test]
    fn a_worker_no_longer_wanted_leaves_real_time() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let requests = Arc::new(AtomicU32::new(0));
        let pool = ThreadPool::with_context_and_workers(
            WorkerContext::counting_test(1, requests.clone()),
            3,
        );
        wait_for("three workers to join", || pool.real_time_workers() == 3);
        pool.set_wanted_realtime(1);
        wait_for("two workers to step down", || pool.real_time_workers() == 1);
        // Real-time count 1 alone can show before the others noticed the change.
        pool.wait_until_joined();
        let before = requests.load(Ordering::SeqCst);
        pool.set_wanted_realtime(3);
        wait_for("every worker to ask again", || {
            pool.real_time_workers() == 3
        });
        assert_eq!(
            requests.load(Ordering::SeqCst) - before,
            2,
            "the two that left real time raise again, the kept one does not"
        );
    }

    static EXEC_RAN_ON: std::sync::Mutex<Vec<std::thread::ThreadId>> =
        std::sync::Mutex::new(Vec::new());

    unsafe extern "C" fn exec_noting_its_thread(_plugin: *const ClapPlugin, _index: u32) {
        EXEC_RAN_ON
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(std::thread::current().id());
        std::thread::sleep(Duration::from_micros(300));
    }

    #[test]
    fn exec_tasks_skip_non_realtime_workers() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        EXEC_RAN_ON.lock().unwrap().clear();
        let pool = ThreadPool::with_workers(3);
        for i in 0..3 {
            pool.leave_out_worker(i);
        }
        // Stray wake-ups, as a rejoin or another job would send them.
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    pool.shared.generation.fetch_add(1, Ordering::Release);
                    for w in &pool.workers {
                        w.thread().unpark();
                    }
                    std::thread::sleep(Duration::from_micros(100));
                }
            });
            for _ in 0..20 {
                pool.execute(std::ptr::null(), exec_noting_its_thread, 16);
            }
            stop.store(true, Ordering::Relaxed);
        });
        let threads = EXEC_RAN_ON.lock().unwrap();
        assert_eq!(threads.len(), 20 * 16);
        let caller = std::thread::current().id();
        assert!(
            threads.iter().all(|&t| t == caller),
            "only the caller ran tasks"
        );
    }

    #[test]
    fn exec_with_no_ready_worker_runs_inline_and_unparks_nobody() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        EXEC_RAN_ON.lock().unwrap().clear();
        let pool = ThreadPool::with_context_and_workers(WorkerContext::failing_test(1), 3);
        pool.wait_until_joined();
        assert_eq!(pool.real_time_workers(), 0);
        pool.execute(std::ptr::null(), exec_noting_its_thread, 8);
        assert_eq!(pool.shared.dag.probe.exec_wakes.load(Ordering::SeqCst), 0);
        let threads = EXEC_RAN_ON.lock().unwrap();
        assert_eq!(threads.len(), 8);
        assert!(threads.iter().all(|&t| t == std::thread::current().id()));
        drop(threads);
        let ready = ThreadPool::with_workers(3);
        ready.execute(std::ptr::null(), exec_noting_its_thread, 8);
        assert_eq!(
            ready.shared.dag.probe.exec_wakes.load(Ordering::SeqCst),
            3,
            "ready workers are woken"
        );
    }

    #[test]
    fn a_stop_retries_refused_workers_once_and_never_while_playing() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let refused = ThreadPool::with_context_and_workers(WorkerContext::failing_test(1), 3);
        assert_eq!(refused.real_time_workers(), 0);
        let generation = refused.worker_context_generation();
        assert!(!refused.retry_refused_realtime(true), "playing");
        assert_eq!(refused.worker_context_generation(), generation);
        assert!(refused.retry_refused_realtime(false), "stopped");
        assert!(refused.worker_context_generation() > generation);
        let granted = ThreadPool::with_workers(3);
        let generation = granted.worker_context_generation();
        assert!(!granted.retry_refused_realtime(false), "nothing refused");
        assert_eq!(granted.worker_context_generation(), generation);
    }

    #[test]
    fn demoted_worker_is_never_invited_and_rejoins_on_next_context() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let workers = pool.worker_count();
        assert_eq!(pool.real_time_workers(), workers);
        let demoted = AtomicUsize::new(0);
        for _ in 0..500 {
            run_wide(&pool, workers, 8, Duration::from_micros(200), &|_, slot| {
                if slot > 0
                    && demoted
                        .compare_exchange(0, slot, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                {
                    crate::platform::rt::force_demote_current_thread();
                }
            });
            if demoted.load(Ordering::SeqCst) != 0 {
                break;
            }
        }
        let demoted = demoted.load(Ordering::SeqCst);
        assert_ne!(demoted, 0, "a worker took a task");
        wait_for("the demotion to show", || {
            pool.real_time_workers() == workers - 1
        });

        let ran_on_demoted = AtomicU32::new(0);
        for _ in 0..100 {
            run_wide(&pool, workers, 8, Duration::from_micros(50), &|_, slot| {
                if slot == demoted {
                    ran_on_demoted.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        assert_eq!(ran_on_demoted.load(Ordering::SeqCst), 0);
        assert_eq!(pool.real_time_workers(), workers - 1);

        let next = pool.worker_context_generation() + 1;
        pool.set_worker_context(WorkerContext::new(
            next,
            crate::audio_backend::worker_context::WorkerContextKind::Test,
        ));
        wait_for("every worker to rejoin", || {
            pool.real_time_workers() == workers
        });
        for _ in 0..500 {
            run_wide(&pool, workers, 8, Duration::from_micros(200), &|_, slot| {
                if slot == demoted {
                    ran_on_demoted.fetch_add(1, Ordering::SeqCst);
                }
            });
            if ran_on_demoted.load(Ordering::SeqCst) != 0 {
                break;
            }
        }
        assert_ne!(
            ran_on_demoted.load(Ordering::SeqCst),
            0,
            "it is invited again"
        );
    }

    #[test]
    fn new_context_makes_every_worker_rejoin_before_its_next_session() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        let workers = pool.worker_count();
        let mut generation = pool.worker_context_generation();
        let ran_on_workers = AtomicU32::new(0);
        let stale = AtomicU32::new(0);
        for _ in 0..50 {
            generation += 1;
            pool.set_worker_context(WorkerContext::new(
                generation,
                crate::audio_backend::worker_context::WorkerContextKind::Test,
            ));
            // The very next session, with no wait for the rejoin.
            run_wide(&pool, workers, 8, Duration::from_micros(100), &|_, slot| {
                if slot > 0 {
                    ran_on_workers.fetch_add(1, Ordering::SeqCst);
                    let joined = crate::audio_backend::worker_context::test_joined_generation();
                    if joined != Some(generation) {
                        stale.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
        }
        assert_eq!(
            stale.load(Ordering::SeqCst),
            0,
            "a worker ran on an old context"
        );
        assert_ne!(
            ran_on_workers.load(Ordering::SeqCst),
            0,
            "workers took tasks"
        );
        wait_for("every worker to rejoin", || {
            pool.real_time_workers() == workers
        });
    }

    #[test]
    fn worker_pinned_to_callers_cpu_still_finishes_while_caller_waits() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = Arc::new(ThreadPool::new());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let runner = {
            let pool = pool.clone();
            std::thread::spawn(move || {
                let cpu = crate::platform::rt::current_cpu();
                crate::platform::rt::pin_current_thread_to(cpu);
                let pinned_worker_ran = AtomicU32::new(0);
                for _ in 0..300 {
                    run_wide(
                        &pool,
                        pool.worker_count(),
                        6,
                        Duration::from_micros(300),
                        &|_, slot| {
                            if slot > 0 {
                                crate::platform::rt::pin_current_thread_to(cpu);
                                pinned_worker_ran.fetch_add(1, Ordering::SeqCst);
                            }
                        },
                    );
                    if pinned_worker_ran.load(Ordering::SeqCst) >= 20 {
                        break;
                    }
                }
                done_tx
                    .send(pinned_worker_ran.load(Ordering::SeqCst))
                    .unwrap();
            })
        };
        let ran = done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the graph finished with a worker sharing the caller's CPU");
        runner.join().unwrap();
        assert!(ran > 0, "a pinned worker took tasks");
    }

    #[test]
    fn failed_join_counts_as_not_realtime() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::with_context(WorkerContext::failing_test(3));
        assert_eq!(pool.real_time_workers(), 0);
        let ran_on_worker = AtomicU32::new(0);
        for _ in 0..20 {
            run_wide(
                &pool,
                pool.worker_count(),
                8,
                Duration::from_micros(100),
                &|_, slot| {
                    if slot > 0 {
                        ran_on_worker.fetch_add(1, Ordering::SeqCst);
                    }
                },
            );
        }
        assert_eq!(ran_on_worker.load(Ordering::SeqCst), 0);
        assert_eq!(pool.shared.dag.probe.wakes.load(Ordering::SeqCst), 0);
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
                || pool.shared.dag.probe.parked_now.load(Ordering::SeqCst)
                    != pool.worker_count() as u32
            {
                if Instant::now() >= deadline {
                    release.store(true, Ordering::SeqCst);
                    panic!(
                        "workers never parked: {} of {}, claimed {}",
                        pool.shared.dag.probe.parked_now.load(Ordering::SeqCst),
                        pool.worker_count(),
                        pool.shared.dag.claimed.load(Ordering::SeqCst)
                    );
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let spins = pool.shared.dag.probe.worker_spins.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            let spun = pool.shared.dag.probe.worker_spins.load(Ordering::SeqCst) - spins;
            let parked = pool.shared.dag.probe.parked_now.load(Ordering::SeqCst);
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
            assert_eq!(
                pool.shared.dag.probe.worker_allocs[w].load(Ordering::SeqCst),
                0
            );
            assert_eq!(
                pool.shared.dag.probe.worker_frees[w].load(Ordering::SeqCst),
                0
            );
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
        coordination_bench(&ThreadPool::new(), "every worker ready");
    }

    /// The same with `wanted_realtime` 0: no worker is ready, so `execute`
    /// wakes nobody and runs every task on the caller.
    #[test]
    #[ignore = "benchmark: run by hand with --release -- --ignored --nocapture"]
    fn bench_thread_pool_coordination_no_ready_workers() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let pool = ThreadPool::new();
        pool.set_wanted_realtime(0);
        wait_for("the workers to step down", || pool.real_time_workers() == 0);
        coordination_bench(&pool, "no worker ready");
    }

    fn coordination_bench(pool: &ThreadPool, label: &str) {
        println!(
            "[bench] thread pool ({label}), {} workers + the caller, µs per block (median / worst of 400)",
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
