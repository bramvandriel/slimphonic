//! A list-scheduling model of rendering the track graph on several threads,
//! fed with measured per-track costs (`bench_mix_callback_phases`). Pure
//! arithmetic, so it has its own tests.

/// Edges that run forward in `order`, `edges[from]` listing `to`: the
/// acyclic part of the engine's graph (a routing cycle is broken where
/// `plan_routing` breaks it).
pub(super) fn forward_edges(order: &[usize], edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut position = vec![usize::MAX; edges.len()];
    for (p, &track) in order.iter().enumerate() {
        position[track] = p;
    }
    edges
        .iter()
        .enumerate()
        .map(|(from, to)| {
            to.iter()
                .copied()
                .filter(|&t| position[from] < position[t])
                .collect()
        })
        .collect()
}

/// For each task, the cost of the longest chain that starts at it.
fn remaining_paths(costs_ns: &[u64], edges: &[Vec<usize>]) -> Vec<u64> {
    let n = costs_ns.len();
    let mut in_degree = vec![0usize; n];
    for to in edges {
        for &t in to {
            in_degree[t] += 1;
        }
    }
    let mut topo: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();
    let mut head = 0;
    while head < topo.len() {
        let i = topo[head];
        head += 1;
        for &t in &edges[i] {
            in_degree[t] -= 1;
            if in_degree[t] == 0 {
                topo.push(t);
            }
        }
    }
    assert_eq!(topo.len(), n, "the graph handed to the model has a cycle");
    let mut remaining = vec![0u64; n];
    for &i in topo.iter().rev() {
        let after = edges[i].iter().map(|&t| remaining[t]).max().unwrap_or(0);
        remaining[i] = costs_ns[i] + after;
    }
    remaining
}

/// The longest chain of tasks, ns.
pub(super) fn critical_path_ns(costs_ns: &[u64], edges: &[Vec<usize>]) -> u64 {
    remaining_paths(costs_ns, edges)
        .into_iter()
        .max()
        .unwrap_or(0)
}

/// Time to render the graph with the caller plus `workers` helpers: the
/// caller starts at 0, each worker `wake_ns` later; a task (`costs_ns[i]`)
/// is ready once every task with an edge into it is done; the free thread
/// takes the ready task with the longest chain after it. `edges[i]` lists
/// the tasks that wait for `i` and must be acyclic. The result is
/// `serial_ns` (the parts that cannot be shared) plus the makespan.
pub(super) fn modelled_makespan(
    costs_ns: &[u64],
    serial_ns: u64,
    edges: &[Vec<usize>],
    workers: usize,
    wake_ns: u64,
) -> u64 {
    let n = costs_ns.len();
    let priority = remaining_paths(costs_ns, edges);
    let mut waiting_on = vec![0usize; n];
    for to in edges {
        for &t in to {
            waiting_on[t] += 1;
        }
    }
    // When each task's last predecessor finished; set as predecessors are
    // scheduled.
    let mut ready_at = vec![0u64; n];
    let mut ready: Vec<usize> = (0..n).filter(|&i| waiting_on[i] == 0).collect();
    let mut free_at: Vec<u64> = std::iter::once(0)
        .chain(std::iter::repeat_n(wake_ns, workers))
        .collect();
    let mut makespan = 0;
    for _ in 0..n {
        let thread = (0..free_at.len()).min_by_key(|&t| free_at[t]).unwrap();
        // The thread's turn comes when it is free, or when the first task
        // becomes ready if that is later.
        let earliest = ready.iter().map(|&i| ready_at[i]).min().unwrap();
        let now = free_at[thread].max(earliest);
        let pick = ready
            .iter()
            .copied()
            .filter(|&i| ready_at[i] <= now)
            .max_by_key(|&i| (priority[i], std::cmp::Reverse(i)))
            .unwrap();
        ready.retain(|&i| i != pick);
        let finish = now + costs_ns[pick];
        free_at[thread] = finish;
        makespan = makespan.max(finish);
        for &t in &edges[pick] {
            ready_at[t] = ready_at[t].max(finish);
            waiting_on[t] -= 1;
            if waiting_on[t] == 0 {
                ready.push(t);
            }
        }
    }
    serial_ns + makespan
}

/// How many workers decision 16 would wake for a chunk: `total_ns` the sum
/// of the track costs, `budget_ns` the chunk's real-time length, `wake_ns`
/// the measured wake p99, `ready_at_start` the tasks with no predecessor,
/// `cap` the pool size.
pub(super) fn workers_picked(
    total_ns: u64,
    budget_ns: u64,
    wake_ns: u64,
    ready_at_start: usize,
    cap: usize,
) -> usize {
    let target = budget_ns as f64 * 0.40;
    let usable = target - wake_ns as f64;
    if usable <= 0.0 || total_ns as f64 <= target || ready_at_start < 2 {
        return 0;
    }
    cap.min((total_ns as f64 / usable).ceil() as usize - 1)
}

#[test]
fn modelled_makespan_of_two_independent_equal_tasks_halves_the_time_on_one_worker_with_no_wake() {
    let edges = vec![vec![], vec![]];
    assert_eq!(modelled_makespan(&[100, 100], 0, &edges, 0, 0), 200);
    assert_eq!(modelled_makespan(&[100, 100], 0, &edges, 1, 0), 100);
}

#[test]
fn modelled_makespan_of_a_chain_gets_no_speedup_from_more_workers() {
    let edges = vec![vec![1], vec![2], vec![]];
    for workers in 0..=6 {
        assert_eq!(
            modelled_makespan(&[100, 50, 70], 0, &edges, workers, 0),
            220
        );
    }
    assert_eq!(critical_path_ns(&[100, 50, 70], &edges), 220);
}

#[test]
fn modelled_makespan_ignores_a_worker_that_wakes_too_late() {
    let edges = vec![vec![], vec![]];
    assert_eq!(modelled_makespan(&[100, 100], 0, &edges, 1, 500), 200);
    assert_eq!(modelled_makespan(&[100, 100], 0, &edges, 1, 40), 140);
}

#[test]
fn modelled_makespan_adds_the_serial_part() {
    let edges = vec![vec![], vec![]];
    assert_eq!(modelled_makespan(&[100, 100], 30, &edges, 1, 0), 130);
}

#[test]
fn modelled_makespan_of_a_join_waits_for_the_slower_branch() {
    // 0 and 1 feed 2; 0 is the long one.
    let edges = vec![vec![2], vec![2], vec![]];
    let costs = [100, 20, 10];
    assert_eq!(modelled_makespan(&costs, 0, &edges, 1, 0), 110);
    assert_eq!(critical_path_ns(&costs, &edges), 110);
}

#[test]
fn modelled_makespan_starts_the_longest_chain_first() {
    // Three independent tasks, 0 heads a chain of 100: with two threads
    // the chain starts at once, the short ones share the other thread.
    let edges = vec![vec![3], vec![], vec![], vec![]];
    let costs = [50, 40, 40, 50];
    assert_eq!(modelled_makespan(&costs, 0, &edges, 1, 0), 100);
}

#[test]
fn forward_edges_drop_the_edge_that_closes_a_cycle() {
    let edges = vec![vec![1], vec![0, 2], vec![]];
    assert_eq!(
        forward_edges(&[0, 1, 2], &edges),
        vec![vec![1], vec![2], vec![]]
    );
}

#[test]
fn workers_picked_follows_decision_16() {
    // 5333 us budget, target 2133 us.
    let budget = 5_333_000;
    assert_eq!(
        workers_picked(2_000_000, budget, 0, 8, 6),
        0,
        "fits one thread"
    );
    assert_eq!(workers_picked(4_000_000, budget, 0, 8, 6), 1);
    assert_eq!(
        workers_picked(4_000_000, budget, 0, 1, 6),
        0,
        "one ready task"
    );
    assert_eq!(
        workers_picked(4_000_000, budget, 2_200_000, 8, 6),
        0,
        "wake eats the target"
    );
    assert_eq!(workers_picked(40_000_000, budget, 0, 8, 3), 3, "capped");
}
