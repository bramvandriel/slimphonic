//! The cause log (`audio/cost_log.rs`): what a callback and a track write,
//! the CSV round trip, the full ring, and that a run without the log times nothing.

use super::*;
use crate::audio::cost_log::*;
use crate::audio_backend::fake::FakeBackend;

fn log_path(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("slimphonic-cost-log-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("cause.csv")
}

fn count(dropouts: &DropoutCounters, name: &str) -> u64 {
    dropouts
        .snapshot()
        .iter()
        .find(|(n, _)| n.name == name)
        .unwrap_or_else(|| panic!("no counter {name}"))
        .1
}

fn constant_track(engine: &AudioEngine, id: u64) {
    let track = engine.add_track(id);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_output_gain(50.0);
    track.set_routes_to_master(true);
}

fn data_lines(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("first_frame"))
        .map(str::to_string)
        .collect()
}

fn sample_chunk(seed: u32) -> ChunkRecord {
    ChunkRecord {
        frames: 256 + seed,
        begin_block: 11 + seed,
        plan_routing: 22,
        track_automation: 33,
        clip_automation: 44,
        tracks: 55_000 + seed,
        render_master: 66,
        wall: 77_000,
        k: 3,
        invited: 3,
        late_worker: true,
        arrivals: [1200, 5400, NO_ARRIVAL, NO_ARRIVAL, NO_ARRIVAL, NO_ARRIVAL],
    }
}

#[test]
fn a_fake_backend_run_logs_one_row_per_chunk_and_one_track_row_per_track_per_chunk() {
    let path = log_path("fake-run");
    let log = Arc::new(CostLog::open(&path, 64, 256, false).unwrap());
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend_and_cost_log(Box::new(backend), Some(log.clone()))
        .expect("the fake device opens");
    engine.set_oversampling_factor(1);
    for id in 1..=3 {
        constant_track(&engine, id);
    }
    assert!(driver.pump(256));
    // More frames than one chunk holds: two chunks.
    assert!(driver.pump(crate::effects::MAX_BLOCK_FRAMES + 100));
    log.drain_now().unwrap();

    let rows: Vec<_> = data_lines(&path)
        .iter()
        .map(|l| parse_callback_row(l).expect("a row parses"))
        .collect();
    assert_eq!(rows.len(), 3, "one row per chunk");
    assert_eq!((rows[0].1, rows[1].1, rows[2].1), (0, 0, 1));
    assert_eq!(
        rows[1].0.first_frame, rows[2].0.first_frame,
        "same callback"
    );
    assert_eq!(rows[2].2.frames, 100, "the second chunk is the rest");
    for (entry, _, chunk) in &rows {
        assert!(entry.wall_ns > 0);
        assert!(chunk.begin_block > 0 && chunk.tracks > 0 && chunk.render_master > 0);
        assert!(chunk.wall >= chunk.tracks);
    }
    let tracks: Vec<_> = data_lines(&CostLog::tracks_path(&path))
        .iter()
        .map(|l| parse_track_row(l).expect("a row parses"))
        .collect();
    assert_eq!(tracks.len(), 3 * 3, "three tracks in each of three chunks");
    assert!(tracks.iter().all(|t| t.wall_ns > 0));
    assert_eq!(count(engine.dropouts(), "cost_log_dropped"), 0);
}

#[test]
fn the_slack_and_lateness_follow_the_device_buffer() {
    let mut output = vec![0.0f32; 512 * 2];
    let mut block = DuplexBlock {
        output: &mut output,
        out_channels: 2,
        frames: 512,
        sample_rate: 48_000,
        first_frame: 2048,
        callback_ns: 1_000,
        output_latency_ns: 20_000_000,
        device_buffer_frames: 1024,
        deadline_ns: None,
        capture_ns: 0,
        extra_outputs: crate::audio_backend::ExtraOutputs::empty(),
    };
    let mut chunks = CostChunks::new();
    chunks.begin_callback(2048);
    chunks.push(sample_chunk(0));
    let wall = 3_000_000;
    let entry = CallbackEntry::assemble(&block, wall, &chunks, 5);
    assert_eq!(entry.slack_a_ns, 20_000_000 - 3_000_000);
    // (1024 - 512) frames of fill at 48 kHz, minus the callback's time.
    assert_eq!(entry.slack_b_ns, 10_666_666 - 3_000_000);
    // 512 frames handed over against a period of 1024/4: 256 frames late.
    assert_eq!(entry.late_ns, 5_333_333);
    assert_eq!(entry.chunk_count, 1);
    assert_eq!(entry.xruns, 5);

    block.device_buffer_frames = 0;
    let entry = CallbackEntry::assemble(&block, wall, &chunks, 5);
    assert_eq!((entry.slack_b_ns, entry.late_ns), (UNKNOWN_NS, UNKNOWN_NS));
}

#[test]
fn a_callback_row_and_a_track_row_read_back_as_written() {
    let mut chunks = CostChunks::new();
    chunks.begin_callback(96_000);
    chunks.push(sample_chunk(0));
    chunks.push(sample_chunk(7));
    let entry = CallbackEntry {
        first_frame: 96_000,
        frames: 512,
        sample_rate: 48_000,
        device_buffer_frames: 0,
        callback_ns: 123_456_789,
        output_latency_ns: 21_000_000,
        wall_ns: 900_000,
        slack_a_ns: -5,
        slack_b_ns: UNKNOWN_NS,
        late_ns: UNKNOWN_NS,
        deadline_ns: 40_000_000,
        capture_ns: 250_000,
        slack_c_ns: 38_000_000,
        xruns: 7,
        chunk_count: 2,
        chunks: {
            let mut all = [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS];
            all[..2].copy_from_slice(chunks.recorded());
            all
        },
    };
    for index in 0..2 {
        let (head, parsed_index, chunk) = parse_callback_row(&callback_row(&entry, index)).unwrap();
        let expected = CallbackEntry {
            chunk_count: 0,
            chunks: [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS],
            ..entry
        };
        assert_eq!(head, expected);
        assert_eq!((parsed_index, chunk), (index, entry.chunks[index]));
    }
    assert_eq!(
        CALLBACK_CSV_COLUMNS.split(',').count(),
        callback_row(&entry, 0).split(',').count()
    );
    let track = TrackCostEntry {
        first_frame: 96_000,
        chunk: 1,
        track_id: u64::MAX,
        wall_ns: 41_000,
    };
    assert_eq!(parse_track_row(&track_row(&track)), Some(track));
    assert_eq!(
        TRACK_CSV_COLUMNS.split(',').count(),
        track_row(&track).split(',').count()
    );
    assert!(
        parse_callback_row(CALLBACK_CSV_COLUMNS).is_none(),
        "a header is no row"
    );
}

#[test]
fn more_chunks_than_fit_are_summed_into_the_last() {
    let mut chunks = CostChunks::new();
    chunks.begin_callback(0);
    for _ in 0..COST_LOG_MAX_CHUNKS + 2 {
        chunks.push(sample_chunk(0));
    }
    assert_eq!(chunks.recorded().len(), COST_LOG_MAX_CHUNKS);
    assert_eq!(chunks.next_index() as usize, COST_LOG_MAX_CHUNKS - 1);
    assert_eq!(chunks.records[COST_LOG_MAX_CHUNKS - 1].frames, 3 * 256);
}

#[test]
fn nothing_is_allocated_on_the_callback_or_the_workers_with_the_log_on() {
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(3));
    let tracks: Vec<_> = (1..=10)
        .map(|id| {
            let track = TrackHandle::new(id);
            track.set_instrument(Some(Box::new(ConstantInstrument)));
            track.set_output_gain(50.0);
            track.set_routes_to_master(true);
            track
        })
        .collect();
    let mut harness = MixHarness::new(tracks);
    harness.shared.cost_log = Some(Arc::new(
        CostLog::open(&log_path("allocs"), 64, 1 << 14, false).unwrap(),
    ));
    harness.enable_graph_for_test(pool.clone(), 3, Some(3));
    let mut scratch = BlockScratch::new(256);
    scratch.callback.phases = Some(PhaseTimes::default());
    for _ in 0..8 {
        harness.render_into(&mut scratch);
    }
    let workers_before = pool.probe_worker_allocs_and_frees();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..200 {
        scratch.callback.cost.begin_callback(0);
        harness.render_into(&mut scratch);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "the caller");
    assert_eq!(
        pool.probe_worker_allocs_and_frees(),
        workers_before,
        "the workers"
    );
    assert!(scratch.callback.cost.seen > 0, "the chunks were recorded");
}

#[test]
fn a_full_ring_drops_the_entry_and_counts_cost_log_dropped() {
    let tracks: Vec<_> = (1..=10).map(TrackHandle::new).collect();
    let mut harness = MixHarness::new(tracks);
    let log = Arc::new(CostLog::open(&log_path("full"), 4, 8, false).unwrap());
    harness.shared.cost_log = Some(log);
    let mut scratch = BlockScratch::new(256);
    scratch.callback.phases = Some(PhaseTimes::default());
    for _ in 0..3 {
        harness.render_into(&mut scratch);
    }
    // 30 track entries into 8 slots.
    assert_eq!(count(&harness.dropouts, "cost_log_dropped"), 22);
    // Compared with the same snapshot without the drops, so an overrun the suite's load
    // causes in a slow block cannot fail it.
    let snapshot = harness.dropouts.snapshot();
    let mut without = snapshot;
    for (name, n) in without.iter_mut() {
        if name.name == "cost_log_dropped" {
            *n = 0;
        }
    }
    assert_eq!(
        dropout_total(&snapshot),
        dropout_total(&without),
        "a diagnostic, not a loss"
    );
}

#[test]
fn without_the_log_no_phase_is_timed_and_no_chunk_recorded() {
    let tracks = vec![TrackHandle::new(1)];
    let harness = MixHarness::new(tracks);
    let mut scratch = BlockScratch::new(256);
    assert!(scratch.callback.phases.is_none());
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    assert!(scratch.callback.phases.is_none());
    assert_eq!(scratch.callback.cost.seen, 0);
    let format = StreamFormat {
        sample_rate: 48_000,
        out_channels: 2,
        rates: vec![48_000],
        rate_fixed_by_server: false,
    };
    let process = EngineProcess::new(Arc::new(EngineShared::new(1)), &format);
    assert!(process.scratch.phases.is_none(), "no log, no timing");
    let mut shared = EngineShared::new(1);
    shared.cost_log = Some(Arc::new(
        CostLog::open(&log_path("on"), 4, 4, false).unwrap(),
    ));
    let process = EngineProcess::new(Arc::new(shared), &format);
    assert!(
        process.scratch.phases.is_some(),
        "the log turns the timing on"
    );
}

#[test]
fn the_logger_thread_writes_the_header_the_rows_and_the_final_dropped_count() {
    let path = log_path("thread");
    let log = CostLog::open(&path, 1, 4, true).unwrap();
    log.set_stream(Some(512), 48_000, "fake");
    log.set_threads(2);
    let entry = TrackCostEntry {
        first_frame: 0,
        chunk: 0,
        track_id: 9,
        wall_ns: 5,
    };
    assert!(log.push_track(entry));
    drop(log);
    let text = std::fs::read_to_string(CostLog::tracks_path(&path)).unwrap();
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    assert!(header.contains(env!("CARGO_PKG_VERSION")), "{header}");
    assert!(
        header.contains("buffer 512")
            && header.contains("backend fake")
            && header.contains("threads 2"),
        "{header}"
    );
    assert_eq!(lines.next(), Some(TRACK_CSV_COLUMNS));
    assert_eq!(lines.next().and_then(parse_track_row), Some(entry));
    assert_eq!(lines.next(), Some("# dropped callbacks=0 tracks=0"));
}

#[test]
fn a_fake_backend_log_reads_back_into_a_report() {
    use crate::audio::cost_log::report;
    let path = log_path("report");
    let log = Arc::new(CostLog::open(&path, 64, 256, false).unwrap());
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend_and_cost_log(Box::new(backend), Some(log.clone()))
        .expect("the fake device opens");
    engine.set_oversampling_factor(1);
    for id in 1..=3 {
        constant_track(&engine, id);
    }
    assert!(driver.pump(256));
    assert!(driver.pump(crate::effects::MAX_BLOCK_FRAMES + 100));
    log.drain_now().unwrap();
    let parsed = report::parse(
        &std::fs::read_to_string(&path).unwrap(),
        &std::fs::read_to_string(CostLog::tracks_path(&path)).unwrap(),
    );
    assert_eq!(parsed.callbacks.len(), 2);
    assert_eq!(parsed.callbacks[1].chunks.len(), 2);
    assert_eq!(
        parsed.tracks.len(),
        3,
        "three chunks, keyed by callback and chunk"
    );
    assert_eq!(parsed.tracks.values().map(Vec::len).sum::<usize>(), 9);
    let page = report::analyse(&parsed).render();
    println!("{page}");
    assert!(page.contains("2 callbacks, 3 chunks"), "{page}");
}

fn timing_block(output: &mut [f32], deadline_ns: Option<u64>, capture_ns: u64) -> DuplexBlock<'_> {
    DuplexBlock {
        output,
        out_channels: 2,
        frames: 512,
        sample_rate: 48_000,
        first_frame: 0,
        callback_ns: 1_000,
        output_latency_ns: 20_000_000,
        device_buffer_frames: 1024,
        deadline_ns,
        capture_ns,
        extra_outputs: crate::audio_backend::ExtraOutputs::empty(),
    }
}

#[test]
fn slack_uses_the_deadline_when_the_backend_gives_one() {
    let mut output = vec![0.0f32; 512 * 2];
    let block = timing_block(&mut output, Some(11_000_000), 0);
    let entry = CallbackEntry::assemble(&block, 3_000_000, &CostChunks::new(), 0);
    assert_eq!(entry.deadline_ns, 11_000_000);
    assert_eq!(entry.slack_c_ns, 11_000_000 - (1_000 + 3_000_000));
    assert_eq!(slack(&entry), entry.slack_c_ns);
}

#[test]
fn slack_falls_back_to_the_device_buffer_then_output_latency() {
    let mut output = vec![0.0f32; 512 * 2];
    let mut block = timing_block(&mut output, None, 0);
    let entry = CallbackEntry::assemble(&block, 3_000_000, &CostChunks::new(), 0);
    assert_eq!((entry.deadline_ns, entry.slack_c_ns), (0, UNKNOWN_NS));
    assert_eq!(slack(&entry), entry.slack_b_ns);
    block.device_buffer_frames = 0;
    let entry = CallbackEntry::assemble(&block, 3_000_000, &CostChunks::new(), 0);
    assert_eq!(slack(&entry), 20_000_000 - 3_000_000);
}

#[test]
fn capture_ns_reaches_the_column_and_the_load() {
    let mut output = vec![0.0f32; 512 * 2];
    let block = timing_block(&mut output, Some(11_000_000), 400_000);
    let mut chunks = CostChunks::new();
    chunks.begin_callback(0);
    chunks.push(sample_chunk(0));
    let entry = CallbackEntry::assemble(&block, 3_000_000, &chunks, 0);
    assert_eq!(entry.load_ns(), 3_400_000);
    assert_eq!(entry.slack_c_ns, 11_000_000 - (1_000 + 3_400_000));
    let row = callback_row(&entry, 0);
    let fields: Vec<&str> = row.split(',').collect();
    assert_eq!(
        &fields[29..],
        ["11000000", "400000", &entry.slack_c_ns.to_string()]
    );
}

#[test]
fn a_callback_row_written_before_a4_still_parses() {
    let old = "96000,512,48000,0,123456789,21000000,900000,-5,-9223372036854775808,\
-9223372036854775808,0,512,1,2,3,4,5,6,7,1,0,0,10,20,30,40,50,60,7";
    assert_eq!(old.split(',').count(), 29);
    let (entry, index, _) = parse_callback_row(old).expect("a 29-field row parses");
    assert_eq!(index, 0);
    assert_eq!(entry.xruns, 7);
    assert_eq!(
        (entry.deadline_ns, entry.capture_ns, entry.slack_c_ns),
        (0, 0, UNKNOWN_NS)
    );
}
