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
    compute_latency_compensation_with_returns(
        own_latency,
        order,
        out_edges,
        &unit_gains(out_edges),
        to_master,
        &vec![None; own_latency.len()],
    )
}

/// Every edge at gain 1.
#[cfg(test)]
pub(super) fn unit_gains(out_edges: &[Vec<usize>]) -> Vec<Vec<f32>> {
    out_edges.iter().map(|e| vec![1.0; e.len()]).collect()
}

/// `compute_latency_compensation` with the edges' gains and the Output Buses' latency-only edges.
#[cfg(test)]
pub(super) fn compute_latency_compensation_with_returns(
    own_latency: &[u32],
    order: &[usize],
    out_edges: &[Vec<usize>],
    out_gains: &[Vec<f32>],
    to_master: &[bool],
    returns_to: &[Option<usize>],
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
        out_gains,
        to_master,
        returns_to,
        &mut incoming_max_latency,
        &mut effective_latency,
        &mut compensation,
        &mut sidechain_wait,
        &mut |_, _, _| 0,
        &|_| false,
    );
    compensation
}

/// Whether the edge `src` -> `dst` runs forward in the processing order: `dst` renders after
/// `src`, so it reads `src`'s audio this block. `pos[i]` is track `i`'s place in that order.
pub(super) fn is_forward_edge(pos: &[usize], src: usize, dst: usize) -> bool {
    pos[src] < pos[dst]
}

/// Allocation-free form used per block: the three output slices are
/// caller-owned and pre-sized; the first two must be zero-filled. Returns
/// how late the latest path arrives at master.
///
/// A track feeding other tracks is delayed to the latest input arriving
/// at them, so a Bus or Group sums its sources aligned and its own
/// latency then adds once; the tracks going only to master or by gain-0 routes
/// (`out_gains`) are delayed to the latest path into master. One delay per track: a track feeding
/// tracks with different input latencies, or a track *and* master, is
/// aligned for the latest of its destinations only (a known limitation).
///
/// `returns_to[i]` is the Input Bus an Output Bus returns to through the
/// hardware: a latency-only edge. It lines the Output Bus up with the other
/// sources of that Input Bus (whose own latency holds the round trip) and
/// never carries audio, so an Output Bus with a return is not a Master sink.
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
    out_gains: &[Vec<f32>],
    to_master: &[bool],
    returns_to: &[Option<usize>],
    incoming_max_latency: &mut [u32],
    effective_latency: &mut [u32],
    compensation: &mut [u32],
    sidechain_wait: &mut [u32],
    wait_for: &mut dyn FnMut(usize, u32, &[u32]) -> u32,
    ignores_input: &dyn Fn(usize) -> bool,
) -> u32 {
    // A route at gain 0 (a sidechain rope, a notes-only route) carries no audio, so the
    // track it reaches is not late for it; a slot that listens waits through `wait_for`.
    // Accepted edge case: an audio cable dragged to exactly 0 is a rope from here on; the
    // receiver's latency steps. A Master edge at gain 0 (a Reference's computed cable) still
    // counts: `to_master` is not filtered.
    let audible = |i: usize| {
        out_edges[i]
            .iter()
            .zip(&out_gains[i])
            .filter(|&(_, &gain)| gain > 0.0)
            .map(|(&j, _)| j)
    };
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
        // This still counts a loop's back edge (old behaviour, pinned by the golden digests);
        // the waits in `render_track` do not.
        for j in audible(i).chain(returns_to[i]) {
            incoming_max_latency[j] = incoming_max_latency[j].max(effective_latency[i]);
        }
    }
    let mut master_arrival = 0;
    for i in 0..compensation.len().min(out_edges.len()) {
        compensation[i] = audible(i)
            .chain(returns_to[i])
            .map(|j| incoming_max_latency[j].saturating_sub(effective_latency[i]))
            .max()
            .unwrap_or(0);
        if to_master[i] {
            master_arrival =
                master_arrival.max(effective_latency[i].saturating_add(compensation[i]));
        }
    }
    for i in 0..compensation.len().min(out_edges.len()) {
        if audible(i).next().is_none() && returns_to[i].is_none() {
            compensation[i] = master_arrival.saturating_sub(effective_latency[i]);
        }
    }
    master_arrival
}

#[cfg(test)]
mod tests;
