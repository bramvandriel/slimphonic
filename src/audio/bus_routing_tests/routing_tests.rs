//! The track graph: buses, fan-out, mute, edge gains, clipping and publishing a reroute.

use super::*;

/// A fader move must ramp across the next block, not step: after
/// one block at full volume, dropping the fader to zero yields a
/// block that starts near full level and ends near silence.
#[test]
fn a_fader_move_ramps_across_the_block_instead_of_stepping() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    let harness = MixHarness::new(vec![track.clone()]);
    // Full level here is sqrt(0.5): only the track's centered pan costs
    // anything, the master's centered balance is unity.
    let first = harness.render_block();
    assert!(
        (first[0] - 0.5f32.sqrt()).abs() < 0.01,
        "first block should be at full level, got {}",
        first[0]
    );
    track.set_output_gain(0.0);
    let second = harness.render_block();
    let start = second[0];
    let mid = second[128 * 2];
    let end = second[255 * 2];
    assert!(
        start > 0.65,
        "the ramp should start near the old level, got {start}"
    );
    assert!(
        mid > 0.3 && mid < 0.4,
        "halfway through the block the gain should be about half, got {mid}"
    );
    assert!(
        end.abs() < 0.01,
        "the ramp should end at the new level, got {end}"
    );
    let third = harness.render_block();
    assert!(
        third.iter().all(|&s| s == 0.0),
        "once settled the new level applies to the whole block"
    );
}

#[test]
fn track_routed_to_a_bus_reaches_master_through_it() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert!(
        energy(&output) > 0.0,
        "expected the source track's signal to reach master via the bus, got silence"
    );
}

#[test]
fn a_track_can_fan_out_to_master_and_a_bus_at_once() {
    // 1-to-N: routed to master and a bus at once must reach both.
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    // A distinctive bus gain so its contribution is distinguishable.
    bus.set_output_gain(37.0);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(true);

    let reference = TrackHandle::new(0);
    reference.set_instrument(Some(Box::new(ConstantInstrument)));
    reference.set_input_gain(100.0);
    reference.set_output_gain(100.0);
    reference.set_pan(50.0);
    let direct_only = energy(&MixHarness::new(vec![reference]).render_block());

    let combined = energy(&MixHarness::new(vec![source, bus]).render_block());
    assert!(combined > direct_only, "expected the bus's contribution to add on top of the direct-to-master path, got {combined} (direct alone was {direct_only})");
}

#[test]
fn a_track_not_routed_anywhere_still_goes_straight_to_master() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let harness = MixHarness::new(vec![source]);
    let output = harness.render_block();
    assert!(
        energy(&output) > 0.0,
        "expected an unrouted track's signal to reach master directly"
    );
}

#[test]
fn muting_a_bus_silences_everything_routed_into_it() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus.set_muted(true);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert_eq!(
        energy(&output),
        0.0,
        "muting the bus should silence the source routed into it too"
    );
}

#[test]
fn a_routing_edges_own_gain_of_zero_silences_just_that_connection() {
    // A zero edge gain is real attenuation.
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    source.set_route_targets(vec![(bus.clone(), 0.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert_eq!(
        energy(&output),
        0.0,
        "a routing edge with gain 0 should pass nothing through"
    );
}

#[test]
fn two_sources_feeding_one_bus_at_different_gains_contribute_proportionally() {
    // Each connection into a bus carries its own gain.
    let quiet_source = TrackHandle::new(0);
    quiet_source.set_instrument(Some(Box::new(ConstantInstrument)));
    quiet_source.set_input_gain(100.0);
    quiet_source.set_output_gain(100.0);
    quiet_source.set_pan(50.0);

    let loud_source = TrackHandle::new(0);
    loud_source.set_instrument(Some(Box::new(ConstantInstrument)));
    loud_source.set_input_gain(100.0);
    loud_source.set_output_gain(100.0);
    loud_source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    quiet_source.set_route_targets(vec![(bus.clone(), 25.0)]);
    quiet_source.set_routes_to_master(false);
    loud_source.set_route_targets(vec![(bus.clone(), 100.0)]);
    loud_source.set_routes_to_master(false);

    let quiet_only =
        energy(&MixHarness::new(vec![quiet_source.clone(), bus.clone()]).render_block());
    let loud_only = energy(&MixHarness::new(vec![loud_source.clone(), bus.clone()]).render_block());
    assert!(
            loud_only > quiet_only * 2.0,
            "expected the 100%-gain connection to contribute noticeably more than the 25%-gain one, got quiet={quiet_only} loud={loud_only}"
        );
}

#[test]
fn master_output_is_hard_clipped_to_full_scale() {
    // Two full-gain sources sum past ±1.0 pre-clip.
    let a = TrackHandle::new(0);
    a.set_instrument(Some(Box::new(ConstantInstrument)));
    a.set_input_gain(100.0);
    a.set_output_gain(100.0);
    a.set_pan(50.0);

    let b = TrackHandle::new(0);
    b.set_instrument(Some(Box::new(ConstantInstrument)));
    b.set_input_gain(100.0);
    b.set_output_gain(100.0);
    b.set_pan(50.0);

    let harness = MixHarness::new(vec![a, b]);
    harness.master_volume.set(100f32);
    let output = harness.render_block();

    assert!(output.iter().all(|&s| (-1.0..=1.0).contains(&s)), "expected every sample clamped within [-1.0, 1.0], found one outside that range: {output:?}");
    assert!(
        output.iter().any(|&s| s.abs() > 0.99),
        "expected the summed signal to actually reach the clip boundary, got max {:?}",
        output.iter().cloned().fold(0.0f32, |m, s| m.max(s.abs()))
    );
}

/// Deleting a Bus and rerouting its source to Master is one publish: the
/// staged reroute is invisible to the audio thread until the track list
/// without the Bus goes out with it, so no block sees the source routed
/// to a Bus that is gone (silent) or to both (doubled).
#[test]
fn a_reroute_and_a_track_removal_reach_the_audio_thread_together() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_pan(50.0);
    let bus = TrackHandle::new(2);
    bus.set_output_gain(37.0);
    bus.set_pan(50.0);
    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);
    let reference = TrackHandle::new(3);
    reference.set_instrument(Some(Box::new(ConstantInstrument)));
    reference.set_output_gain(100.0);
    reference.set_pan(50.0);

    let harness = MixHarness::new(vec![source.clone(), bus.clone()]);
    let through_bus = harness.render_block();
    assert!(energy(&through_bus) > 0.0);

    // Staged only: the audio thread still plays the old graph.
    source.set_route_targets(Vec::new());
    source.set_routes_to_master(true);
    assert_eq!(harness.render_block(), through_bus);

    // The removal publishes the reroute with it.
    harness.publish_tracks(vec![source.clone()]);
    let direct = harness.render_block();
    let expected = MixHarness::new(vec![reference]).render_block();
    assert_eq!(direct, expected, "straight to Master, at full level");
    let graph = harness.tracks.current().unwrap();
    assert_eq!(graph.tracks.len(), 1);
    assert_eq!(graph.routes[0].to_tracks, Vec::new());
    assert_eq!(graph.routes[0].to_master, Some(100.0));
}

/// A source feeding `bus` at `gain`, with a fixed level so nothing clips.
fn level_source(bus: &Arc<TrackHandle>, gain: f32) -> Arc<TrackHandle> {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(20.0);
    source.set_pan(50.0);
    source.set_route_targets(vec![(bus.clone(), gain)]);
    source.set_routes_to_master(false);
    source
}

fn plain_bus() -> Arc<TrackHandle> {
    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus
}

#[test]
fn a_muted_source_feeds_nothing_into_its_bus() {
    let render = |with_muted_source: bool| {
        let bus = plain_bus();
        let mut tracks = vec![level_source(&bus, 100.0)];
        if with_muted_source {
            let muted = level_source(&bus, 100.0);
            muted.set_muted(true);
            tracks.push(muted);
        }
        tracks.push(bus);
        let harness = MixHarness::new(tracks);
        let blocks = [harness.render_block(), harness.render_block()];
        assert_eq!(counter(&harness, "graph_buffer_miss"), 0);
        blocks
    };
    let alone = render(false);
    assert!(energy(&alone[1]) > 0.0);
    assert_eq!(render(true), alone);
}

#[test]
fn a_cycle_source_placed_later_feeds_nothing_this_block() {
    // A <-> B: Kahn's order leaves both as leftovers, so A renders first and
    // B's feed into A has not happened yet; A's feed into B has.
    let both_ways = {
        let a = level_source(&plain_bus(), 100.0);
        let b = level_source(&a, 100.0);
        b.set_routes_to_master(true);
        a.set_routes_to_master(true);
        a.set_route_targets(vec![(b.clone(), 50.0)]);
        b.set_route_targets(vec![(a.clone(), 100.0)]);
        let harness = MixHarness::new(vec![a, b]);
        [harness.render_block(), harness.render_block()]
    };
    let one_way = {
        let b = plain_bus();
        let a = level_source(&b, 50.0);
        a.set_routes_to_master(true);
        let harness = MixHarness::new(vec![a, b.clone()]);
        b.set_routes_to_master(true);
        b.set_instrument(Some(Box::new(ConstantInstrument)));
        b.set_output_gain(20.0);
        [harness.render_block(), harness.render_block()]
    };
    assert!(energy(&one_way[1]) > 0.0);
    assert_eq!(both_ways, one_way);
}
