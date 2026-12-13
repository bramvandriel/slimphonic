//! Plugin latency compensation and the sidechain taps behind it.

use super::*;

/// Plan 1.11: a Group (a Bus with members) sums children whose plugins
/// report different latencies aligned, and its sum reaches Master aligned
/// with a slower track routed there directly, to the frame. Each source
/// plays alone (the others muted) to see where its impulse lands.
#[test]
fn a_groups_children_of_different_latency_reach_master_aligned() {
    let arrival = |audible: u64| {
        let fast = impulse_track(1, 0);
        let slow = impulse_track(2, 64);
        let group = TrackHandle::new(3);
        group.set_output_gain(100.0);
        group.set_pan(50.0);
        let direct = impulse_track(4, 100);
        for child in [&fast, &slow] {
            child.set_route_targets(vec![(group.clone(), 100.0)]);
            child.set_routes_to_master(false);
        }
        for t in [&fast, &slow, &direct] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![fast, slow, group, direct]);
        impulse_frames(&harness.render_block())
    };
    assert_eq!(arrival(1), vec![100], "the child without latency");
    assert_eq!(arrival(2), vec![100], "the child with 64 frames");
    assert_eq!(arrival(4), vec![100], "the direct track, the latest path");
}

/// A plugin reporting 100 000 frames of latency is compensated for only
/// `MAX_COMPENSATION_SAMPLES`, with one warning; the direct track waits
/// exactly that long and nothing overflows.
#[test]
fn an_absurd_reported_latency_is_clamped_with_a_warning() {
    let reported = clamp_plugin_latency(100_000, "Test plugin");
    assert_eq!(reported, MAX_COMPENSATION_SAMPLES as u32);
    let warning = take_latency_clamp_warning().expect("the clamp warns");
    assert!(
        warning.contains("Test plugin") && warning.contains("100000"),
        "{warning}"
    );
    assert!(take_latency_clamp_warning().is_none(), "once");
    assert_eq!(clamp_plugin_latency(500, "x"), 500, "in range is untouched");
    assert!(take_latency_clamp_warning().is_none());

    let slow = impulse_track(1, 100_000);
    for slot in slow.effects.snapshot() {
        slot.store_latency(reported);
    }
    let direct = impulse_track(2, 0);
    slow.set_muted(true);
    let harness = MixHarness::new(vec![slow, direct]);
    let frames = MAX_COMPENSATION_SAMPLES + 256;
    assert_eq!(
        impulse_frames(&harness.render_frames(frames)),
        vec![MAX_COMPENSATION_SAMPLES]
    );
}

/// What a sidechain effect keyed on `track` would be handed for the block
/// `harness` last rendered (`copy_sidechain_tap`'s zeros when stale).
fn tap_as_read(track: &Arc<TrackHandle>, harness: &MixHarness, frames: usize) -> Vec<f32> {
    let mut scratch = Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2);
    let latency = copy_sidechain_tap(
        std::slice::from_ref(track),
        &[0],
        track.id(),
        harness.last_serial(),
        frames * 2,
        &mut scratch,
        &DropoutCounters::default(),
    );
    assert_eq!(latency, Some(0), "a stale tap still aligns");
    scratch
}

/// A muted source sends silence to the effects keyed on it, from the next
/// block on, not its last block repeated.
#[test]
fn a_muted_sidechain_source_taps_silence_from_the_next_block() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    assert!(tap.iter().any(|v| *v != 0.0));
    track.set_muted(true);
    for _ in 0..2 {
        harness.render_block();
        let muted = tap_as_read(&track, &harness, 256);
        assert_eq!(muted.len(), tap.len());
        assert!(muted.iter().all(|v| *v == 0.0));
    }
}

#[test]
fn unmuting_a_sidechain_source_restores_its_tap() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    track.set_muted(true);
    harness.render_block();
    track.set_muted(false);
    harness.render_block();
    let back = tap_as_read(&track, &harness, 256);
    assert!(back.iter().any(|v| *v != 0.0));
    assert_eq!(back, tap);
}

/// A track whose tap write was busy for one block hands zeros of the
/// block's length, not last block's audio, and the next block is current.
#[test]
fn a_track_skipped_for_one_core_sends_no_stale_sidechain() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    assert_eq!(tap_as_read(&track, &harness, 256), tap);
    {
        let _busy = track.sidechain_tap.hold();
        harness.render_block();
    }
    let skipped = tap_as_read(&track, &harness, 256);
    assert_eq!(skipped.len(), tap.len());
    assert!(skipped.iter().all(|v| *v == 0.0));
    harness.render_block();
    assert_eq!(tap_as_read(&track, &harness, 256), tap);
}

/// The three buffers are stamped one by one: a busy tap write leaves the
/// output current, a busy output write leaves the tap current.
#[test]
fn a_failed_tap_write_with_a_good_output_write_reads_stale() {
    let (track, harness, _) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    {
        let _busy = track.sidechain_tap.hold();
        harness.render_block();
    }
    let serial = harness.last_serial();
    assert!(track.output.is_current(serial));
    assert!(!track.sidechain_tap.is_current(serial));
    {
        let _busy = track.output.hold();
        harness.render_block();
    }
    let serial = harness.last_serial();
    assert!(!track.output.is_current(serial));
    assert!(track.sidechain_tap.is_current(serial));
}

/// The stale path fills the scratch within its capacity.
#[test]
fn a_stale_sidechain_read_allocates_nothing() {
    let (track, harness, _) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    track.set_muted(true);
    harness.render_block();
    let mut scratch = Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2);
    let tracks = [track.clone()];
    let serial = harness.last_serial();
    let misses = DropoutCounters::default();
    let mut read = || {
        copy_sidechain_tap(&tracks, &[0], 1, serial, 512, &mut scratch, &misses);
    };
    read();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    read();
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(after, before, "(allocations, frees) of a stale read");
}

/// An Input Bus whose hardware return takes 64 frames: the Bus counts it as its own latency,
/// so a dry track straight to Master waits those 64 frames, to the frame, and the Bus's own
/// path (what arrives through it) stays where it is.
#[test]
fn the_applied_latency_delays_the_dry_path_to_master() {
    let arrival = |audible: u64, return_frames: u32| {
        let input = TrackHandle::new(1);
        input.set_output_gain(100.0);
        input.set_pan(50.0);
        input.set_return_latency(return_frames);
        let returned = impulse_track(2, 0);
        returned.set_route_targets(vec![(input.clone(), 100.0)]);
        returned.set_routes_to_master(false);
        let dry = impulse_track(3, 0);
        for t in [&returned, &dry] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![input, returned, dry]);
        impulse_frames(&harness.render_block())
    };
    assert_eq!(arrival(3, 0), vec![0], "no return latency: nothing waits");
    assert_eq!(arrival(3, 64), vec![64], "the dry path waits");
    assert_eq!(arrival(2, 64), vec![0], "the return is the late path");
}

/// A measured pair: track T through an Output Bus to the hardware, which returns into an Input
/// Bus counting the round trip (64 frames) as its own latency, and a dry track D to Master.
/// The Output Bus is aligned to the Input Bus it returns to, not to Master: the sound reaches
/// the port when it is made (T has 32 frames of plugin latency), and D waits for the return.
#[test]
fn the_return_of_a_measured_pair_is_aligned_with_the_dry_path() {
    use crate::audio_backend::ExtraOutputs;
    let arrival = |audible: u64| {
        let source = impulse_track(1, 32);
        let output = TrackHandle::new(2);
        output.set_output_gain(100.0);
        output.set_pan(50.0);
        output.set_routes_to_master(false);
        output.set_hardware_out(Some(HardwareOut {
            slots: [Some(3), None],
        }));
        source.set_route_targets(vec![(output.clone(), 100.0)]);
        source.set_routes_to_master(false);
        let input = TrackHandle::new(3);
        input.set_output_gain(100.0);
        input.set_pan(50.0);
        input.set_return_latency(64);
        output.set_returns_to(Some(input.id()));
        let dry = impulse_track(4, 0);
        for t in [&source, &dry] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![source, output, input, dry]);
        let mut port = vec![0.0f32; 256];
        let mut extra = ExtraOutputs::empty();
        assert!(extra.push(3, &mut port));
        let mut hardware = HardwareBlock {
            extra_outputs: extra,
            heard_ns: 0,
            first_frame: 0,
        };
        let mut scratch = BlockScratch::new(256);
        let mut master = vec![0.0f32; 512];
        harness.mix_with_hardware(&mut master, &mut scratch, &mut hardware);
        let at_port = port.iter().position(|&s| s != 0.0);
        (at_port, impulse_frames(&master))
    };
    assert_eq!(
        arrival(1).0,
        Some(32),
        "the port hears T at T's own latency"
    );
    assert_eq!(
        arrival(4).1,
        vec![96],
        "the dry track waits for the send and the return"
    );
}

/// The real plugins of a slow track (Chorus, Flanger Tape, Phaser, Zuiver Precise: 96 + 5120
/// frames) beside a fast track with the Reverb: each plays alone, straight to Master or both
/// into one Group, and its impulse lands on the frame of the slow track's total latency.
#[test]
fn a_track_with_zuiver_precise_and_one_with_the_reverb_reach_master_aligned() {
    use crate::clap_host::bundled_plugin_tests::{bundled_slot, set_control};
    let onset = |out: &[f32]| {
        let peak = out.chunks(2).fold(0.0f32, |m, f| m.max(f[0].abs()));
        out.chunks(2)
            .position(|f| f[0].abs() >= peak / 2.0)
            .expect("an impulse")
    };
    let arrival = |audible: u64, grouped: bool| {
        let [chorus, phaser, reverb] = [
            ("slimphonic_chorus", "chorus.clap"),
            ("slimphonic_phaser", "phaser.clap"),
            ("slimphonic_reverb", "reverb.clap"),
        ]
        .map(|(dir, file)| {
            let slot = bundled_slot(dir, file, None);
            set_control(&slot, "Mix", 0.0);
            slot
        });
        let flanger = bundled_slot("slimphonic_flanger", "flanger.clap", None);
        set_control(&flanger, "Mix", 0.0);
        set_control(&flanger, "Style", 2.0);
        let zuiver = crate::clap_host::zuiver_hosting_tests::precise_by_parameter();
        set_control(&zuiver, "Amount", 0.0);
        let fast = impulse_track(1, 0);
        fast.effects.edit(|slots| slots.push(reverb));
        let slow = impulse_track(2, 0);
        slow.effects
            .edit(|slots| slots.extend([chorus, flanger, phaser, zuiver]));
        let group = TrackHandle::new(3);
        group.set_output_gain(100.0);
        group.set_pan(50.0);
        if grouped {
            for child in [&fast, &slow] {
                child.set_route_targets(vec![(group.clone(), 100.0)]);
                child.set_routes_to_master(false);
            }
        }
        for t in [&fast, &slow] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![fast, slow, group]);
        onset(&harness.render_frames(5216 + 4096))
    };
    for grouped in [false, true] {
        let slow = arrival(2, grouped);
        let fast = arrival(1, grouped);
        eprintln!("grouped {grouped}: slow {slow}, fast {fast}");
        assert_eq!(
            fast, 5216,
            "the fast track waits for the slow one (grouped {grouped})"
        );
        assert!(
            slow.abs_diff(5216) <= 48,
            "slow arrives at {slow} (grouped {grouped})"
        );
    }
}

/// The known limitation (`latency_compensation.rs`, "a known limitation"): a track that feeds a
/// Bus and Master is aligned for the Bus only, so its direct output is not delayed. Track 1
/// (no latency) reaches Master at frame 0 directly and at 64 through the Bus, where track 2's
/// 64 frames put the song's arrival.
#[test]
fn a_track_feeding_a_bus_and_master_is_not_delayed_on_its_direct_path() {
    let arrival = |audible: u64| {
        let bus = TrackHandle::new(3);
        bus.set_output_gain(100.0);
        bus.set_pan(50.0);
        let both = impulse_track(1, 0);
        both.set_route_targets(vec![(bus.clone(), 100.0)]);
        both.set_routes_to_master(true);
        let direct = impulse_track(2, 64);
        for t in [&both, &direct] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![both, direct, bus]);
        impulse_frames(&harness.render_block())
    };
    assert_eq!(arrival(1), vec![0, 64], "direct path, then through the Bus");
    assert_eq!(arrival(2), vec![64]);
}
