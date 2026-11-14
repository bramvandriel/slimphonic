//! The reset handshake: a Stop resets every instrument on the next block, and the acks the GUI waits for.

use super::*;

/// A Stop (as `AudioEngine::stop_at` does it: transport stopped, playhead
/// back to 0, generation bumped) resets on the audio thread in the next
/// block: one `reset`, a note-off for every sounding pitch (clip notes
/// and a held live key), every deadline cleared. Playing again from 0
/// then attacks each clip note exactly once.
#[test]
fn a_stop_resets_every_instrument_on_the_next_block() {
    let (track, calls) = spy_track(1);
    track.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    track.note_on(70, 100);
    harness.render_block();
    assert_eq!(
        notes_and_resets(&calls),
        vec![Spied::On(60), Spied::On(64), Spied::On(70)]
    );
    calls.lock_ignore_poison().clear();

    harness.playing.store(false, Ordering::Relaxed);
    harness.playhead_samples.store(0, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    assert_eq!(
        notes_and_resets(&calls),
        vec![Spied::Reset, Spied::Off(60), Spied::Off(64), Spied::Off(70)]
    );
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
    for pitch in [60, 64, 70] {
        assert!(!track.is_note_active(pitch));
        assert_eq!(track.scheduled_note_off_sample(pitch), i64::MAX);
    }

    calls.lock_ignore_poison().clear();
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..20 {
        harness.render_block();
    }
    let calls = notes_and_resets(&calls);
    for pitch in [60, 64] {
        let ons = calls.iter().filter(|c| **c == Spied::On(pitch)).count();
        assert_eq!(
            ons, 1,
            "exactly one attack of {pitch} after Stop: {calls:?}"
        );
    }
}

#[test]
fn muted_and_instrument_less_tracks_acknowledge_a_reset_in_one_block() {
    let (muted, calls) = spy_track(1);
    muted.set_muted(true);
    let bus = TrackHandle::new(2);
    let harness = MixHarness::new(vec![muted.clone(), bus.clone()]);
    harness.reset_generation.store(3, Ordering::Release);
    harness.render_block();
    assert_eq!(muted.reset_applied.load(Ordering::Relaxed), 3);
    assert_eq!(bus.reset_applied.load(Ordering::Relaxed), 3);
    assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
}

#[test]
fn a_busy_instrument_acknowledges_the_reset_on_a_later_block() {
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.reset_generation.store(1, Ordering::Release);
    {
        let _busy = track.instrument.lock_for_test();
        harness.render_block();
    }
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 0);
    harness.render_block();
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
    assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
}

#[test]
fn waiting_for_acks_returns_nothing_while_the_callback_runs() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    let track = engine.add_track(1);
    let stop = Arc::new(AtomicBool::new(false));
    let callback = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                driver.pump(256);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    };
    let target = engine
        .shared
        .reset_generation
        .fetch_add(1, Ordering::Release)
        + 1;
    let left = wait_for_reset_acks(
        std::slice::from_ref(&track),
        target,
        engine.heartbeat_counter(),
        std::time::Duration::from_secs(2),
    );
    stop.store(true, Ordering::Relaxed);
    callback.join().unwrap();
    assert!(left.is_empty());
}

#[test]
fn waiting_for_acks_gives_up_early_on_a_dead_stream() {
    let (track, _calls) = spy_track(1);
    let heartbeat = AtomicU64::new(0);
    let start = std::time::Instant::now();
    let left = wait_for_reset_acks(
        std::slice::from_ref(&track),
        1,
        &heartbeat,
        std::time::Duration::from_secs(2),
    );
    assert_eq!(left.len(), 1);
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
}

#[test]
fn a_stream_counts_as_dead_after_three_block_periods_but_never_under_50_ms() {
    let ms = std::time::Duration::from_millis;
    assert_eq!(crate::audio::dead_after_for_block_period(0), ms(50));
    assert_eq!(crate::audio::dead_after_for_block_period(5_333_333), ms(50));
    // A 4096-frame block at 48 kHz is 85.3 ms.
    let long = 4096 * 1_000_000_000 / 48_000;
    assert!(crate::audio::dead_after_for_block_period(long) > ms(250));
}

#[test]
fn reset_offline_resets_and_renders_once_off_the_calling_thread() {
    let (track, calls) = spy_track(1);
    track.note_on(60, 100);
    track.reset_offline(48_000);
    let calls = calls.lock_ignore_poison().clone();
    assert_eq!(&calls[..2], &[Spied::Reset, Spied::Off(60)]);
    assert_eq!(calls.len(), 3);
    let Spied::Render(thread) = calls[2] else {
        panic!("expected one render last, got {calls:?}");
    };
    assert_ne!(
        thread,
        std::thread::current().id(),
        "rendered on a helper thread"
    );
    assert!(!track.is_note_active(60));
}

/// Live: a Stop in the middle of a clip note on the real Firefly Synth 2,
/// through the engine's own reset and panic, leaves it silent.
#[test]
#[ignore = "live: needs ~/.clap/FireflySynth2.clap"]
fn firefly_goes_silent_after_a_stop_in_the_middle_of_a_note() {
    let Some(path) = std::env::var_os("HOME").map(|h| {
        std::path::PathBuf::from(h)
            .join(".clap/FireflySynth2.clap/Contents/x86_64-linux/FireflySynth2.clap")
    }) else {
        return;
    };
    let Some(info) = path
        .is_file()
        .then(|| {
            crate::clap_host::plugins_in_file(&path)
                .ok()?
                .into_iter()
                .next()
        })
        .flatten()
    else {
        eprintln!("skipping: Firefly Synth 2 not installed");
        return;
    };
    let (synth, _) = crate::clap_host::instantiate_instrument(&info, 48_000, 4096).expect("loads");
    let track = TrackHandle::new(1);
    track.set_instrument(Some(synth));
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 8.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    let frames: usize = std::env::var("FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    let rms = |blocks: &[Vec<f32>]| {
        let all: Vec<f32> = blocks.concat();
        (all.iter().map(|s| s * s).sum::<f32>() / all.len() as f32).sqrt()
    };
    let stop_after: usize = std::env::var("STOP_AFTER")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let played: Vec<Vec<f32>> = (0..stop_after)
        .map(|_| harness.render_frames(frames))
        .collect();
    harness.playing.store(false, Ordering::Relaxed);
    harness.playhead_samples.store(0, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    let after: Vec<Vec<f32>> = (0..375).map(|_| harness.render_frames(frames)).collect();
    let (during, last) = (
        rms(&played[stop_after / 2..]),
        rms(&after[after.len() - 94..]),
    );
    eprintln!("[stop] engine: note {during:.5}, last 0.5 s {last:.6}");
    assert!(during > 1e-3, "Firefly sounded");
    assert!(last < 1e-5, "Firefly rings on after a Stop: {last}");
}
