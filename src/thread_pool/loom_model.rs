//! A `loom` model of `run_dag`'s hand-out (`hand_out.rs`): every thread
//! interleaving and every allowed stale read of the claim word, ready
//! arrays and successor counters, for small graphs, so ordering mistakes
//! that a stress test never provokes on x86 are found. Compiled only under
//! `--cfg slimphonic_loom` (a custom cfg: a plain `--cfg loom` would also
//! switch code paths in our dependencies), where `hand_out` takes its
//! atomics from loom and `MAX_DAG_TASKS` is 8.
//!
//! The model opens a run with `open_run`, the code `run_dag` runs, and
//! drives it with `drive_as_caller` on the model's main thread and
//! `drive_as_worker` on two `loom` threads, with no OS park or unpark: a
//! loom flag (Release store / Acquire load) stands in for the generation
//! bump and the wake. `JoinGuard::close` is repeated by hand.
//!
//! Search bound: loom's `preemption_bound`, the number of times it may
//! preempt a thread that could have kept running. The state space grows
//! steeply with it and with the workers (a diamond with two workers: about
//! 2 million interleavings at bound 1, far beyond an hour at bound 2), so two
//! configurations run: two workers at bound 1 (every race between two
//! workers and the caller that needs one forced switch) and one worker at
//! bound 3 (deeper schedules, two threads). Anything needing more switches
//! than that is not covered.

use super::hand_out::{drive_as_caller, drive_as_worker, open_run, DagState};
use super::{pack, Dag, CLOSED};
use loom::sync::atomic::{AtomicU32, Ordering};
use loom::sync::Arc;
use std::sync::atomic::{AtomicUsize as StdAtomicUsize, Ordering as StdOrdering};

/// `(workers, preemption bound)`; see the module doc.
const CONFIGS: [(usize, usize); 2] = [(2, 1), (1, 3)];

struct Graph {
    in_degree: Vec<u32>,
    successors: Vec<Vec<usize>>,
    caller_only: Vec<bool>,
    seed_order: Vec<usize>,
}

/// 0 -> 1, 2 -> 3.
fn diamond(caller_only: &[usize]) -> Graph {
    graph(
        vec![0, 1, 1, 2],
        vec![vec![1, 2], vec![3], vec![3], vec![]],
        caller_only,
    )
}

/// 0 -> 1 -> 2.
fn chain(caller_only: &[usize]) -> Graph {
    graph(vec![0, 1, 1], vec![vec![1], vec![2], vec![]], caller_only)
}

fn graph(in_degree: Vec<u32>, successors: Vec<Vec<usize>>, caller_only: &[usize]) -> Graph {
    let n = in_degree.len();
    let seed_order = (0..n).filter(|&t| in_degree[t] == 0).collect();
    Graph {
        in_degree,
        successors,
        caller_only: (0..n).map(|t| caller_only.contains(&t)).collect(),
        seed_order,
    }
}

/// Runs the model once per explored interleaving; returns how many.
/// Every task checks that all its predecessors are done and that it runs
/// once; a caller-only task checks it runs on slot 0. `panics` names a task
/// that unwinds: nothing downstream of it may run, and every thread still
/// returns.
fn explore(g: Graph, panics: Option<usize>, workers: usize, bound: usize) -> usize {
    static ITERATIONS: StdAtomicUsize = StdAtomicUsize::new(0);
    ITERATIONS.store(0, StdOrdering::Relaxed);
    let g = std::sync::Arc::new(g);
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(bound);
    builder.check(move || {
        ITERATIONS.fetch_add(1, StdOrdering::Relaxed);
        let n = g.in_degree.len();
        let d = Arc::new(DagState::new());
        let start = Arc::new(AtomicU32::new(0));
        let done: Arc<Vec<AtomicU32>> = Arc::new((0..n).map(|_| AtomicU32::new(0)).collect());
        let mut preds = vec![vec![]; n];
        for (t, succs) in g.successors.iter().enumerate() {
            for &s in succs {
                preds[s].push(t);
            }
        }
        // Relaxed on purpose: the protocol alone must make a predecessor's
        // completion visible to its successor.
        let task = {
            let done = done.clone();
            let g = g.clone();
            move |t: usize, slot: usize| {
                for &p in &preds[t] {
                    assert_eq!(
                        done[p].load(Ordering::Relaxed),
                        1,
                        "task {t} ran before {p}"
                    );
                }
                assert_eq!(
                    done[t].fetch_add(1, Ordering::Relaxed),
                    0,
                    "task {t} ran twice"
                );
                if g.caller_only[t] {
                    assert_eq!(slot, 0, "caller-only task {t} left the caller");
                }
                if panics == Some(t) {
                    // No panic hook output, once per interleaving.
                    std::panic::resume_unwind(Box::new(()));
                }
            }
        };
        let dag = Dag {
            in_degree: &g.in_degree,
            successors: &g.successors,
            caller_only: &g.caller_only,
            seed_order: &g.seed_order,
        };

        let threads: Vec<_> = (1..=workers)
            .map(|slot| {
                let (d, start) = (d.clone(), start.clone());
                // no settings on this thread: a loom model of the pool
                loom::thread::spawn(move || {
                    while start.load(Ordering::Acquire) == 0 {
                        loom::thread::yield_now();
                    }
                    drive_as_worker(&d, slot);
                })
            })
            .collect();

        let (generation, job) = open_run(&d, (1u64 << workers) - 1, &dag, &task);
        start.store(1, Ordering::Release);
        drive_as_caller(&d, generation, n as u32, job);
        let aborted = d.abort.load(Ordering::Acquire);
        d.claim.store(
            pack(generation, CLOSED),
            std::sync::atomic::Ordering::Release,
        );
        for w in threads {
            w.join().unwrap();
        }

        match panics {
            None => {
                assert!(!aborted);
                for (t, c) in done.iter().enumerate() {
                    assert_eq!(c.load(Ordering::Relaxed), 1, "task {t} did not run");
                }
            }
            Some(p) => {
                assert!(aborted);
                assert_eq!(done[p].load(Ordering::Relaxed), 1);
                let mut downstream = g.successors[p].clone();
                while let Some(t) = downstream.pop() {
                    assert_eq!(
                        done[t].load(Ordering::Relaxed),
                        0,
                        "task {t} ran after a panic"
                    );
                    downstream.extend(&g.successors[t]);
                }
            }
        }
    });
    ITERATIONS.load(StdOrdering::Relaxed)
}

/// Run by hand (it takes about ten minutes and compiles loom):
///
/// `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="--cfg slimphonic_loom" cargo test --release loom_ -- --ignored --nocapture`
///
/// (that variable, not `RUSTFLAGS`, which would drop `.cargo/config.toml`'s
/// target flags). A diamond and a chain, each with and without a
/// caller-only task in the middle.
#[test]
#[ignore]
fn loom_dag_hand_out_runs_every_task_once_in_order() {
    for (workers, bound) in CONFIGS {
        for (name, make) in [
            ("diamond", (|| diamond(&[])) as fn() -> Graph),
            ("diamond, task 1 caller-only", || diamond(&[1])),
            ("chain", || chain(&[])),
            ("chain, task 1 caller-only", || chain(&[1])),
        ] {
            let runs = explore(make(), None, workers, bound);
            println!("{name} ({workers} workers, bound {bound}): {runs} interleavings");
        }
    }
}

/// A task that panics aborts the run: its downstream tasks are skipped and
/// the caller and every worker still return.
#[test]
#[ignore]
fn loom_dag_panic_aborts_and_every_thread_terminates() {
    for (workers, bound) in CONFIGS {
        for panicking in [0, 1] {
            let runs = explore(diamond(&[2]), Some(panicking), workers, bound);
            println!(
                "diamond, task {panicking} panics ({workers} workers, bound {bound}): \
                 {runs} interleavings"
            );
        }
    }
}
