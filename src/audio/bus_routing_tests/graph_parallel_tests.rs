//! The parallel track graph (`audio/parallel.rs`): rendering tracks on a
//! private pool's workers gives the serial mix bit for bit, runs every track
//! once per block, keeps kept-on-one-core tracks on the callback thread, and
//! survives panics, restarts, swaps and plugins that fan out on the pool.

use super::graph_fixture::{build, Fnv, NoteClickEffect, Rng};
use super::sync_latency_tests::slot_of;
use super::*;
use crate::audio::parallel::{graph_cap, graph_need, workers_wanted};
use crate::thread_pool::ThreadPool;
use std::sync::atomic::AtomicU32;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

fn count(dropouts: &DropoutCounters, name: &str) -> u64 {
    dropouts
        .snapshot()
        .iter()
        .find(|(n, _)| n.name == name)
        .unwrap_or_else(|| panic!("no counter {name}"))
        .1
}

fn pool_of(workers: usize) -> Arc<ThreadPool> {
    Arc::new(ThreadPool::with_workers(workers))
}

/// Adds a constant level, counts its renders and the ones that ran on a
/// thread other than `home`, and spins first so workers get a share.
struct ProbeInstrument {
    level: f32,
    spin: Duration,
    home: ThreadId,
    renders: Arc<AtomicU32>,
    off_home: Arc<AtomicU32>,
}

impl ProbeInstrument {
    fn new(level: f32, spin: Duration) -> (Self, Arc<AtomicU32>, Arc<AtomicU32>) {
        let renders = Arc::new(AtomicU32::new(0));
        let off_home = Arc::new(AtomicU32::new(0));
        let probe = Self {
            level,
            spin,
            home: std::thread::current().id(),
            renders: renders.clone(),
            off_home: off_home.clone(),
        };
        (probe, renders, off_home)
    }
}

impl Instrument for ProbeInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        self.renders.fetch_add(1, Ordering::SeqCst);
        if std::thread::current().id() != self.home {
            self.off_home.fetch_add(1, Ordering::SeqCst);
        }
        let start = Instant::now();
        while start.elapsed() < self.spin {
            std::hint::spin_loop();
        }
        for s in output.iter_mut() {
            *s += self.level;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Fills `output` with `level`, then misbehaves as `fault` says.
struct FaultyInstrument {
    level: f32,
    home: ThreadId,
    fault: Arc<AtomicU32>,
    own_track: std::sync::Weak<TrackHandle>,
    spin: Duration,
}

const FAULT_NONE: u32 = 0;
/// Panics on any thread other than the one that built it.
const FAULT_PANIC_OFF_HOME: u32 = 1;
/// The same, while holding its own track's `output` write guard.
const FAULT_PANIC_UNDER_WRITE_OFF_HOME: u32 = 2;
const FAULT_PANIC_ALWAYS: u32 = 3;

impl Instrument for FaultyInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        let start = Instant::now();
        while start.elapsed() < self.spin {
            std::hint::spin_loop();
        }
        let off_home = std::thread::current().id() != self.home;
        match self.fault.load(Ordering::SeqCst) {
            FAULT_PANIC_ALWAYS => std::panic::resume_unwind(Box::new("boom")),
            FAULT_PANIC_OFF_HOME if off_home => std::panic::resume_unwind(Box::new("boom")),
            FAULT_PANIC_UNDER_WRITE_OFF_HOME if off_home => {
                let track = self.own_track.upgrade().expect("the track lives");
                let _held = track.output.hold();
                std::panic::resume_unwind(Box::new("boom"));
            }
            _ => {}
        }
        for s in output.iter_mut() {
            *s += self.level;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn faulty_track(id: u64, spin: Duration) -> (Arc<TrackHandle>, Arc<AtomicU32>) {
    let track = TrackHandle::new(id);
    let fault = Arc::new(AtomicU32::new(FAULT_NONE));
    track.set_instrument(Some(Box::new(FaultyInstrument {
        level: 0.1,
        home: std::thread::current().id(),
        fault: fault.clone(),
        own_track: Arc::downgrade(&track),
        spin,
    })));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_routes_to_master(true);
    (track, fault)
}

/// `n` probe tracks, each routing to a random later track or to Master.
struct ProbeGraph {
    tracks: Vec<Arc<TrackHandle>>,
    renders: Vec<Arc<AtomicU32>>,
    off_home: Vec<Arc<AtomicU32>>,
}

fn probe_graph(seed: u64, n: usize, spin: Duration) -> ProbeGraph {
    let mut rng = Rng::new(seed);
    let mut graph = ProbeGraph {
        tracks: Vec::new(),
        renders: Vec::new(),
        off_home: Vec::new(),
    };
    for i in 0..n {
        let track = TrackHandle::new(i as u64 + 1);
        let (probe, renders, off_home) = ProbeInstrument::new(0.01 * (i + 1) as f32, spin);
        track.set_instrument(Some(Box::new(probe)));
        track.set_input_gain(100.0);
        track.set_output_gain(60.0 + rng.below(40) as f32);
        graph.tracks.push(track);
        graph.renders.push(renders);
        graph.off_home.push(off_home);
    }
    for i in 0..n {
        let mut targets = Vec::new();
        if i + 1 < n && rng.chance(2, 3) {
            let j = i + 1 + rng.below((n - i - 1) as u64) as usize;
            targets.push((graph.tracks[j].clone(), 50.0 + rng.below(50) as f32));
        }
        graph.tracks[i].set_routes_to_master(targets.is_empty() || rng.chance(1, 3));
        graph.tracks[i].set_route_targets(targets);
    }
    graph
}

#[test]
fn graph_on_matches_graph_off_bit_for_bit_over_a_hundred_and_twenty_seeds() {
    let pool = pool_of(3);
    for (seed, channels) in (0..120).flat_map(|seed| [(seed, 2), (seed, 1)]) {
        let (mut off, mut on) = (Fnv::new(), Fnv::new());
        build(seed, channels).run(256, 8, &mut off);
        let fixture = build(seed, channels);
        fixture
            .harness
            .enable_graph_for_test(pool.clone(), 3, Some(3));
        fixture.run(256, 8, &mut on);
        assert_eq!(on.0, off.0, "seed {seed}, {channels} channels");
        assert_eq!(count(&fixture.harness.dropouts, "graph_serial_blocks"), 0);
        assert_eq!(count(&fixture.harness.dropouts, "graph_buffer_miss"), 0);
        assert_eq!(count(&fixture.harness.dropouts, "panicked_blocks"), 0);
    }
    assert!(pool.probe_wakes() > 0, "workers really were woken");
}

/// Live, only some workers are real-time and the invited ones can be the
/// last of the pool (slots 5 and 6 of 6): their scratch must be sized too,
/// or every track they render comes out empty (2026-10-28, heard as tracks
/// taking turns in Auto).
#[test]
fn workers_invited_from_the_end_of_the_pool_render_the_serial_mix() {
    let pool = pool_of(4);
    pool.leave_out_worker(0);
    pool.leave_out_worker(1);
    assert_eq!(pool.real_time_workers(), 2);
    for (seed, channels) in (0..40).flat_map(|seed| [(seed, 2), (seed, 1)]) {
        let mut serial = Fnv::new();
        build(seed, channels).run(64, 8, &mut serial);
        let mut digest = Fnv::new();
        let fixture = build(seed, channels);
        fixture
            .harness
            .enable_graph_for_test(pool.clone(), 4, Some(2));
        fixture.run(64, 8, &mut digest);
        assert_eq!(digest.0, serial.0, "seed {seed}, {channels} channels");
    }
    assert!(pool.probe_wakes() > 0, "workers really were woken");
}

#[test]
fn every_worker_count_from_zero_to_three_matches_the_serial_mix() {
    let pool = pool_of(3);
    for (seed, channels) in (0..60).flat_map(|seed| [(seed, 2), (seed, 1)]) {
        let mut serial = Fnv::new();
        build(seed, channels).run(64, 8, &mut serial);
        for k in 0..=3 {
            let mut digest = Fnv::new();
            let fixture = build(seed, channels);
            fixture
                .harness
                .enable_graph_for_test(pool.clone(), 3, Some(k));
            fixture.run(64, 8, &mut digest);
            assert_eq!(digest.0, serial.0, "seed {seed} k {k}, {channels} channels");
        }
    }
}

#[test]
fn a_cycle_runs_after_the_join_and_skips_a_source_placed_after_its_consumer() {
    // 0 -> 1 -> 2 -> 1 (a cycle through 1 and 2), 3 independent.
    let make = || {
        let tracks: Vec<_> = (0..4)
            .map(|i| {
                let track = TrackHandle::new(i + 1);
                let (probe, _, _) = ProbeInstrument::new(0.05 * (i + 1) as f32, Duration::ZERO);
                track.set_instrument(Some(Box::new(probe)));
                track.set_input_gain(100.0);
                track.set_output_gain(100.0);
                track
            })
            .collect::<Vec<_>>();
        tracks[0].set_route_targets(vec![(tracks[1].clone(), 100.0)]);
        tracks[1].set_route_targets(vec![(tracks[2].clone(), 100.0)]);
        tracks[2].set_route_targets(vec![(tracks[1].clone(), 80.0)]);
        for t in &tracks {
            t.set_routes_to_master(true);
        }
        MixHarness::new(tracks)
    };
    let serial = make();
    let graph = make();
    graph.enable_graph_for_test(pool_of(2), 2, Some(2));
    for block in 0..6 {
        assert_eq!(graph.render_block(), serial.render_block(), "block {block}");
    }
    assert_eq!(count(&graph.dropouts, "graph_serial_blocks"), 0);
}

#[test]
fn twenty_thousand_blocks_with_yields_render_each_track_exactly_once() {
    crate::thread_pool::inject_yields_before_claims(true);
    let pool = pool_of(3);
    for seed in 0..40 {
        let n = 3 + (seed % 8) as usize;
        let graph = probe_graph(seed, n, Duration::ZERO);
        let harness = MixHarness::new(graph.tracks.clone());
        harness.enable_graph_for_test(pool.clone(), 3, Some(1 + seed as usize % 3));
        for block in 1..=500u32 {
            harness.render_frames(64);
            for (i, renders) in graph.renders.iter().enumerate() {
                assert_eq!(
                    renders.load(Ordering::SeqCst),
                    block,
                    "seed {seed} track {i} block {block}"
                );
            }
        }
        assert_eq!(count(&harness.dropouts, "graph_buffer_miss"), 0);
    }
    crate::thread_pool::inject_yields_before_claims(false);
}

#[test]
fn the_graph_allocates_and_frees_nothing_on_the_caller_or_the_workers() {
    let pool = pool_of(3);
    let graph = probe_graph(5, 10, Duration::from_micros(30));
    let harness = MixHarness::new(graph.tracks.clone());
    harness.enable_graph_for_test(pool.clone(), 3, Some(3));
    let mut scratch = BlockScratch::new(256);
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let (worker_allocs, worker_frees) = pool.probe_worker_allocs_and_frees();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..200 {
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "the caller");
    assert_eq!(
        pool.probe_worker_allocs_and_frees(),
        (worker_allocs, worker_frees),
        "the workers"
    );
    assert!(
        graph.off_home.iter().any(|n| n.load(Ordering::SeqCst) > 0),
        "workers did render tracks"
    );
}

#[test]
fn a_task_panicking_on_a_worker_silences_that_block_and_the_next_one_renders() {
    let pool = pool_of(2);
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.set_oversampling_factor(1);
    engine.enable_graph_for_test(pool, 2, Some(2));
    let mut faults = Vec::new();
    for id in 1..=6 {
        let (track, fault) = faulty_track(id, Duration::from_micros(150));
        engine.add_existing_track_for_test(track);
        faults.push(fault);
    }
    for fault in &faults {
        fault.store(FAULT_PANIC_OFF_HOME, Ordering::SeqCst);
    }
    let mut pumps = 0;
    while count(engine.dropouts(), "panicked_blocks") == 0 {
        pumps += 1;
        assert!(pumps < 2000, "no task ever ran on a worker");
        driver.pump(256);
    }
    assert_eq!(count(engine.dropouts(), "panicked_blocks"), 1);
    assert!(
        driver.output().iter().all(|&s| s == 0.0),
        "the block is silent"
    );
    for fault in &faults {
        fault.store(FAULT_NONE, Ordering::SeqCst);
    }
    driver.pump(256);
    assert!(
        driver.output().iter().any(|&s| s != 0.0),
        "the next renders"
    );
    assert_eq!(count(engine.dropouts(), "panicked_blocks"), 1);
    assert!(!engine.take_needs_rebuild());
}

#[test]
fn eight_panicking_blocks_in_a_row_ask_for_a_rebuild() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.enable_graph_for_test(pool_of(2), 2, Some(2));
    let mut faults = Vec::new();
    for id in 1..=4 {
        let (track, fault) = faulty_track(id, Duration::ZERO);
        engine.add_existing_track_for_test(track);
        faults.push(fault);
    }
    faults[2].store(FAULT_PANIC_ALWAYS, Ordering::SeqCst);
    for _ in 0..7 {
        driver.pump(256);
    }
    assert!(!engine.take_needs_rebuild(), "seven are survivable");
    driver.pump(256);
    assert_eq!(count(engine.dropouts(), "panicked_blocks"), 8);
    assert!(engine.take_needs_rebuild());
}

#[test]
fn a_panic_under_a_write_guard_leaves_a_track_that_renders_the_next_block() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.set_oversampling_factor(1);
    engine.enable_graph_for_test(pool_of(2), 2, Some(2));
    let mut tracks = Vec::new();
    for id in 1..=6 {
        let (track, fault) = faulty_track(id, Duration::from_micros(150));
        fault.store(FAULT_PANIC_UNDER_WRITE_OFF_HOME, Ordering::SeqCst);
        engine.add_existing_track_for_test(track.clone());
        tracks.push((track, fault));
    }
    let mut pumps = 0;
    while !tracks.iter().any(|(t, _)| t.output.is_poisoned()) {
        pumps += 1;
        assert!(pumps < 2000, "no task ever ran on a worker");
        driver.pump(256);
    }
    for (_, fault) in &tracks {
        fault.store(FAULT_NONE, Ordering::SeqCst);
    }
    let misses = count(engine.dropouts(), "graph_buffer_miss");
    driver.pump(256);
    for (track, _) in &tracks {
        let output = track.output.contents();
        assert!(
            output.iter().any(|&s| s != 0.0),
            "track {} rendered",
            track.id()
        );
    }
    assert_eq!(count(engine.dropouts(), "graph_buffer_miss"), misses);
}

#[test]
fn a_kept_on_one_core_track_always_renders_on_the_callback_thread() {
    let graph = probe_graph(11, 8, Duration::from_micros(100));
    let harness = MixHarness::new(graph.tracks.clone());
    harness.enable_graph_for_test(pool_of(3), 3, Some(3));
    graph.tracks[2].set_process_on_caller(true);
    for _ in 0..300 {
        harness.render_frames(128);
    }
    assert_eq!(graph.off_home[2].load(Ordering::SeqCst), 0);
    assert_eq!(graph.renders[2].load(Ordering::SeqCst), 300);
    assert!(
        graph.off_home.iter().any(|n| n.load(Ordering::SeqCst) > 0),
        "the others did spread"
    );
}

#[test]
fn a_kept_plugin_swapped_in_during_playback_never_renders_on_a_worker() {
    for round in 0..6 {
        let graph = probe_graph(40 + round, 8, Duration::from_micros(100));
        let harness = MixHarness::new(graph.tracks.clone());
        harness.enable_graph_for_test(pool_of(3), 3, Some(3));
        let target = graph.tracks[3].clone();
        let home = std::thread::current().id();
        let (mut kept, kept_renders, kept_off_home) =
            ProbeInstrument::new(0.2, Duration::from_micros(100));
        kept.home = home;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(5 + round * 3));
                target.set_process_on_caller(true);
                target.set_instrument(Some(Box::new(kept)));
            });
            for _ in 0..400 {
                harness.render_frames(128);
            }
        });
        assert!(kept_renders.load(Ordering::SeqCst) > 0, "round {round}");
        assert_eq!(kept_off_home.load(Ordering::SeqCst), 0, "round {round}");
    }
}

/// Raises `target`'s keep-on-caller flag while it renders: the GUI doing so
/// between a block's Dag being built and the target's task starting.
struct FlagRaiser {
    target: Arc<TrackHandle>,
}

impl Instrument for FlagRaiser {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        self.target.set_process_on_caller(true);
        output.fill(0.0);
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_flag_raised_after_the_plan_still_keeps_a_worker_from_rendering_the_track() {
    // Track 1 raises the flag of track 2, which it feeds, in every block.
    let (target_probe, target_renders, target_off_home) =
        ProbeInstrument::new(0.1, Duration::from_micros(50));
    let target = TrackHandle::new(2);
    target.set_instrument(Some(Box::new(target_probe)));
    target.set_input_gain(100.0);
    target.set_routes_to_master(true);
    let raiser = TrackHandle::new(1);
    raiser.set_instrument(Some(Box::new(FlagRaiser {
        target: target.clone(),
    })));
    raiser.set_route_targets(vec![(target.clone(), 100.0)]);
    let mut tracks = vec![raiser, target.clone()];
    for id in 3..=6 {
        let (probe, _, _) = ProbeInstrument::new(0.1, Duration::from_micros(50));
        let track = TrackHandle::new(id);
        track.set_instrument(Some(Box::new(probe)));
        track.set_routes_to_master(true);
        tracks.push(track);
    }
    let harness = MixHarness::new(tracks);
    harness.enable_graph_for_test(pool_of(3), 3, Some(3));
    for _ in 0..400 {
        target.set_process_on_caller(false);
        harness.render_frames(128);
    }
    assert_eq!(target_off_home.load(Ordering::SeqCst), 0);
    assert!(target_renders.load(Ordering::SeqCst) > 0, "it did render");
}

/// Asks for a restart from inside `render`, as `host_request_restart` does.
struct RestartingInstrument {
    readouts: Arc<crate::plugin_readouts::PluginReadouts>,
    spin: Duration,
}

impl Instrument for RestartingInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        let start = Instant::now();
        while start.elapsed() < self.spin {
            std::hint::spin_loop();
        }
        self.readouts.request_attention(
            crate::plugin_readouts::ATTENTION_RESTART | crate::plugin_readouts::ATTENTION_LATENCY,
        );
        for s in output.iter_mut() {
            *s += 0.1;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_restart_requested_while_the_plugin_renders_on_a_worker_reaches_the_gui() {
    let graph = probe_graph(3, 6, Duration::from_micros(100));
    let restarting = graph.tracks[1].clone();
    let readouts = Arc::new(crate::plugin_readouts::PluginReadouts::default());
    let instrument = |readouts: &Arc<crate::plugin_readouts::PluginReadouts>| {
        Box::new(RestartingInstrument {
            readouts: readouts.clone(),
            spin: Duration::from_micros(100),
        })
    };
    restarting.set_instrument(Some(instrument(&readouts)));
    let harness = MixHarness::new(graph.tracks.clone());
    harness.enable_graph_for_test(pool_of(3), 3, Some(3));
    for block in 0..100 {
        harness.render_frames(128);
        let bits = readouts.take_attention();
        assert_ne!(
            bits & crate::plugin_readouts::ATTENTION_RESTART,
            0,
            "block {block}"
        );
        // The GUI's restart cycle swaps the plugin while blocks run.
        if block % 25 == 0 {
            restarting.set_instrument(Some(instrument(&readouts)));
        }
    }
    assert_eq!(count(&harness.dropouts, "panicked_blocks"), 0);
}

/// Fans its work out on the pool from `render`, as a `clap.thread-pool`
/// plugin does through `request_exec`.
struct FanOutInstrument {
    pool: Arc<ThreadPool>,
    runs_on: &'static Mutex<Vec<ThreadId>>,
    render_thread: Arc<Mutex<Option<ThreadId>>>,
}

static FAN_A: Mutex<Vec<ThreadId>> = Mutex::new(Vec::new());
static FAN_B: Mutex<Vec<ThreadId>> = Mutex::new(Vec::new());

unsafe extern "C" fn record_a(_plugin: *const clap_abi::ClapPlugin, _i: u32) {
    FAN_A.lock().unwrap().push(std::thread::current().id());
}
unsafe extern "C" fn record_b(_plugin: *const clap_abi::ClapPlugin, _i: u32) {
    FAN_B.lock().unwrap().push(std::thread::current().id());
}

impl Instrument for FanOutInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        *self.render_thread.lock().unwrap() = Some(std::thread::current().id());
        let exec: unsafe extern "C" fn(*const clap_abi::ClapPlugin, u32) =
            if std::ptr::eq(self.runs_on, &FAN_A) {
                record_a
            } else {
                record_b
            };
        self.pool.execute(std::ptr::null(), exec, 4);
        for s in output.iter_mut() {
            *s += 0.1;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn two_plugins_fanning_out_on_two_workers_run_their_tasks_inline_without_deadlock() {
    FAN_A.lock().unwrap().clear();
    FAN_B.lock().unwrap().clear();
    let pool = pool_of(3);
    let threads = [Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None))];
    let make = |id, runs_on, seen: &Arc<Mutex<Option<ThreadId>>>| {
        let track = TrackHandle::new(id);
        track.set_instrument(Some(Box::new(FanOutInstrument {
            pool: pool.clone(),
            runs_on,
            render_thread: seen.clone(),
        })));
        track.set_input_gain(100.0);
        track.set_routes_to_master(true);
        track
    };
    let (a, b) = (make(1, &FAN_A, &threads[0]), make(2, &FAN_B, &threads[1]));
    let mut tracks = vec![a, b];
    for id in 3..=6 {
        let (probe, _, _) = ProbeInstrument::new(0.1, Duration::from_micros(100));
        let track = TrackHandle::new(id);
        track.set_instrument(Some(Box::new(probe)));
        track.set_input_gain(100.0);
        track.set_routes_to_master(true);
        tracks.push(track);
    }
    let harness = MixHarness::new(tracks);
    harness.enable_graph_for_test(pool.clone(), 3, Some(3));
    for _ in 0..200 {
        harness.render_frames(128);
        let a = threads[0].lock().unwrap().unwrap();
        let b = threads[1].lock().unwrap().unwrap();
        let mut a_runs = FAN_A.lock().unwrap();
        let mut b_runs = FAN_B.lock().unwrap();
        assert!(a_runs.iter().all(|&t| t == a), "plugin A stayed inline");
        assert!(b_runs.iter().all(|&t| t == b), "plugin B stayed inline");
        a_runs.clear();
        b_runs.clear();
    }
    assert!(!pool.probe_busy());
}

/// A one-source graph: source 1 plays notes and routes to `consumers`, each
/// with a click effect fed by source 1's MIDI.
fn note_graph(consumers: usize, routed: bool) -> MixHarness {
    let source = TrackHandle::new(1);
    let (probe, _, _) = ProbeInstrument::new(0.0, Duration::from_micros(50));
    source.set_instrument(Some(Box::new(probe)));
    source.set_input_gain(100.0);
    source.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.01,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.004,
            length_beats: 0.01,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);
    source.set_note_listeners(consumers as u32);
    let mut tracks = vec![source.clone()];
    let mut routes = Vec::new();
    for c in 0..consumers {
        let track = TrackHandle::new(10 + c as u64);
        let (probe, _, _) = ProbeInstrument::new(0.0, Duration::from_micros(50));
        track.set_instrument(Some(Box::new(probe)));
        track.set_input_gain(100.0);
        track.set_routes_to_master(true);
        let slot = slot_of(
            Box::new(NoteClickEffect {
                pending: Vec::with_capacity(64),
            }),
            0,
            Vec::new(),
        );
        slot.set_live(crate::effects::SlotInput::Midi, Some(1));
        track.effects.edit(|chain| chain.push(slot));
        routes.push((track.clone(), 100.0));
        tracks.push(track);
    }
    if routed {
        source.set_route_targets(routes);
    }
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

#[test]
fn one_note_source_with_two_consumers_on_two_workers_misses_no_notes() {
    let pool = pool_of(2);
    for round in 0..100 {
        let serial = note_graph(2, true);
        let parallel = note_graph(2, true);
        parallel.enable_graph_for_test(pool.clone(), 2, Some(2));
        for block in 0..3 {
            let (s, p) = (serial.render_frames(256), parallel.render_frames(256));
            assert_eq!(s, p, "round {round} block {block}");
            if block == 0 {
                assert!(s.iter().any(|&x| x != 0.0), "the clicks sound");
            }
        }
        assert_eq!(count(&parallel.dropouts, "midi_events_dropped"), 0);
        assert_eq!(count(&parallel.dropouts, "graph_buffer_miss"), 0);
    }
}

#[test]
fn a_note_port_hears_a_source_only_through_a_route_which_is_also_its_ordering_edge() {
    let pool = pool_of(2);
    let unrouted = note_graph(2, false);
    unrouted.enable_graph_for_test(pool, 2, Some(2));
    let output = unrouted.render_frames(256);
    assert!(
        output.iter().all(|&x| x == 0.0),
        "without a route there are no notes, so there is no order to keep"
    );
}

#[test]
fn live_events_reach_the_instrument_with_the_graph_on() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let graph = probe_graph(9, 6, Duration::from_micros(80));
    let target = graph.tracks[4].clone();
    target.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    let harness = MixHarness::new(graph.tracks.clone());
    harness.enable_graph_for_test(pool_of(3), 3, Some(3));
    harness.render_frames(256);
    target.live_events.push_at(
        crate::live_events::LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        },
        crate::live_events::now_ns(),
        crate::live_events::LiveSource::NONE,
    );
    for _ in 0..3 {
        harness.render_frames(256);
    }
    let heard = events.lock_ignore_poison();
    assert_eq!(heard.iter().filter(|e| e.0 == 60 && e.1).count(), 1);
}

#[test]
fn live_input_reaches_master_with_the_graph_on_exactly_as_it_does_serially() {
    let make = || {
        let tracks: Vec<_> = (0..4)
            .map(|i| {
                let track = TrackHandle::new(i + 1);
                track.set_input_gain(100.0);
                track.set_input(Some(Arc::new(ToneCapture {
                    level: 0.1 * (i + 1) as f32,
                })));
                track.set_routes_to_master(true);
                track
            })
            .collect();
        let harness = MixHarness::new(tracks);
        harness.playing.store(false, Ordering::Relaxed);
        harness
    };
    let (serial, parallel) = (make(), make());
    parallel.enable_graph_for_test(pool_of(2), 2, Some(2));
    for _ in 0..10 {
        let (s, p) = (serial.render_block(), parallel.render_block());
        assert_eq!(s, p);
        assert!(s.iter().any(|&x| x.abs() > 0.01));
    }
}

#[test]
fn nine_output_channels_render_serially() {
    let graph = probe_graph(2, 6, Duration::ZERO);
    let harness = MixHarness::with_channels(graph.tracks.clone(), 9);
    let pool = pool_of(2);
    harness.enable_graph_for_test(pool.clone(), 2, Some(2));
    for _ in 0..5 {
        harness.render_frames(128);
    }
    assert_eq!(count(&harness.dropouts, "graph_serial_blocks"), 5);
    assert_eq!(pool.probe_wakes(), 0);
}

#[test]
fn a_light_graph_picks_no_workers_and_opens_no_run() {
    let graph = probe_graph(4, 8, Duration::ZERO);
    let harness = MixHarness::new(graph.tracks.clone());
    let pool = pool_of(3);
    // The formula decides: nothing forced.
    harness.enable_graph_for_test(pool.clone(), 3, None);
    for _ in 0..40 {
        // Cheap last blocks, whatever a loaded test machine made of them.
        for track in &graph.tracks {
            track.last_cost_ns.store(1_000, Ordering::Relaxed);
        }
        harness.render_frames(256);
    }
    assert_eq!(count(&harness.dropouts, "graph_serial_blocks"), 40);
    assert_eq!(pool.probe_wakes(), 0);
}

#[test]
fn render_mode_never_runs_the_graph() {
    let fixture = build(3, 2);
    let pool = pool_of(3);
    let shared = &fixture.harness.shared;
    let _ = shared.graph_hooks.pool.set(pool.clone());
    shared.graph_hooks.force_k(Some(3));
    shared.graph_cap.store(3, Ordering::Relaxed);
    fixture.run(256, 4, &mut Fnv::new());
    assert_eq!(count(&fixture.harness.dropouts, "graph_serial_blocks"), 4);
    assert_eq!(pool.probe_wakes(), 0);
}

#[test]
fn the_cap_off_renders_serially_without_timing_or_counting() {
    let graph = probe_graph(6, 5, Duration::ZERO);
    let harness = MixHarness::new(graph.tracks.clone());
    for _ in 0..7 {
        harness.render_frames(256);
    }
    assert_eq!(count(&harness.dropouts, "graph_serial_blocks"), 0);
    assert!(
        graph
            .tracks
            .iter()
            .all(|t| t.last_cost_ns.load(Ordering::Relaxed) == 0),
        "no timing while the graph is off"
    );
}

#[test]
fn workers_wanted_follows_the_budget_the_wake_the_cap_and_the_heaviest_chain() {
    let budget = 5_333_000; // 256 frames at 48 kHz; target 25 % = 1_333_250, usable 983_449
    let wake = 349_801;
    // ((total, critical, budget, wake, ready at start, cap), workers)
    type Case = ((u64, u64, u64, u64, usize, usize), usize);
    let table: [Case; 13] = [
        // The heavy song: total 9608 us, heaviest chain 3298 us: 3 chains'
        // worth, so 3 workers beside the caller (one spare thread).
        ((9_608_000, 3_298_000, budget, wake, 8, 6), 3),
        // Without the chain bound the budget alone would say 10.
        ((9_608_000, 1_000_000, budget, wake, 8, 5), 5),
        // Fits one core.
        ((1_000_000, 500_000, budget, wake, 8, 6), 0),
        ((1_333_250, 500_000, budget, wake, 8, 6), 0),
        // Just past the target: ceil(1800 / 983.4) = 2 threads' worth.
        ((1_800_000, 300_000, budget, wake, 8, 6), 2),
        // One ready task at block start.
        ((9_608_000, 3_298_000, budget, wake, 1, 6), 0),
        // The wake eats the whole target: a zero denominator.
        ((9_608_000, 3_298_000, budget, 1_333_250, 8, 6), 0),
        ((9_608_000, 3_298_000, budget, 3_000_000, 8, 6), 0),
        // The cap wins.
        ((40_000_000, 1_000_000, budget, wake, 8, 3), 3),
        ((40_000_000, 1_000_000, budget, wake, 8, 0), 0),
        // A chain as long as the total gains nothing.
        ((9_608_000, 9_608_000, budget, wake, 8, 6), 0),
        // No measurements yet.
        ((0, 0, budget, wake, 8, 6), 0),
        // Two chains' worth: 2 workers.
        ((4_000_000, 2_000_000, budget, wake, 4, 6), 2),
    ];
    for (inputs, expected) in table {
        let (total, critical, budget, wake, ready, cap) = inputs;
        assert_eq!(
            workers_wanted(total, critical, budget, wake, ready, cap),
            expected,
            "{inputs:?}"
        );
    }
}

#[test]
fn the_graph_cap_keeps_two_cores_and_the_captures_free() {
    // (setting on, pool size, performance cores, captures, loops, real-time workers)
    assert_eq!(graph_cap(false, 6, 8, 0, 0, 6), 0, "Off");
    assert_eq!(graph_cap(true, 6, 8, 0, 0, 6), 6);
    assert_eq!(graph_cap(true, 6, 8, 2, 1, 6), 3);
    assert_eq!(graph_cap(true, 6, 8, 0, 0, 2), 2, "only two are real-time");
    assert_eq!(graph_cap(true, 6, 2, 0, 0, 6), 0, "no core to spare");
    assert_eq!(graph_cap(true, 1, 4, 5, 0, 1), 0, "floored at zero");
    assert_eq!(graph_cap(true, 2, 16, 0, 0, 6), 2, "never above the pool");
}

#[test]
fn the_cap_leaves_cores_for_captures_and_pipewire() {
    assert_eq!(graph_cap(true, 6, 8, 0, 0, 6), 6, "two cores stay free");
    assert_eq!(graph_cap(true, 6, 8, 2, 0, 6), 4, "two captures");
    assert_eq!(graph_cap(true, 6, 8, 0, 1, 6), 5, "PipeWire's loop");
    assert_eq!(graph_cap(true, 6, 8, 2, 1, 6), 3, "both");
    assert_eq!(
        graph_cap(true, 6, 4, 2, 1, 6),
        0,
        "a small machine keeps all"
    );
    assert_eq!(graph_cap(true, 6, 8, 0, 0, 2), 2, "only real-time workers");
}

#[test]
fn the_cap_with_0_1_and_2_backend_threads() {
    assert_eq!(
        graph_cap(true, 6, 8, 1, 0, 6),
        5,
        "none besides the callback"
    );
    assert_eq!(graph_cap(true, 6, 8, 1, 1, 6), 4, "one");
    assert_eq!(graph_cap(true, 6, 8, 1, 2, 6), 3, "two");
    assert_eq!(graph_need(true, 6, 8, 0, 2), 4);
}

#[test]
fn cpals_cap_is_unchanged_on_this_machines_numbers() {
    // 8 cores, no capture, cpal reporting PipeWire's one loop: free = 8 - 2 - 0 - 1.
    let pool = crate::thread_pool::pool_size_for(8);
    assert_eq!(graph_cap(true, pool, 8, 0, 1, pool), pool.min(5));
    assert_eq!(graph_need(true, pool, 8, 0, 1), pool.min(5));
}

#[test]
fn the_engine_reports_the_streams_backend_threads() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    assert_eq!(engine.backend_threads(), 0, "the fake's default");
    driver.set_backend_threads(2);
    assert_eq!(engine.backend_threads(), 2);
}

#[test]
fn workers_peak_is_taken_and_reset() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    engine.set_oversampling_factor(1);
    engine.enable_graph_for_test(pool_of(2), 2, Some(2));
    for id in 1..=4 {
        let (track, _) = faulty_track(id, Duration::from_micros(20));
        engine.add_existing_track_for_test(track);
    }
    assert_eq!(engine.graph_cap(), 2);
    assert_eq!(engine.take_graph_workers_peak(), 0, "nothing rendered yet");
    driver.pump(256);
    assert_eq!(engine.take_graph_workers_peak(), 2);
    assert_eq!(engine.take_graph_workers_peak(), 0, "taking resets it");
}

#[test]
fn a_light_song_with_auto_skips_the_dag_build() {
    let graph = probe_graph(3, 12, Duration::ZERO);
    let harness = MixHarness::new(graph.tracks.clone());
    // The formula decides: no forced worker count.
    harness.enable_graph_for_test(pool_of(3), 3, None);
    for _ in 0..20 {
        // Light by construction: a debug build under the full suite's load can
        // measure these tracks past the target and rightly build the Dag.
        for t in &graph.tracks {
            t.last_cost_ns.store(1_000, Ordering::Relaxed);
        }
        harness.render_frames(256);
    }
    assert_eq!(harness.scratch.lock_ignore_poison().graph.builds, 0);
    assert_eq!(count(&harness.dropouts, "graph_serial_blocks"), 20);
    assert!(
        graph
            .tracks
            .iter()
            .all(|t| t.last_cost_ns.load(Ordering::Relaxed) > 0),
        "the serial path still measures every track"
    );
    // A heavier block is noticed: the next block builds the Dag.
    for t in &graph.tracks {
        t.last_cost_ns.store(5_000_000, Ordering::Relaxed);
    }
    harness.render_frames(256);
    assert!(harness.scratch.lock_ignore_poison().graph.builds >= 1);
}

#[test]
fn a_worker_that_wakes_late_leaves_the_mix_identical_and_moves_the_contention_counters() {
    let make = || {
        let tracks: Vec<_> = (0..4)
            .map(|i| {
                let track = TrackHandle::new(i + 1);
                let (probe, _, _) =
                    ProbeInstrument::new(0.05 * (i + 1) as f32, Duration::from_millis(1));
                track.set_instrument(Some(Box::new(probe)));
                track.set_routes_to_master(true);
                track
            })
            .collect::<Vec<_>>();
        MixHarness::new(tracks)
    };
    let serial = make();
    let graph = make();
    let pool = pool_of(2);
    // Later than the limit (wake p99 + a quarter of a 256-frame block) and
    // than the caller's four 1 ms tracks, so the run ends without it.
    pool.delay_first_worker(Duration::from_millis(6));
    graph.enable_graph_for_test(pool.clone(), 2, Some(1));
    for block in 0..LATE_BLOCKS {
        assert_eq!(graph.render_block(), serial.render_block(), "block {block}");
    }
    pool.delay_first_worker(Duration::ZERO);
    assert!(count(&graph.dropouts, "graph_worker_late") >= LATE_BLOCKS as u64 - 1);
    assert!(
        count(&graph.dropouts, "graph_backoffs") >= 1,
        "three late runs in a row"
    );
    // The spinning tracks may overrun a block under suite load; that is all the
    // total may hold.
    assert_eq!(
        dropout_total(&graph.dropouts.snapshot()),
        count(&graph.dropouts, "overrun_blocks"),
        "neither graph counter is a loss"
    );
}

/// Enough blocks for three late runs in a row: the first block's lateness
/// is read by the second's plan.
const LATE_BLOCKS: usize = 5;

fn jack_shaped_engine() -> (AudioEngine, crate::audio_backend::fake::FakeDriver) {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    driver.wait_for_callback_priority();
    (
        AudioEngine::with_backend(Box::new(backend)).unwrap(),
        driver,
    )
}

#[test]
fn the_cap_is_zero_while_the_callback_priority_is_pending() {
    let (engine, _driver) = jack_shaped_engine();
    assert_eq!(engine.worker_priority(), WorkerPriority::Pending);
    assert!(!engine.worker_priority().allows_graph());
    // cpal's shape never waits.
    let (backend, _) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let cpal_like = AudioEngine::with_backend(Box::new(backend)).unwrap();
    assert_eq!(cpal_like.worker_priority(), WorkerPriority::RoleConstants);
    assert!(cpal_like.worker_priority().allows_graph());
}

#[test]
fn the_cap_is_zero_for_a_callback_that_is_not_real_time() {
    let (engine, driver) = jack_shaped_engine();
    driver.settle_callback_priority(0);
    assert_eq!(engine.worker_priority(), WorkerPriority::NotRealtime);
    assert!(!engine.worker_priority().allows_graph());
}

#[test]
fn a_known_priority_republishes_the_context_once() {
    let (engine, driver) = jack_shaped_engine();
    let seen = std::cell::Cell::new(None);
    assert_eq!(
        engine.follow_worker_priority(&seen),
        (WorkerPriority::Pending, false)
    );
    driver.settle_callback_priority(20);
    let before = crate::clap_host::global_thread_pool_context_generation();
    let mut republishes = 0;
    for _ in 0..10 {
        let (priority, republished) = engine.follow_worker_priority(&seen);
        assert_eq!(priority, WorkerPriority::Known(20));
        republishes += u32::from(republished);
    }
    assert_eq!(republishes, 1, "once over ten frames");
    // Other tests share the pool, so it grew by at least our one.
    assert!(crate::clap_host::global_thread_pool_context_generation() > before);
}

#[test]
fn a_stamped_read_reports_fresh_stale_and_busy_and_counts_each_miss_once() {
    use crate::audio::track_handle::{Read, Stamped};
    let buffer = Stamped::<f32>::new(4);
    let counters = DropoutCounters::default();
    let misses = || count(&counters, "graph_buffer_miss");

    assert!(buffer.write(7, &counters, |data| data.extend([1.0, 2.0])));
    assert_eq!(
        buffer.read(7, &counters, |data| data.to_vec()),
        Read::Fresh(vec![1.0, 2.0])
    );
    assert_eq!(buffer.read(8, &counters, |_| ()), Read::Stale);
    assert_eq!(misses(), 0, "a stale read is not a miss");

    {
        let _held = buffer.hold();
        assert_eq!(buffer.read(7, &counters, |_| ()), Read::Busy);
        assert_eq!(misses(), 1);
        assert!(!buffer.write(9, &counters, |data| data.clear()));
        assert_eq!(misses(), 2);
        assert!(buffer.try_open(&counters).is_none());
        assert_eq!(misses(), 3);
    }
    assert!(buffer.is_current(7), "a busy write leaves the stamp alone");
    assert_eq!(buffer.contents(), vec![1.0, 2.0]);
}
