//! The take writer: turns a Recording track's bound input into a real
//! WAV file in the project's `samples/` folder while it's live, then
//! `app_inputs::update_recording` registers the finished file through
//! `find_or_create_sample_clip` like any other dropped sample. It writes
//! through `wav_writer::WavFile` (periodic header flush, so a crash
//! mid-take leaves a playable file), the writer the Recorder plugin uses
//! too.
//!
//! A take ends in three steps, all on the writer thread so the GUI never
//! waits on the disk: drain the take ring, write the final header (the
//! take is then *ready*: placeable, its overview known), and `fsync`
//! (*finished*). A write failure (disk full, disk removed) ends the take
//! the same way, keeping what reached the file, and is reported through
//! `error` at once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::audio_input::InputCapture;
use crate::lock::LockIgnorePoison;
use crate::platform::fs::{write_atomic_with, Durability};
use crate::take_drift::{self, DriftCorrection};
use crate::waveform_overview::{self, OverviewFoldState, WaveformOverview};
use wav_writer::WavFile;

/// Short enough that a crash loses at most this much of a take's tail;
/// long enough not to be a disk-write hot path.
const HEADER_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// How often the writer thread checks for new samples/a stop request
/// when the take ring is empty.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
/// One poll's worth of samples, in the take's own channel count.
const POLL_CHUNK_FRAMES: usize = 2048;

/// Where a take's samples go: the WAV file in practice (`WavSink`), a
/// scripted fake in tests (a disk that fills up mid-take).
pub(crate) trait TakeSink: Send {
    /// Appends interleaved samples in the take's own channel count.
    fn append(&mut self, samples: &[f32]) -> std::io::Result<()>;
    /// Rewrites the header for everything appended so far.
    fn flush_header(&mut self) -> std::io::Result<()>;
    /// `fsync`.
    fn sync(&mut self) -> std::io::Result<()>;
    /// Drops every frame after the first `frames`.
    fn truncate(&mut self, frames: u64) -> std::io::Result<()>;
    fn sample_rate(&self) -> u32;
}

struct WavSink {
    file: WavFile,
    /// Reused byte buffer, so appends don't allocate per block.
    bytes: Vec<u8>,
}

impl TakeSink for WavSink {
    fn append(&mut self, samples: &[f32]) -> std::io::Result<()> {
        self.file.append_samples(samples, &mut self.bytes)
    }
    fn flush_header(&mut self) -> std::io::Result<()> {
        self.file.flush_header()
    }
    fn sync(&mut self) -> std::io::Result<()> {
        self.file.sync()
    }
    fn truncate(&mut self, frames: u64) -> std::io::Result<()> {
        self.file.truncate_frames(frames)
    }
    fn sample_rate(&self) -> u32 {
        self.file.sample_rate()
    }
}

/// A running take: owns the writer thread, shares `frames_written` with
/// the GUI thread (for the growing placeholder clip) through a plain
/// atomic -- the same "GUI reads, one background thread writes"
/// convention `CLAUDE.md` uses for every other cross-thread readout.
pub(crate) struct TakeWriter {
    path: PathBuf,
    channels: u8,
    frames_written: AtomicU64,
    stop: AtomicBool,
    /// The writer no longer touches the take ring and the file's final
    /// header is written: the take can be placed and played.
    ready: AtomicBool,
    /// `fsync` done (or failed); the thread is about to exit.
    finished: AtomicBool,
    /// Why the take ended early (a failed write) or didn't reach the
    /// disk (a failed `fsync`), for the status bar. The first one wins.
    error: Mutex<Option<String>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The overview folded so far, appended by the writer thread as it
    /// writes and read by the GUI thread once per frame for the growing
    /// clip's own live waveform (`ui/tracks.rs`) -- never the audio
    /// thread. See `waveform_overview.rs`'s own doc comment for why this
    /// is safe to share as a plain snapshot rather than the live fold
    /// state itself.
    buckets_so_far: Mutex<Vec<[f32; 4]>>,
    /// `OverviewFoldState::buckets_per_second`, mirrored alongside
    /// `buckets_so_far` so a very long take that triggers the fold's own
    /// cap-coarsening still reports a live waveform at the right time
    /// scale.
    buckets_per_second_bits: AtomicU32,
    /// Set once the take is ready: the finished take's own overview, no
    /// decode needed (`register_take_sample_clip`).
    finished_overview: Mutex<Option<WaveformOverview>>,
    /// Set before the stop when the input's clock drifted from the
    /// output's: once drained, the file is resampled onto the output's
    /// clock before the take is ready (`take_drift`).
    correction: Mutex<Option<DriftCorrection>>,
    /// The take's length in frames once its stop is known: frames past
    /// the stop, captured while it was being resolved, can already be in
    /// the take ring (dropped) or even in the file (cut off at the end).
    /// `u64::MAX` until then.
    frame_limit: AtomicU64,
    /// Set before the stop: spans of the finished file to copy out as files of their own
    /// before the take is ready (`write_parts`).
    parts: Mutex<Vec<TakePart>>,
    /// The copies `parts` asked for, only when every one reached the disk.
    finished_parts: Mutex<Vec<FinishedPart>>,
    /// Why the parts could not be written. Not an `error`: the take is whole and fine.
    split_error: Mutex<Option<String>>,
}

/// One span of the finished take to copy into `path`: from `start_frame` (a frame of the final
/// file, after the length cut and the drift correction) to the next part's start, the last
/// one to the file's end.
pub(crate) struct TakePart {
    pub(crate) path: PathBuf,
    pub(crate) start_frame: u64,
}

/// A `TakePart` that is on disk, synced, with its own overview.
pub(crate) struct FinishedPart {
    pub(crate) path: PathBuf,
    pub(crate) frames: u64,
    pub(crate) overview: WaveformOverview,
}

impl TakeWriter {
    /// Creates `path` and starts draining `capture`'s take ring into it
    /// on a new thread. The ring fills once the take's window begins
    /// (`InputCapture::begin_take`, from `app_inputs`); until then the
    /// writer just waits.
    pub(crate) fn start(
        capture: Arc<dyn InputCapture>,
        path: PathBuf,
        channels: u8,
        sample_rate: u32,
    ) -> Result<Arc<Self>, String> {
        let file = WavFile::create(&path, channels.max(1) as u16, sample_rate.max(1))
            .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
        let sink = WavSink {
            file,
            bytes: Vec::new(),
        };
        Self::start_with_sink(capture, path, channels, Box::new(sink))
    }

    /// `start` with any sink; the seam the failure tests use.
    pub(crate) fn start_with_sink(
        capture: Arc<dyn InputCapture>,
        path: PathBuf,
        channels: u8,
        sink: Box<dyn TakeSink>,
    ) -> Result<Arc<Self>, String> {
        let writer = Arc::new(Self {
            path,
            channels,
            frames_written: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            error: Mutex::new(None),
            handle: Mutex::new(None),
            buckets_so_far: Mutex::new(Vec::new()),
            buckets_per_second_bits: AtomicU32::new(
                (waveform_overview::OVERVIEW_PAIRS_PER_SECOND as f32).to_bits(),
            ),
            finished_overview: Mutex::new(None),
            correction: Mutex::new(None),
            frame_limit: AtomicU64::new(u64::MAX),
            parts: Mutex::new(Vec::new()),
            finished_parts: Mutex::new(Vec::new()),
            split_error: Mutex::new(None),
        });
        let thread_writer = writer.clone();
        // no settings on this thread: writes the take to the path it is given
        let spawned = std::thread::Builder::new()
            .name("take-writer".to_string())
            .spawn(move || run_writer(capture, thread_writer, sink, channels));
        match spawned {
            Ok(handle) => {
                *writer.handle.lock_ignore_poison() = Some(handle);
                Ok(writer)
            }
            Err(e) => Err(format!("Failed to start the take-writer thread: {e}")),
        }
    }

    pub(crate) fn frames_written(&self) -> u64 {
        self.frames_written.load(Ordering::Relaxed)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn channels(&self) -> u8 {
        self.channels
    }

    /// Reads the overview folded so far under its lock (see `buckets_so_
    /// far`'s own doc comment) -- GUI-thread only. A borrow rather than a
    /// clone: a long take's overview is megabytes, and the writer thread
    /// can afford to wait out one frame's column reduction.
    pub(crate) fn with_buckets_so_far<R>(&self, f: impl FnOnce(&[[f32; 4]]) -> R) -> R {
        f(&self.buckets_so_far.lock_ignore_poison())
    }

    pub(crate) fn buckets_per_second(&self) -> f32 {
        f32::from_bits(self.buckets_per_second_bits.load(Ordering::Relaxed))
    }

    /// The finished take's own overview, folded live as it was written;
    /// `Some` once `is_ready`.
    pub(crate) fn take_overview(&self) -> Option<WaveformOverview> {
        self.finished_overview.lock_ignore_poison().clone()
    }

    /// The take is to be resampled onto the output's clock once drained
    /// (see `correction`). Before `request_stop`.
    pub(crate) fn set_correction(&self, correction: DriftCorrection) {
        *self.correction.lock_ignore_poison() = Some(correction);
    }

    /// The take ends after `frames` frames (see `frame_limit`).
    pub(crate) fn set_frame_limit(&self, frames: u64) {
        self.frame_limit.store(frames, Ordering::Relaxed);
    }

    /// The finished take is to be copied into these parts (see `parts`). Before `request_stop`.
    pub(crate) fn set_parts(&self, parts: Vec<TakePart>) {
        *self.parts.lock_ignore_poison() = parts;
    }

    /// The parts, once `is_ready`; empty when none were asked for or one failed (the take is
    /// then its one original file, `split_error` says why when a split failed).
    pub(crate) fn take_parts(&self) -> Vec<FinishedPart> {
        std::mem::take(&mut *self.finished_parts.lock_ignore_poison())
    }

    /// See `split_error`.
    pub(crate) fn split_error(&self) -> Option<String> {
        self.split_error.lock_ignore_poison().clone()
    }

    /// Asks the writer to drain what's left and finish; returns at once.
    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// See `ready`.
    pub(crate) fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// See `finished`.
    pub(crate) fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// See `error`.
    pub(crate) fn error(&self) -> Option<String> {
        self.error.lock_ignore_poison().clone()
    }

    /// Waits for the writer thread to exit. Instant once `is_finished`;
    /// before that it blocks on the disk, so only shutdown and tests call
    /// it early.
    pub(crate) fn join(&self) {
        if let Some(handle) = self.handle.lock_ignore_poison().take() {
            let _ = handle.join();
        }
    }

    /// `request_stop` + `join`: blocks until the file is on disk.
    #[cfg(test)]
    pub(crate) fn stop_and_join(&self) {
        self.request_stop();
        self.join();
    }

    fn fail(&self, what: String) {
        let mut error = self.error.lock_ignore_poison();
        if error.is_none() {
            *error = Some(what);
        }
    }
}

fn run_writer(
    capture: Arc<dyn InputCapture>,
    writer: Arc<TakeWriter>,
    mut sink: Box<dyn TakeSink>,
    channels: u8,
) {
    let channel_count = channels.max(1) as usize;
    let mut scratch = vec![0.0f32; POLL_CHUNK_FRAMES * channel_count];
    let mut since_flush = std::time::Instant::now();
    let overview_channels = if channels <= 1 { 1 } else { 2 };
    let mut fold_state = OverviewFoldState::new(sink.sample_rate(), overview_channels);
    let file_name = writer
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut frames_written = 0u64;
    let mut failed = false;
    // How much of `fold_state.completed()` the shared copy already holds,
    // and at which rate: publishing is append-only per block (a long take
    // must not re-copy its whole overview every 40 ms), except after a
    // cap-coarsening, when the completed list was rewritten wholesale.
    let mut published = 0usize;
    let mut published_rate = fold_state.buckets_per_second();
    loop {
        let popped = capture.pop_take(&mut scratch);
        // Past the take's length: drained, not written.
        let room = writer
            .frame_limit
            .load(Ordering::Relaxed)
            .saturating_sub(frames_written);
        let n = popped.min(
            room.saturating_mul(channel_count as u64)
                .min(usize::MAX as u64) as usize,
        );
        if n > 0 {
            if let Err(e) = sink.append(&scratch[..n]) {
                writer.fail(format!("couldn't write {file_name}: {e}"));
                failed = true;
                break;
            }
            frames_written += (n / channel_count) as u64;
            writer
                .frames_written
                .store(frames_written, Ordering::Relaxed);
            // Fold this same block into the overview as it's written, so
            // the finished take needs no decode at all and the growing
            // clip has a real live waveform meanwhile.
            let stereo = waveform_overview::upmix_to_stereo(&scratch[..n], channels);
            waveform_overview::fold_chunk(&mut fold_state, &stereo);
            let completed = fold_state.completed();
            let rate = fold_state.buckets_per_second();
            {
                let mut shared = writer.buckets_so_far.lock_ignore_poison();
                if rate != published_rate {
                    published = 0;
                    published_rate = rate;
                }
                // The partial bucket published last time sits past
                // `published`; drop it before appending.
                shared.truncate(published);
                shared.extend_from_slice(&completed[published..]);
                published = completed.len();
                if let Some(partial) = fold_state.partial() {
                    shared.push(partial);
                }
            }
            writer
                .buckets_per_second_bits
                .store(rate.to_bits(), Ordering::Relaxed);
        }
        if since_flush.elapsed() >= HEADER_FLUSH_INTERVAL {
            if let Err(e) = sink.flush_header() {
                writer.fail(format!("couldn't write {file_name}: {e}"));
                failed = true;
                break;
            }
            since_flush = std::time::Instant::now();
        }
        if writer.stop.load(Ordering::Relaxed) && popped == 0 {
            break;
        }
        if popped == 0 {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
    let limit = writer.frame_limit.load(Ordering::Relaxed);
    if !failed && frames_written > limit {
        match sink.truncate(limit) {
            Ok(()) => writer.frames_written.store(limit, Ordering::Relaxed),
            Err(e) => {
                writer.fail(format!("couldn't finish {file_name}: {e}"));
                failed = true;
            }
        }
    }
    // After a failed write the header may fail too; what did reach the
    // file stays playable up to the last good flush either way.
    let header = sink.flush_header();
    if !failed {
        if let Err(e) = header {
            writer.fail(format!("couldn't finish {file_name}: {e}"));
            failed = true;
        }
    }
    // A take that ended on a failure keeps what it has, uncorrected.
    let correction = writer.correction.lock_ignore_poison().take();
    let mut corrected = false;
    if let Some(correction) = correction.filter(|_| !failed) {
        let mut corrected_fold = OverviewFoldState::new(sink.sample_rate(), overview_channels);
        match take_drift::correct_take_file(
            &writer.path,
            channels,
            sink.sample_rate(),
            &correction,
            |chunk| {
                let stereo = waveform_overview::upmix_to_stereo(chunk, channels);
                waveform_overview::fold_chunk(&mut corrected_fold, &stereo);
            },
        ) {
            Ok(frames) => {
                writer.frames_written.store(frames, Ordering::Relaxed);
                fold_state = corrected_fold;
                corrected = true;
            }
            Err(e) => writer.fail(format!(
                "couldn't correct {file_name} for its input's clock drift ({e}); kept as \
                 recorded"
            )),
        }
    }
    // The sink writes straight to its file (no buffer), so a second handle reads what the
    // header flush above sealed, corrected or not.
    let parts = std::mem::take(&mut *writer.parts.lock_ignore_poison());
    if !failed && !parts.is_empty() {
        let mut done = Vec::new();
        let total = writer.frames_written.load(Ordering::Relaxed);
        match write_parts(
            &writer.path,
            channels,
            sink.sample_rate(),
            total,
            &parts,
            &mut done,
        ) {
            Ok(()) => *writer.finished_parts.lock_ignore_poison() = done,
            Err(e) => {
                // The original holds every frame; the copies are unreferenced.
                for part in &done {
                    let _ = std::fs::remove_file(&part.path);
                }
                *writer.split_error.lock_ignore_poison() = Some(e.to_string());
            }
        }
    }
    *writer.finished_overview.lock_ignore_poison() = Some(fold_state.finish());
    writer.ready.store(true, Ordering::Release);
    // A corrected file was synced before it replaced this one.
    if !corrected {
        if let Err(e) = sink.sync() {
            writer.fail(format!("couldn't save {file_name} to disk: {e}"));
        }
    }
    writer.finished.store(true, Ordering::Release);
}

/// Copies each part's span of the take file `src` (`total` frames) into its own synced float
/// WAV, in order, pushing each onto `done` as it lands. A part starting at or past the end,
/// or empty, is skipped.
fn write_parts(
    src: &Path,
    channels: u8,
    sample_rate: u32,
    total: u64,
    parts: &[TakePart],
    done: &mut Vec<FinishedPart>,
) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let ch = channels.max(1) as usize;
    let mut file = std::fs::File::open(src)?;
    let mut raw = vec![0u8; POLL_CHUNK_FRAMES * ch * 4];
    let (mut bytes, mut samples) = (Vec::new(), Vec::new());
    for (i, part) in parts.iter().enumerate() {
        // A part never replaces a file: the take itself, another take, an earlier part.
        if part.path.exists() {
            return Err(std::io::Error::other("a part's file exists"));
        }
        let end = parts
            .get(i + 1)
            .map_or(total, |next| next.start_frame.min(total));
        if part.start_frame >= end {
            continue;
        }
        let frames = end - part.start_frame;
        file.seek(SeekFrom::Start(
            wav_writer::WAV_HEADER_LEN + part.start_frame * ch as u64 * 4,
        ))?;
        let mut fold = OverviewFoldState::new(sample_rate, if channels <= 1 { 1 } else { 2 });
        write_atomic_with(&part.path, Durability::Synced, |tmp| {
            let mut out = WavFile::create(tmp, ch as u16, sample_rate)?;
            let mut left = frames * ch as u64;
            while left > 0 {
                let n = left.min((raw.len() / 4) as u64) as usize;
                file.read_exact(&mut raw[..n * 4])?;
                samples.clear();
                samples.extend(
                    raw[..n * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b)),
                );
                out.append_samples(&samples, &mut bytes)?;
                waveform_overview::fold_chunk(
                    &mut fold,
                    &waveform_overview::upmix_to_stereo(&samples, channels),
                );
                left -= n as u64;
            }
            out.flush_header()
        })?;
        done.push(FinishedPart {
            path: part.path.clone(),
            frames,
            overview: fold.finish(),
        });
    }
    Ok(())
}

/// Frames captured so far as a clip length: beats at the tempo where the take starts
/// (`start_beat`), fixed in seconds as every sample clip's is, so the finished clip's pinned
/// length and `drawn_len_beats` of it are the same take on a ramp.
pub(crate) fn frames_to_local_beats(
    frames: u64,
    sample_rate: u32,
    start_beat: f64,
    map: &crate::tempo_map::TempoMap,
) -> f32 {
    let secs = frames as f64 / sample_rate.max(1) as f64;
    crate::time::beat_at_seconds(secs, map.bpm_at(start_beat)) as f32
}

/// "<track> take <YYMMDD> <NN>.wav" (`take_day`), the track name made a safe file stem.
pub(crate) fn take_file_name(track_name: &str, take_number: u32, day: &str) -> String {
    let stem = crate::names::file_stem(track_name);
    format!("{stem} take {day} {take_number:02}.wav")
}

/// The file name of pass `pass` (0 is "a") of the take file `original`: the pass letter ends
/// the stem, "<stem> take <YYMMDD> 02.wav" -> "<stem> take <YYMMDD> 02b.wav". A take has at
/// most 13 passes.
pub(crate) fn part_file_name(original: &str, pass: usize) -> String {
    let letter = char::from(b'a' + pass as u8);
    let at = original.rfind('.').unwrap_or(original.len());
    format!("{}{letter}{}", &original[..at], &original[at..])
}

/// One more than the highest number any existing library sample already carries as a take of
/// `track_name` on `day` ("<stem> take <day> <NN>", a pass letter after the digits ignored), 1
/// when there is none -- no separate persisted counter. A split take's parts are in the library
/// under their letters, so their number counts as used even once the unlettered file is gone.
pub(crate) fn next_take_number(
    existing_names: impl Iterator<Item = impl AsRef<str>>,
    track_name: &str,
    day: &str,
) -> u32 {
    // A take's sample is named after its file, so the count looks for the file's stem.
    let prefix = format!("{} take {day} ", crate::names::file_stem(track_name));
    existing_names
        .filter_map(|n| {
            let digits = n.as_ref().strip_prefix(&prefix)?;
            let end = digits
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(digits.len());
            digits[..end].parse::<u32>().ok()
        })
        .max()
        .map_or(1, |highest| highest + 1)
}

/// Defends `next_take_number`'s guess against ever silently overwriting
/// a real, existing take file: keeps incrementing `take_number` while
/// the filename it would produce already exists (per `exists`, real
/// caller: `Path::exists`), stopping at the first genuinely free one.
/// This is deliberately a second, independent check rather than trusting
/// the sample-library scan alone -- that scan undercounts (and silently
/// did, until a real bug was found and fixed) whenever a take's stored
/// display name doesn't actually start with `track_name` for any reason
/// (a stale/mismatched name, a manual rename, a future bug like this
/// one), and a `TakeWriter` opening an already-used path truncates and
/// overwrites it outright -- the actual audio of an earlier take,
/// destroyed, with the running app still showing/playing whatever was
/// decoded into memory before the overwrite. Checking the real
/// filesystem state directly, right before creating the file, is what
/// actually rules that out, independent of whatever the counting
/// heuristic above got right or wrong.
pub(crate) fn first_unused_take_number(
    mut take_number: u32,
    track_name: &str,
    date: &str,
    exists: impl Fn(&str) -> bool,
) -> u32 {
    while exists(&take_file_name(track_name, take_number, date)) {
        take_number += 1;
    }
    take_number
}

/// A date ("2026-09-19"), no time-of-day component. No `chrono`/`time` crate, matching this
/// project's existing convention for the odd timestamp (`main.rs::timestamp_str`'s own
/// comment) -- a small civil-calendar conversion is simpler than a new dependency. UTC, not
/// local time: there's no tz database here either.
pub(crate) fn format_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// The day in a take's file name ("261207", UTC), the same calendar as `format_date`.
pub(crate) fn take_day(unix_secs: u64) -> String {
    let (y, mo, d) = civil_from_days((unix_secs / 86_400) as i64);
    format!("{:02}{mo:02}{d:02}", y % 100)
}

/// "2026-11-08 14:03:09" (UTC), for names that must sort and stay unique within a day.
pub(crate) fn format_date_time(unix_secs: u64) -> String {
    let secs = unix_secs % 86_400;
    format!(
        "{} {:02}:{:02}:{:02}",
        format_date(unix_secs),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Days since the Unix epoch to a proleptic-Gregorian (year, month,
/// day). Howard Hinnant's `civil_from_days`:
/// <http://howardhinnant.github.io/date_algorithms.html#civil_from_days>
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A synthetic `InputCapture` for the live-fold test below: `pop_take`
    /// just hands out whatever's left of a pre-loaded buffer, no rings or
    /// real capture thread involved.
    struct SyntheticCapture {
        remaining: Mutex<Vec<f32>>,
    }
    impl InputCapture for SyntheticCapture {
        fn pop_monitor_stereo(&self, _out: &mut [f32]) -> usize {
            0
        }
        fn pop_take(&self, out: &mut [f32]) -> usize {
            let mut buf = self.remaining.lock_ignore_poison();
            let n = out.len().min(buf.len());
            out[..n].copy_from_slice(&buf[..n]);
            buf.drain(..n);
            n
        }
        fn clear_take(&self) {
            self.remaining.lock_ignore_poison().clear();
        }
        fn sample_rate(&self) -> u32 {
            8_000
        }
        fn begin_take(&self, _start_frame: u64) {}
        fn end_take(&self, _stop_frame: u64) {}
        fn take_complete(&self) -> bool {
            true
        }
        fn clock(&self) -> crate::audio_input::InputClock {
            crate::audio_input::InputClock {
                device: 0,
                frame0_ns: None,
                frames_captured: 0,
                output_clock: None,
            }
        }
        fn discard_monitor(&self) {}
        fn losses(&self) -> crate::audio_input::InputLosses {
            Default::default()
        }
        fn is_alive(&self) -> bool {
            true
        }
    }

    /// `run_writer` folds every block it writes as it goes; a one-shot
    /// fold of the exact same samples must land on the same overview,
    /// proving the live, chunk-by-chunk fold isn't losing or misplacing
    /// anything relative to folding the finished file whole.
    #[test]
    fn the_live_folded_overview_matches_a_one_shot_fold_of_the_same_audio() {
        let sample_rate = 8_000;
        let channels = 2u8;
        let frames = 4_000;
        let samples: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let t = i as f32 / frames as f32;
                [t * 2.0 - 1.0, -(t * 2.0 - 1.0)]
            })
            .collect();
        let capture = Arc::new(SyntheticCapture {
            remaining: Mutex::new(samples.clone()),
        });
        let path = std::env::temp_dir().join(format!(
            "slimphonic_take_writer_fold_test_{}.wav",
            std::process::id()
        ));
        let writer =
            TakeWriter::start(capture, path.clone(), channels, sample_rate).expect("start failed");
        for _ in 0..400 {
            if writer.frames_written() as usize >= frames {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        writer.stop_and_join();
        let live = writer
            .take_overview()
            .expect("finished_overview missing after stop_and_join");

        let mut one_shot = OverviewFoldState::new(sample_rate, 2);
        waveform_overview::fold_chunk(&mut one_shot, &samples);
        let expected = one_shot.finish();

        assert_eq!(live.buckets.len(), expected.buckets.len());
        for (a, b) in live.buckets.iter().zip(expected.buckets.iter()) {
            for i in 0..4 {
                assert!((a[i] - b[i]).abs() < 1e-5, "{a:?} vs {b:?}");
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A sink that keeps samples in memory, fails appends past
    /// `capacity` samples (a disk filling up), and holds `sync` until
    /// `sync_gate` sends or is dropped (a slow disk).
    pub(crate) struct ScriptedSink {
        pub(crate) written: Arc<Mutex<Vec<f32>>>,
        pub(crate) capacity: usize,
        pub(crate) sync_gate: Option<std::sync::mpsc::Receiver<()>>,
    }
    impl TakeSink for ScriptedSink {
        fn append(&mut self, samples: &[f32]) -> std::io::Result<()> {
            let mut written = self.written.lock_ignore_poison();
            if written.len() + samples.len() > self.capacity {
                return Err(std::io::Error::other("No space left on device"));
            }
            written.extend_from_slice(samples);
            Ok(())
        }
        fn flush_header(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        // No test sets a frame limit on a scripted sink.
        fn truncate(&mut self, _frames: u64) -> std::io::Result<()> {
            Ok(())
        }
        fn sync(&mut self) -> std::io::Result<()> {
            if let Some(gate) = &self.sync_gate {
                let _ = gate.recv();
            }
            Ok(())
        }
        fn sample_rate(&self) -> u32 {
            48_000
        }
    }

    /// Polls `done` every 2 ms for up to 5 s.
    pub(crate) fn wait_for(done: impl Fn() -> bool) -> bool {
        for _ in 0..2500 {
            if done() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        done()
    }

    fn synthetic(samples: usize) -> Arc<SyntheticCapture> {
        Arc::new(SyntheticCapture {
            remaining: Mutex::new(vec![0.25; samples]),
        })
    }

    /// Frames past the stop that reached the file before the stop was
    /// known (the window was open meanwhile) are cut off at the end.
    #[test]
    fn a_take_ends_at_its_length_even_after_writing_past_it() {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_take_writer_limit_test_{}.wav",
            std::process::id()
        ));
        let writer = TakeWriter::start(synthetic(5000), path.clone(), 1, 48_000).unwrap();
        assert!(wait_for(|| writer.frames_written() == 5000));
        writer.set_frame_limit(3000);
        writer.stop_and_join();
        assert_eq!(writer.frames_written(), 3000);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, wav_writer::WAV_HEADER_LEN + 3000 * 4);
        assert_eq!(&bytes[..44], &wav_writer::header_bytes(1, 48_000, 3000 * 4));
        let _ = std::fs::remove_file(&path);
    }

    /// Records a stereo ramp (every frame identifiable) of `frames` frames, cut at `limit`,
    /// into `dir`, split at `starts` into `part<k>.wav` (part 1 under a missing folder when
    /// `broken`). Returns the writer (finished), the ramp and the take's own path.
    fn split_take(
        dir: &test_tmp::TestDir,
        limit: Option<u64>,
        starts: &[u64],
        broken: bool,
    ) -> (Arc<TakeWriter>, Vec<f32>, PathBuf) {
        let ramp: Vec<f32> = (0..3000 * 2).map(|i| i as f32 / 6000.0).collect();
        let capture = Arc::new(SyntheticCapture {
            remaining: Mutex::new(ramp.clone()),
        });
        let path = dir.join("take.wav");
        let writer = TakeWriter::start(capture, path.clone(), 2, 8_000).unwrap();
        assert!(wait_for(|| writer.frames_written() == 3000));
        if let Some(limit) = limit {
            writer.set_frame_limit(limit);
        }
        writer.set_parts(
            starts
                .iter()
                .enumerate()
                .map(|(k, &start_frame)| TakePart {
                    path: if broken && k == 1 {
                        dir.join("missing/part.wav")
                    } else {
                        dir.join(format!("part{k}.wav"))
                    },
                    start_frame,
                })
                .collect(),
        );
        writer.stop_and_join();
        (writer, ramp, path)
    }

    fn floats_of(path: &Path) -> Vec<f32> {
        std::fs::read(path).unwrap()[wav_writer::WAV_HEADER_LEN as usize..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }

    /// Each part is exactly its span, the parts together are the original, which stays whole.
    #[test]
    fn a_take_splits_into_parts_that_add_up_to_the_original() {
        let dir = test_tmp::TestDir::new("take_parts");
        let (writer, ramp, path) = split_take(&dir, None, &[0, 1000, 2500], false);
        assert!(writer.is_ready() && writer.error().is_none());
        assert_eq!(floats_of(&path), ramp);
        let parts = writer.take_parts();
        assert_eq!(
            parts.iter().map(|p| p.frames).collect::<Vec<_>>(),
            [1000, 1500, 500]
        );
        let mut joined = Vec::new();
        for (k, part) in parts.iter().enumerate() {
            assert_eq!(part.path, dir.join(format!("part{k}.wav")));
            let samples = floats_of(&part.path);
            let mut one_shot = OverviewFoldState::new(8_000, 2);
            waveform_overview::fold_chunk(&mut one_shot, &samples);
            let expected = one_shot.finish();
            assert_eq!(part.overview.buckets, expected.buckets);
            joined.extend(samples);
        }
        assert_eq!(joined, ramp);
    }

    /// A part starting past the frame limit is skipped, the one before it ends at the limit.
    #[test]
    fn parts_follow_the_length_cut() {
        let dir = test_tmp::TestDir::new("take_parts_limit");
        let (writer, ramp, _) = split_take(&dir, Some(2000), &[0, 1000, 2500], false);
        let frames: Vec<u64> = writer.take_parts().iter().map(|p| p.frames).collect();
        assert_eq!(frames, [1000, 1000]);
        assert_eq!(floats_of(&dir.join("part1.wav")), ramp[2000..4000]);
        assert!(!dir.join("part2.wav").exists());
    }

    /// A part that cannot be written ends the split: no parts, none left behind, the take
    /// whole and ready.
    #[test]
    fn a_failed_part_leaves_the_take_whole_and_no_parts() {
        let dir = test_tmp::TestDir::new("take_parts_fail");
        let (writer, ramp, path) = split_take(&dir, None, &[0, 1000, 2500], true);
        assert!(writer.is_ready() && writer.error().is_none() && writer.split_error().is_some());
        assert!(writer.take_parts().is_empty());
        assert!(!dir.join("part0.wav").exists());
        assert_eq!(floats_of(&path), ramp);
    }

    /// A part named as a file that exists (the take itself here) is refused, the file kept.
    #[test]
    fn a_part_never_replaces_a_file() {
        let dir = test_tmp::TestDir::new("take_parts_exists");
        let path = dir.join("take.wav");
        wav_writer::write_wav_f32(&path, 1, 8_000, &[0.25; 64]).unwrap();
        let parts = [TakePart {
            path: path.clone(),
            start_frame: 0,
        }];
        assert!(write_parts(&path, 1, 8_000, 64, &parts, &mut Vec::new()).is_err());
        assert_eq!(floats_of(&path), [0.25; 64]);
    }

    /// A full disk ends the take on its own, keeps exactly what was
    /// written, and says why -- instead of the writer quietly exiting
    /// while the capture keeps filling a ring nobody drains.
    #[test]
    fn a_failed_write_ends_the_take_keeping_what_was_written() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = ScriptedSink {
            written: written.clone(),
            capacity: POLL_CHUNK_FRAMES * 2,
            sync_gate: None,
        };
        let writer = TakeWriter::start_with_sink(
            synthetic(POLL_CHUNK_FRAMES * 5),
            PathBuf::from("full disk.wav"),
            1,
            Box::new(sink),
        )
        .unwrap();
        // No stop request: the failure alone must end it.
        assert!(
            wait_for(|| writer.is_finished()),
            "the writer never gave up"
        );
        let error = writer.error().expect("the failure is reported");
        assert!(
            error.contains("full disk.wav") && error.contains("No space left"),
            "{error}"
        );
        assert_eq!(writer.frames_written(), (POLL_CHUNK_FRAMES * 2) as u64);
        assert_eq!(written.lock_ignore_poison().len(), POLL_CHUNK_FRAMES * 2);
        assert!(writer.take_overview().is_some());
        writer.join();
    }

    /// Stopping a take never waits on the `fsync`: the take is ready
    /// (placeable) while a slow disk still holds the sync.
    #[test]
    fn a_take_is_ready_before_its_fsync_finishes() {
        let (release, gate) = std::sync::mpsc::channel();
        let sink = ScriptedSink {
            written: Arc::new(Mutex::new(Vec::new())),
            capacity: usize::MAX,
            sync_gate: Some(gate),
        };
        let writer = TakeWriter::start_with_sink(
            synthetic(1000),
            PathBuf::from("slow.wav"),
            1,
            Box::new(sink),
        )
        .unwrap();
        writer.request_stop();
        assert!(wait_for(|| writer.is_ready()));
        assert_eq!(writer.frames_written(), 1000);
        assert!(!writer.is_finished(), "the sync is still held");
        release.send(()).unwrap();
        assert!(wait_for(|| writer.is_finished()));
        assert!(writer.error().is_none());
        writer.join();
    }

    #[test]
    fn the_growing_take_box_follows_the_map() {
        use crate::tempo_map::{Segment, TempoMap};
        let map = TempoMap::new(
            90.0,
            vec![Segment {
                start_beat: 0.0,
                end_beat: 16.0,
                from_bpm: 90.0,
                to_bpm: 180.0,
                start_secs: 0.0,
            }],
        );
        let start = 4.0;
        let start_secs = map.seconds_at(start);
        let mut last_end = start;
        for frames in [12_000u64, 48_000, 96_000, 144_000] {
            let local = frames_to_local_beats(frames, 48_000, start, &map);
            let end = start + map.drawn_len_beats(start, f64::from(local));
            let want = map.beat_at(start_secs + frames as f64 / 48_000.0);
            assert!((end - want).abs() < 1e-4, "{frames}: {end} vs {want}");
            assert!(end > last_end, "the box only grows");
            last_end = end;
        }
        // At the tempo where it starts the local length is plain seconds.
        let one_second = frames_to_local_beats(48_000, 48_000, start, &map);
        assert!((f64::from(one_second) - map.bpm_at(start) / 60.0).abs() < 1e-4);
    }

    #[test]
    fn frames_to_local_beats_matches_a_simple_case() {
        // 48000 frames at 48kHz = 1 second; at 120 BPM that's 2 beats.
        assert!(
            (frames_to_local_beats(
                48_000,
                48_000,
                0.0,
                &crate::tempo_map::TempoMap::flat(120.0)
            ) - 2.0)
                .abs()
                < 1e-4
        );
    }

    #[test]
    fn a_pass_letter_follows_the_take_number() {
        for (stem, pass, letter) in [("Vox", 0, 'a'), ("Vox", 12, 'm'), ("Vox (dry)", 1, 'b')] {
            assert_eq!(
                part_file_name(&format!("{stem} take 261207 02.wav"), pass),
                format!("{stem} take 261207 02{letter}.wav")
            );
        }
    }

    #[test]
    fn take_file_name_is_track_take_day_and_two_digit_number() {
        for (track, number, name) in [
            ("Vox", 2, "Vox take 261207 02.wav"),
            ("Vox", 12, "Vox take 261207 12.wav"),
            ("Vox (dry)", 2, "Vox (dry) take 261207 02.wav"),
        ] {
            assert_eq!(take_file_name(track, number, "261207"), name);
        }
    }

    #[test]
    fn take_day_is_the_utc_day_as_yymmdd() {
        assert_eq!(take_day(0), "700101");
        assert_eq!(take_day(946_684_800), "000101");
        assert_eq!(take_day(1_789_852_445), "260919");
    }

    #[test]
    fn format_date_matches_known_dates() {
        assert_eq!(format_date(0), "1970-01-01");
        // 2000-01-01 00:00:00 UTC -- a century-leap-year boundary, the
        // trickiest case for `civil_from_days`' own calendar math.
        assert_eq!(format_date(946_684_800), "2000-01-01");
        // 2026-09-19 21:14:05 UTC, truncated to its date.
        assert_eq!(format_date(1_789_852_445), "2026-09-19");
    }

    #[test]
    fn next_take_number_is_the_days_highest_for_the_track_plus_one() {
        let existing = [
            "Vox take 261207 01",
            "Vox take 261207 03b",
            "Vox take 261206 07",
            "Bass take 261207 09",
            "Other clip",
        ];
        assert_eq!(next_take_number(existing.iter(), "Vox", "261207"), 4);
        assert_eq!(
            next_take_number(std::iter::empty::<&str>(), "Vox", "261207"),
            1
        );
    }

    #[test]
    fn first_unused_take_number_passes_through_when_nothing_collides() {
        assert_eq!(
            first_unused_take_number(1, "M4_1", "2026-09-19", |_| false),
            1
        );
    }

    #[test]
    fn first_unused_take_number_skips_past_a_file_that_already_exists() {
        // The exact failure mode this defends: `next_take_number`'s own
        // count says "1" (undercounted, for whatever reason), but a file
        // for take 1 on this date already exists -- it must never be
        // silently overwritten.
        let taken = take_file_name("M4_1", 1, "2026-09-19");
        assert_eq!(
            first_unused_take_number(1, "M4_1", "2026-09-19", |name| name == taken),
            2
        );
    }

    #[test]
    fn first_unused_take_number_skips_every_consecutive_collision() {
        let taken: std::collections::HashSet<String> = (1..=3)
            .map(|n| take_file_name("Record", n, "2026-09-19"))
            .collect();
        assert_eq!(
            first_unused_take_number(1, "Record", "2026-09-19", |name| taken.contains(name)),
            4
        );
    }
}

#[cfg(test)]
mod compare;
