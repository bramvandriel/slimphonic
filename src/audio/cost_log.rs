//! The cause log: with `SLIMPHONIC_COST_LOG=<file>` set at start, one CSV row
//! per rendered chunk (what each audio callback did, how long it took, how
//! much slack was left) and a second CSV of per-track costs, so a later report
//! can tell which overruns and xruns were our own work. The callback only
//! pushes fixed-size entries into two preallocated rings; a normal-priority
//! logger thread formats and writes them. Without the variable nothing here
//! runs (`EngineShared::cost_log` is `None`). `report.rs` reads the two files back.

#[cfg(test)]
pub(crate) mod report;

use rt_handoff::SpscQueue;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::lock::LockIgnorePoison;

/// Chunk records one callback entry holds; more chunks are summed into the last.
pub(crate) const COST_LOG_MAX_CHUNKS: usize = 8;
/// Callback entries the ring holds: seconds of margin at 750 callbacks/s.
const CALLBACK_RING_CAPACITY: usize = 4096;
/// Track entries the ring holds: 40 tracks x 750 callbacks/s over a 2 s margin.
const TRACK_RING_CAPACITY: usize = 65_536;
/// How often the logger drains the rings.
const DRAIN_EVERY: Duration = Duration::from_millis(50);
/// Worker arrival offsets recorded per chunk.
pub(crate) const ARRIVALS: usize = crate::thread_pool::MAX_WORKERS;
/// An arrival offset that did not happen (worker not invited or not there).
pub(crate) const NO_ARRIVAL: u32 = u32::MAX;
/// A slack or lateness that could not be worked out.
pub(crate) const UNKNOWN_NS: i64 = i64::MIN;

/// What one chunk (one `mix_callback` call) did, in ns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChunkRecord {
    pub(crate) frames: u32,
    pub(crate) begin_block: u32,
    pub(crate) plan_routing: u32,
    pub(crate) track_automation: u32,
    pub(crate) clip_automation: u32,
    /// The track work: the graph run or the serial loop.
    pub(crate) tracks: u32,
    pub(crate) render_master: u32,
    pub(crate) wall: u32,
    /// Workers the graph used (0: the tracks ran serially).
    pub(crate) k: u8,
    pub(crate) invited: u8,
    pub(crate) late_worker: bool,
    /// Per worker, ns after the run's wake.
    pub(crate) arrivals: [u32; ARRIVALS],
}

impl ChunkRecord {
    pub(crate) const EMPTY: Self = Self {
        frames: 0,
        begin_block: 0,
        plan_routing: 0,
        track_automation: 0,
        clip_automation: 0,
        tracks: 0,
        render_master: 0,
        wall: 0,
        k: 0,
        invited: 0,
        late_worker: false,
        arrivals: [NO_ARRIVAL; ARRIVALS],
    };

    /// Adds `other`'s frames and times to this one (the graph fields of the later chunk win).
    fn absorb(&mut self, other: &Self) {
        self.frames += other.frames;
        self.begin_block = self.begin_block.saturating_add(other.begin_block);
        self.plan_routing = self.plan_routing.saturating_add(other.plan_routing);
        self.track_automation = self.track_automation.saturating_add(other.track_automation);
        self.clip_automation = self.clip_automation.saturating_add(other.clip_automation);
        self.tracks = self.tracks.saturating_add(other.tracks);
        self.render_master = self.render_master.saturating_add(other.render_master);
        self.wall = self.wall.saturating_add(other.wall);
        self.k = other.k;
        self.invited = other.invited;
        self.late_worker |= other.late_worker;
        self.arrivals = other.arrivals;
    }
}

/// The chunks of the callback in progress, filled by `mix_callback`.
pub(crate) struct CostChunks {
    /// The callback's first output frame: the key joining track entries to it.
    pub(crate) first_frame: u64,
    /// Chunks seen so far this callback.
    pub(crate) seen: usize,
    pub(crate) records: [ChunkRecord; COST_LOG_MAX_CHUNKS],
}

impl CostChunks {
    pub(crate) fn new() -> Self {
        Self {
            first_frame: 0,
            seen: 0,
            records: [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS],
        }
    }

    pub(crate) fn begin_callback(&mut self, first_frame: u64) {
        self.first_frame = first_frame;
        self.seen = 0;
    }

    /// The index the next chunk's records carry (the last slot once full).
    pub(crate) fn next_index(&self) -> u8 {
        self.seen.min(COST_LOG_MAX_CHUNKS - 1) as u8
    }

    pub(crate) fn push(&mut self, record: ChunkRecord) {
        if self.seen < COST_LOG_MAX_CHUNKS {
            self.records[self.seen] = record;
        } else {
            self.records[COST_LOG_MAX_CHUNKS - 1].absorb(&record);
        }
        self.seen += 1;
    }

    pub(crate) fn recorded(&self) -> &[ChunkRecord] {
        &self.records[..self.seen.min(COST_LOG_MAX_CHUNKS)]
    }
}

/// One device callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CallbackEntry {
    pub(crate) first_frame: u64,
    pub(crate) frames: u32,
    pub(crate) sample_rate: u32,
    /// 0 if unknown.
    pub(crate) device_buffer_frames: u32,
    pub(crate) callback_ns: u64,
    pub(crate) output_latency_ns: u64,
    /// The whole `process` call.
    pub(crate) wall_ns: u64,
    /// `output_latency - wall`.
    pub(crate) slack_a_ns: i64,
    /// `(device_buffer - frames)/rate - wall`; `UNKNOWN_NS` without a device buffer.
    pub(crate) slack_b_ns: i64,
    /// `(frames - device_buffer/4)/rate`: frames beyond a period mean the callback
    /// came late (cpal's `Fixed(n)` runs a period of n/4 and hands over every free
    /// frame); `UNKNOWN_NS` without a device buffer.
    pub(crate) late_ns: i64,
    /// The backend's own deadline for this block; 0 if unknown.
    pub(crate) deadline_ns: u64,
    /// Time the backend spent delivering inputs before `process`.
    pub(crate) capture_ns: u64,
    /// `deadline - (callback + load)`; `UNKNOWN_NS` without a deadline.
    pub(crate) slack_c_ns: i64,
    /// `DropoutCounters::xruns` when the entry was assembled: a step between two
    /// entries is an xrun that fell between those callbacks.
    pub(crate) xruns: u64,
    pub(crate) chunk_count: u8,
    pub(crate) chunks: [ChunkRecord; COST_LOG_MAX_CHUNKS],
}

impl CallbackEntry {
    /// The entry for a callback whose `process` took `wall_ns`.
    pub(crate) fn assemble(
        block: &crate::audio_backend::DuplexBlock<'_>,
        wall_ns: u64,
        chunks: &CostChunks,
        xruns: u64,
    ) -> Self {
        let rate = i64::from(block.sample_rate.max(1));
        let frames = block.frames as i64;
        let device = i64::from(block.device_buffer_frames);
        let wall = wall_ns as i64;
        let ns = |frames: i64| frames * 1_000_000_000 / rate;
        let mut entry = Self {
            first_frame: block.first_frame,
            frames: block.frames as u32,
            sample_rate: block.sample_rate,
            device_buffer_frames: block.device_buffer_frames,
            callback_ns: block.callback_ns,
            output_latency_ns: block.output_latency_ns,
            wall_ns,
            slack_a_ns: block.output_latency_ns as i64 - wall,
            slack_b_ns: UNKNOWN_NS,
            late_ns: UNKNOWN_NS,
            deadline_ns: block.deadline_ns.unwrap_or(0),
            capture_ns: block.capture_ns,
            slack_c_ns: UNKNOWN_NS,
            xruns,
            chunk_count: chunks.recorded().len() as u8,
            chunks: [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS],
        };
        if device > 0 {
            entry.slack_b_ns = ns(device - frames) - wall;
            entry.late_ns = ns(frames - device / 4);
        }
        if let Some(deadline) = block.deadline_ns {
            // The callback started at `callback_ns`; capture then the engine ran.
            entry.slack_c_ns =
                deadline as i64 - (block.callback_ns as i64 + entry.load_ns() as i64);
        }
        entry.chunks[..chunks.recorded().len()].copy_from_slice(chunks.recorded());
        entry
    }

    /// What the callback spent before returning: the inputs it delivered, then `process`.
    pub(crate) fn load_ns(&self) -> u64 {
        self.capture_ns + self.wall_ns
    }
}

/// The slack a callback ended with: the backend's own deadline when it gave one,
/// else the device buffer's, else the output latency's.
#[cfg(test)] // only the report reads a log back
pub(crate) fn slack(e: &CallbackEntry) -> i64 {
    if e.slack_c_ns != UNKNOWN_NS {
        e.slack_c_ns
    } else if e.slack_b_ns != UNKNOWN_NS {
        e.slack_b_ns
    } else {
        e.slack_a_ns
    }
}

/// One track's cost in one chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrackCostEntry {
    /// The callback's first frame; with `chunk` it names the callback row.
    pub(crate) first_frame: u64,
    pub(crate) chunk: u8,
    pub(crate) track_id: u64,
    pub(crate) wall_ns: u32,
}

/// The columns of the callback file, in `callback_row`'s order.
pub(crate) const CALLBACK_CSV_COLUMNS: &str = "first_frame,frames,sample_rate,\
device_buffer_frames,callback_ns,output_latency_ns,wall_ns,slack_a_ns,slack_b_ns,late_ns,\
chunk,chunk_frames,begin_block_ns,plan_routing_ns,track_automation_ns,clip_automation_ns,\
tracks_ns,render_master_ns,chunk_wall_ns,k,invited,late_worker,\
arrival0_ns,arrival1_ns,arrival2_ns,arrival3_ns,arrival4_ns,arrival5_ns,xruns,deadline_ns,capture_ns,slack_c_ns";

/// The columns of the per-track file, in `track_row`'s order.
pub(crate) const TRACK_CSV_COLUMNS: &str = "first_frame,chunk,track_id,wall_ns";

/// One callback file row: the callback's fields repeated, then chunk `index`.
pub(crate) fn callback_row(entry: &CallbackEntry, index: usize) -> String {
    let c = &entry.chunks[index];
    let mut row = format!(
        "{},{},{},{},{},{},{},{},{},{},{index},{},{},{},{},{},{},{},{},{},{},{}",
        entry.first_frame,
        entry.frames,
        entry.sample_rate,
        entry.device_buffer_frames,
        entry.callback_ns,
        entry.output_latency_ns,
        entry.wall_ns,
        entry.slack_a_ns,
        entry.slack_b_ns,
        entry.late_ns,
        c.frames,
        c.begin_block,
        c.plan_routing,
        c.track_automation,
        c.clip_automation,
        c.tracks,
        c.render_master,
        c.wall,
        c.k,
        c.invited,
        u8::from(c.late_worker),
    );
    for a in c.arrivals {
        row.push_str(&format!(",{a}"));
    }
    row.push_str(&format!(
        ",{},{},{},{}",
        entry.xruns, entry.deadline_ns, entry.capture_ns, entry.slack_c_ns
    ));
    row
}

/// Reads a `callback_row` back: the entry's own fields (no chunk records), the
/// chunk index and that chunk's record. `None` for a header, comment or malformed line.
#[cfg(test)] // only the report command reads a log back
pub(crate) fn parse_callback_row(line: &str) -> Option<(CallbackEntry, usize, ChunkRecord)> {
    let f: Vec<&str> = line.trim().split(',').collect();
    // A row written before the deadline columns has 29 fields; they stay unknown.
    if f.len() != 29 && f.len() != 32 {
        return None;
    }
    let u = |i: usize| f[i].parse::<u64>().ok();
    let entry = CallbackEntry {
        first_frame: u(0)?,
        frames: u(1)? as u32,
        sample_rate: u(2)? as u32,
        device_buffer_frames: u(3)? as u32,
        callback_ns: u(4)?,
        output_latency_ns: u(5)?,
        wall_ns: u(6)?,
        slack_a_ns: f[7].parse().ok()?,
        slack_b_ns: f[8].parse().ok()?,
        late_ns: f[9].parse().ok()?,
        deadline_ns: f.get(29).map_or(Some(0), |s| s.parse().ok())?,
        capture_ns: f.get(30).map_or(Some(0), |s| s.parse().ok())?,
        slack_c_ns: f.get(31).map_or(Some(UNKNOWN_NS), |s| s.parse().ok())?,
        xruns: u(28)?,
        chunk_count: 0,
        chunks: [ChunkRecord::EMPTY; COST_LOG_MAX_CHUNKS],
    };
    let mut chunk = ChunkRecord {
        frames: u(11)? as u32,
        begin_block: u(12)? as u32,
        plan_routing: u(13)? as u32,
        track_automation: u(14)? as u32,
        clip_automation: u(15)? as u32,
        tracks: u(16)? as u32,
        render_master: u(17)? as u32,
        wall: u(18)? as u32,
        k: u(19)? as u8,
        invited: u(20)? as u8,
        late_worker: u(21)? != 0,
        arrivals: [NO_ARRIVAL; ARRIVALS],
    };
    for (i, a) in chunk.arrivals.iter_mut().enumerate() {
        *a = u(22 + i)? as u32;
    }
    Some((entry, u(10)? as usize, chunk))
}

pub(crate) fn track_row(entry: &TrackCostEntry) -> String {
    format!(
        "{},{},{},{}",
        entry.first_frame, entry.chunk, entry.track_id, entry.wall_ns
    )
}

#[cfg(test)]
pub(crate) fn parse_track_row(line: &str) -> Option<TrackCostEntry> {
    let f: Vec<&str> = line.trim().split(',').collect();
    if f.len() != 4 {
        return None;
    }
    Some(TrackCostEntry {
        first_frame: f[0].parse().ok()?,
        chunk: f[1].parse().ok()?,
        track_id: f[2].parse().ok()?,
        wall_ns: f[3].parse().ok()?,
    })
}

struct Rings {
    callbacks: SpscQueue<CallbackEntry>,
    tracks: SpscQueue<TrackCostEntry>,
}

/// What the header line says; set by the engine when it knows them.
#[derive(Default)]
struct Context {
    buffer_frames: AtomicU32,
    sample_rate: AtomicU32,
    threads: AtomicU32,
    backend: Mutex<String>,
}

/// Formats and writes what the rings hold.
struct Drainer {
    rings: Arc<Rings>,
    context: Arc<Context>,
    callbacks: std::io::BufWriter<std::fs::File>,
    tracks: std::io::BufWriter<std::fs::File>,
    header_written: bool,
}

impl Drainer {
    fn write_header(&mut self) -> std::io::Result<()> {
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let load = |a: &AtomicU32| a.load(Ordering::Relaxed);
        let line = format!(
            "# slimphonic {} cost log, started {started} (unix s), buffer {} frames (0: default), \
             backend {}, threads {} (0: off), sample rate {}",
            env!("CARGO_PKG_VERSION"),
            load(&self.context.buffer_frames),
            self.context.backend.lock_ignore_poison(),
            load(&self.context.threads),
            load(&self.context.sample_rate),
        );
        writeln!(self.callbacks, "{line}\n{CALLBACK_CSV_COLUMNS}")?;
        writeln!(self.tracks, "{line}\n{TRACK_CSV_COLUMNS}")?;
        self.header_written = true;
        Ok(())
    }

    fn drain(&mut self) -> std::io::Result<()> {
        if !self.header_written {
            self.write_header()?;
        }
        while let Some(entry) = self.rings.callbacks.pop() {
            for i in 0..usize::from(entry.chunk_count) {
                writeln!(self.callbacks, "{}", callback_row(&entry, i))?;
            }
        }
        while let Some(entry) = self.rings.tracks.pop() {
            writeln!(self.tracks, "{}", track_row(&entry))?;
        }
        self.callbacks.flush()?;
        self.tracks.flush()
    }

    /// The last drain, then the dropped counts as a final comment row.
    fn finish(&mut self) -> std::io::Result<()> {
        self.drain()?;
        let line = format!(
            "# dropped callbacks={} tracks={}",
            self.rings.callbacks.dropped(),
            self.rings.tracks.dropped()
        );
        writeln!(self.callbacks, "{line}")?;
        writeln!(self.tracks, "{line}")?;
        self.callbacks.flush()?;
        self.tracks.flush()
    }
}

/// The cause log's rings and logger; one per engine.
pub struct CostLog {
    rings: Arc<Rings>,
    context: Arc<Context>,
    drainer: Arc<Mutex<Drainer>>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl CostLog {
    /// The log `SLIMPHONIC_COST_LOG` asks for, or `None` when it is unset or
    /// the files cannot be created (reported on stderr).
    pub(crate) fn from_env() -> Option<Arc<Self>> {
        let path = PathBuf::from(std::env::var_os("SLIMPHONIC_COST_LOG")?);
        match Self::open(&path, CALLBACK_RING_CAPACITY, TRACK_RING_CAPACITY, true) {
            Ok(log) => {
                eprintln!(
                    "cost log: {} and {}",
                    path.display(),
                    Self::tracks_path(&path).display()
                );
                Some(Arc::new(log))
            }
            Err(e) => {
                eprintln!("cost log: cannot write {}: {e}", path.display());
                None
            }
        }
    }

    /// `<file stem>.tracks.csv` beside `path`.
    pub(crate) fn tracks_path(path: &Path) -> PathBuf {
        let stem = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        path.with_file_name(format!("{stem}.tracks.csv"))
    }

    /// Creates both files and the rings; `spawn` starts the logger thread
    /// (tests drive `drain_now` themselves instead).
    pub(crate) fn open(
        path: &Path,
        callback_capacity: usize,
        track_capacity: usize,
        spawn: bool,
    ) -> std::io::Result<Self> {
        let rings = Arc::new(Rings {
            callbacks: SpscQueue::new(callback_capacity),
            tracks: SpscQueue::new(track_capacity),
        });
        let context = Arc::new(Context::default());
        let drainer = Arc::new(Mutex::new(Drainer {
            rings: rings.clone(),
            context: context.clone(),
            callbacks: std::io::BufWriter::new(std::fs::File::create(path)?),
            tracks: std::io::BufWriter::new(std::fs::File::create(Self::tracks_path(path))?),
            header_written: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = spawn.then(|| {
            let (drainer, stop) = (drainer.clone(), stop.clone());
            // no settings on this thread: drains a log into the file it is given
            std::thread::Builder::new()
                .name("cost-log".into())
                .spawn(move || {
                    while !stop.load(Ordering::Acquire) {
                        std::thread::park_timeout(DRAIN_EVERY);
                        if let Ok(mut d) = drainer.lock() {
                            if let Err(e) = d.drain() {
                                eprintln!("cost log: write failed: {e}");
                                return;
                            }
                        }
                    }
                })
                .expect("the cost log thread starts")
        });
        Ok(Self {
            rings,
            context,
            drainer,
            stop,
            thread: Mutex::new(thread),
        })
    }

    /// The stream's buffer request (frames; 0: the device's default) and rate.
    pub(crate) fn set_stream(&self, buffer_frames: Option<u32>, sample_rate: u32, backend: &str) {
        *self.context.backend.lock_ignore_poison() = backend.to_string();
        self.context
            .buffer_frames
            .store(buffer_frames.unwrap_or(0), Ordering::Relaxed);
        self.context
            .sample_rate
            .store(sample_rate, Ordering::Relaxed);
    }

    /// The Threads setting: workers the graph may use (0: off).
    pub(crate) fn set_threads(&self, workers: u32) {
        self.context.threads.store(workers, Ordering::Relaxed);
    }

    /// Callback: queues one entry; `false` if the ring was full (counted in the ring).
    pub(crate) fn push_callback(&self, entry: CallbackEntry) -> bool {
        self.rings.callbacks.try_push(entry)
    }

    /// Callback: queues one track cost; `false` if the ring was full.
    pub(crate) fn push_track(&self, entry: TrackCostEntry) -> bool {
        self.rings.tracks.try_push(entry)
    }

    /// Tests: writes whatever the rings hold now, on this thread.
    #[cfg(test)]
    pub(crate) fn drain_now(&self) -> std::io::Result<()> {
        match self.drainer.lock() {
            Ok(mut d) => d.drain(),
            Err(_) => Ok(()),
        }
    }
}

impl Drop for CostLog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            thread.thread().unpark();
            let _ = thread.join();
        }
        if let Ok(mut d) = self.drainer.lock() {
            if let Err(e) = d.finish() {
                eprintln!("cost log: final write failed: {e}");
            }
        }
    }
}
