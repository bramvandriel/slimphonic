//! The resolver: what is in effect, what waits, what is cut, and that nothing is rewritten.

use super::resolve::*;
use crate::{RouteEdge, RouteTarget, TrackKind};

fn track(id: u64, kind: TrackKind) -> TrackView {
    TrackView {
        id,
        kind,
        takes_kind: None,
        parent_id: None,
        routes: Vec::new(),
        slots: Vec::new(),
        returns_from: None,
        input_bus: false,
        output_bus: false,
        input_from: None,
    }
}

fn to(id: u64) -> RouteEdge {
    RouteEdge {
        target: RouteTarget::Track(id),
        gain: 100.0,
    }
}

fn master() -> RouteEdge {
    RouteEdge {
        target: RouteTarget::Master,
        gain: 100.0,
    }
}

fn routed(id: u64, targets: &[u64]) -> TrackView {
    let mut t = track(id, TrackKind::Bus);
    t.routes = targets.iter().map(|&x| to(x)).collect();
    t
}

fn run(tracks: &[TrackView], removed: &[u64]) -> Resolved {
    let names = [(9, "Ghost".to_string())];
    resolve(&Model {
        tracks,
        master_slots: &[],
        removed,
        names: &names,
        fixed: &[],
        ..Default::default()
    })
}

fn why(r: &Resolved, what: Reference) -> Vec<(u64, Why)> {
    r.unresolved
        .iter()
        .filter(|u| u.what == what)
        .map(|u| (u.target, u.why))
        .collect()
}

fn cut_owners(r: &Resolved) -> Vec<u64> {
    let mut owners: Vec<u64> = r
        .unresolved
        .iter()
        .filter(|u| u.why == Why::Loop)
        .filter_map(|u| match u.owner {
            RouteTarget::Track(id) => Some(id),
            RouteTarget::Master => None,
        })
        .collect();
    owners.sort();
    owners
}

#[test]
fn a_route_to_a_track_that_is_not_there_waits_and_stays_stored() {
    let tracks = [routed(1, &[9])];
    let r = run(&tracks, &[]);
    assert!(r.track(1).unwrap().routes.is_empty());
    assert_eq!(why(&r, Reference::Route), [(9, Why::Waiting)]);
    assert_eq!(tracks[0].routes, [to(9)], "the stored cable is untouched");
}

#[test]
fn a_route_to_a_removed_track_is_labelled_removed() {
    let tracks = [routed(1, &[9])];
    let r = run(&tracks, &[9]);
    assert_eq!(why(&r, Reference::Route), [(9, Why::Removed)]);
    let names = [];
    let model = Model {
        tracks: &tracks,
        master_slots: &[],
        removed: &[9],
        names: &names,
        fixed: &[],
        ..Default::default()
    };
    assert_eq!(label(&model, &r.unresolved[0]), "removed");
}

#[test]
fn a_three_track_loop_is_cut_at_the_edge_leaving_the_highest_id() {
    let tracks = [routed(1, &[2]), routed(2, &[3]), routed(3, &[1])];
    let r = run(&tracks, &[]);
    assert_eq!(cut_owners(&r), [3]);
    assert!(r.track(3).unwrap().routes.is_empty());
    assert_eq!(r.track(1).unwrap().routes, [to(2)]);
    let names = [];
    let model = Model {
        tracks: &tracks,
        master_slots: &[],
        removed: &[],
        names: &names,
        fixed: &[],
        ..Default::default()
    };
    assert_eq!(label(&model, &r.unresolved[0]), "would close a loop");
}

#[test]
fn the_cut_is_the_same_whatever_the_track_order() {
    let a = [
        routed(1, &[2]),
        routed(2, &[3]),
        routed(3, &[1]),
        routed(4, &[]),
    ];
    let mut orders = vec![a.to_vec()];
    for rotation in 1..4 {
        let mut b = a.to_vec();
        b.rotate_left(rotation);
        orders.push(b);
    }
    let mut reversed = a.to_vec();
    reversed.reverse();
    orders.push(reversed);
    for tracks in &orders {
        assert_eq!(cut_owners(&run(tracks, &[])), [3]);
    }
}

#[test]
fn two_separate_loops_are_each_cut_once() {
    let tracks = [
        routed(1, &[2]),
        routed(2, &[1]),
        routed(5, &[6]),
        routed(6, &[5]),
    ];
    assert_eq!(cut_owners(&run(&tracks, &[])), [2, 6]);
}

#[test]
fn a_sidechain_tap_can_close_a_loop_and_is_what_gets_cut_when_it_leaves_the_highest_id() {
    // 1 -> 2 by cable; track 1's effect listens to track 5 (a tap 5 -> 1); 2 -> 5 by cable.
    let mut one = routed(1, &[2]);
    one.slots = vec![SlotView {
        sidechain: Some(5),
        ..SlotView::default()
    }];
    let tracks = [one, routed(2, &[5]), routed(5, &[])];
    let r = run(&tracks, &[]);
    assert_eq!(why(&r, Reference::Sidechain { slot: 0 }), [(5, Why::Loop)]);
    assert_eq!(r.track(1).unwrap().slots[0].sidechain, Pick::Unresolved);
    assert_eq!(r.track(1).unwrap().routes, [to(2)]);
    assert_eq!(r.track(2).unwrap().routes, [to(5)]);
}

#[test]
fn a_missing_sidechain_source_waits() {
    let mut t = track(1, TrackKind::Instrument);
    t.slots = vec![SlotView {
        sidechain: Some(9),
        ..SlotView::default()
    }];
    let r = run(&[t], &[]);
    assert_eq!(
        why(&r, Reference::Sidechain { slot: 0 }),
        [(9, Why::Waiting)]
    );
    assert_eq!(r.track(1).unwrap().slots[0].sidechain, Pick::Unresolved);
}

#[test]
fn a_missing_midi_source_waits() {
    let mut t = track(1, TrackKind::Instrument);
    t.slots = vec![SlotView {
        midi: Some(9),
        ..SlotView::default()
    }];
    let r = run(&[t], &[]);
    assert_eq!(
        why(&r, Reference::MidiSource { slot: 0 }),
        [(9, Why::Waiting)]
    );
}

#[test]
fn a_midi_source_that_no_longer_routes_here_is_not_allowed() {
    let mut owner = track(1, TrackKind::Bus);
    owner.slots = vec![
        SlotView {
            midi: Some(2),
            ..SlotView::default()
        },
        SlotView {
            midi: Some(3),
            ..SlotView::default()
        },
    ];
    // Track 2 routes to the owner; track 3 does not.
    let tracks = [owner, routed(2, &[1]), routed(3, &[])];
    let r = run(&tracks, &[]);
    assert_eq!(r.track(1).unwrap().slots[0].midi, Pick::Is(2));
    assert_eq!(r.track(1).unwrap().slots[1].midi, Pick::Unresolved);
    assert!(matches!(
        why(&r, Reference::MidiSource { slot: 1 })[..],
        [(3, Why::NotAllowed(_))]
    ));
}

#[test]
fn a_sidechain_on_a_midi_chain_slot_is_not_allowed() {
    let mut t = track(1, TrackKind::Instrument);
    t.slots = vec![SlotView {
        midi_chain: true,
        sidechain: Some(1),
        midi: None,
        ..SlotView::default()
    }];
    let r = run(&[t, track(2, TrackKind::Bus)], &[]);
    assert!(matches!(
        why(&r, Reference::Sidechain { slot: 0 })[..],
        [(1, Why::NotAllowed(_))]
    ));
}

#[test]
fn a_missing_parent_waits_and_the_track_shows_at_the_top_level() {
    let mut t = track(1, TrackKind::Instrument);
    t.parent_id = Some(9);
    let r = run(&[t], &[]);
    assert_eq!(r.track(1).unwrap().parent, Pick::Unresolved);
    assert_eq!(why(&r, Reference::Parent), [(9, Why::Waiting)]);
}

#[test]
fn a_parent_loop_is_cut_at_the_highest_id() {
    // No two kinds hold each other, so the only parent loop a hand-edited file can make is a
    // track that names itself; it is cut, the Bus under the Group is not.
    let mut a = track(1, TrackKind::Group);
    a.parent_id = Some(1);
    let mut b = track(2, TrackKind::Bus);
    b.parent_id = Some(1);
    let r = run(&[a, b], &[]);
    assert_eq!(r.track(1).unwrap().parent, Pick::Unresolved);
    assert_eq!(r.track(2).unwrap().parent, Pick::Is(1));
    assert_eq!(why(&r, Reference::Parent), [(1, Why::Loop)]);
}

#[test]
fn a_parent_of_the_wrong_kind_is_not_allowed() {
    let mut child = track(2, TrackKind::Instrument);
    child.parent_id = Some(1);
    let r = run(&[track(1, TrackKind::Instrument), child], &[]);
    assert_eq!(r.track(2).unwrap().parent, Pick::Unresolved);
    assert!(matches!(
        why(&r, Reference::Parent)[..],
        [(1, Why::NotAllowed(_))]
    ));
}

#[test]
fn a_loop_of_only_fixed_edges_is_left_alone() {
    let tracks = [routed(1, &[]), routed(2, &[])];
    let fixed = [(1, 2), (2, 1)];
    let r = resolve(&Model {
        tracks: &tracks,
        master_slots: &[],
        removed: &[],
        names: &[],
        fixed: &fixed,
        ..Default::default()
    });
    assert!(r.unresolved.is_empty());
}

#[test]
fn a_rope_edge_counts_in_the_loop_cut() {
    // 2 -> 3 is stored, 3 -> 2 is a fixed rope: the stored route is the one cut, though a
    // fixed edge leaves the higher id.
    let tracks = [routed(2, &[3]), routed(3, &[])];
    let fixed = [(3, 2)];
    let r = resolve(&Model {
        tracks: &tracks,
        master_slots: &[],
        removed: &[],
        names: &[],
        fixed: &fixed,
        ..Default::default()
    });
    assert_eq!(cut_owners(&r), [2]);
    assert!(r.track(2).unwrap().routes.is_empty());
}

#[test]
fn everything_resolves_in_a_healthy_song() {
    let group = track(1, TrackKind::Group);
    let mut member = track(2, TrackKind::Instrument);
    member.parent_id = Some(1);
    member.routes.push(master());
    let mut free = routed(3, &[1]);
    free.routes.push(master());
    free.slots = vec![SlotView {
        sidechain: Some(2),
        ..SlotView::default()
    }];
    let tracks = [group, member, free];
    let r = run(&tracks, &[]);
    assert!(r.unresolved.is_empty());
    assert_eq!(r.track(2).unwrap().routes, tracks[1].routes);
    assert_eq!(r.track(3).unwrap().routes, tracks[2].routes);
    assert_eq!(r.track(3).unwrap().slots[0].sidechain, Pick::Is(2));
}

#[test]
fn the_labels_name_the_track() {
    let tracks = [routed(1, &[9])];
    let names = [(9, "Strings".to_string())];
    let model = Model {
        tracks: &tracks,
        master_slots: &[],
        removed: &[],
        names: &names,
        fixed: &[],
        ..Default::default()
    };
    let r = resolve(&model);
    assert_eq!(label(&model, &r.unresolved[0]), "waiting for Strings");
    let model = Model {
        names: &[],
        ..model
    };
    assert_eq!(label(&model, &r.unresolved[0]), "waiting for track 9");
}

#[test]
fn a_loop_free_song_of_100_tracks_resolves_without_a_loop_search() {
    let tracks: Vec<TrackView> = (1..=100).map(|i| routed(i, &[i + 1])).collect();
    let before = loop_searches();
    let r = run(&tracks, &[]);
    assert_eq!(loop_searches(), before);
    assert!(r.unresolved.iter().all(|u| u.target == 101));
    let mut looped = tracks.clone();
    looped[99] = routed(100, &[1]);
    run(&looped, &[]);
    assert!(loop_searches() > before, "a loop is still searched for");
}

fn permutations(items: &[TrackView]) -> Vec<Vec<TrackView>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let first = rest.remove(i);
        for mut p in permutations(&rest) {
            p.insert(0, first.clone());
            all.push(p);
        }
    }
    all
}

#[test]
fn two_overlapping_loops_and_a_tap_are_cut_the_same_in_any_track_order() {
    // Loops 1-2-3 and 2-3-4 share the edge 2 -> 3; node 3 has two routes leaving it and node 1 a
    // route and a tap (track 4's sidechain listens to 1).
    let mut four = routed(4, &[2]);
    four.slots = vec![SlotView {
        sidechain: Some(1),
        ..SlotView::default()
    }];
    let tracks = [routed(1, &[2]), routed(2, &[3]), routed(3, &[1, 4]), four];
    let expected = run(&tracks, &[]);
    assert!(!cut_owners(&expected).is_empty());
    for order in permutations(&tracks) {
        let r = run(&order, &[]);
        assert_eq!(r.unresolved, expected.unresolved);
    }
}

/// An Input Bus `id` roped from `from`; `routes` are its stored cables.
fn roped(id: u64, from: u64, routes: &[u64]) -> TrackView {
    let mut t = routed(id, routes);
    t.input_bus = true;
    t.returns_from = Some(from);
    t
}

fn output_bus(id: u64, routes: &[u64]) -> TrackView {
    let mut t = routed(id, routes);
    t.output_bus = true;
    t
}

/// The ropes of `tracks` the resolver left in effect, as `(from, to)`.
fn ropes_in_effect(tracks: &[TrackView], r: &Resolved) -> Vec<(u64, u64)> {
    tracks
        .iter()
        .filter_map(|t| {
            let from = t.returns_from?;
            let out = r
                .unresolved
                .iter()
                .any(|u| u.what == Reference::HardwareRope && u.owner == RouteTarget::Track(t.id));
            (!out).then_some((from, t.id))
        })
        .collect()
}

/// Whether the edges contain no loop (repeatedly dropping a node nothing leads into).
fn acyclic(mut edges: Vec<(u64, u64)>) -> bool {
    while !edges.is_empty() {
        let Some(&(root, _)) = edges
            .iter()
            .find(|(from, _)| edges.iter().all(|(_, to)| to != from))
        else {
            return false;
        };
        edges.retain(|(from, _)| *from != root);
    }
    true
}

#[test]
fn a_cable_that_closes_a_loop_with_a_rope_is_cut_and_the_rope_stays() {
    // Output Bus 2 returns into Input Bus 3 by a rope, and 3 has a cable back to 2.
    let tracks = [output_bus(2, &[]), roped(3, 2, &[2])];
    let r = run(&tracks, &[]);
    assert_eq!(cut_owners(&r), [3]);
    assert_eq!(why(&r, Reference::Route), [(2, Why::Loop)]);
    assert!(why(&r, Reference::HardwareRope).is_empty());
    assert!(r.track(3).unwrap().routes.is_empty());
}

#[test]
fn a_loop_of_ropes_alone_cuts_one_rope() {
    // Two tracks that are each other's rope source cannot be made in the app (a Bus is an
    // Input or an Output Bus), but a hand-edited file can; the rope leaving the higher id goes.
    let mut a = roped(2, 3, &[]);
    a.output_bus = true;
    let mut b = roped(3, 2, &[]);
    b.output_bus = true;
    let r = run(&[a, b], &[]);
    assert_eq!(why(&r, Reference::HardwareRope), [(3, Why::Loop)]);
}

#[test]
fn cables_and_ropes_in_effect_never_contain_a_loop() {
    let fixtures: Vec<Vec<TrackView>> = vec![
        vec![output_bus(2, &[]), roped(3, 2, &[2])],
        vec![output_bus(2, &[4]), roped(3, 2, &[]), routed(4, &[3])],
        vec![output_bus(5, &[]), roped(3, 5, &[4]), routed(4, &[5])],
        {
            let mut a = roped(2, 3, &[]);
            a.output_bus = true;
            let mut b = roped(3, 2, &[]);
            b.output_bus = true;
            vec![a, b]
        },
        vec![routed(1, &[2]), routed(2, &[3]), routed(3, &[1])],
    ];
    for tracks in &fixtures {
        let r = run(tracks, &[]);
        let mut edges = ropes_in_effect(tracks, &r);
        for t in tracks {
            edges.extend(
                r.track(t.id)
                    .unwrap()
                    .routes
                    .iter()
                    .filter_map(|e| match e.target {
                        RouteTarget::Track(to) => Some((t.id, to)),
                        RouteTarget::Master => None,
                    }),
            );
        }
        assert!(acyclic(edges.clone()), "{edges:?}");
    }
}
