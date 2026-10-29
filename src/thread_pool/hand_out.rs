//! The task-graph hand-out state machine of `ThreadPool::run_dag`: the
//! claim word, the ready arrays and the loops the caller and the workers
//! drive. It touches no OS thread facility (no park, no unpark), so a
//! `loom` model can run it directly (see `loom_model`).

#[cfg(test)]
use super::MAX_WORKERS;
use super::{generation_of, index_of, pack, Dag, CLOSED};
use std::panic::{catch_unwind, AssertUnwindSafe};
use sync::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// The atomics, `fence` and the wait step: loom's under the model build
/// (`--cfg slimphonic_loom`, see `loom_model`), std's otherwise.
#[cfg(not(slimphonic_loom))]
mod sync {
    pub(super) use std::sync::atomic::{
        fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering,
    };

    /// Spin 2000 times, then yield: caller and workers share one real-time
    /// priority, and an equal-priority spinner is never preempted.
    pub(super) fn spin_or_yield(spins: &mut u32) {
        if *spins < 2000 {
            std::hint::spin_loop();
            *spins += 1;
        } else {
            std::thread::yield_now();
        }
    }
}

#[cfg(slimphonic_loom)]
mod sync {
    pub(super) use loom::sync::atomic::{
        fence, AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering,
    };

    /// Every wait step is a scheduling point, or loom would explore an
    /// endless spin.
    pub(super) fn spin_or_yield(_spins: &mut u32) {
        loom::thread::yield_now();
    }
}

use sync::spin_or_yield;

/// `[AtomicU32; N]` all holding `init` (loom's atomics have no `const fn new`).
fn atomics<const N: usize>(init: u32) -> [AtomicU32; N] {
    std::array::from_fn(|_| AtomicU32::new(init))
}

/// The longest graph `run_dag` hands out in parallel; a larger one runs
/// serially on the caller. Small under the loom model to bound its state
/// space.
#[cfg(not(slimphonic_loom))]
pub(crate) const MAX_DAG_TASKS: usize = 256;
#[cfg(slimphonic_loom)]
pub(crate) const MAX_DAG_TASKS: usize = 8;

/// An empty slot of a ready array.
const NONE: u32 = u32::MAX;

/// Everything a worker reads outside a task lives here, in the heap, never
/// in `run_dag`'s stack frame.
///
/// **The hand-out protocol.** `claim` packs `(generation, index)` like
/// `Shared::next`, with the same CLOSED / fence-pair argument: `run_dag`
/// stores `(g+1, CLOSED)`, a Release fence, writes the descriptor
/// (`n`, the invited mask, the job pointers), resets `pending` and both ready arrays and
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
pub(super) struct DagState {
    pub(super) claim: AtomicU64,
    n: AtomicU32,
    /// Bit `slot - 1` set: that worker is invited to the run. Others that
    /// wake anyway claim nothing.
    invited: AtomicU64,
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
    pub(super) claimed: AtomicU32,
    finished: AtomicU32,
    pub(super) abort: AtomicBool,
    #[cfg(test)]
    pub(super) probe: Probe,
}

impl DagState {
    pub(super) fn new() -> Self {
        Self {
            claim: AtomicU64::new(pack(0, CLOSED)),
            n: AtomicU32::new(0),
            invited: AtomicU64::new(0),
            dag_ptr: AtomicUsize::new(0),
            task_data: AtomicUsize::new(0),
            task_vtable: AtomicUsize::new(0),
            pending: atomics(0),
            ready: atomics(NONE),
            ready_tail: AtomicU32::new(0),
            caller_ready: atomics(NONE),
            caller_tail: AtomicU32::new(0),
            caller_head: AtomicU32::new(0),
            claimed: AtomicU32::new(0),
            finished: AtomicU32::new(0),
            abort: AtomicBool::new(false),
            #[cfg(test)]
            probe: Probe::default(),
        }
    }
}

/// What tests read back from the pool.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Probe {
    /// Workers unparked by `run_dag`.
    pub(super) wakes: std::sync::atomic::AtomicU32,
    /// Workers unparked by `execute`.
    pub(super) exec_wakes: std::sync::atomic::AtomicU32,
    /// Workers inside `park` right now.
    pub(super) parked_now: std::sync::atomic::AtomicU32,
    /// Spin or yield rounds of a worker waiting for work in a graph run.
    pub(super) worker_spins: std::sync::atomic::AtomicU32,
    /// Allocations and frees on each worker (index = slot - 1) while it ran
    /// graph tasks.
    pub(super) worker_allocs: [std::sync::atomic::AtomicUsize; MAX_WORKERS],
    pub(super) worker_frees: [std::sync::atomic::AtomicUsize; MAX_WORKERS],
}

/// The job pointers of one graph run, valid while its `run_dag` is on the
/// stack.
#[derive(Clone, Copy)]
pub(super) struct JobPtrs {
    pub(super) dag: *const Dag<'static>,
    pub(super) task: *const (dyn Fn(usize, usize) + Sync),
}

const _: () = assert!(
    std::mem::size_of::<*const (dyn Fn(usize, usize) + Sync)>() == 2 * std::mem::size_of::<usize>()
);

enum Claim {
    Task(usize, JobPtrs),
    /// Lost the exchange; look again.
    Retry,
    /// Nothing ready right now.
    Empty,
    /// No run is open, or it is not the one this thread joined.
    Over,
}

/// Opens a run of `dag` on `d` for the workers in the `invited` mask, the way `run_dag` does: close
/// the claim word, write the descriptor, seed the ready arrays, open the
/// claim word. The caller keeps `dag` and `task` alive until the run is
/// drained (`JoinGuard`).
pub(super) fn open_run(
    d: &DagState,
    invited: u64,
    dag: &Dag,
    task: &(dyn Fn(usize, usize) + Sync),
) -> (u32, JobPtrs) {
    let n = dag.in_degree.len();
    let generation = generation_of(d.claim.load(Ordering::Relaxed)).wrapping_add(1);
    d.claim.store(pack(generation, CLOSED), Ordering::Relaxed);
    fence(Ordering::Release);
    // Lifetimes erased: the join guard keeps this frame alive until
    // every claimed task is done.
    // The cast only widens the lifetime, which clippy does not see.
    #[allow(clippy::unnecessary_cast)]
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
    d.invited.store(invited, Ordering::Relaxed);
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
    (generation, job)
}

/// Reserves a slot in the right ready array and stores the task there.
pub(super) fn publish(d: &DagState, dag: &Dag, t: usize) {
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
    #[cfg(all(test, not(slimphonic_loom)))]
    super::tests::maybe_yield_before_claim();
    let cur = d.claim.load(Ordering::Acquire);
    let index = index_of(cur);
    if index == CLOSED || generation_of(cur) != my_generation {
        return Claim::Over;
    }
    let n = d.n.load(Ordering::Relaxed);
    let invited = d.invited.load(Ordering::Relaxed);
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
    if slot > 0 && invited >> (slot - 1) & 1 == 0 {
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
fn run_one(d: &DagState, t: usize, slot: usize, job: JobPtrs) {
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
        d.probe.worker_allocs[slot - 1].fetch_add(
            alloc_counter::thread_alloc_count() - before.0,
            Ordering::Relaxed,
        );
        d.probe.worker_frees[slot - 1].fetch_add(
            alloc_counter::thread_free_count() - before.1,
            Ordering::Relaxed,
        );
    }
    d.finished.fetch_add(1, Ordering::AcqRel);
}

/// The caller's loop: caller-only tasks first (nobody else can run them),
/// then general ones, then waiting for the last to finish.
pub(super) fn drive_as_caller(d: &DagState, generation: u32, n: u32, job: JobPtrs) {
    let mut spins = 0;
    loop {
        let head = d.caller_head.load(Ordering::Relaxed) as usize;
        if head < n as usize {
            let t = d.caller_ready[head].load(Ordering::Acquire);
            if t != NONE {
                d.caller_head.store(head as u32 + 1, Ordering::Relaxed);
                d.claimed.fetch_add(1, Ordering::AcqRel);
                run_one(d, t as usize, 0, job);
                spins = 0;
                continue;
            }
        }
        match try_claim(d, 0, generation) {
            Claim::Task(t, _) => {
                run_one(d, t, 0, job);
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
pub(super) fn drive_as_worker(d: &DagState, slot: usize) {
    let cur = d.claim.load(Ordering::Acquire);
    if index_of(cur) == CLOSED {
        return;
    }
    let my_generation = generation_of(cur);
    let mut spins = 0;
    loop {
        match try_claim(d, slot, my_generation) {
            Claim::Task(t, job) => {
                run_one(d, t, slot, job);
                spins = 0;
            }
            Claim::Retry => {}
            Claim::Over => return,
            Claim::Empty => {
                if d.claimed.load(Ordering::Acquire) >= d.n.load(Ordering::Relaxed) {
                    return;
                }
                #[cfg(test)]
                d.probe.worker_spins.fetch_add(1, Ordering::Relaxed);
                spin_or_yield(&mut spins);
            }
        }
    }
}
