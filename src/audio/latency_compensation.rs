//! Plugin-delay compensation arithmetic: how late each track's output is delayed so every path lines up.

/// Plugin-delay-compensation arithmetic, pure so it has a direct unit
/// test. `own_latency[i]` is track `i`'s instrument + chain latency,
/// `order` a topological order of the routing graph, `out_edges[i]` the
/// tracks `i` feeds, `to_master[i]` whether it also goes to master.
/// Returns how many samples each track's final output must be delayed so
/// every path into a Bus or Group, and into master, lines up.
/// Test-only wrapper over `compute_latency_compensation_into`.
#[cfg(test)]
pub(super) fn compute_latency_compensation(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    to_master: &[bool],
) -> Vec<u32> {
    let n = own_latency.len();
    let mut incoming_max_latency = vec![0u32; n];
    let mut effective_latency = vec![0u32; n];
    let mut compensation = vec![0u32; n];
    let mut sidechain_wait = vec![0u32; n];
    compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        to_master,
        &mut incoming_max_latency,
        &mut effective_latency,
        &mut compensation,
        &mut sidechain_wait,
        &mut |_, _, _| 0,
        &|_| false,
    );
    compensation
}

/// Allocation-free form used per block: the three output slices are
/// caller-owned and pre-sized; the first two must be zero-filled. Returns
/// how late the latest path arrives at master.
///
/// A track feeding other tracks is delayed to the latest input arriving
/// at them, so a Bus or Group sums its sources aligned and its own
/// latency then adds once; the tracks going only to master are delayed
/// to the latest path into master. One delay per track: a track feeding
/// tracks with different input latencies, or a track *and* master, is
/// aligned for the latest of its destinations only (a known limitation).
///
/// `wait_for(track, incoming_max_latency, effective_latency_so_far)` says how
/// long a track's input has to wait for the sidechain sources of its
/// effects (they come before it in `order`); the answer is kept in
/// `sidechain_wait` and counts as part of the track's latency.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_latency_compensation_into(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    to_master: &[bool],
    incoming_max_latency: &mut [u32],
    effective_latency: &mut [u32],
    compensation: &mut [u32],
    sidechain_wait: &mut [u32],
    wait_for: &mut dyn FnMut(usize, u32, &[u32]) -> u32,
    ignores_input: &dyn Fn(usize) -> bool,
) -> u32 {
    for &i in order {
        // A wet-frozen track folds nothing in: what routes to it is not
        // part of its lateness.
        if ignores_input(i) {
            incoming_max_latency[i] = 0;
        }
        sidechain_wait[i] = wait_for(i, incoming_max_latency[i], effective_latency);
        effective_latency[i] = own_latency[i]
            .saturating_add(incoming_max_latency[i])
            .saturating_add(sidechain_wait[i]);
        for &j in &out_edges[i] {
            incoming_max_latency[j] = incoming_max_latency[j].max(effective_latency[i]);
        }
    }
    let mut master_arrival = 0;
    for (i, edges) in out_edges.iter().enumerate().take(compensation.len()) {
        compensation[i] = edges
            .iter()
            .map(|&j| incoming_max_latency[j].saturating_sub(effective_latency[i]))
            .max()
            .unwrap_or(0);
        if to_master[i] {
            master_arrival =
                master_arrival.max(effective_latency[i].saturating_add(compensation[i]));
        }
    }
    for (i, edges) in out_edges.iter().enumerate().take(compensation.len()) {
        if edges.is_empty() {
            compensation[i] = master_arrival.saturating_sub(effective_latency[i]);
        }
    }
    master_arrival
}

#[cfg(test)]
mod tests;
