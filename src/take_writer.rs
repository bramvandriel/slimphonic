//! The take writer: turns a Recording track's bound input into a real
//! WAV file in the project's `samples/` folder while it's live, then
//! `app_inputs::update_recording` registers the finished file through
//! `find_or_create_sample_clip` like any other dropped sample. The
//! crash-safe WAV-writing shape (`WavFile`, periodic header flush so a
//! crash mid-take leaves a playable file) is copied from `plugins/
//! slimphonic_recorder`'s own writer -- not reused or loaded, since this
//! is a plain GUI-side file, not a hosted plugin.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::audio_input::InputCapture;
use crate::lock::LockIgnorePoison;

const WAV_HEADER_LEN: u64 = 44;
const WAV_BITS_PER_SAMPLE: u16 = 32;
const WAV_FORMAT_IEEE_FLOAT: u16 = 3;
/// Short enough that a crash loses at most this much of a take's tail;
/// long enough not to be a disk-write hot path.
const HEADER_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// How often the writer thread checks for new samples/a stop request
/// when the take ring is empty.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
/// One poll's worth of samples, in the take's own channel count.
const POLL_CHUNK_FRAMES: usize = 2048;

/// A plain float32 WAV file, header rewritten on each flush so an
/// unclean shutdown mid-take still leaves a playable file up to the last
/// flush -- see `WavFile::flush_header`.
struct WavFile {
    file: File,
    channels: u16,
    sample_rate: u32,
    frames_written: u64,
}

impl WavFile {
    fn create(path: &Path, channels: u16, sample_rate: u32) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        Self::write_header(&mut file, channels, sample_rate, 0)?;
        Ok(Self {
            file,
            channels,
            sample_rate,
            frames_written: 0,
        })
    }

    fn write_header(
        file: &mut File,
        channels: u16,
        sample_rate: u32,
        frames: u64,
    ) -> std::io::Result<()> {
        let block_align: u16 = channels * (WAV_BITS_PER_SAMPLE / 8);
        let byte_rate: u32 = sample_rate * block_align as u32;
        let data_size = frames.saturating_mul(block_align as u64);
        let riff_size = (36u64 + data_size).min(u32::MAX as u64) as u32;
        let data_size = data_size.min(u32::MAX as u64) as u32;

        file.seek(SeekFrom::Start(0))?;
        file.write_all(b"RIFF")?;
        file.write_all(&riff_size.to_le_bytes())?;
        file.write_all(b"WAVE")?;
        file.write_all(b"fmt ")?;
        file.write_all(&16u32.to_le_bytes())?;
        file.write_all(&WAV_FORMAT_IEEE_FLOAT.to_le_bytes())?;
        file.write_all(&channels.to_le_bytes())?;
        file.write_all(&sample_rate.to_le_bytes())?;
        file.write_all(&byte_rate.to_le_bytes())?;
        file.write_all(&block_align.to_le_bytes())?;
        file.write_all(&WAV_BITS_PER_SAMPLE.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&data_size.to_le_bytes())?;
        debug_assert_eq!(file.stream_position().unwrap(), WAV_HEADER_LEN);
        Ok(())
    }

    fn append_samples(&mut self, samples: &[f32], scratch: &mut Vec<u8>) -> std::io::Result<()> {
        scratch.clear();
        scratch.reserve(samples.len() * 4);
        for &s in samples {
            scratch.extend_from_slice(&s.to_le_bytes());
        }
        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(scratch)?;
        self.frames_written += samples.len() as u64 / self.channels.max(1) as u64;
        Ok(())
    }

    fn flush_header(&mut self) -> std::io::Result<()> {
        Self::write_header(
            &mut self.file,
            self.channels,
            self.sample_rate,
            self.frames_written,
        )?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }

    fn finalize(mut self) {
        let _ = self.flush_header();
        let _ = self.file.sync_all();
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
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl TakeWriter {
    /// Creates `path` and starts draining `capture`'s take ring into it
    /// on a new thread. The caller has already called `capture.
    /// set_recording(true)` (`app_inputs::update_recording`) so the ring
    /// is actually filling.
    pub(crate) fn start(
        capture: Arc<dyn InputCapture>,
        path: PathBuf,
        channels: u8,
        sample_rate: u32,
    ) -> Result<Arc<Self>, String> {
        let file = WavFile::create(&path, channels.max(1) as u16, sample_rate.max(1))
            .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
        let writer = Arc::new(Self {
            path,
            channels,
            frames_written: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            handle: Mutex::new(None),
        });
        let thread_writer = writer.clone();
        let spawned = std::thread::Builder::new()
            .name("take-writer".to_string())
            .spawn(move || run_writer(capture, thread_writer, file, channels));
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

    /// Signals the writer to drain whatever's left, finalize the file
    /// and stop; blocks until it has. GUI-thread only -- never called
    /// from `mix_callback`.
    pub(crate) fn stop_and_join(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.lock_ignore_poison().take() {
            let _ = handle.join();
        }
    }
}

fn run_writer(
    capture: Arc<dyn InputCapture>,
    writer: Arc<TakeWriter>,
    mut file: WavFile,
    channels: u8,
) {
    let mut scratch = vec![0.0f32; POLL_CHUNK_FRAMES * channels.max(1) as usize];
    let mut bytes_scratch = Vec::new();
    let mut since_flush = std::time::Instant::now();
    loop {
        let n = capture.pop_take(&mut scratch);
        if n > 0 {
            if file
                .append_samples(&scratch[..n], &mut bytes_scratch)
                .is_err()
            {
                break;
            }
            writer
                .frames_written
                .store(file.frames_written, Ordering::Relaxed);
        }
        if since_flush.elapsed() >= HEADER_FLUSH_INTERVAL {
            let _ = file.flush_header();
            since_flush = std::time::Instant::now();
        }
        if writer.stop.load(Ordering::Relaxed) && n == 0 {
            break;
        }
        if n == 0 {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
    file.finalize();
}

/// Where a take's clip starts and how much of its front is trimmed, in
/// beats: the transport's position at the first captured frame, pulled
/// back by the input+output latency. If that lands before beat 0 (a
/// "record now" right at the song's start), the clip starts at 0 and
/// the pulled-back overhang becomes its `trim_start` instead -- the
/// placement's own existing trim does the cut for free (`plans/20260919.
/// AudioInput.md`'s "Start" bullet). Pure, so the latency/pre-zero-trim
/// math is unit-tested without a real capture or transport.
pub(crate) fn take_start_placement(
    playhead_beats_at_start: f32,
    latency_frames: u32,
    sample_rate: u32,
    tempo_bpm: f32,
) -> (f32, f32) {
    let latency_beats =
        (latency_frames as f64 / sample_rate.max(1) as f64) * (tempo_bpm as f64 / 60.0);
    let raw_start = playhead_beats_at_start as f64 - latency_beats;
    if raw_start < 0.0 {
        (0.0, (-raw_start) as f32)
    } else {
        (raw_start as f32, 0.0)
    }
}

/// Frames captured so far, in beats at `tempo_bpm` -- the growing
/// placeholder's live length, and (once stopped) the finished clip's
/// pinned length before any trim is added back.
pub(crate) fn frames_to_beats(frames: u64, sample_rate: u32, tempo_bpm: f32) -> f32 {
    (frames as f64 / sample_rate.max(1) as f64 / 60.0 * tempo_bpm as f64) as f32
}

/// "<track> take N (<timestamp>).wav" (`plans/20260919.AudioInput.md`'s
/// Decided section).
pub(crate) fn take_file_name(track_name: &str, take_number: u32, timestamp: &str) -> String {
    format!("{track_name} take {take_number} ({timestamp}).wav")
}

/// How many existing library samples already look like a take of
/// `track_name`, so the next one continues the count rather than
/// restarting it -- no separate persisted counter (see the module's
/// callers).
pub(crate) fn next_take_number(
    existing_names: impl Iterator<Item = impl AsRef<str>>,
    track_name: &str,
) -> u32 {
    let prefix = format!("{track_name} take ");
    existing_names
        .filter(|n| n.as_ref().starts_with(&prefix))
        .count() as u32
        + 1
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

/// A take's filename date ("2026-09-19"), no time-of-day component. No
/// `chrono`/`time` crate, matching this project's existing convention
/// for the odd timestamp (`main.rs::timestamp_str`'s own comment) -- a
/// small civil-calendar conversion is simpler than a new dependency for
/// one filename. UTC, not local time: there's no tz database here
/// either. Deliberately date-only, not a full "date + time of day"
/// stamp: recorded-track filenames were reported as "really long," and
/// the clock time was pure length with no disambiguating value once the
/// take number is already in the name (`next_take_number` already makes
/// "take N" unique per track; two takes on the same day just get
/// different N's).
pub(crate) fn format_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}")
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
mod tests {
    use super::*;

    #[test]
    fn take_starting_after_the_song_began_gets_no_trim() {
        // 2 beats of latency at 120 BPM, 48kHz: 48000 frames.
        let (start, trim) = take_start_placement(10.0, 48_000, 48_000, 120.0);
        assert!((start - 8.0).abs() < 1e-4, "start was {start}");
        assert_eq!(trim, 0.0);
    }

    #[test]
    fn take_starting_right_at_song_start_is_clamped_and_trimmed() {
        // "Record now" right at beat 0: latency alone would pull it
        // negative, so it starts at 0 with the overhang trimmed instead.
        let (start, trim) = take_start_placement(0.5, 48_000, 48_000, 120.0);
        assert_eq!(start, 0.0);
        assert!((trim - 1.5).abs() < 1e-4, "trim was {trim}");
    }

    #[test]
    fn zero_latency_is_a_no_op() {
        let (start, trim) = take_start_placement(4.0, 0, 48_000, 120.0);
        assert_eq!(start, 4.0);
        assert_eq!(trim, 0.0);
    }

    #[test]
    fn frames_to_beats_matches_a_simple_case() {
        // 48000 frames at 48kHz = 1 second; at 120 BPM that's 2 beats.
        assert!((frames_to_beats(48_000, 48_000, 120.0) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn take_file_name_matches_the_decided_convention() {
        // The date-only string `start_take` actually passes in
        // (`format_date`, not `format_timestamp`) -- see `format_date`'s
        // own test for why the clock time was dropped.
        assert_eq!(
            take_file_name("M4_1+2", 3, "2026-09-19"),
            "M4_1+2 take 3 (2026-09-19).wav"
        );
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
    fn next_take_number_continues_an_existing_count() {
        let existing = vec!["Record take 1 (x)", "Record take 2 (y)", "Other clip"];
        assert_eq!(next_take_number(existing.into_iter(), "Record"), 3);
        assert_eq!(next_take_number(std::iter::empty::<&str>(), "Record"), 1);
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
