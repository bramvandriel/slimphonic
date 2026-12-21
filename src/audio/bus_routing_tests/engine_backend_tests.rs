//! `AudioEngine` driven through the fake backend: the real stream
//! handling (open, start, rebuild, events, the frame clock) around
//! `mix_callback`, with blocks pumped by the test.

use super::*;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::audio_backend::StreamRequest;

fn fake_engine(range: (u32, u32)) -> (AudioEngine, FakeDriver) {
    let (backend, driver) = FakeBackend::new(range);
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    (engine, driver)
}

/// A track playing a constant level straight into master.
fn add_constant_track(engine: &AudioEngine, id: u64) -> Arc<TrackHandle> {
    let track = engine.add_track(id);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_output_gain(50.0);
    track.set_routes_to_master(true);
    track
}

/// An instrument that records every rate it is activated at.
pub(super) struct ActivationCounter(pub(super) Arc<Mutex<Vec<u32>>>);

impl Instrument for ActivationCounter {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        _output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
    }
    fn reset(&mut self) {}
    fn reactivate(&mut self, sample_rate: u32) -> bool {
        self.0.lock_ignore_poison().push(sample_rate);
        true
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// An engine at 48 kHz with one counting instrument on a track.
pub(super) fn engine_with_counter() -> (AudioEngine, FakeDriver, Arc<Mutex<Vec<u32>>>) {
    let (engine, driver) = fake_engine((44_100, 96_000));
    let seen = Arc::new(Mutex::new(Vec::new()));
    engine
        .add_track(1)
        .set_instrument(Some(Box::new(ActivationCounter(seen.clone()))));
    (engine, driver, seen)
}

fn request(sample_rate: u32, buffer_frames: Option<u32>) -> StreamRequest {
    StreamRequest {
        sample_rate,
        buffer_frames,
    }
}

#[test]
fn the_frame_clock_advances_once_per_block_and_keeps_counting_across_a_rebuild() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    assert_eq!(driver.requests(), vec![request(48_000, Some(512))]);
    assert_eq!(engine.observed_buffer_frames(), None);
    driver.pump_blocks(3, 512);
    let clock = engine.frame_clock().clone();
    assert_eq!((clock.blocks(), clock.frames()), (3, 1536));
    assert_eq!(engine.heartbeat(), 3, "the block count is the heartbeat");
    assert_eq!(engine.observed_buffer_frames(), Some(512));

    engine.set_buffer_size(Some(128)).unwrap();
    assert_eq!(driver.requests().last(), Some(&request(48_000, Some(128))));
    assert_eq!(engine.observed_buffer_frames(), None, "a fresh stream");
    driver.pump_blocks(2, 128);
    assert_eq!((clock.blocks(), clock.frames()), (5, 1792));
    assert_eq!(engine.observed_buffer_frames(), Some(128));
}

#[test]
fn a_rebuild_in_the_middle_of_an_audio_take_keeps_the_pass_stamps() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    engine.set_take_flags(true, false);
    driver.pump_blocks(1, 512);
    engine.shared.pass_stamps.push(512, 0.0, 0);
    engine.set_buffer_size(Some(128)).unwrap();
    driver.pump_blocks(2, 128);
    assert_eq!(engine.pass_stamps().wraps, 1, "the take went on");
}

#[test]
fn a_rate_change_reopens_the_stream_and_a_refused_one_falls_back() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    add_constant_track(&engine, 1);
    engine.set_sample_rate(96_000).unwrap();
    assert_eq!(engine.sample_rate, 96_000);
    assert_eq!(engine.sample_rates(), [44_100, 48_000, 88_200, 96_000]);
    assert!(!engine.sample_rate_is_fixed());
    assert!(driver.pump(256));
    assert!(driver.output().iter().any(|s| *s != 0.0), "the track plays");

    assert!(engine.set_sample_rate(192_000).is_err());
    assert_eq!(engine.sample_rate, 96_000, "kept the old rate");
    assert_eq!(
        driver.requests(),
        vec![
            request(48_000, Some(512)),
            request(96_000, Some(512)),
            request(192_000, Some(512)),
            request(96_000, Some(512)),
        ]
    );
    assert!(driver.pump(256), "a stream at the old rate runs again");
    assert_eq!(engine.frame_clock().blocks(), 2);
}

#[test]
fn the_engine_renders_through_the_backend_exactly_as_mix_callback_does() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    // The harness's master clip runs at 1x.
    engine.set_oversampling_factor(1);
    add_constant_track(&engine, 1);
    let direct = TrackHandle::new(1);
    direct.set_instrument(Some(Box::new(ConstantInstrument)));
    direct.set_output_gain(50.0);
    direct.set_routes_to_master(true);
    let harness = MixHarness::new(vec![direct]);
    for _ in 0..3 {
        assert!(driver.pump(256));
        assert_eq!(driver.output(), harness.render_block());
    }
}

#[test]
fn stream_events_reach_the_dropout_counters() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    let count = |name: &str| {
        engine
            .dropouts()
            .snapshot()
            .iter()
            .find(|(n, _)| n.name == name)
            .map(|(_, v)| *v)
            .unwrap()
    };
    driver.xrun();
    driver.stream_error("test error");
    assert_eq!((count("xruns"), count("stream_errors")), (1, 1));
    assert!(!engine.take_needs_rebuild());
}

#[test]
fn dropping_the_engine_closes_its_stream() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    assert!(driver.has_stream());
    drop(engine);
    assert!(!driver.has_stream());
    assert!(!driver.pump(64));
}

#[test]
fn a_backend_block_neither_allocates_nor_frees_once_warmed_up() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    let track = add_constant_track(&engine, 1);
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 0.5,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }]);
    engine.set_song_end_beats(1.0);
    engine.set_playing(true);
    // Warm-up: installs the published track list and grows every scratch
    // buffer, past a loop wrap (1 beat at 120 BPM = 24 000 frames).
    driver.pump_blocks(120, 256);
    engine.collect_retired();
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    // Another loop wrap, note-on and note-off included.
    driver.pump_blocks(120, 256);
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        (allocs, frees),
        "a block through the backend allocates or frees"
    );
    assert!(driver.output().iter().any(|s| *s != 0.0));
}

/// `bench_mix_callback`'s song rendered both ways in one process,
/// interleaved: `mix_callback` called directly (as `bench_mix_callback`
/// does) and through the engine's backend path (the fake backend's pump,
/// `run_block`, `EngineProcess`). The difference is the backend layer's
/// cost. Run by hand:
/// `cargo test --release bench_mix_callback -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_through_backend() {
    let harness = MixHarness::new(bench_song_tracks(TrackHandle::new));
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    let (engine, driver) = fake_engine((48_000, 48_000));
    engine.set_oversampling_factor(1);
    bench_song_tracks(|id| engine.add_track(id));
    engine.set_song_end_beats(8.0);
    engine.set_playing(true);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..200 {
        harness.render_into(&mut scratch);
        driver.pump(256);
    }
    const BATCH: usize = 1000;
    let time = |f: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        for _ in 0..BATCH {
            f();
        }
        start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
    };
    let (mut direct, mut backend) = (Vec::new(), Vec::new());
    for _ in 0..9 {
        direct.push(time(&mut || harness.render_into(&mut scratch)));
        backend.push(time(&mut || {
            driver.pump(256);
        }));
    }
    direct.sort_by(|a, b| a.total_cmp(b));
    backend.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] 8 TriadicSynth tracks + 1 Reverb, µs per 256-frame block (median of 9 x \
         {BATCH}, interleaved): direct mix_callback {:.2}, through the backend {:.2} \
         ({:+.2}%); lost blocks: {:?}",
        direct[4],
        backend[4],
        (backend[4] / direct[4] - 1.0) * 100.0,
        engine.dropouts().snapshot()
    );
}

#[test]
fn a_fake_shutdown_causes_one_rebuild_with_its_reason() {
    let (engine, driver) = fake_engine((44_100, 96_000));
    assert!(!engine.take_needs_rebuild());
    driver.shutdown("the server went away");
    assert!(engine.take_needs_rebuild());
    assert_eq!(
        engine.take_rebuild_reason().as_deref(),
        Some("the server went away")
    );
    assert!(!engine.take_needs_rebuild(), "one request, one rebuild");
    assert_eq!(engine.take_rebuild_reason(), None);
}

#[test]
fn a_fake_reset_request_causes_one_rebuild() {
    let (engine, driver) = fake_engine((44_100, 96_000));
    driver.reset_requested("the server changed its rate");
    assert!(engine.take_needs_rebuild());
    assert_eq!(
        engine.take_rebuild_reason().as_deref(),
        Some("the server changed its rate")
    );
    assert!(!engine.take_needs_rebuild());
}

#[test]
fn a_hundred_latency_events_cause_no_rebuild() {
    let (engine, driver) = fake_engine((44_100, 96_000));
    for _ in 0..100 {
        driver.latency_changed();
        driver.pump(256);
    }
    assert!(!engine.take_needs_rebuild());
    assert_eq!(engine.take_rebuild_reason(), None);
}

#[test]
fn a_latency_step_restarts_the_output_fit_with_no_false_ppm() {
    let (engine, driver) = fake_engine((44_100, 96_000));
    driver.set_output_latency_ns(10_000_000);
    // Four seconds of steady blocks: a fit exists, near 0 ppm.
    driver.pump_blocks(750, 256);
    let before = engine.output_drift_fit().expect("a fit after four seconds");
    assert!(before.ppm().abs() < 5.0, "steady: {} ppm", before.ppm());
    // The latency steps by 5 ms (inside the jump threshold, so only the
    // restart keeps it out of the fit).
    for step in 1..=3u64 {
        driver.set_output_latency_ns(10_000_000 + step * 5_000_000);
        driver.latency_changed();
        driver.pump_blocks(750, 256);
        let fit = engine.output_drift_fit().expect("a fit");
        assert!(
            fit.ppm().abs() < 5.0,
            "after step {step}: {} ppm",
            fit.ppm()
        );
    }
}

#[test]
fn a_device_with_one_rate_offers_one() {
    let (engine, _driver) = fake_engine((48_000, 48_000));
    assert_eq!(engine.sample_rates(), [48_000]);
    assert!(!engine.sample_rate_is_fixed());
}

#[test]
fn a_rebuild_that_grants_another_rate_reactivates_plugins_and_oversampling() {
    let (mut engine, driver, seen) = engine_with_counter();
    assert_eq!(
        (engine.plugin_rate, engine.oversampling_factor()),
        (48_000, 4)
    );
    driver.grant_on_next_open(96_000);
    engine.set_buffer_size(Some(128)).unwrap();
    assert_eq!(engine.sample_rate, 96_000);
    assert_eq!(engine.plugin_rate, 96_000);
    assert_eq!(*seen.lock_ignore_poison(), vec![96_000]);
    assert_eq!(engine.oversampling_factor(), 1);
    // The stream it granted keeps rendering.
    assert!(driver.pump(128));
}

#[test]
fn a_rebuild_at_the_same_rate_leaves_plugins_alone() {
    let (mut engine, _driver, seen) = engine_with_counter();
    engine.set_buffer_size(Some(128)).unwrap();
    assert!(seen.lock_ignore_poison().is_empty());
}

#[test]
fn set_sample_rate_reactivates_once() {
    let (mut engine, _driver, seen) = engine_with_counter();
    engine.set_sample_rate(96_000).unwrap();
    assert_eq!(*seen.lock_ignore_poison(), vec![96_000]);
    assert_eq!(
        (engine.plugin_rate, engine.oversampling_factor()),
        (96_000, 1)
    );
    // A refused rate rolls the plugins back to the old rate, once.
    assert!(engine.set_sample_rate(192_000).is_err());
    assert_eq!(*seen.lock_ignore_poison(), vec![96_000, 192_000, 96_000]);
    assert_eq!(engine.plugin_rate, 96_000);
}

/// Two fakes under one `AutoBackend`, "first" the only auto candidate.
fn two_backend_engine() -> (AudioEngine, FakeDriver, FakeDriver) {
    use crate::audio_backend::auto::AutoBackend;
    let (first, d1) = FakeBackend::new((44_100, 96_000));
    let (second, d2) = FakeBackend::new((44_100, 96_000));
    let auto = AutoBackend::new(
        vec![
            Box::new(first.named("first")),
            Box::new(second.named("second")),
        ],
        None,
    )
    .with_auto_order(vec![0]);
    let engine = AudioEngine::with_backend(Box::new(auto)).expect("the first fake opens");
    (engine, d1, d2)
}

#[test]
fn switching_the_policy_rebuilds_on_the_named_backend() {
    use crate::audio_backend::auto::BackendPolicy;
    let (mut engine, d1, d2) = two_backend_engine();
    assert_eq!(engine.backend_name(), "first");
    engine
        .set_backend_policy(BackendPolicy::Only("second"))
        .unwrap();
    assert_eq!(engine.backend_name(), "second");
    assert!(d2.has_stream() && !d1.has_stream());
    assert_eq!(engine.backend_policy(), BackendPolicy::Only("second"));
    engine.set_backend_policy(BackendPolicy::Auto).unwrap();
    assert_eq!(engine.backend_name(), "first");
    assert!(d1.has_stream() && !d2.has_stream());
}

#[test]
fn a_failed_switch_keeps_the_old_backend_and_reports() {
    use crate::audio_backend::auto::BackendPolicy;
    let (mut engine, d1, d2) = two_backend_engine();
    d2.fail_next_open("busy");
    let err = engine
        .set_backend_policy(BackendPolicy::Only("second"))
        .unwrap_err();
    assert_eq!(err, "busy");
    assert_eq!(engine.backend_policy(), BackendPolicy::Auto);
    assert_eq!(engine.backend_name(), "first");
    assert!(d1.has_stream() && !d2.has_stream());
}

#[test]
fn none_issues_no_request() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    driver.set_request_result(Ok(true));
    engine.set_buffer_size(Some(256)).unwrap();
    engine.set_buffer_size(None).unwrap();
    assert_eq!(driver.buffer_requests(), vec![Some(256), None]);
    assert_eq!(driver.requests().len(), 1, "no stream was reopened");
    assert_eq!(engine.buffer_size_frames, None);
}

#[test]
fn a_stream_that_applies_the_request_is_not_rebuilt() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    assert!(
        engine.buffer_change_needs_rebuild(),
        "the default asks for a rebuild"
    );
    driver.set_request_result(Ok(true));
    assert!(!engine.buffer_change_needs_rebuild());
    engine.set_buffer_size(Some(128)).unwrap();
    assert_eq!(driver.requests().len(), 1, "the rebuild count stays 0");
    assert_eq!(engine.buffer_size_frames, Some(128));
}

#[test]
fn a_stream_that_asks_for_a_rebuild_is_rebuilt_at_the_new_size() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    engine.set_buffer_size(Some(128)).unwrap();
    assert_eq!(driver.requests().last(), Some(&request(48_000, Some(128))));
    assert_eq!(engine.buffer_size_frames, Some(128));
}

#[test]
fn a_refused_request_keeps_the_old_size_with_the_error() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    driver.set_request_result(Err("the server said no".to_string()));
    let err = engine.set_buffer_size(Some(64)).unwrap_err();
    assert!(err.contains("the server said no"), "{err}");
    assert_eq!(engine.buffer_size_frames, Some(512));
    assert_eq!(driver.requests().len(), 1);
}

#[test]
fn a_fake_backend_granting_another_size_shows_in_running() {
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    driver.set_request_result(Ok(true));
    engine.set_buffer_size(Some(128)).unwrap();
    driver.pump_blocks(1, 256);
    assert_eq!(engine.buffer_size_frames, Some(128), "requested");
    assert_eq!(engine.observed_buffer_frames(), Some(256), "running");
}

/// Writes a ramp into extra output slot 7 and records what slot 7 held on entry.
struct ExtraProbe(Arc<Mutex<Vec<f32>>>);

impl crate::audio_backend::Process for ExtraProbe {
    fn process(&mut self, block: &mut crate::audio_backend::DuplexBlock<'_>) {
        let Some(seven) = block.extra_outputs.slot_mut(7) else {
            return;
        };
        self.0.lock_ignore_poison().extend_from_slice(seven);
        for (i, v) in seven.iter_mut().enumerate() {
            *v = (block.first_frame + i as u64) as f32;
        }
    }
}

#[test]
fn extra_outputs_reach_the_process_zeroed_and_tagged_by_slot() {
    use crate::audio_backend::{AudioBackend, ExtraOutput};
    let (mut backend, driver) = FakeBackend::new((44_100, 96_000));
    let entered = Arc::new(Mutex::new(Vec::new()));
    let probe = entered.clone();
    let mut stream = backend
        .open(
            request(48_000, Some(64)),
            crate::audio_backend::StreamCallbacks {
                make_process: Box::new(move |_| Box::new(ExtraProbe(probe))),
                events: Arc::new(crate::audio_backend::fake::CountingEvents::default()),
                clock: Arc::new(crate::audio_backend::FrameClock::default()),
            },
        )
        .expect("opens");
    stream.start().unwrap();
    let outputs = [
        ExtraOutput {
            slot: 7,
            name: "Out 3/4".to_string(),
            links: vec!["system:playback_3".to_string()],
        },
        ExtraOutput {
            slot: 9,
            name: "Out 5/6".to_string(),
            links: Vec::new(),
        },
    ];
    stream.set_extra_outputs(&outputs).unwrap();
    assert_eq!(driver.extra_outputs(), outputs);
    driver.pump_blocks(2, 64);
    let ramp: Vec<f32> = (64..128).map(|v| v as f32).collect();
    assert_eq!(driver.extra_output(7), Some(ramp), "the last block's ramp");
    assert_eq!(
        driver.extra_output(9),
        Some(vec![0.0; 64]),
        "untouched slot"
    );
    assert_eq!(driver.extra_output(8), None);
    assert!(
        entered.lock_ignore_poison().iter().all(|v| *v == 0.0),
        "every block arrived zeroed, though the last one left a ramp behind"
    );
    assert_eq!(entered.lock_ignore_poison().len(), 128);
}

#[test]
fn the_fakes_extra_outputs_outlive_the_stream_that_set_them() {
    use crate::audio_backend::{AudioBackend, ExtraOutput, OutputDevice};
    let (mut backend, driver) = FakeBackend::new((44_100, 96_000));
    driver.set_output_devices(vec![OutputDevice {
        name: "Card".to_string(),
        ports: vec!["Card:playback_1".to_string()],
    }]);
    assert_eq!(backend.outputs()[0].ports, vec!["Card:playback_1"]);
    let open = |backend: &mut FakeBackend| {
        backend
            .open(
                request(48_000, Some(64)),
                crate::audio_backend::StreamCallbacks {
                    make_process: Box::new(|_| Box::new(ExtraProbe(Default::default()))),
                    events: Arc::new(crate::audio_backend::fake::CountingEvents::default()),
                    clock: Arc::new(crate::audio_backend::FrameClock::default()),
                },
            )
            .expect("opens")
    };
    let mut first = open(&mut backend);
    first
        .set_extra_outputs(&[ExtraOutput {
            slot: 7,
            name: "x".to_string(),
            links: Vec::new(),
        }])
        .unwrap();
    drop(first);
    let mut second = open(&mut backend);
    second.start().unwrap();
    driver.pump(64);
    assert!(driver.extra_output(7).is_some(), "slot 7 is still carried");
}

#[test]
fn extra_outputs_survive_a_backend_switch() {
    use crate::audio_backend::ExtraOutput;
    let (mut engine, driver) = fake_engine((44_100, 96_000));
    let outputs = vec![ExtraOutput {
        slot: 7,
        name: "Out".to_string(),
        links: Vec::new(),
    }];
    engine.set_extra_outputs(&outputs).unwrap();
    // The next stream is another backend's (cpal to JACK): it starts with none.
    driver.forget_extra_outputs();
    assert!(driver.extra_outputs().is_empty());
    engine.retry_backend().unwrap();
    assert_eq!(driver.extra_outputs(), outputs, "the engine asked again");
}

/// Starts a fake engine at 48 kHz with 21.33 ms of output latency, ten stopped 1024-frame
/// blocks in (the fake's clock is at 10 240 frames, 213.33 ms).
fn anchored_start_rig() -> (AudioEngine, FakeDriver) {
    let (engine, driver) = fake_engine((48_000, 48_000));
    driver.set_output_latency_ns(21_333_333);
    driver.pump_blocks(10, 1024);
    (engine, driver)
}

/// The playhead (in frames) at the start of the next 1024-frame block after `post` ran, and
/// the time that block is heard.
fn playhead_at_next_block(
    engine: &AudioEngine,
    driver: &FakeDriver,
    post: impl FnOnce(&AudioEngine),
) -> (u64, i64) {
    post(engine);
    engine.set_playing(true);
    let heard = crate::audio_backend::frames_to_ns(10 * 1024, 48_000) + 21_333_333;
    driver.pump_blocks(1, 1024);
    let after = engine.shared.playhead_samples.load(Ordering::Relaxed);
    (after - 1024, heard)
}

#[test]
fn an_anchored_seek_starts_the_song_where_it_should_be_by_the_time_it_is_heard() {
    let (engine, driver) = anchored_start_rig();
    let anchor = 200_000_000u64;
    let (start, heard) = playhead_at_next_block(&engine, &driver, |e| e.seek_anchored(0.0, anchor));
    // Heard includes the master path's own delay (the oversampling stage's frames here).
    let lateness = engine.heard_lateness_frames();
    let heard = heard + crate::audio_backend::frames_to_ns(lateness, 48_000);
    let expected = ((heard - anchor as i64) as f64 * 48_000.0 / 1e9).round() as i64;
    assert!(expected > 1000, "{expected}");
    assert!(
        (start as i64 - expected).abs() <= 1,
        "{start} vs {expected}"
    );
}

#[test]
fn an_anchor_more_than_two_seconds_away_starts_at_the_position() {
    for anchor in [3_000_000_000u64, 0] {
        let (engine, driver) = anchored_start_rig();
        // The second case: the block is heard 234 ms after 0, so age the clock past the cap.
        if anchor == 0 {
            driver.pump_blocks(100, 1024);
        }
        engine.stop_at(0.0);
        driver.pump_blocks(1, 1024);
        assert_eq!(engine.shared.playhead_samples.load(Ordering::Relaxed), 0);
        engine.seek_anchored(0.0, anchor);
        engine.set_playing(true);
        driver.pump_blocks(1, 1024);
        assert_eq!(
            engine.shared.playhead_samples.load(Ordering::Relaxed),
            1024,
            "anchor {anchor}"
        );
    }
}

#[test]
fn a_plain_seek_starts_exactly_at_its_position_even_after_an_anchored_one_was_replaced() {
    let (engine, driver) = anchored_start_rig();
    let (start, _) = playhead_at_next_block(&engine, &driver, |e| {
        e.seek_anchored(0.0, 200_000_000);
        e.seek(0.0);
    });
    assert_eq!(start, 0);
}

/// A constant level while a note is held, logging every note-on pitch.
struct GateInstrument {
    held: bool,
    on: Arc<Mutex<Vec<u8>>>,
}

impl Instrument for GateInstrument {
    fn note_on(&mut self, note: u8, _velocity: u8) {
        self.held = true;
        self.on.lock_ignore_poison().push(note);
    }
    fn note_off(&mut self, _note: u8) {
        self.held = false;
    }
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        if !self.held {
            return;
        }
        for frame in output.chunks_mut(out_channels) {
            if let [l, r, ..] = frame {
                *l += gain_l;
                *r += gain_r;
            }
        }
    }
    fn reset(&mut self) {
        self.held = false;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// The anchored-start rig with three tracks that each hold a note from beat 0, played in
/// callbacks of `block` frames, `master_latency` frames of Master delay in place.
struct HeldStart {
    engine: AudioEngine,
    driver: FakeDriver,
    /// The fake's frame clock: where the next callback's first frame is.
    clock: u64,
    block: usize,
    on: Arc<Mutex<Vec<u8>>>,
}

impl HeldStart {
    fn new(block: usize, master_latency: u32) -> Self {
        let (engine, driver) = anchored_start_rig();
        add_master_latency(&engine, master_latency);
        let on = Arc::new(Mutex::new(Vec::with_capacity(64)));
        for (id, pitch) in [(1u64, 60u8), (2, 64), (3, 67)] {
            let track = engine.add_track(id);
            let held = false;
            track.set_instrument(Some(Box::new(GateInstrument {
                held,
                on: on.clone(),
            })));
            track.set_output_gain(10.0 * id as f32);
            track.set_routes_to_master(true);
            track.set_midi_notes(vec![PlacedMidiNote {
                note: pitch,
                start_beat: 0.0,
                length_beats: 100.0,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
                bypass: false,
            }]);
        }
        let mut rig = Self {
            engine,
            driver,
            clock: 10 * 1024,
            block,
            on,
        };
        // Installs the tracks and the delay before anything is measured.
        rig.pump(2);
        rig
    }

    fn pump_frames(&mut self, frames: usize) {
        self.driver.pump_blocks(1, frames);
        self.clock += frames as u64;
    }

    fn pump(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.pump_frames(self.block);
        }
    }

    /// When output frame `frame` is heard: the fake's output latency and the Master delay.
    fn heard_ns(&self, frame: u64) -> i64 {
        let lateness = self.engine.heard_lateness_frames();
        crate::audio_backend::frames_to_ns(frame + lateness, 48_000) + 21_333_333
    }

    fn playhead(&self) -> u64 {
        self.engine.shared.playhead_samples.load(Ordering::Relaxed)
    }

    /// Posts a start at `beats` anchored just before `frame` is heard, so that frame is the
    /// first the song sounds on, and starts the transport.
    fn start_at(&self, beats: f32, frame: u64) {
        self.anchor_at(beats, frame);
        self.engine.set_playing(true);
    }

    fn anchor_at(&self, beats: f32, frame: u64) {
        let anchor = (self.heard_ns(frame) - 5_000) as u64;
        self.engine.seek_anchored(beats, anchor);
    }

    /// Pumps blocks until the playhead leaves where the hold kept it; the output frame the
    /// song's first frame (at `position`, in frames) was rendered on.
    fn started_at(&mut self, position: u64) -> u64 {
        let held = self.playhead();
        for _ in 0..2000 {
            let before = self.clock;
            self.pump(1);
            let now = self.playhead();
            if now != held {
                return before + self.block as u64 - (now - position);
            }
        }
        panic!("the song never started");
    }

    fn output_is_silent(&self) -> bool {
        self.driver.output().iter().all(|s| *s == 0.0)
    }
}

#[test]
fn an_anchored_start_100_ms_ahead_begins_on_the_frame_heard_then() {
    for block in [64, 256, 1024] {
        let mut rig = HeldStart::new(block, 512);
        assert!(rig.engine.heard_lateness_frames() >= 512);
        let target = rig.clock + 4800 + 13;
        rig.start_at(0.0, target);
        let started = rig.started_at(0);
        assert!(
            (started as i64 - target as i64).abs() <= 1,
            "block {block}: {started} vs {target}"
        );
    }
}

#[test]
fn a_held_block_renders_silence_and_schedules_no_notes() {
    let mut rig = HeldStart::new(256, 0);
    rig.start_at(0.0, rig.clock + 2400);
    for _ in 0..5 {
        rig.pump(1);
        assert!(rig.output_is_silent());
        assert!(rig.on.lock_ignore_poison().is_empty());
        assert_eq!(rig.playhead(), 0);
    }
    rig.started_at(0);
    assert_eq!(rig.on.lock_ignore_poison().len(), 3);
    assert!(!rig.output_is_silent());
}

#[test]
fn an_anchored_seek_posted_before_the_transport_plays_still_holds_it_and_sounds_no_old_frame() {
    let mut rig = HeldStart::new(256, 0);
    let target = rig.clock + 4800;
    rig.anchor_at(1.0, target);
    rig.pump(2);
    rig.engine.set_playing(true);
    for _ in 0..5 {
        rig.pump(1);
        assert!(rig.output_is_silent());
        assert!(rig.on.lock_ignore_poison().is_empty());
        assert_eq!(rig.playhead(), 0);
    }
    let started = rig.started_at(24_000);
    assert!(
        (started as i64 - target as i64).abs() <= 1,
        "{started} vs {target}"
    );
}

#[test]
fn an_anchor_is_waited_for_up_to_its_own_limit_and_not_past_it() {
    for (limit_ns, played) in [(20_000_000_000i64, 0), (5_000_000_000, 256)] {
        let mut rig = HeldStart::new(256, 0);
        let anchor = rig.heard_ns(rig.clock) + 10_000_000_000;
        rig.engine
            .seek_anchored_within(0.0, anchor as u64, limit_ns);
        rig.engine.set_playing(true);
        rig.pump(1);
        assert_eq!(rig.playhead(), played, "limit {limit_ns} ns");
    }
}

#[test]
fn a_plain_seek_posted_during_the_hold_starts_at_once_at_its_position() {
    let mut rig = HeldStart::new(256, 0);
    rig.start_at(0.0, rig.clock + 4800);
    rig.pump(3);
    rig.engine.seek(1.0);
    rig.pump(1);
    assert_eq!(rig.playhead(), 24_000 + 256);
}

#[test]
fn an_anchored_seek_posted_during_the_hold_holds_for_its_own_anchor() {
    let mut rig = HeldStart::new(256, 0);
    rig.start_at(0.0, rig.clock + 4800);
    rig.pump(3);
    let target = rig.clock + 2000 + 7;
    rig.anchor_at(1.0, target);
    let started = rig.started_at(24_000);
    assert!(
        (started as i64 - target as i64).abs() <= 1,
        "{started} vs {target}"
    );
}

#[test]
fn an_anchor_more_than_two_seconds_ahead_is_applied_at_once_and_one_under_it_is_held() {
    for (ahead_ns, played) in [(2_500_000_000i64, 256), (1_900_000_000, 0)] {
        let mut rig = HeldStart::new(256, 0);
        let anchor = rig.heard_ns(rig.clock) + ahead_ns;
        rig.engine.seek_anchored(0.0, anchor as u64);
        rig.engine.set_playing(true);
        rig.pump(1);
        assert_eq!(rig.playhead(), played, "{ahead_ns} ns ahead");
    }
}

#[test]
fn a_split_callback_renders_the_start_exactly_as_two_callbacks_would() {
    let (mut split, mut apart) = (HeldStart::new(1024, 512), HeldStart::new(1024, 512));
    let target = split.clock + 300;
    split.start_at(0.0, target);
    apart.start_at(0.0, target);
    split.pump(1);
    apart.pump_frames(300);
    apart.pump_frames(724);
    assert_eq!(split.playhead(), 724);
    assert_eq!(apart.playhead(), 724);
    let (whole, second) = (split.driver.output(), apart.driver.output());
    assert!(
        second.iter().any(|s| *s != 0.0),
        "the start is audible in the block"
    );
    let same = whole[600..]
        .iter()
        .zip(&second)
        .all(|(a, b)| a.to_bits() == b.to_bits());
    assert!(
        same,
        "the chunk from the anchor differs from a callback of its own"
    );
}

#[test]
fn the_parallel_graph_equals_the_serial_mix_for_a_held_then_started_run() {
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    let mut runs = Vec::new();
    for parallel in [false, true] {
        let mut rig = HeldStart::new(512, 128);
        if parallel {
            rig.engine
                .shared
                .enable_graph_for_test(pool.clone(), 3, Some(3));
        }
        rig.start_at(0.0, rig.clock + 2000 + 11);
        let mut heard = Vec::new();
        for _ in 0..12 {
            rig.pump(1);
            heard.extend(rig.driver.output().iter().map(|s| s.to_bits()));
        }
        runs.push(heard);
    }
    assert!(runs[0].iter().any(|bits| *bits != 0));
    assert!(
        runs[0] == runs[1],
        "the parallel run differs from the serial one"
    );
}

#[test]
fn held_blocks_and_the_split_block_neither_allocate_nor_free() {
    let mut rig = HeldStart::new(1024, 0);
    // The first cycle warms every buffer up.
    rig.start_at(0.0, rig.clock + 3000 + 17);
    rig.started_at(0);
    rig.engine.stop_at(0.0);
    rig.pump(2);
    rig.engine.collect_retired();
    rig.on.lock_ignore_poison().clear();
    rig.start_at(0.0, rig.clock + 3000 + 17);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    rig.started_at(0);
    assert_eq!(
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count()
        ),
        (allocs, frees),
        "a held or split block allocates or frees"
    );
}

fn beats_played(engine: &AudioEngine) -> f64 {
    engine.shared.transport_stamps.read().latest_beats_played
}

#[test]
fn beats_played_grows_by_tempo_times_time_ignores_a_wrap_and_a_seek_and_resets_at_a_start() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    // Two beats long: the loop wraps every 48 000 frames; 120 BPM is 24 000 frames a beat.
    engine.set_song_end_beats(2.0);
    engine.set_playing(true);
    driver.pump_blocks(1, 1000);
    assert_eq!(beats_played(&engine), 0.0);
    driver.pump_blocks(60, 1000);
    // 61 blocks in, 60 000 frames played: past the wrap, 2.5 beats.
    assert!(
        (beats_played(&engine) - 2.5).abs() < 1e-9,
        "{}",
        beats_played(&engine)
    );
    engine.seek(0.25);
    driver.pump_blocks(12, 1000);
    // The seek added no beats and took none away: 72 000 frames played.
    assert!(
        (beats_played(&engine) - 3.0).abs() < 1e-9,
        "{}",
        beats_played(&engine)
    );
    engine.set_playing(false);
    driver.pump_blocks(2, 1000);
    engine.set_playing(true);
    driver.pump_blocks(1, 1000);
    assert_eq!(beats_played(&engine), 0.0);
    driver.pump_blocks(24, 1000);
    assert!(
        (beats_played(&engine) - 1.0).abs() < 1e-9,
        "{}",
        beats_played(&engine)
    );
}

#[test]
fn heard_beats_at_carries_the_beats_played_on_from_the_latest_block_as_song_beat_heard_at_does() {
    let (engine, driver) = fake_engine((48_000, 48_000));
    engine.set_song_end_beats(100.0);
    engine.seek(1.0);
    engine.set_playing(true);
    driver.pump_blocks(300, 1024);
    let map = TempoMap::flat(120.0);
    let ns = crate::audio_backend::frames_to_ns(300 * 1024 + 4800, 48_000);
    let song = engine
        .song_beat_heard_at(ns, &map)
        .expect("the fit is there");
    let played = engine
        .heard_beats_at(ns, &map)
        .expect("the fit is there")
        .played;
    // The song began at beat 1, so what it played is its beat less that.
    assert!((song - 1.0 - played).abs() < 1e-9, "{song} {played}");
    assert!(played > beats_played(&engine), "{played}");
}

/// A Master effect that delays the output by `frames`: everything is heard that much later.
fn add_master_latency(engine: &AudioEngine, frames: u32) {
    let slot = super::sync_latency_tests::latency_slot(frames);
    engine.master_effects.edit(|slots| slots.push(slot));
}

#[test]
fn an_anchored_start_counts_the_master_effects_delay_as_part_of_when_it_is_heard() {
    let anchor = 200_000_000u64;
    let mut starts = Vec::new();
    for latency in [0u32, 512] {
        let (engine, driver) = anchored_start_rig();
        add_master_latency(&engine, latency);
        let (start, _) = playhead_at_next_block(&engine, &driver, |e| e.seek_anchored(0.0, anchor));
        starts.push(start);
    }
    assert_eq!(starts[1] - starts[0], 512, "{starts:?}");
}

#[test]
fn midi_clock_ticks_are_due_when_the_master_effects_delay_has_passed() {
    // A delay of 100 ms swamps the real clock's wobble between the callback and the test.
    let latency = 4800u32;
    let mut earliest = Vec::new();
    for latency in [0, latency] {
        let (engine, driver) = fake_engine((48_000, 48_000));
        driver.set_output_latency_ns(0);
        add_master_latency(&engine, latency);
        engine.set_midi_clock_out_enabled(true);
        let queue = engine.midi_clock_out_queue();
        engine.set_playing(true);
        let before = crate::live_events::now_ns();
        driver.pump_blocks(2, 1024);
        let (due_ns, _) = queue.pop().expect("a start message is queued");
        earliest.push(due_ns.saturating_sub(before));
    }
    let delay_ns = crate::audio_backend::frames_to_ns(latency as u64, 48_000) as u64;
    assert!(earliest[1] >= delay_ns, "{earliest:?}");
    assert!(earliest[0] < delay_ns, "{earliest:?}");
}
