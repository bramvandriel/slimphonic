use super::*;

#[test]
fn latencies_that_overflow_saturate_instead_of_panicking() {
    // A chain of two tracks near u32::MAX, and one at the edge.
    let own_latency = vec![u32::MAX, 1];
    let order = vec![0, 1];
    let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![]];
    let compensation =
        compute_latency_compensation(&own_latency, &order, &out_edges, &[false, true]);
    assert_eq!(compensation, vec![0, 0]);

    let own_latency = vec![u32::MAX, u32::MAX - 1, 5];
    let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
    let compensation =
        compute_latency_compensation(&own_latency, &[0, 1, 2], &out_edges, &[true; 3]);
    assert_eq!(compensation, vec![0, 1, u32::MAX - 5]);
}
#[test]
fn every_track_matches_the_slowest_one_when_all_go_direct_to_master() {
    // Three tracks straight to master with latencies 0, 200, 500.
    let own_latency = vec![0, 200, 500];
    let order = vec![0, 1, 2];
    let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
    let compensation = compute_latency_compensation(&own_latency, &order, &out_edges, &[true; 3]);
    assert_eq!(
        compensation,
        vec![500, 300, 0],
        "each track should be delayed up to the slowest track's own latency"
    );
}

#[test]
fn a_routed_chain_accumulates_latency_along_its_own_path() {
    // 0 (100) feeds 1 (50), so 1's output is 150 late, the latest
    // path; 2 (80) goes straight to master.
    let own_latency = vec![100, 50, 80];
    let order = vec![0, 2, 1]; // 0 must precede 1; 2's own position doesn't matter here
    let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![], vec![]];
    let compensation =
        compute_latency_compensation(&own_latency, &order, &out_edges, &[false, true, true]);
    // 0 is 1's only input: no delay; the bus adds its 50 once.
    assert_eq!(compensation, vec![0, 0, 70]);
}

#[test]
fn a_group_sums_children_of_different_latency_aligned() {
    // Children 0 (0) and 1 (300) feed Group 2 (0); track 3 (500)
    // goes straight to master and is the latest path.
    let own = vec![0, 300, 0, 500];
    let out_edges: Vec<Vec<usize>> = vec![vec![2], vec![2], vec![], vec![]];
    let comp =
        compute_latency_compensation(&own, &[0, 1, 3, 2], &out_edges, &[false, false, true, true]);
    // Both children reach the Group at the same time.
    let at_group = own[0] + comp[0];
    assert_eq!(at_group, own[1] + comp[1]);
    // The Group's sum and track 3 reach master together.
    assert_eq!(at_group + own[2] + comp[2], own[3] + comp[3]);
    assert_eq!(comp, vec![300, 0, 200, 0]);
}

#[test]
fn a_bus_with_its_own_latency_lines_up_with_a_direct_track() {
    // Children 0, 1 (0) into Bus 2 with a 500-sample lookahead; track
    // 3 (0) direct. The Bus's sources need no delay; track 3 waits.
    let own = vec![0, 0, 500, 0];
    let out_edges: Vec<Vec<usize>> = vec![vec![2], vec![2], vec![], vec![]];
    let comp =
        compute_latency_compensation(&own, &[0, 1, 3, 2], &out_edges, &[false, false, true, true]);
    assert_eq!(comp, vec![0, 0, 0, 500]);
}

#[test]
fn zero_latency_everywhere_needs_no_compensation() {
    let own_latency = vec![0, 0, 0];
    let order = vec![0, 1, 2];
    let out_edges: Vec<Vec<usize>> = vec![vec![], vec![], vec![]];
    assert_eq!(
        compute_latency_compensation(&own_latency, &order, &out_edges, &[true; 3]),
        vec![0, 0, 0]
    );
}

#[test]
fn a_gain_0_edge_makes_its_target_no_later_and_its_source_aligns_to_master() {
    // 0 (100) feeds 1 (0); both go to Master.
    let (own, order, out_edges) = (vec![100, 0], [0, 1], vec![vec![1], vec![]]);
    for (gain, want) in [(1.0, vec![0, 0]), (0.0, vec![0, 100])] {
        let comp = compute_latency_compensation_with_returns(
            &own,
            &order,
            &out_edges,
            &[vec![gain], vec![]],
            &[true, true],
            &[None, None],
        );
        assert_eq!(comp, want, "gain {gain}");
    }
}

#[test]
fn an_output_bus_with_a_return_is_not_a_master_sink() {
    // 0: source (30) -> 1: Output Bus; 1 returns to 2: Input Bus (round trip 100 as its own
    // latency); 3: dry track straight to Master.
    let own = vec![30, 0, 100, 0];
    let out_edges: Vec<Vec<usize>> = vec![vec![1], vec![], vec![], vec![]];
    let to_master = [false, false, true, true];
    let order = [0, 1, 2, 3];
    let paired = compute_latency_compensation_with_returns(
        &own,
        &order,
        &out_edges,
        &unit_gains(&out_edges),
        &to_master,
        &[None, Some(2), None, None],
    );
    assert_eq!(
        paired[1], 0,
        "the only source of the Input Bus is not held back"
    );
    assert_eq!(
        paired[3], 130,
        "the dry track waits for the send and the return"
    );
    // Without the rope the Output Bus is a sink aligned to Master (a monitor out).
    let unpaired = compute_latency_compensation(&own, &order, &out_edges, &to_master);
    assert_eq!(unpaired[1], 70);
}
