//! Transport and tempo as the callback sees them: loop length, seek with a tempo change, MIDI clock out, the block transport.

use super::*;

/// The loop must wrap at `loop_length_beats`, not a fixed span.
#[test]
fn playback_wraps_at_the_custom_loop_length() {
    // 120 BPM: a 2-beat loop is 48000 samples.
    let harness = MixHarness::new(vec![]);
    harness.publish_tempo(120f32);
    harness.song_end_beats.set(2.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    // 200 samples before the loop point, so this one 256-frame
    // block crosses it.
    harness
        .playhead_samples
        .store(48000 - 200, Ordering::Relaxed);
    harness.render_block();
    let after = harness.playhead_samples.load(Ordering::Relaxed);
    assert_eq!(
        after,
        256 - 200,
        "expected the playhead to wrap at the 2-beat custom loop point, not run past it"
    );
}

/// A seek and a tempo change landing in the same block (a MIDI clock
/// Song Position and tempo adoption in one GUI frame) put the playhead
/// on the seek's beat at the new tempo.
#[test]
fn a_seek_alongside_a_tempo_change_lands_on_its_beat() {
    let harness = MixHarness::new(vec![]);
    harness.song_end_beats.set(256f32);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..10 {
        harness.render_block();
    }
    // Posted at 120 BPM, then the tempo changes before the next block.
    harness.post_seek(128.0);
    harness.publish_tempo(128f32);
    harness.render_block();
    let beats = harness.playhead_samples.load(Ordering::Relaxed) as f64 / 48_000.0 / 60.0 * 128.0;
    let one_block = 256.0 / 48_000.0 / 60.0 * 128.0;
    assert!(
        (beats - (128.0 + one_block)).abs() < 1e-3,
        "beat {beats}, not 128 plus one block"
    );
}

/// The playhead is kept in samples; a tempo change rescales it, and every
/// frozen note-off deadline with it (`begin_block`), so the song stays on
/// the same beat and a note sounding across the change ends in the block
/// holding its own end beat: not at its old-tempo sample deadline (late
/// on a slowdown, stuck on when a big speedup puts that deadline behind
/// the playhead), and not early.
#[test]
fn a_tempo_change_keeps_the_beat_position_and_note_ends() {
    // (from BPM, to BPM, note length in beats, blocks before the change)
    for (from, to, length, blocks_before) in [(120.0, 240.0, 8.0, 200), (20.0, 300.0, 1.0, 390)] {
        let on = Arc::new(Mutex::new(Vec::new()));
        let off = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(NoteTrackingInstrument::with_off_tracking(
            on.clone(),
            off.clone(),
        ))));
        track.set_routes_to_master(true);
        track.set_midi_notes(vec![PlacedMidiNote {
            note: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: length,
            release_velocity: 64,
            expressions: Default::default(),
        }]);
        let harness = MixHarness::new(vec![track]);
        harness.publish_tempo(from as f32);
        harness.playing.store(true, Ordering::Relaxed);
        let beats = |tempo: f64| {
            harness.playhead_samples.load(Ordering::Relaxed) as f64 / 48_000.0 / 60.0 * tempo
        };
        for _ in 0..blocks_before {
            harness.render_block();
        }
        assert_eq!(*on.lock_ignore_poison(), vec![60], "{from} BPM: started");
        assert!(off.lock_ignore_poison().is_empty(), "{from} BPM: sounding");
        let before = beats(from);

        harness.publish_tempo(to as f32);
        harness.render_block();
        let after = beats(to);
        let one_block = 256.0 / 48_000.0 / 60.0 * to;
        assert!(
            (after - (before + one_block)).abs() < 1.0 / 48_000.0 / 60.0 * to,
            "{from} -> {to} BPM: beat position kept: {before} -> {after}"
        );

        let mut ended_at = None;
        for _ in 0..1000 {
            harness.render_block();
            if !off.lock_ignore_poison().is_empty() {
                ended_at = Some(beats(to));
                break;
            }
        }
        let ended_at = ended_at.unwrap_or_else(|| panic!("{from} -> {to} BPM: stuck on"));
        assert!(
            (length as f64..length as f64 + one_block + 1e-9).contains(&ended_at),
            "{from} -> {to} BPM: ended in the block holding beat {length}: {ended_at}"
        );
    }
}

/// "Send MIDI clock" through the real callback: Start, ticks, a loop
/// wrap's Song Position Pointer + Continue, a tempo change, a seek and a
/// Stop all reach the queue in time order, with no allocation or free on
/// the audio thread.
#[test]
fn midi_clock_out_is_queued_by_the_callback_without_allocating() {
    use crate::midi_sync::clock_out::ClockMessage::*;
    let harness = MixHarness::new(vec![]);
    harness.song_end_beats.set(2.0f32);
    harness
        .midi_clock_out_enabled
        .store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(1000);
    harness.render_into(&mut scratch); // warm-up, stopped: nothing queued
    assert_eq!(harness.midi_clock_out.pop(), None);

    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.playing.store(true, Ordering::Relaxed);
    // 60 blocks of 1000 frames: past the 2-beat (48_000-sample) loop end.
    for _ in 0..60 {
        harness.render_into(&mut scratch);
    }
    // The GUI's publish allocates (a new map); the callback that installs it does not.
    let published = counts();
    harness.publish_tempo(150f32);
    let publish_cost = (counts().0 - published.0, counts().1 - published.1);
    for _ in 0..5 {
        harness.render_into(&mut scratch);
    }
    harness.post_seek(0.52);
    harness.render_into(&mut scratch);
    harness.playing.store(false, Ordering::Relaxed);
    harness.render_into(&mut scratch);
    assert_eq!(
        counts(),
        (before.0 + publish_cost.0, before.1 + publish_cost.1),
        "(allocations, frees) on the audio thread"
    );

    let queued: Vec<_> = std::iter::from_fn(|| harness.midi_clock_out.pop()).collect();
    assert!(
        queued.windows(2).all(|w| w[0].0 <= w[1].0),
        "due times in order"
    );
    let messages: Vec<_> = queued.iter().map(|(_, m)| *m).collect();
    assert_eq!(messages[..2], [Start, Tick]);
    let wrap = messages.iter().position(|m| *m == SongPosition(0)).unwrap();
    assert_eq!(messages[wrap + 1], Continue);
    assert_eq!(
        messages[..wrap].iter().filter(|m| **m == Tick).count(),
        48,
        "one pass of the 2-beat loop"
    );
    // The seek (beat 0.52) relocates to the
    // next sixteenth (3), and Stop is last.
    assert!(messages.contains(&SongPosition(3)));
    assert_eq!(
        messages
            .iter()
            .filter(|m| matches!(m, SongPosition(_)))
            .count(),
        2,
        "the wrap and the seek relocate; the tempo change doesn't"
    );
    assert_eq!(*messages.last().unwrap(), Stop);
}

/// Step 5.1: after `reactivate_instrument(44_100)` a plugin activated
/// at 48 kHz really runs at 44.1 kHz. The Sampler's default tone is a
/// 440 Hz sine recorded at 48 kHz; rendered at the session rate it
/// stays 440 Hz, so the same number of output frames holds 48/44.1
/// times as many cycles once the plugin knows the new rate.
#[test]
fn a_reactivated_plugin_runs_at_the_new_sample_rate() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_sampler/sampler.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Sampler");
    let crossings = |track: &TrackHandle, rate: u32| {
        track.note_on(60, 127);
        let mut out = vec![0.0f32; 9_600 * 2];
        for block in out.chunks_mut(512 * 2) {
            track.render_for_test(block, 2, rate, 1.0, 1.0);
        }
        track.note_off(60);
        let mut silence = vec![0.0f32; 48_000 * 2];
        track.render_for_test(&mut silence, 2, rate, 1.0, 1.0);
        out.chunks(2)
            .skip(100)
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| (w[0][0] < 0.0) != (w[1][0] < 0.0))
            .count() as f64
    };
    let track = TrackHandle::new(1);
    let (sampler, _) = crate::clap_host::instantiate_instrument(&info, 48_000, 512).expect("loads");
    track.set_instrument(Some(sampler));
    let at_48k = crossings(&track, 48_000);
    assert!(track.reactivate_instrument(44_100));
    let at_44k = crossings(&track, 44_100);
    let ratio = at_44k / at_48k;
    assert!(
        (ratio - 48_000.0 / 44_100.0).abs() < 0.02,
        "{at_48k} crossings at 48 kHz, {at_44k} after switching to 44.1 kHz"
    );
}

/// The transport every plugin sees carries the engine's loop (always on,
/// over the song's length without a range) and the recording flag the GUI
/// sets.
#[test]
fn a_block_s_transport_carries_the_loop_and_the_recording_flag() {
    let shared = EngineShared::new(1);
    let mut routing = RoutingScratch::new();
    let first = begin_block(&shared, &mut routing, 48_000, 256, 0, &FLAT_120, false).transport;
    assert_eq!(
        (first.loop_start_beats, first.loop_end_beats),
        (
            0.0,
            total_beats(crate::time_signature::TimeSignature::COMMON) as f64
        )
    );
    assert!(!first.recording);

    shared.song_end_beats.set(64.0);
    shared.audio_take.store(true, Ordering::Relaxed);
    let second = begin_block(&shared, &mut routing, 48_000, 256, 0, &FLAT_120, false).transport;
    assert_eq!(
        (second.loop_start_beats, second.loop_end_beats),
        (0.0, 64.0)
    );
    assert!(second.recording);

    shared.loop_range.store(8.0, 16.0);
    let third = begin_block(&shared, &mut routing, 48_000, 256, 0, &FLAT_120, false).transport;
    assert_eq!((third.loop_start_beats, third.loop_end_beats), (8.0, 16.0));
}

/// Every block carries the monotonic clock at its start (VST3's
/// `systemTime`): set, never going back, and the clock `now_ns` reads.
#[test]
fn a_block_s_transport_carries_the_monotonic_system_time() {
    let shared = EngineShared::new(1);
    let mut routing = RoutingScratch::new();
    let before = crate::live_events::now_ns() as i64;
    let first = begin_block(&shared, &mut routing, 48_000, 256, 0, &FLAT_120, false).transport;
    let second = begin_block(&shared, &mut routing, 48_000, 256, 256, &FLAT_120, false).transport;
    let after = crate::live_events::now_ns() as i64;
    assert!(before > 0);
    assert!(
        before <= first.system_time_ns,
        "{before} {}",
        first.system_time_ns
    );
    assert!(first.system_time_ns <= second.system_time_ns);
    assert!(second.system_time_ns <= after);
}
