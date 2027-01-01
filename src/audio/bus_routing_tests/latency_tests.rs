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

/// The impulse is still in the other track's compensation line when it is muted; the unmute
/// must not play it.
#[test]
fn unmuting_plays_nothing_from_before_the_mute_out_of_the_compensation_line() {
    let early = impulse_track(1, 0);
    let late = impulse_track(2, 64);
    late.set_muted(true);
    let harness = MixHarness::new(vec![early.clone(), late]);
    assert!(impulse_frames(&harness.render_frames(32)).is_empty());
    early.set_muted(true);
    harness.render_frames(32);
    early.set_muted(false);
    assert!(impulse_frames(&harness.render_frames(256)).is_empty());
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

use crate::plugin_host_tests::{bundled_slot, half_rise, precise_zuiver, set_control};

/// The first frame of `out`'s left channel (`channels` interleaved) that half-rises: where an
/// impulse or a tone starts.
fn onset(out: &[f32], channels: usize) -> usize {
    let left: Vec<f32> = out.iter().step_by(channels).copied().collect();
    assert!(left.iter().any(|s| s.abs() > 1e-6), "silence");
    half_rise(&left)
}

/// A slow track (the real Chorus, Flanger Tape, Phaser, Zuiver Precise) and a fast one (the
/// real Reverb), each playing an impulse alone, straight to Master or both into one Group, on
/// `channels` output channels: where each impulse lands, and the slow chain's latency.
fn slow_and_fast_arrivals(grouped: bool, channels: usize) -> (usize, usize, usize) {
    let arrival = |audible: u64| {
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
        let zuiver = precise_zuiver();
        set_control(&zuiver, "Amount", 0.0);
        let fast = impulse_track(1, 0);
        fast.effects.edit(|slots| slots.push(reverb));
        let slow = impulse_track(2, 0);
        slow.effects
            .edit(|slots| slots.extend([chorus, flanger, phaser, zuiver]));
        let held = slow.effects.gui_latency_samples() as usize;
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
        let harness = MixHarness::with_channels(vec![fast, slow, group], channels);
        (onset(&harness.render_frames(held + 4096), channels), held)
    };
    let ((slow, held), (fast, _)) = (arrival(2), arrival(1));
    (slow, fast, held)
}

/// Each impulse lands on the frame of the slow chain's latency, to the frame: the slow track
/// because its plugins delay it so, the fast one because it waits for it; straight to Master or
/// grouped, on stereo and on a one-channel output.
#[test]
fn a_track_with_zuiver_precise_and_one_with_the_reverb_reach_master_aligned() {
    for (grouped, channels) in [(false, 2), (true, 2), (false, 1)] {
        let (slow, fast, held) = slow_and_fast_arrivals(grouped, channels);
        assert!(held > 5000, "the chain is latent: {held}");
        assert_eq!(
            (slow, fast),
            (held, held),
            "grouped {grouped}, {channels} channels"
        );
    }
}

/// The real Zuiver on track 1 (muted: only its latency counts), the real Wummsgeber (Sync, one
/// beat a cycle, full duck on the beat) on track 2, an impulse on track 3 as the rest of the song.
#[derive(Clone, Copy, Debug)]
enum Heard {
    /// Track 2's impulse alone.
    Impulse2,
    /// Track 3's impulse alone.
    Impulse3,
    /// Track 2's steady tone from a Stop, under the Wummsgeber's pump.
    Pump,
}

/// How track 1 is connected to track 2.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Link {
    Nothing,
    /// A rope at gain 0 (a sidechain rope, or a notes-only route: the same edge), no slot
    /// consuming it.
    Rope,
    /// The rope, and the Wummsgeber's sidechain source set to track 1.
    RopeAndPick,
}

/// The left channel of that song and track 1's latency (0 without a Zuiver).
fn linked_song(
    zuiver: Option<Arc<crate::effects::EffectSlot>>,
    link: Link,
    heard: Heard,
) -> (Vec<f32>, usize) {
    let source = impulse_track(1, 0);
    source.set_muted(true);
    if let Some(zuiver) = zuiver {
        source.effects.edit(|slots| slots.push(zuiver));
    }
    let held = source.effects.gui_latency_samples() as usize;
    let wummsgeber = bundled_slot("slimphonic_wummsgeber", "wummsgeber.clap", None);
    set_control(&wummsgeber, "Rate", 2.0);
    set_control(&wummsgeber, "Mix", 12.0);
    let shape = [(0.0, 0.0), (0.7, 100.0), (0.99, 100.0), (1.0, 0.0)];
    for (n, (time, level)) in shape.into_iter().enumerate() {
        set_control(&wummsgeber, &format!("Shape Point {} Time", n + 1), time);
        set_control(&wummsgeber, &format!("Shape Point {} Level", n + 1), level);
        set_control(&wummsgeber, &format!("Shape Point {} Tension", n + 1), 0.0);
    }
    set_control(&wummsgeber, "Shape Points", shape.len() as f32);
    let own = impulse_track(2, 0);
    if matches!(heard, Heard::Pump) {
        own.set_instrument(Some(Box::new(ConstantInstrument)));
    }
    own.effects.edit(|slots| slots.push(wummsgeber.clone()));
    let rest = impulse_track(3, 0);
    if link != Link::Nothing {
        source.set_route_targets(vec![(own.clone(), 0.0)]);
    }
    if link == Link::RopeAndPick {
        wummsgeber.set_live(crate::effects::SlotInput::Sidechain, Some(1));
    }
    own.set_muted(matches!(heard, Heard::Impulse3));
    rest.set_muted(!matches!(heard, Heard::Impulse3));
    let harness = MixHarness::new(vec![source, own, rest]);
    harness.song_end_beats.set(32.0);
    let pump = matches!(heard, Heard::Pump);
    let frames = if pump {
        36_000 + 2 * held
    } else {
        3 * held + 2048
    };
    let mut out = Vec::new();
    if pump {
        harness.render_block();
        harness.playing.store(true, Ordering::Relaxed);
    }
    while out.len() < frames * 2 {
        out.extend(harness.render_frames(512));
    }
    (out.iter().step_by(2).copied().collect(), held)
}

/// The first frame of the deepest duck within a window round beat 1 plus `held`.
fn dip(left: &[f32], held: usize) -> usize {
    let (from, to) = (16_000 + held, 33_000 + held);
    let at = (from..to)
        .min_by(|&a, &b| left[a].total_cmp(&left[b]))
        .expect("a window");
    assert!(left[at] < 0.3, "a duck at {at}: {}", left[at]);
    at
}

/// Track 1 with the real Zuiver, linked to track 2 (the real Wummsgeber): the other tracks and
/// track 2's own audio reach Master where they do unlinked, and the pump's dip stays on its
/// beat, with Zuiver in Precise (5120 frames) and in Fast.
#[test]
fn a_track_linked_from_a_latent_one_keeps_its_arrival_and_its_pump_on_the_beat() {
    type Make = fn() -> Arc<crate::effects::EffectSlot>;
    let zuivers: [(&str, Make); 2] = [
        ("Precise", precise_zuiver),
        ("Fast", || {
            bundled_slot("slimphonic_zuiver", "zuiver.clap", None)
        }),
    ];
    let mut moved = Vec::new();
    for (label, make) in zuivers {
        let measure = |link| {
            let arrivals = [Heard::Impulse2, Heard::Impulse3]
                .map(|heard| onset(&linked_song(Some(make()), link, heard).0, 1));
            let (pump, held) = linked_song(Some(make()), link, Heard::Pump);
            (arrivals, dip(&pump, held), held)
        };
        let (reference, ref_dip, _) = measure(Link::Nothing);
        for link in [Link::Rope, Link::RopeAndPick] {
            let (arrivals, at, _) = measure(link);
            if (arrivals, at) != (reference, ref_dip) {
                moved.push(format!("{label} {link:?}: {arrivals:?}, dip {at}"));
            }
        }
    }
    assert!(moved.is_empty(), "against the unlinked song: {moved:?}");
}

/// From a Stop, with Zuiver Precise elsewhere in the song, the pump's dip lands as many frames
/// after its beat as the song's delay, the dip it makes with no Zuiver in the song.
#[test]
fn the_pump_from_a_stop_keeps_its_beat_beside_a_latent_track() {
    let (alone, _) = linked_song(None, Link::Nothing, Heard::Pump);
    let (with, held) = linked_song(Some(precise_zuiver()), Link::Nothing, Heard::Pump);
    let (alone_at, with_at) = (dip(&alone, 0), dip(&with, held));
    assert_eq!(with_at, alone_at + held);
}

/// Characterises today's behaviour, not wanted behaviour. The known limitation
/// (`latency_compensation.rs`, "a known limitation"): a track that feeds a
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

/// A late source (1) cabled into a track with a sound of its own (2), and a third track (3):
/// each plays its impulse alone and all reach Master at the source's latency plus the receiver's
/// instrument latency, the receiver's own sound waiting for the cable and the cabled-in sound for
/// the instrument. Past the delay line's capacity the wait is clamped and counted.
#[test]
fn a_track_receiving_audible_sound_from_a_late_track_waits_with_its_own_sound() {
    use crate::audio::stereo_delay::MAX_ALIGN_FRAMES;
    for (latency, channels, instrument) in [
        (64, 2, 0),
        (5120, 2, 0),
        (64, 1, 0),
        (5120, 1, 0),
        (20_000, 2, 0),
        (64, 2, 256),
        (5120, 2, 256),
        (256, 2, 256),
    ] {
        let mut arrivals = Vec::new();
        for audible in 1..=3u64 {
            let source = impulse_track(1, 0);
            source
                .effects
                .edit(|slots| slots.push(latency_slot_wide(latency, channels)));
            let receiver = impulse_track(2, 0);
            receiver.set_instrument(Some(Box::new(ImpulseInstrument {
                delay: instrument as usize,
                fired: false,
            })));
            let third = impulse_track(3, 0);
            source.set_route_targets(vec![(receiver.clone(), 100.0)]);
            source.set_routes_to_master(false);
            // A muted receiver would pass nothing on, so it plays no sound of its own instead.
            for t in [&source, &third] {
                t.set_muted(t.id() != audible);
            }
            if audible != 2 {
                receiver.set_instrument(None);
            }
            // After the install above, which resets it: the receiver's plugin reports it.
            receiver
                .instrument_latency
                .store(instrument, Ordering::Relaxed);
            let harness =
                MixHarness::with_channels(vec![source, receiver.clone(), third], channels);
            let out = harness.render_frames((latency + instrument) as usize + 256);
            arrivals.push(out.chunks(channels).position(|f| f[0].abs() > 1e-6));
            let counted = receiver
                .effects
                .sidechain_misaligned_blocks
                .load(Ordering::Relaxed);
            assert_eq!(
                counted > 0,
                latency as usize > MAX_ALIGN_FRAMES,
                "latency {latency}, track {audible}"
            );
        }
        if latency as usize <= MAX_ALIGN_FRAMES {
            assert_eq!(
                arrivals,
                vec![Some((latency + instrument) as usize); 3],
                "latency {latency}, instrument {instrument}, {channels} channels: source, receiver's own sound, third"
            );
        }
    }
}

/// A dry-frozen receiver's file is its own sound too: it waits for the late source's latency.
#[test]
fn a_dry_frozen_receiver_waits_for_a_late_source_like_its_live_sound() {
    use crate::audio::frozen::FrozenAudio;
    use crate::audio::render::TapPoint;
    let receiver = TrackHandle::new(2);
    receiver.set_output_gain(100.0);
    receiver.set_pan(50.0);
    let samples = vec![0.5f32; 2 * 4800];
    let buffer = Arc::new(AudioBuffer {
        samples,
        frames: 4800,
    });
    receiver.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Dry)));
    let source = impulse_track(1, 64);
    source.set_muted(true);
    source.set_route_targets(vec![(receiver.clone(), 100.0)]);
    source.set_routes_to_master(false);
    let harness = MixHarness::new(vec![source, receiver]);
    harness.song_end_beats.set(16.0);
    harness.playing.store(true, Ordering::Relaxed);
    let out = harness.render_block();
    let first = out.chunks(2).position(|f| f[0].abs() > 1e-6);
    assert_eq!(
        first,
        Some(64),
        "the file starts when the source's latency has passed"
    );
}

/// A cable that closes a loop carries no audio (its target renders first), so the target's own
/// sound does not wait for it.
#[test]
fn a_cable_closing_a_loop_does_not_make_its_target_wait() {
    let arrival = |back_edge: bool| {
        let first = impulse_track(1, 0);
        let late = impulse_track(2, 256);
        late.set_muted(true);
        first.set_route_targets(vec![(late.clone(), 100.0)]);
        if back_edge {
            late.set_route_targets(vec![(first.clone(), 100.0)]);
        }
        late.set_routes_to_master(false);
        let harness = MixHarness::new(vec![first, late]);
        impulse_frames(&harness.render_frames(512))
    };
    assert_eq!(arrival(true), arrival(false));
}

/// An alignment delay that did not run for a block (its wait fell to 0, or its track was muted)
/// is empty when it runs again, so a wait that rises plays nothing it held before, not even
/// the last frames before the gap.
#[test]
fn a_wait_that_comes_back_plays_no_old_audio() {
    for muted_gap in [false, true] {
        let slot = latency_slot(100);
        let slow = sync_latency_tests::chain_track(1, vec![slot.clone()]);
        let own = impulse_track(2, 0);
        slow.set_route_targets(vec![(own.clone(), 100.0)]);
        slow.set_routes_to_master(false);
        let harness = MixHarness::new(vec![slow, own.clone()]);
        harness.playing.store(true, Ordering::Relaxed);
        // The impulse enters the waiting line, 80 frames before the wait comes back.
        harness.render_frames(64);
        slot.store_latency(if muted_gap { 100 } else { 0 });
        own.set_muted(muted_gap);
        harness.render_frames(16);
        slot.store_latency(100);
        own.set_muted(false);
        let heard = harness.render_frames(256);
        assert!(
            heard.iter().all(|s| s.abs() < 1e-6),
            "old audio woke, muted {muted_gap}"
        );
    }
}
