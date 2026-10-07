//! The routing graph's one cycle check (plan `20261007-GroupingUngrouping`,
//! invariant 4): every routing edit asks `would_create_cycle` first and is
//! rejected, with a message, if the answer is yes. The audio engine copes
//! with a cycle (`plan_routing` processes what's left in one last), but a
//! loop is never what the user meant and makes its tracks' order, and so
//! their sound, arbitrary. Also the reroute a deleted Bus leaves behind.

use crate::{RouteEdge, RouteTarget};

/// Whether a connection `from` -> `to` would close a loop in `edges`
/// (every existing connection as `(source, destination)` track ids:
/// routes at any gain, a Mixer "Sidechain to this track" gain-0 route
/// included, plus effect sidechain taps). A track routed to itself is a
/// loop too.
pub(crate) fn would_create_cycle(edges: &[(u64, u64)], from: u64, to: u64) -> bool {
    from == to || reaches(edges, to, from)
}

/// Whether `to` is reachable from `from` along `edges`.
pub(crate) fn reaches(edges: &[(u64, u64)], from: u64, to: u64) -> bool {
    let mut seen = vec![from];
    let mut stack = vec![from];
    while let Some(node) = stack.pop() {
        for &(a, b) in edges {
            if a == node && !seen.contains(&b) {
                if b == to {
                    return true;
                }
                seen.push(b);
                stack.push(b);
            }
        }
    }
    false
}

/// What `reroute_around` did, for the status bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct RerouteReport {
    /// Connections now going to the deleted tracks' own targets.
    pub(crate) rerouted: usize,
    /// Connections dropped because the source already went there.
    pub(crate) merged: usize,
    /// Connections dropped because they would have made a loop.
    pub(crate) skipped_loops: usize,
}

/// The surviving tracks' routes once the tracks in `deleted` are gone,
/// with every connection into a deleted track (one of `rerouted`'s, the
/// buses) sent on to that track's own targets instead (plan 1.5): through
/// a chain of deleted buses to wherever the last one went, at the
/// product of the gains along the way, so a gain-0 sidechain route stays
/// a sidechain. A connection into a deleted track not in `rerouted` just
/// goes. A rerouted connection the source already has is merged into it
/// (the existing gain kept); one that would close a loop is left out.
/// `routes` is every track's id and routes, top to bottom; `taps` the
/// effect sidechain taps as `(source, consumer)`, which count for loops.
/// Returns each surviving track's new routes, in the same order.
pub(crate) fn reroute_around(
    routes: &[(u64, Vec<RouteEdge>)],
    deleted: &[u64],
    rerouted: &[u64],
    taps: &[(u64, u64)],
) -> (Vec<(u64, Vec<RouteEdge>)>, RerouteReport) {
    let routes_of = |id: u64| {
        routes
            .iter()
            .find(|(t, _)| *t == id)
            .map(|(_, r)| r.as_slice())
            .unwrap_or(&[])
    };
    // Where a connection into deleted bus `bus` at `gain` ends up.
    fn resolve<'a>(
        routes_of: &dyn Fn(u64) -> &'a [RouteEdge],
        deleted: &[u64],
        bus: u64,
        gain: f32,
        visiting: &mut Vec<u64>,
        out: &mut Vec<RouteEdge>,
    ) {
        if visiting.contains(&bus) {
            return;
        }
        visiting.push(bus);
        for edge in routes_of(bus) {
            let g = gain * edge.gain / 100.0;
            match edge.target {
                RouteTarget::Track(next) if deleted.contains(&next) => {
                    resolve(routes_of, deleted, next, g, visiting, out)
                }
                target => out.push(RouteEdge { target, gain: g }),
            }
        }
        visiting.pop();
    }

    let mut report = RerouteReport::default();
    // The surviving graph, kept current as connections are added, for
    // the loop check.
    let mut edges: Vec<(u64, u64)> = taps
        .iter()
        .copied()
        .filter(|(a, b)| !deleted.contains(a) && !deleted.contains(b))
        .collect();
    let mut result: Vec<(u64, Vec<RouteEdge>)> = Vec::new();
    for (id, track_routes) in routes {
        if deleted.contains(id) {
            continue;
        }
        let kept: Vec<RouteEdge> = track_routes
            .iter()
            .copied()
            .filter(|e| !matches!(e.target, RouteTarget::Track(t) if deleted.contains(&t)))
            .collect();
        for e in &kept {
            if let RouteTarget::Track(t) = e.target {
                edges.push((*id, t));
            }
        }
        result.push((*id, kept));
    }
    for (id, track_routes) in routes {
        if deleted.contains(id) {
            continue;
        }
        for edge in track_routes {
            let RouteTarget::Track(bus) = edge.target else {
                continue;
            };
            if !rerouted.contains(&bus) {
                continue;
            }
            let mut replacements = Vec::new();
            resolve(
                &routes_of,
                deleted,
                bus,
                edge.gain,
                &mut Vec::new(),
                &mut replacements,
            );
            let new_routes = &mut result
                .iter_mut()
                .find(|(t, _)| t == id)
                .expect("every survivor has an entry")
                .1;
            for replacement in replacements {
                if new_routes.iter().any(|e| e.target == replacement.target) {
                    report.merged += 1;
                    continue;
                }
                if let RouteTarget::Track(target) = replacement.target {
                    if would_create_cycle(&edges, *id, target) {
                        report.skipped_loops += 1;
                        continue;
                    }
                    edges.push((*id, target));
                }
                new_routes.push(replacement);
                report.rerouted += 1;
            }
        }
    }
    (result, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(id: u64, gain: f32) -> RouteEdge {
        RouteEdge {
            target: RouteTarget::Track(id),
            gain,
        }
    }

    fn master(gain: f32) -> RouteEdge {
        RouteEdge {
            target: RouteTarget::Master,
            gain,
        }
    }

    #[test]
    fn sources_of_a_deleted_bus_go_to_its_own_target() {
        // 1 and 2 feed bus 3, which goes to Master; 2's gain-0 sidechain
        // stays a sidechain.
        let routes = vec![
            (1, vec![to(3, 80.0)]),
            (2, vec![to(3, 0.0)]),
            (3, vec![master(100.0)]),
        ];
        let (new, report) = reroute_around(&routes, &[3], &[3], &[]);
        assert_eq!(new, vec![(1, vec![master(80.0)]), (2, vec![master(0.0)])]);
        assert_eq!(
            report,
            RerouteReport {
                rerouted: 2,
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_bus_routed_to_another_bus_hands_its_sources_on_to_that_bus() {
        let routes = vec![
            (1, vec![to(3, 100.0)]),
            (3, vec![to(4, 50.0)]),
            (4, vec![master(100.0)]),
        ];
        let (new, _) = reroute_around(&routes, &[3], &[3], &[]);
        assert_eq!(new[0], (1, vec![to(4, 50.0)]));
        // Both buses deleted: through to the last one's target.
        let (new, _) = reroute_around(&routes, &[3, 4], &[3, 4], &[]);
        assert_eq!(new, vec![(1, vec![master(50.0)])]);
    }

    #[test]
    fn a_duplicate_route_is_merged_and_a_loop_is_skipped() {
        // 1 goes to bus 3 and already to Master; bus 3 goes to Master and
        // to track 2, which feeds 1 (via a sidechain tap).
        let routes = vec![
            (1, vec![to(3, 100.0), master(60.0)]),
            (2, vec![master(100.0)]),
            (3, vec![master(100.0), to(2, 100.0)]),
        ];
        let taps = [(2, 1)];
        let (new, report) = reroute_around(&routes, &[3], &[3], &taps);
        assert_eq!(new[0], (1, vec![master(60.0)]), "the existing gain kept");
        assert_eq!(
            report,
            RerouteReport {
                rerouted: 0,
                merged: 1,
                skipped_loops: 1
            }
        );
    }

    #[test]
    fn breaking_leaves_the_rest_alone() {
        // Not rerouted: connections into the deleted track just go.
        let routes = vec![
            (1, vec![to(3, 100.0), master(100.0)]),
            (3, vec![master(100.0)]),
        ];
        let (new, report) = reroute_around(&routes, &[3], &[], &[]);
        assert_eq!(new, vec![(1, vec![master(100.0)])]);
        assert_eq!(report, RerouteReport::default());
    }

    #[test]
    fn a_direct_back_route_is_a_cycle() {
        assert!(would_create_cycle(&[(1, 2)], 2, 1));
        assert!(!would_create_cycle(&[(1, 2)], 1, 3));
        assert!(!would_create_cycle(&[(1, 2)], 3, 1));
    }

    #[test]
    fn a_long_chain_back_to_its_start_is_a_cycle() {
        let chain: Vec<(u64, u64)> = (1..20).map(|i| (i, i + 1)).collect();
        assert!(would_create_cycle(&chain, 20, 1));
        assert!(would_create_cycle(&chain, 12, 5));
        assert!(
            !would_create_cycle(&chain, 5, 12),
            "a shortcut forward is fine"
        );
        // A diamond is no loop.
        let diamond = [(1, 2), (1, 3), (2, 4), (3, 4)];
        assert!(!would_create_cycle(&diamond, 2, 3));
        assert!(would_create_cycle(&diamond, 4, 1));
    }

    #[test]
    fn a_sidechain_counts_as_a_connection() {
        // Kick sidechains into Bass (gain-0 route or a tap): Bass may not
        // route back into Kick.
        let edges = [(10, 20)];
        assert!(would_create_cycle(&edges, 20, 10));
    }

    #[test]
    fn a_track_routed_to_itself_is_a_cycle() {
        assert!(would_create_cycle(&[], 7, 7));
    }

    #[test]
    fn existing_cycles_never_hang_the_search() {
        let edges = [(1, 2), (2, 3), (3, 1)];
        assert!(would_create_cycle(&edges, 3, 2));
        assert!(!would_create_cycle(&edges, 1, 4));
    }
}
