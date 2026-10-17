//! Offline rendering, Export's core (`plans/20261017.Export.md` section 4,
//! `docs/design-notes.md` "Export"): the live engine, plugins included,
//! pumped at full speed on an `audio_backend::offline::OfflineStream`
//! instead of the device, into a temporary 32-bit float WAV of the master.
//!
//! `AudioEngine::begin_render` closes the device stream, puts the engine in
//! render mode ([`RenderMode`]: no loop wrap, no metronome, count-in, MIDI
//! clock out, preview or live input, and a stop beat at the range end where
//! every scheduled note ends and no new one starts while audio keeps
//! running so tails ring out), and starts the render thread. Its first block
//! runs stopped and is thrown away: it applies the Stop reset and the panic
//! (every instrument and effect reset), so the render starts exactly like
//! pressing Play at the range start after a Stop, and two renders of a
//! deterministic project are bit-identical. The thread then plays, drops
//! the first `L` frames (the latest path into Master plus the master chain's
//! latency, read in the first playing block) and writes the range, then the
//! tail ([`TailMode`]). `AudioEngine::poll_render` (GUI, once a frame) or
//! `wait_render` finishes it: the device stream comes back with the playhead
//! where it was and every plugin reset, and a [`RenderEnd`] says what came
//! out and how much the dropout counters grew meanwhile.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU8;
use std::time::{Duration, Instant};

use super::*;
use crate::audio_backend::offline::{OfflineFlow, OfflineSink, OfflineStream};

/// What `mix_callback` does differently while a render runs; off for
/// playback. Written by the GUI only while no stream runs (between closing
/// one stream and opening the next), read by the callback every block.
pub(crate) struct RenderMode {
    active: AtomicBool,
    /// The range end in beats (`f64` bits): the stop beat.
    stop_beats: AtomicU64,
}

impl RenderMode {
    pub(super) fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            stop_beats: AtomicU64::new(0),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(super) fn stop_beats(&self) -> f64 {
        f64::from_bits(self.stop_beats.load(Ordering::Relaxed))
    }

    fn enter(&self, stop_beats: f64) {
        self.stop_beats
            .store(stop_beats.to_bits(), Ordering::Relaxed);
        self.active.store(true, Ordering::Release);
    }

    fn leave(&self) {
        self.active.store(false, Ordering::Release);
    }
}

/// Where the render's scheduling stops in a block of `frames` starting at
/// song sample `base`, with the stop beat at sample `stop`: `None` while the
/// whole block lies before it; else the offset where every scheduled note
/// ends and nothing new starts, 0 once the block starts at or past it.
pub(super) fn stop_offset(base: u64, frames: usize, stop: u64) -> Option<u32> {
    (base + frames as u64 > stop).then(|| stop.saturating_sub(base) as u32)
}

/// What happens after the range end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailMode {
    /// Note-offs are sent at the end and rendering goes on until the master
    /// stays below [`TAIL_QUIET_DBFS`] for [`TAIL_QUIET_SECONDS`], at most
    /// [`TAIL_CAP_SECONDS`]; the file ends after its last frame above that
    /// level (never before the range end).
    RingOut,
    /// The file ends exactly at the range end.
    Cut,
}

/// The level a ring-out waits for the master to stay under.
pub const TAIL_QUIET_DBFS: f32 = -96.0;
/// How long it must stay under it.
pub const TAIL_QUIET_SECONDS: f64 = 0.5;
/// The longest tail a ring-out renders.
pub const TAIL_CAP_SECONDS: f64 = 30.0;

/// One render's range and where its temporary file goes.
#[derive(Clone, Debug)]
pub struct RenderJob {
    /// The range `[start, end)` in song beats.
    pub start_beats: f64,
    pub end_beats: f64,
    pub tail: TailMode,
    /// Created if missing; removed with the file when the render doesn't
    /// succeed, if that leaves it empty. See [`render_temp_dir`].
    pub temp_dir: PathBuf,
    /// The plugin that can only run in real time (`clap.render`), if any:
    /// the render then runs at 1x speed, sleeping to the wall clock.
    pub paced_by: Option<String>,
}

/// The temporary folder a render into `out_dir` uses, beside the outputs so
/// renaming into place stays on one file system.
pub fn render_temp_dir(out_dir: &Path) -> PathBuf {
    out_dir.join(format!(".slimphonic-render-{}", std::process::id()))
}

/// The master clip's oversampling during a render, whatever the rate.
pub const RENDER_CLIP_OVERSAMPLING: u32 = 8;

/// The temporary master file's name inside `RenderJob::temp_dir`.
pub const MASTER_FILE_NAME: &str = "master.wav";

/// Where a render is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RenderPhase {
    /// Inside the range.
    Rendering,
    /// Past the range end, waiting for the tail to fall quiet.
    RingingOut,
    Done,
    Cancelled,
    Failed,
}

impl RenderPhase {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Rendering,
            1 => Self::RingingOut,
            2 => Self::Done,
            3 => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    /// The render thread is done with it.
    #[allow(dead_code)] // the stems unit (E6) is its first reader
    pub fn is_over(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled | Self::Failed)
    }
}

/// A running render's progress, for the GUI; the cancel switch.
pub struct RenderProgress {
    phase: AtomicU8,
    /// Frames written to the file so far.
    frames_done: AtomicU64,
    range_frames: u64,
    sample_rate: u32,
    latency_frames: AtomicU32,
    paced_by: Option<String>,
    started: Instant,
    cancel: AtomicBool,
    error: Mutex<Option<String>>,
}

impl RenderProgress {
    fn new(range_frames: u64, sample_rate: u32, paced_by: Option<String>) -> Self {
        Self {
            phase: AtomicU8::new(RenderPhase::Rendering as u8),
            frames_done: AtomicU64::new(0),
            range_frames,
            sample_rate,
            latency_frames: AtomicU32::new(0),
            paced_by,
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }

    pub fn phase(&self) -> RenderPhase {
        RenderPhase::from_u8(self.phase.load(Ordering::Acquire))
    }

    fn set_phase(&self, phase: RenderPhase) {
        self.phase.store(phase as u8, Ordering::Release);
    }

    fn fail(&self, message: String) {
        *self.error.lock_ignore_poison() = Some(message);
        self.set_phase(RenderPhase::Failed);
    }

    /// Frames written so far, the tail's included.
    pub fn frames_done(&self) -> u64 {
        self.frames_done.load(Ordering::Relaxed)
    }

    /// The range's length in frames (the tail's isn't known in advance).
    #[allow(dead_code)] // the stems unit (E6) is its first reader
    pub fn range_frames(&self) -> u64 {
        self.range_frames
    }

    /// How far through the range, 0..=1 (1 while ringing out).
    pub fn fraction(&self) -> f32 {
        (self.frames_done() as f64 / self.range_frames.max(1) as f64).min(1.0) as f32
    }

    /// Audio rendered per second of wall time ("14x realtime").
    pub fn speed(&self) -> f64 {
        let audio = self.frames_done() as f64 / self.sample_rate.max(1) as f64;
        audio / self.started.elapsed().as_secs_f64().max(1e-6)
    }

    /// The plugin latency trimmed off the start, once the first playing
    /// block told it.
    pub fn latency_frames(&self) -> u32 {
        self.latency_frames.load(Ordering::Relaxed)
    }

    /// The plugin that makes this render run at 1x speed, if one does.
    pub fn paced_by(&self) -> Option<&str> {
        self.paced_by.as_deref()
    }

    /// Asks the render thread to stop at its next block; `poll_render`
    /// then removes the file and brings the device stream back.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// A finished render's temporary master file. Nothing removes it on its
/// own: the export's output stage converts it and then calls
/// `remove_files`.
#[derive(Debug)]
pub struct RenderedAudio {
    pub master: PathBuf,
    pub temp_dir: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    /// The file's length: the range plus the tail.
    pub frames: u64,
    #[allow(dead_code)]
    pub range_frames: u64,
    /// Plugin latency trimmed off the start.
    #[allow(dead_code)]
    pub latency_frames: u32,
    #[allow(dead_code)]
    pub elapsed: Duration,
}

impl RenderedAudio {
    #[allow(dead_code)] // the stems unit (E6) is its first reader
    pub fn tail_frames(&self) -> u64 {
        self.frames - self.range_frames
    }

    /// Removes the master file, and the temporary folder if that leaves it
    /// empty.
    pub fn remove_files(&self) {
        let _ = std::fs::remove_file(&self.master);
        let _ = std::fs::remove_dir(&self.temp_dir);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RenderError {
    Cancelled,
    Failed(String),
}

/// How a render ended (`AudioEngine::poll_render`).
pub struct RenderEnd {
    pub result: Result<RenderedAudio, RenderError>,
    /// How much each dropout counter grew over the render.
    pub dropouts: DropoutSnapshot,
    /// The device stream could not be reopened afterwards.
    pub stream_error: Option<String>,
}

impl RenderEnd {
    /// Blocks the render lost (a busy lock, a panic, a plugin restart):
    /// each one is a gap in the file, so anything but 0 means render again.
    pub fn lost_blocks(&self) -> u64 {
        self.dropouts
            .iter()
            .filter(|(name, _)| {
                matches!(
                    *name,
                    "lost_instrument_lock"
                        | "lost_effect_lock"
                        | "panicked_blocks"
                        | "plugin_restarts"
                )
            })
            .map(|(_, n)| n)
            .sum()
    }
}

/// The temporary file and folder of a render not handed over yet: removed
/// when dropped (a cancel, a failure, the engine closing mid-render).
struct TempFiles {
    master: PathBuf,
    dir: PathBuf,
    keep: bool,
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.master);
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

/// The engine's side of a running render (`AudioEngine::active_render`).
pub(super) struct ActiveRender {
    progress: Arc<RenderProgress>,
    /// The render thread has ended.
    finished: Arc<AtomicBool>,
    dropouts_before: DropoutSnapshot,
    /// The master clip's oversampling before the render raised it.
    clip_factor_before: u32,
    /// Where the playhead goes back to afterwards.
    pub(super) return_beats: f32,
    files: TempFiles,
}

/// Runs on the render thread after each block: see the module doc.
struct RenderSink {
    shared: Arc<EngineShared>,
    progress: Arc<RenderProgress>,
    file: Option<wav_writer::WavFile>,
    bytes: Vec<u8>,
    /// The stopped first block ran.
    settled: bool,
    /// Frames rendered since the transport started.
    rendered: u64,
    /// The latency to drop, fixed by the first playing block.
    trim: Option<u64>,
    /// Frames written to the file.
    written: u64,
    range_frames: u64,
    tail: TailMode,
    cap_frames: u64,
    quiet_frames: u64,
    threshold: f32,
    /// One past the last written frame above `threshold`.
    last_loud: u64,
}

impl RenderSink {
    /// The file's final length if the render is complete after `written`
    /// frames.
    fn final_length(&self) -> Option<u64> {
        if self.written < self.range_frames {
            return None;
        }
        match self.tail {
            TailMode::Cut => Some(self.range_frames),
            TailMode::RingOut if self.written >= self.range_frames + self.cap_frames => {
                Some(self.range_frames + self.cap_frames)
            }
            TailMode::RingOut if self.written - self.last_loud >= self.quiet_frames => {
                Some(self.last_loud.max(self.range_frames))
            }
            TailMode::RingOut => None,
        }
    }

    fn write(&mut self, output: &[f32], channels: usize) -> std::io::Result<OfflineFlow> {
        let frames = output.len() / channels.max(1);
        let trim = *self.trim.get_or_insert_with(|| {
            let latency = self
                .shared
                .master_path_latency
                .load(Ordering::Relaxed)
                .saturating_add(self.shared.master_effects.total_latency_samples());
            self.progress
                .latency_frames
                .store(latency, Ordering::Relaxed);
            latency as u64
        });
        let skip = (trim.saturating_sub(self.rendered) as usize).min(frames);
        self.rendered += frames as u64;
        let limit = match self.tail {
            TailMode::Cut => self.range_frames,
            TailMode::RingOut => self.range_frames + self.cap_frames,
        };
        let take = ((frames - skip) as u64).min(limit - self.written) as usize;
        let samples = &output[skip * channels..(skip + take) * channels];
        for (i, frame) in samples.chunks_exact(channels).enumerate() {
            if frame.iter().any(|s| s.abs() > self.threshold) {
                self.last_loud = self.written + i as u64 + 1;
            }
        }
        if let Some(file) = self.file.as_mut() {
            file.append_samples(samples, &mut self.bytes)?;
        }
        self.written += take as u64;
        self.progress
            .frames_done
            .store(self.written, Ordering::Relaxed);
        let Some(length) = self.final_length() else {
            if self.written >= self.range_frames {
                self.progress.set_phase(RenderPhase::RingingOut);
            }
            return Ok(OfflineFlow::Continue);
        };
        if let Some(mut file) = self.file.take() {
            file.truncate_frames(length)?;
            file.flush_header()?;
        }
        self.progress.frames_done.store(length, Ordering::Relaxed);
        self.progress.set_phase(RenderPhase::Done);
        Ok(OfflineFlow::Stop)
    }
}

impl OfflineSink for RenderSink {
    fn block(&mut self, output: &[f32], out_channels: usize) -> OfflineFlow {
        if self.progress.cancel.load(Ordering::Acquire) {
            self.progress.set_phase(RenderPhase::Cancelled);
            return OfflineFlow::Stop;
        }
        if !self.settled {
            // The stopped block applied the reset and the panic; play from
            // the next one on (this thread is the only one running blocks).
            self.settled = true;
            self.shared.playing.store(true, Ordering::Relaxed);
            return OfflineFlow::Continue;
        }
        match self.write(output, out_channels) {
            Ok(flow) => flow,
            Err(e) => {
                self.progress
                    .fail(format!("Could not write the render: {e}"));
                OfflineFlow::Stop
            }
        }
    }
}

impl AudioEngine {
    /// Starts rendering `job` (see the module doc): the device stream
    /// closes until `poll_render` reports the end. The GUI stops its own
    /// transport first. Refused while a take records, while another render
    /// runs, for an empty range and when the temporary file can't be made;
    /// the device stream is untouched then.
    pub fn begin_render(&mut self, job: RenderJob) -> Result<Arc<RenderProgress>, String> {
        if self.active_render.is_some() {
            return Err("A render is already running.".to_string());
        }
        if self.shared.recording.load(Ordering::Relaxed) {
            return Err("Stop recording before exporting.".to_string());
        }
        let rate = self.sample_rate;
        let tempo = self.shared.tempo_bpm.get().max(1.0) as f64;
        let to_sample = |beats: f64| beats_to_sample(beats, tempo, rate as f64).max(0) as u64;
        let valid = job.start_beats.is_finite()
            && job.end_beats.is_finite()
            && job.start_beats >= 0.0
            && job.end_beats > job.start_beats;
        let range_frames = if valid {
            to_sample(job.end_beats).saturating_sub(to_sample(job.start_beats))
        } else {
            0
        };
        if range_frames == 0 {
            return Err("Nothing to render: the range is empty.".to_string());
        }
        std::fs::create_dir_all(&job.temp_dir)
            .map_err(|e| format!("Could not create {}: {e}", job.temp_dir.display()))?;
        let master = job.temp_dir.join(MASTER_FILE_NAME);
        let files = TempFiles {
            master: master.clone(),
            dir: job.temp_dir.clone(),
            keep: false,
        };
        let file = wav_writer::WavFile::create(&master, 2, rate)
            .map_err(|e| format!("Could not create {}: {e}", master.display()))?;
        let block_frames = self
            .observed_buffer_frames()
            .or(self.buffer_size_frames)
            .unwrap_or(crate::audio_backend::offline::DEFAULT_BLOCK_FRAMES);

        let return_beats = self.transport_beats();
        let dropouts_before = self.shared.dropouts.snapshot();
        // The master clip is the engine's one quality setting. It is not part
        // of delay compensation (it passes a block exactly while nothing
        // clips, and delays one that does by a few frames, more at 8x), so
        // the render's latency trim is the same at any factor.
        let clip_factor_before = self
            .shared
            .oversampling_factor
            .swap(RENDER_CLIP_OVERSAMPLING, Ordering::Relaxed);
        self.stream = None;
        // A fresh Play from the range start after a Stop, every plugin reset.
        self.shared.render.enter(job.end_beats);
        self.shared.preview.replace_source(None);
        self.shared.stop_transport_at(job.start_beats);
        self.shared.panic_generation.fetch_add(1, Ordering::Release);
        // Audio-thread state, safe to touch with no stream running: the
        // compensation delays' contents from playback would leak in.
        for track in self.shared.published_tracks() {
            track.clear_compensation_delays();
        }

        let progress = Arc::new(RenderProgress::new(
            range_frames,
            rate,
            job.paced_by.clone(),
        ));
        let sink = RenderSink {
            shared: self.shared.clone(),
            progress: progress.clone(),
            file: Some(file),
            bytes: Vec::new(),
            settled: false,
            rendered: 0,
            trim: None,
            written: 0,
            range_frames,
            tail: job.tail,
            cap_frames: (TAIL_CAP_SECONDS * rate as f64) as u64,
            quiet_frames: (TAIL_QUIET_SECONDS * rate as f64) as u64,
            threshold: 10f32.powf(TAIL_QUIET_DBFS / 20.0),
            last_loud: 0,
        };
        let mut stream = OfflineStream::open(
            StreamRequest {
                sample_rate: rate,
                buffer_frames: Some(block_frames),
            },
            self.stream_callbacks(),
            Box::new(sink),
        );
        let finished = stream.finished_flag();
        if let Some(plugin) = &job.paced_by {
            eprintln!("[render] {plugin} can only run in real time: rendering at 1x speed");
            stream.set_paced(true);
        }
        if let Err(e) = stream.start() {
            drop(files);
            self.shared.render.leave();
            self.shared
                .oversampling_factor
                .store(clip_factor_before, Ordering::Relaxed);
            self.shared.stop_transport_at(return_beats as f64);
            let _ = self.rebuild_stream(rate, self.buffer_size_frames);
            return Err(e);
        }
        self.stream = Some(Box::new(stream));
        self.active_render = Some(ActiveRender {
            progress: progress.clone(),
            finished,
            dropouts_before,
            clip_factor_before,
            return_beats,
            files,
        });
        Ok(progress)
    }

    /// Whether a render runs (until `poll_render` reported its end).
    pub fn is_rendering(&self) -> bool {
        self.active_render.is_some()
    }

    /// GUI, once a frame while rendering: `None` while the render runs (or
    /// none does); once it ended, brings the device stream back (playhead
    /// where it was before the render, every plugin reset as by Stop) and
    /// says how it went. A cancelled or failed render's file is removed.
    pub fn poll_render(&mut self) -> Option<RenderEnd> {
        if !self
            .active_render
            .as_ref()?
            .finished
            .load(Ordering::Acquire)
        {
            return None;
        }
        let mut active = self.active_render.take()?;
        // Joins the render thread, which closes the file.
        self.stream = None;
        self.shared.render.leave();
        self.shared
            .oversampling_factor
            .store(active.clip_factor_before, Ordering::Relaxed);
        self.shared.stop_transport_at(active.return_beats as f64);
        self.shared.panic_generation.fetch_add(1, Ordering::Release);
        let after = self.shared.dropouts.snapshot();
        let mut dropouts = after;
        for ((_, delta), (_, before)) in dropouts.iter_mut().zip(active.dropouts_before) {
            *delta = delta.saturating_sub(before);
        }
        let stream_error = self
            .rebuild_stream(self.sample_rate, self.buffer_size_frames)
            .err();
        let progress = &active.progress;
        let result = match progress.phase() {
            RenderPhase::Done => {
                active.files.keep = true;
                Ok(RenderedAudio {
                    master: active.files.master.clone(),
                    temp_dir: active.files.dir.clone(),
                    sample_rate: progress.sample_rate,
                    channels: 2,
                    frames: progress.frames_done(),
                    range_frames: progress.range_frames,
                    latency_frames: progress.latency_frames(),
                    elapsed: progress.started.elapsed(),
                })
            }
            RenderPhase::Cancelled => Err(RenderError::Cancelled),
            RenderPhase::Failed => Err(RenderError::Failed(
                progress
                    .error
                    .lock_ignore_poison()
                    .clone()
                    .unwrap_or_default(),
            )),
            RenderPhase::Rendering | RenderPhase::RingingOut => Err(RenderError::Failed(
                "The render stopped unexpectedly.".to_string(),
            )),
        };
        Some(RenderEnd {
            result,
            dropouts,
            stream_error,
        })
    }

    /// Blocks until the running render ends, then `poll_render`'s result;
    /// `None` when none runs.
    #[allow(dead_code)] // the stems unit (E6) is its first reader
    pub fn wait_render(&mut self) -> Option<RenderEnd> {
        while self.is_rendering() {
            if let Some(end) = self.poll_render() {
                return Some(end);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    /// The playhead in beats as the GUI sees it: a Stop or seek still
    /// waiting for the callback counts as done.
    fn transport_beats(&self) -> f32 {
        match self.shared.pending_seek.load(Ordering::Relaxed) {
            NO_SEEK => self.raw_playhead_beats(),
            bits => f64::from_bits(bits) as f32,
        }
    }
}
