//! What the callback survives and never does: caught panics, dropout counters and no allocation on the audio thread.

use super::*;

/// Panics inside `render` exactly once (its first call), then behaves
/// like `ConstantInstrument` — models a plugin bug that
/// `build_stream`'s `catch_unwind` is meant to survive.
struct PanicOnceInstrument {
    panicked: bool,
}
impl Instrument for PanicOnceInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        if !self.panicked {
            self.panicked = true;
            panic!("simulated plugin crash inside render");
        }
        for s in output.iter_mut() {
            *s += gain_l;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// The panic unwinds through the callback's live guards on `tracks`
/// and the track's `instrument`, poisoning both. With plain
/// `try_lock()` every later block would see `Err(Poisoned)` and mix
/// nothing, forever — `lock::LockIgnorePoison` is what makes the
/// next block render normally instead.
#[test]
fn a_panic_caught_in_one_block_does_not_silence_every_later_block() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(PanicOnceInstrument { panicked: false })));
    track.set_input_gain(100.0);
    let harness = MixHarness::new(vec![track.clone()]);
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| harness.render_block()));
    assert!(first.is_err(), "the first block should have panicked");
    assert!(
        harness.tracks.current_is_poisoned(),
        "the panic should have poisoned the track list's mutex"
    );
    let second = harness.render_block();
    assert!(
        energy(&second) > 0.0,
        "the block after a caught panic must still carry the instrument's signal"
    );
}

/// `dropout_total` without `overrun_blocks`, which times a block against
/// the wall clock and so trips on a loaded full test run; every other
/// counter must still be zero.
fn dropout_total_except_overruns(harness: &MixHarness) -> u64 {
    let snapshot = harness.dropouts.snapshot();
    dropout_total(&snapshot) - counter(harness, "overrun_blocks")
}

#[test]
fn a_busy_instrument_counts_one_lost_instrument_block() {
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_block();
    assert_eq!(dropout_total_except_overruns(&harness), 0);

    let _busy = track.instrument.lock_for_test();
    harness.render_block();
    assert_eq!(counter(&harness, "lost_instrument_lock"), 1);
    assert_eq!(
        dropout_total_except_overruns(&harness),
        1,
        "nothing else was lost"
    );
}

#[test]
fn dropout_total_counts_stream_errors_and_breakdown_lists_non_zero_ones() {
    let counters = DropoutCounters::default();
    counters.stream_errors.fetch_add(3, Ordering::Relaxed);
    counters.xruns.fetch_add(2, Ordering::Relaxed);
    counters.lost_effect_lock.fetch_add(1, Ordering::Relaxed);
    let snapshot = counters.snapshot();
    assert_eq!(dropout_total(&snapshot), 6);
    assert_eq!(
        dropout_breakdown(&snapshot),
        "xruns=2 stream_errors=3 lost_effect_lock=1"
    );
    counters.reset();
    assert_eq!(dropout_breakdown(&counters.snapshot()), "");
}

/// An input's losses land on their own counters and count as dropouts.
#[test]
fn input_losses_add_to_their_own_dropout_counters() {
    let counters = DropoutCounters::default();
    counters.add_input_losses(crate::audio_input::InputLosses {
        take_lost_frames: 960,
        take_loss_blocks: 2,
        monitor_overflows: 1,
        monitor_starved: 3,
    });
    let snapshot = counters.snapshot();
    assert_eq!(
        dropout_breakdown(&snapshot),
        "take_audio_lost=2 monitor_overflows=1 monitor_starved=3"
    );
    assert_eq!(dropout_total(&snapshot), 6);
}

#[test]
fn mix_callback_does_not_allocate_once_warmed_up() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);
    source.set_routes_to_master(true);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus.set_routes_to_master(true);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    // A note from before the loop end to past it, and one at the loop
    // start, so a wrap block cuts one and starts the other.
    source.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 1.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);

    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(2.0f32);
    // Automation on the source's Volume and a clip-bound mod-wheel lane,
    // both overridden by the user below, so the measured wrap ends
    // live overrides.
    harness
        .automation_tracks
        .publish(vec![volume_automation(0, 80.0)]);
    let mut lane = midi_lane(
        crate::midi_clip::MidiAutomationTarget::ModWheel,
        &[(0.0, 100.0), (4.0, 100.0)],
    );
    lane.track_id = 0;
    harness.midi_automation.publish(vec![lane]);
    // 2 beats at 120 BPM / 48 kHz: each block below starts 100 samples
    // before the loop end, so it wraps.
    let before_loop_end = 48_000 - 100;
    harness
        .playhead_samples
        .store(before_loop_end, Ordering::Relaxed);

    let mut scratch = BlockScratch::new(256);
    let mut run_one_block = || harness.render_into(&mut scratch);

    run_one_block(); // warm-up: lets every scratch buffer grow once
    let source = harness.published_tracks()[0].clone();
    harness
        .playhead_samples
        .store(before_loop_end, Ordering::Relaxed);

    source.volume_control.set_user_controlled(true);
    source.volume_control.set_user_controlled(false);
    source.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 1, value: 20 },
        crate::live_events::LiveSource::NONE,
    );
    assert!(source.volume_control.is_automation_overridden());

    let before = alloc_counter::thread_alloc_count();
    run_one_block(); // a loop wrap, ending both overrides
    let wrapped_to = harness.playhead_samples.load(Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    run_one_block(); // a Stop's reset
                     // The dropout-counting path too: a busy instrument.
    {
        let _busy = source.instrument.lock_for_test();
        run_one_block();
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after, "mix_callback should not allocate once every one of its own scratch buffers has already grown to fit");
    assert_eq!(wrapped_to, 256 - 100, "the measured block really wrapped");
    assert!(!source.volume_control.is_automation_overridden());
    assert_eq!(
        source.reset_applied.load(Ordering::Relaxed),
        1,
        "the measured window really reset"
    );
    assert_eq!(
        harness
            .dropouts
            .lost_instrument_lock
            .load(Ordering::Relaxed),
        1
    );
}

/// A Bus fed by 40 tracks keeps 40 incoming edges: the first block must not grow that list.
#[test]
fn mix_callback_does_not_allocate_when_a_bus_is_fed_by_forty_tracks() {
    let bus = TrackHandle::new(0);
    bus.set_routes_to_master(true);
    let mut tracks = vec![bus.clone()];
    for id in 1..=40 {
        let source = TrackHandle::new(id);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_route_targets(vec![(bus.clone(), 100.0)]);
        tracks.push(source);
    }
    let harness = MixHarness::new(tracks);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    harness.render_into(&mut scratch);
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        before,
        "(allocations, frees) in the first block of a 40-track fan-in"
    );
}

/// Two hundred tracks (a fan-in of 199 into one bus, the worst case for the edge lists) stay
/// inside what the scratch reserved, serial and on the parallel graph alike.
#[test]
fn a_song_of_200_tracks_allocates_nothing_in_the_callback() {
    let bus = TrackHandle::new(0);
    bus.set_routes_to_master(true);
    let mut tracks = vec![bus.clone()];
    for id in 1..200 {
        let source = TrackHandle::new(id);
        source.set_instrument(Some(Box::new(ConstantInstrument)));
        source.set_route_targets(vec![(bus.clone(), 100.0)]);
        tracks.push(source);
    }
    let harness = MixHarness::new(tracks);
    harness.playing.store(true, Ordering::Relaxed);
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(2));
    harness.enable_graph_for_test(pool, 2, Some(2));
    let mut scratch = BlockScratch::new(256);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the first block");
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the second block");
}

/// Three hundred onsets of one key inside one block outrun the 256 reserved note slots: the
/// surplus is refused (no note-on without its note-off) and counted, never grown into.
#[test]
fn a_segment_with_more_onsets_than_the_reserve_drops_and_counts_and_never_reallocates() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    track.set_midi_notes(
        (0..300)
            .map(|k| PlacedMidiNote {
                note: 60,
                start_beat: k as f32 * 20.0 / 24_000.0,
                length_beats: 10.0 / 24_000.0,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            })
            .collect(),
    );
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the block");
    let dropped = counter(&harness, "midi_events_dropped");
    assert!(
        (40..=44).contains(&dropped),
        "the onsets past the reserve are counted, got {dropped}"
    );
}

/// Step 4.2: with every buffer pre-sized, not even the *first* block
/// (a full `MAX_BLOCK_FRAMES` one, with notes, a route into a bus,
/// track automation and a live input) allocates or frees, and neither
/// does the block after a track is removed.
#[test]
fn mix_callback_does_not_allocate_or_free_on_first_block() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_routes_to_master(true);
    source.set_input(Some(Arc::new(ToneCapture { level: 0.1 })));
    source.set_midi_notes(
        (0..8)
            .map(|k| PlacedMidiNote {
                note: 60 + k,
                start_beat: k as f32 * 0.02,
                length_beats: 0.05,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            })
            .collect(),
    );
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(true);
    source.set_route_targets(vec![(bus.clone(), 80.0)]);
    let spare = TrackHandle::new(3);
    spare.set_instrument(Some(Box::new(ConstantInstrument)));
    spare.set_routes_to_master(true);
    let harness = MixHarness::new(vec![source.clone(), bus.clone(), spare.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(vec![crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(2),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 16.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value: 20.0,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 16.0,
                        value: 90.0,
                        tension: 0.3,
                    },
                ]
                .into(),
            }],
        }]);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };

    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the first block");
    assert!(
        scratch.output.iter().any(|&s| s != 0.0),
        "the block had audio"
    );

    let mut kept = harness.published_tracks();
    kept.retain(|t| !Arc::ptr_eq(t, &spare));
    harness.publish_tracks(kept);
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) after removing a track"
    );
    harness.collect_retired();
}

/// Step 4.1: a callback longer than `MAX_BLOCK_FRAMES` is rendered
/// in blocks that each fit, every frame gets signal, and the playhead
/// advances by the whole callback.
#[test]
fn a_callback_longer_than_max_block_frames_renders_in_blocks() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(1000.0f32);
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let frames = max * 2 + 1000;
    let mut output = vec![0.0f32; frames * 2];
    // Sized like the real callback's state, for at most one block.
    let mut scratch = BlockScratch::new(max);
    let mut block_frames = Vec::new();
    let panicked = render_in_blocks(&mut output, 2, &mut 0, None, |block| {
        block_frames.push(block.len() / 2);
        harness.mix_block(block, &mut scratch);
    });
    assert_eq!(panicked, 0);
    assert_eq!(block_frames, vec![max, max, 1000]);
    assert!(
        output.chunks(2).all(|f| f[0] != 0.0 && f[1] != 0.0),
        "every frame carries the instrument"
    );
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        frames as u64
    );
}

/// A panicking block is silenced on its own; the blocks around it
/// still render.
#[test]
fn a_panicking_block_is_silenced_without_the_rest_of_the_callback() {
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let mut output = vec![0.0f32; (max * 2 + 10) * 2];
    let mut calls = 0;
    let mut consecutive = 0;
    let panicked = render_in_blocks(&mut output, 2, &mut consecutive, None, |block| {
        calls += 1;
        block.fill(1.0);
        if calls == 2 {
            panic!("a block panics");
        }
    });
    assert_eq!(panicked, 1);
    assert!(output[..max * 2].iter().all(|&s| s == 1.0));
    assert!(output[max * 2..max * 4].iter().all(|&s| s == 0.0));
    assert!(output[max * 4..].iter().all(|&s| s == 1.0));
    assert_eq!(consecutive, 0, "the chunk after the panic rendered");
}

/// Step 4.3: panicking chunks are counted in a row across callbacks,
/// so a callback of several chunks that all panic still reaches the
/// rebuild threshold, and any chunk that renders resets the count.
#[test]
fn consecutive_panics_count_chunks_across_callbacks() {
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let mut consecutive = 0;
    // Three callbacks of three chunks each, all panicking.
    for _ in 0..3 {
        let mut output = vec![0.0f32; max * 3 * 2];
        let panicked =
            render_in_blocks(&mut output, 2, &mut consecutive, None, |_| panic!("always"));
        assert_eq!(panicked, 3);
    }
    assert_eq!(consecutive, 9);
    assert!(consecutive >= REBUILD_AFTER_CONSECUTIVE_PANICS);
    // One good chunk resets it.
    let mut output = vec![0.0f32; 16];
    render_in_blocks(&mut output, 2, &mut consecutive, None, |_| {});
    assert_eq!(consecutive, 0);
}

/// Step 2.19's proof. For 2 s another thread publishes notes, routes,
/// automation and an input binding and collects retirees as fast as it
/// can, while this thread renders: rendering neither allocates nor
/// frees, and once the publisher stops, its last values are the ones
/// the audio side uses.
#[test]
fn publishing_while_rendering_never_allocates_on_the_audio_thread_and_every_change_lands() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_routes_to_master(true);
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(true);
    let notes_for = |i: u64| -> Vec<PlacedMidiNote> {
        (0..4)
            .map(|k| PlacedMidiNote {
                note: 48 + ((i + k) % 24) as u8,
                start_beat: k as f32 * 0.5,
                length_beats: 0.25,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            })
            .collect()
    };
    let automation_for = |i: u64| {
        let value = (i % 100) as f32;
        vec![crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(2),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 8.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 8.0,
                        value,
                        tension: 0.0,
                    },
                ]
                .into(),
            }],
        }]
    };
    let capture: Arc<dyn crate::audio_input::InputCapture> = Arc::new(ToneCapture { level: 0.1 });
    let harness = MixHarness::new(vec![source.clone(), bus.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(8.0f32);

    // Warm-up, with every published shape present, so every scratch
    // buffer the real callback keeps has grown.
    let mut scratch = BlockScratch::new(256);
    for i in 0..200 {
        source.set_midi_notes(notes_for(i));
        source.set_route_targets(vec![(bus.clone(), 50.0)]);
        harness.commit_routes();
        harness.automation_tracks.publish(automation_for(i));
        source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
        harness.render_into(&mut scratch);
        harness.collect_retired();
    }

    // Both sides run until each has done `ROUNDS`, or for at most 2 s on
    // a loaded machine.
    const ROUNDS: u64 = 2_000;
    let stop = AtomicBool::new(false);
    let published = AtomicU64::new(0);
    let (last, allocs, deallocs, blocks) = std::thread::scope(|scope| {
        let publisher = scope.spawn(|| {
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                source.set_midi_notes(notes_for(i));
                source.set_route_targets(vec![(bus.clone(), (i % 100) as f32)]);
                harness.commit_routes();
                harness.automation_tracks.publish(automation_for(i));
                source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
                harness.collect_retired();
                published.store(i, Ordering::Relaxed);
            }
            i
        });
        let allocs_before = alloc_counter::thread_alloc_count();
        let deallocs_before = alloc_counter::thread_free_count();
        let start = std::time::Instant::now();
        let mut blocks = 0u64;
        while start.elapsed() < std::time::Duration::from_secs(2)
            && (blocks < ROUNDS || published.load(Ordering::Relaxed) < ROUNDS)
        {
            harness.render_into(&mut scratch);
            blocks += 1;
        }
        let allocs = alloc_counter::thread_alloc_count() - allocs_before;
        let deallocs = alloc_counter::thread_free_count() - deallocs_before;
        stop.store(true, Ordering::Relaxed);
        (
            publisher.join().expect("publisher"),
            allocs,
            deallocs,
            blocks,
        )
    });
    assert_eq!(allocs, 0, "rendering allocated while values were published");
    assert_eq!(deallocs, 0, "rendering freed while values were published");
    assert!(blocks > 100 && last > 100, "both sides really ran");

    // The publisher's last frame, then a block to install it.
    harness.collect_retired();
    harness.render_into(&mut scratch);
    assert_eq!(
        source.midi_notes.current().unwrap().notes(),
        notes_for(last)
    );
    let graph = harness.tracks.current().unwrap();
    assert!(Arc::ptr_eq(&graph.tracks[1], &bus));
    assert_eq!(graph.routes[0].to_tracks, vec![(1, (last % 100) as f32)]);
    drop(graph);
    assert_eq!(
        **harness.automation_tracks.current().unwrap(),
        automation_for(last)
    );
    assert_eq!(
        source.input.current().unwrap().is_some(),
        last.is_multiple_of(2)
    );
    // No lost blocks. (`overrun_blocks` is wall-clock timing, which a
    // loaded test machine can trip; it isn't what this proves.)
    assert_eq!(counter(&harness, "lost_instrument_lock"), 0);
    assert_eq!(counter(&harness, "lost_effect_lock"), 0);
}

#[test]
fn mix_callback_with_stem_taps_does_not_allocate() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_routes_to_master(true);
    let bus = TrackHandle::new(2);
    bus.set_output_gain(100.0);
    bus.set_routes_to_master(true);
    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 4.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    let ids = [source.id(), bus.id()];
    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render.enter_with_taps(&ids, 4096);
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // warm-up
    harness.render.clear_taps_for_test();

    let before = alloc_counter::thread_alloc_count();
    for _ in 0..4 {
        harness.render_into(&mut scratch);
        harness.render.clear_taps_for_test();
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(
        before, after,
        "a stem tap must not allocate on the audio thread"
    );
    harness.render_into(&mut scratch);
    assert_eq!(
        harness.render.tap_samples(ids[0]).len(),
        scratch.output.len()
    );
    assert!(harness.render.tap_samples(ids[0]).iter().any(|&s| s != 0.0));
    assert_eq!(
        harness.render.tap_samples(ids[1]).len(),
        scratch.output.len()
    );
    harness.collect_retired();
}

#[test]
fn a_stream_rebuild_publishes_its_worker_context_to_the_global_pool() {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let mut engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    let first = engine.stream.as_ref().unwrap().worker_context().generation;
    engine.set_buffer_size(Some(256)).unwrap();
    let second = engine.stream.as_ref().unwrap().worker_context().generation;
    assert!(
        second > first,
        "each opened stream carries a newer generation"
    );
    assert!(
        crate::clap_host::global_thread_pool_context_generation() >= second,
        "the rebuild published the new stream's context"
    );
}

/// The recovered block is silence on the main pair; the extra outputs must not keep what the
/// tracks summed into them before the panic (JACK plays them).
#[test]
fn a_panicked_block_leaves_the_extra_outputs_silent() {
    use crate::audio_backend::ExtraOutput;
    let (mut engine, driver) = {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
        (engine, driver)
    };
    engine
        .set_extra_outputs(&[ExtraOutput {
            slot: 7,
            name: "Out".to_string(),
            links: Vec::new(),
        }])
        .unwrap();
    let source = engine.add_track(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_routes_to_master(false);
    let output = engine.add_track(2);
    output.set_output_gain(100.0);
    output.set_routes_to_master(false);
    output.set_hardware_out(Some(HardwareOut {
        slots: [Some(7), None],
    }));
    source.set_route_targets(vec![(output.clone(), 100.0)]);
    // Master's chain runs after the Bus has written its port: a panic there is late.
    struct PanicOnceEffect(bool);
    impl crate::effects::Effect for PanicOnceEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
            if !std::mem::replace(&mut self.0, true) {
                panic!("simulated master plugin crash");
            }
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    engine.master_effects.edit(|slots| {
        slots.push(crate::effects::EffectSlot::new(
            "Panics".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(PanicOnceEffect(false)),
            None,
        ))
    });
    engine.commit_routes();
    assert!(driver.pump(256), "the block with the panic");
    let panicked = engine
        .dropouts()
        .snapshot()
        .iter()
        .find(|(name, _)| name.name == "panicked_blocks")
        .map(|(_, v)| *v);
    assert_eq!(panicked, Some(1), "the setup panicked");
    assert!(
        driver.extra_output(7).unwrap().iter().all(|&s| s == 0.0),
        "the port holds nothing of the failed block"
    );
    assert!(driver.pump(256));
    assert!(
        driver.extra_output(7).unwrap().iter().any(|&s| s != 0.0),
        "the next block sends again"
    );
}

/// What runs per block for a MIDI effects chain whose slot has no note
/// output, on a playing track (the stage passes it by) and a muted one
/// (`EffectChain::idle_block`): its slots get their pending parameter values
/// and a panic's reset is tried, the plugin is never processed, and none of
/// it allocates or frees.
#[test]
fn the_per_block_housekeeping_of_an_idle_midi_chain_allocates_nothing() {
    use crate::clap_host::fake_plugin::{fake_effect_sized, FakeState};
    let fx = Arc::new(FakeState::default());
    let (processor, controls) = fake_effect_sized(fx.clone(), "Fake", 256);
    let slot = crate::effects::EffectSlot::new(
        "Fake".to_string(),
        crate::plugin_source::PluginSource::Clap {
            path: "/nowhere/fake.clap".into(),
            plugin_id: "com.slimphonic.fake".to_string(),
        },
        controls,
        processor,
        None,
    );
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    track.midi_effects.edit(|s| s.push(slot.clone()));
    let muted = TrackHandle::new(2);
    muted.set_muted(true);
    muted.midi_effects.edit(|s| s.push(slot.clone()));
    let harness = MixHarness::new(vec![track, muted]);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    let flushes = fx.flushes.load(Ordering::SeqCst);
    let processes = fx.processes.load(Ordering::SeqCst);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for block in 0..200 {
        slot.controls[0]
            .value
            .set(if block % 2 == 0 { 0.25 } else { 0.75 });
        if block % 50 == 0 {
            harness.panic_generation.fetch_add(1, Ordering::Release);
        }
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees) over 200 blocks");
    assert!(
        fx.flushes.load(Ordering::SeqCst) >= flushes + 200,
        "every block's edit reached the plugin, the slot on the muted track too"
    );
    assert_eq!(
        fx.processes.load(Ordering::SeqCst),
        processes,
        "never processed"
    );
}
