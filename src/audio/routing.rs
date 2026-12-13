//! The block's routing plan and the copies a routed slot reads (sidechain taps, note logs).

use super::*;

/// The routing graph for this block: the master fader ramp, every edge,
/// the rendering order, plugin-delay compensation, and every track's
/// `output` sized for the block. Returns how late the latest path into
/// master is.
pub(super) fn plan_routing(
    tracks: &[Arc<TrackHandle>],
    routes: &[GraphRoutes],
    routing_scratch: &mut RoutingScratch,
    output: &[f32],
    clock: &BlockClock,
    dropouts: &DropoutCounters,
) -> u32 {
    let BlockClock {
        frame_count,
        master,
        ..
    } = *clock;
    let n = tracks.len();
    routing_scratch.ensure_len(n);
    let RoutingScratch {
        out_edges,
        out_gains,
        direct_to_master,
        direct_to_master_gain,
        returns_to,
        note_group,
        feeds_members,
        sidechain_order_edges,
        combined_edges,
        in_edges,
        pos,
        in_degree,
        queue,
        processed,
        order,
        own_latency,
        incoming_max_latency,
        effective_latency,
        compensation,
        sidechain_wait,
        master_gain_curve,
        last_master_gain,
        ..
    } = routing_scratch;
    master_gain_curve.resize(frame_count, 1.0);
    master_gain_curve.fill(1.0);
    *last_master_gain = ramp_gain(master_gain_curve, 0, 1, *last_master_gain, master);

    // Snapshot the routing graph as indices into `tracks`: any track can
    // feed any other, so rendering order is a topological sort.
    for (i, track_routes) in routes.iter().enumerate().take(n) {
        for &(j, gain) in &track_routes.to_tracks {
            out_edges[i].push(j);
            out_gains[i].push(gain / 100.0);
        }
        direct_to_master[i] = track_routes.to_master.is_some();
        direct_to_master_gain[i] = track_routes.to_master.unwrap_or(0.0) / 100.0;
        returns_to[i] = track_routes
            .returns_to
            .and_then(|id| tracks.iter().position(|t| t.id() == id));
        note_group[i] = track_routes.note_group.filter(|&g| g < n && g != i);
        if let Some(g) = note_group[i] {
            feeds_members[g] = true;
        }
    }

    // A sidechain tap needs the same "source before consumer" ordering
    // but must never join `out_edges`: those carry audio into the mix, a
    // sidechain only feeds a detector.
    for (i, track) in tracks.iter().enumerate() {
        track.effects.for_each_sidechain_source(|source_id| {
            if let Some(j) = tracks.iter().position(|t| t.id() == source_id) {
                sidechain_order_edges[j].push(i);
            }
        });
    }
    for i in 0..n {
        combined_edges[i].extend_from_slice(&out_edges[i]);
        combined_edges[i].extend_from_slice(&sidechain_order_edges[i]);
        // The Output Bus renders before the Input Bus whose latency it is aligned to.
        combined_edges[i].extend(returns_to[i]);
    }

    // Kahn's algorithm; anything left in a routing cycle is processed
    // last rather than hanging.
    for edges in combined_edges[..n].iter() {
        for &j in edges {
            in_degree[j] += 1;
        }
    }
    queue.extend((0..n).filter(|&i| in_degree[i] == 0));
    while let Some(i) = queue.pop_front() {
        if processed[i] {
            continue;
        }
        processed[i] = true;
        order.push(i);
        for &j in &combined_edges[i] {
            in_degree[j] = in_degree[j].saturating_sub(1);
            if in_degree[j] == 0 && !processed[j] {
                queue.push_back(j);
            }
        }
    }
    for (i, &done) in processed.iter().enumerate() {
        if !done {
            order.push(i);
        }
    }

    for (p, &i) in order.iter().enumerate() {
        pos[i] = p;
    }
    // The audio edges again, by destination, in the order sources render:
    // a track pulls its inputs from these.
    for &src in order.iter() {
        for (k, &dst) in out_edges[src].iter().enumerate() {
            in_edges[dst].push((src, out_gains[src][k]));
        }
    }

    // Plugin-delay compensation, recomputed every block (cheap, scalar,
    // and needs no invalidation when a plugin's latency changes):
    // effective latency propagates along `out_edges` in topological
    // order, and each track is delayed to its destinations' latest input.
    for (i, track) in tracks.iter().enumerate() {
        // A Group's MIDI chain delays the notes its members play, so it counts as theirs.
        let group_latency =
            note_group[i].map_or(0, |g| tracks[g].midi_effects.total_latency_samples());
        let is_group = feeds_members[i] || routes.get(i).is_some_and(|r| r.is_group);
        track.set_note_link(group_latency, is_group);
        own_latency[i] = track.own_latency();
    }
    // A track whose effect keys on a slower track waits for it: the tap
    // is as late as the source's effective latency.
    let mut wait_for = |i: usize, incoming: u32, effective: &[u32]| -> u32 {
        // A wet file has nothing to wait for: its chain is not running.
        if tracks[i].frozen_mode() == FROZEN_WET {
            return 0;
        }
        let base = tracks[i]
            .instrument_latency_in_use()
            .saturating_add(incoming);
        tracks[i].effects.sidechain_wait(base, |id| {
            let j = tracks.iter().position(|t| t.id() == id)?;
            effective.get(j).copied()
        })
    };
    let master_arrival = compute_latency_compensation_into(
        own_latency,
        order,
        out_edges,
        out_gains,
        direct_to_master,
        returns_to,
        incoming_max_latency,
        effective_latency,
        compensation,
        sidechain_wait,
        &mut wait_for,
        &|i| tracks[i].frozen_mode() == FROZEN_WET,
    );

    // Size every track's output for this block; a rendering track fully
    // overwrites it, so nothing is cleared.
    for track in tracks.iter() {
        track.output.resize(output.len(), dropouts);
    }
    master_arrival
}

/// Resolves a sidechain source id to that track's latest `sidechain_tap`,
/// copied into the caller-owned scratch (no allocation once sized). One
/// scratch is enough: slots run strictly in sequence, and the topological
/// order guarantees the source's tap for this block is already written
/// (Master runs after every track). A busy tap counts in `counters`.
///
/// Returns how late the tap is against the song: the source's effective
/// latency, since the tap is taken after its effects and before the
/// compensation delay.
pub(super) fn copy_sidechain_tap(
    tracks: &[Arc<TrackHandle>],
    effective_latency: &[u32],
    source_id: u64,
    serial: u64,
    block_len: usize,
    scratch: &mut Vec<f32>,
    counters: &DropoutCounters,
) -> Option<u32> {
    let index = tracks.iter().position(|t| t.id() == source_id)?;
    let tap = &tracks[index].sidechain_tap;
    let latency = effective_latency.get(index).copied().unwrap_or(0);
    let copied = tap.read(serial, counters, |tap| {
        if scratch.len() != tap.len() {
            scratch.resize(tap.len(), 0.0);
        }
        scratch.copy_from_slice(tap);
    });
    match copied {
        Read::Fresh(()) => Some(latency),
        // The source did not publish this block (muted, skipped or busy): it
        // keys silence, not its last block repeated. Within the scratch's
        // capacity, so no allocation.
        Read::Stale => {
            scratch.clear();
            scratch.resize(block_len, 0.0);
            Some(latency)
        }
        Read::Busy => None,
    }
}

/// Copies the source track's block of notes into the caller-owned
/// scratch for a slot that takes them (no allocation once sized) and returns
/// how late they are against the song (`TrackHandle::copy_note_log`). `None`
/// when the track wrote no log this block (muted, unlistened, skipped or
/// busy): a note it began must end.
pub(super) fn copy_note_log(
    source: &TrackHandle,
    serial: u64,
    scratch: &mut Vec<crate::note_log::TapEvent>,
    counters: &DropoutCounters,
) -> Option<u32> {
    source.copy_note_log(serial, scratch, counters)
}
