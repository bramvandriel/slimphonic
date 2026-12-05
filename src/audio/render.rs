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
    /// The stem taps of the running render, if it has stems. Installed and
    /// removed by the GUI while no stream runs; the callback only
    /// `try_lock`s it.
    taps: Mutex<Option<Arc<StemTaps>>>,
    /// The track id of a through-master stem pass (`NO_STEM` otherwise):
    /// Master's input is then that track's tap alone.
    through_master: AtomicU64,
    /// Tests: the pre-clip append with this index (the run's calls counted from 0) is
    /// dropped, as a failed `try_lock` drops one.
    #[cfg(test)]
    skip_pre_clip_append: AtomicU64,
    #[cfg(test)]
    pre_clip_appends: AtomicU64,
}

const NO_STEM: u64 = u64::MAX;

/// The id of the [`TapPoint::PreClip`] tap: no track has it.
pub(super) const PRE_CLIP_TAP: u64 = u64::MAX;

thread_local! {
    /// A plugin that could not deliver a block in time (a sandboxed one whose child stopped
    /// answering). A render runs every block on its own thread, the one its sink runs on, and
    /// the sink fails the render naming it.
    static STALLED_PLUGIN: std::cell::RefCell<Option<Arc<str>>> =
        const { std::cell::RefCell::new(None) };
}

/// A plugin rendering on this thread could not deliver its block in time: a render on it fails
/// with "`name` stopped answering". Outside a render (JACK freewheel) nothing reads it.
pub(crate) fn note_stalled_plugin(name: &Arc<str>) {
    STALLED_PLUGIN.set(Some(name.clone()));
}

impl RenderMode {
    pub(super) fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            stop_beats: AtomicU64::new(0),
            taps: Mutex::new(None),
            through_master: AtomicU64::new(NO_STEM),
            #[cfg(test)]
            skip_pre_clip_append: AtomicU64::new(u64::MAX),
            #[cfg(test)]
            pre_clip_appends: AtomicU64::new(0),
        }
    }

    /// Tests: drops the `index`th pre-clip append of the next render.
    #[cfg(test)]
    pub(super) fn skip_pre_clip_append_for_test(&self, index: u64) {
        self.pre_clip_appends.store(0, Ordering::Relaxed);
        self.skip_pre_clip_append.store(index, Ordering::Relaxed);
    }

    pub(super) fn through_master_stem(&self) -> Option<u64> {
        match self.through_master.load(Ordering::Relaxed) {
            NO_STEM => None,
            id => Some(id),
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

    pub(super) fn leave(&self) {
        self.active.store(false, Ordering::Release);
        self.through_master.store(NO_STEM, Ordering::Relaxed);
        *self.taps.lock_ignore_poison() = None;
    }

    /// Tests: render mode on (the stop beat far away) with post-fader taps
    /// for `ids`.
    #[cfg(test)]
    pub(super) fn enter_with_taps(&self, ids: &[u64], capacity: usize) {
        let taps = ids.iter().map(|&id| (id, TapPoint::PostFader));
        *self.taps.lock_ignore_poison() = Some(Arc::new(StemTaps::new(taps, capacity)));
        self.enter(1.0e9);
    }

    /// Tests: render mode on with taps at the given points.
    #[cfg(test)]
    pub(super) fn enter_with_tap_points(&self, taps: &[(u64, TapPoint)], capacity: usize) {
        *self.taps.lock_ignore_poison() =
            Some(Arc::new(StemTaps::new(taps.iter().copied(), capacity)));
        self.enter(1.0e9);
    }

    /// Tests: the render stops at `beats`.
    #[cfg(test)]
    pub(super) fn set_stop_beats_for_test(&self, beats: f64) {
        self.stop_beats.store(beats.to_bits(), Ordering::Relaxed);
    }

    /// Tests: a through-master stem pass for `track_id`.
    #[cfg(test)]
    pub(super) fn set_through_master_for_test(&self, track_id: u64) {
        self.through_master.store(track_id, Ordering::Relaxed);
    }

    /// Tests: taps installed with render mode off, as in playback.
    #[cfg(test)]
    pub(super) fn install_taps_for_test(&self, taps: &[(u64, TapPoint)], capacity: usize) {
        *self.taps.lock_ignore_poison() =
            Some(Arc::new(StemTaps::new(taps.iter().copied(), capacity)));
    }

    /// Tests: empties every tap, as the sink does after a callback.
    #[cfg(test)]
    pub(super) fn clear_taps_for_test(&self) {
        if let Some(taps) = self.taps.lock_ignore_poison().as_ref() {
            for tap in &taps.taps {
                tap.samples.lock_ignore_poison().clear();
            }
        }
    }

    /// Tests: what the `PreClip` tap holds.
    #[cfg(test)]
    pub(super) fn pre_clip_samples(&self) -> Vec<f32> {
        self.tap_samples_at(PRE_CLIP_TAP, TapPoint::PreClip)
    }

    /// Tests: what the tap of `track_id` holds.
    #[cfg(test)]
    pub(super) fn tap_samples(&self, track_id: u64) -> Vec<f32> {
        self.tap_samples_at(track_id, TapPoint::PostFader)
    }

    /// Tests: what the `point` tap of `track_id` holds.
    #[cfg(test)]
    pub(super) fn tap_samples_at(&self, track_id: u64, point: TapPoint) -> Vec<f32> {
        let taps = self.taps.lock_ignore_poison();
        let tap = taps.as_ref().and_then(|t| {
            t.taps
                .iter()
                .find(|t| t.track_id == track_id && t.point == point)
        });
        tap.map(|t| t.samples.lock_ignore_poison().clone())
            .unwrap_or_default()
    }

    /// Audio thread: whether a track render taps `track_id`'s dry or wet
    /// signal, which then renders even if the track is muted or silenced by
    /// another track's solo (a freeze must hold the track's real audio).
    pub(super) fn forces_unmuted(&self, track_id: u64) -> bool {
        let Ok(taps) = self.taps.try_lock_ignore_poison() else {
            return false;
        };
        taps.as_ref().is_some_and(|taps| {
            taps.taps
                .iter()
                .any(|t| t.track_id == track_id && t.point != TapPoint::PostFader)
        })
    }

    /// Audio thread: appends `block`, a track's post-fader, delay-compensated
    /// output of one chunk, to its stem tap (a track with no tap is ignored).
    /// Never allocates while the tap's capacity (one callback) holds.
    pub(super) fn record_stem(&self, track_id: u64, block: &[f32]) {
        let Ok(taps) = self.taps.try_lock_ignore_poison() else {
            return;
        };
        let Some(taps) = taps.as_ref() else {
            return;
        };
        if let Some(tap) = taps
            .taps
            .iter()
            .find(|t| t.track_id == track_id && t.point == TapPoint::PostFader)
        {
            if let Ok(mut samples) = tap.samples.try_lock_ignore_poison() {
                samples.extend_from_slice(block);
            }
        }
    }

    /// Audio thread: appends the master's mix at the meter point (after the chain and the pan,
    /// before the metronome and the hard clip) to the `PreClip` tap. Only a render that writes
    /// a master has that tap, and playback never calls this: nothing is copied or scanned
    /// outside one.
    pub(super) fn record_pre_clip(&self, block: &[f32]) {
        #[cfg(test)]
        if self.pre_clip_appends.fetch_add(1, Ordering::Relaxed)
            == self.skip_pre_clip_append.load(Ordering::Relaxed)
        {
            return;
        }
        self.record_tap(PRE_CLIP_TAP, TapPoint::PreClip, block, 0);
    }

    /// Audio thread: appends `block`, a track's signal at `point` (`Dry` or
    /// `Wet`) in one chunk, to the tap that asks for it, and notes how many
    /// frames late that signal is against song time (the sink trims that
    /// off). A track with no such tap is ignored. Never allocates while the
    /// tap's capacity holds.
    pub(super) fn record_tap(&self, track_id: u64, point: TapPoint, block: &[f32], lateness: u32) {
        let Ok(taps) = self.taps.try_lock_ignore_poison() else {
            return;
        };
        let Some(taps) = taps.as_ref() else {
            return;
        };
        if let Some(tap) = taps
            .taps
            .iter()
            .find(|t| t.track_id == track_id && t.point == point)
        {
            if let Ok(mut samples) = tap.samples.try_lock_ignore_poison() {
                samples.extend_from_slice(block);
                tap.lateness.store(lateness, Ordering::Relaxed);
            }
        }
    }
}

/// Where in a track's strip a stem is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapPoint {
    /// After the fader and the compensation delay, before the track's
    /// routes: Export's stems.
    PostFader,
    /// After the instrument, live input and input stage (gain, pan),
    /// before the routed-in audio joins.
    Dry,
    /// After the routed-in audio and the insert chain, before the
    /// compensation delay and the fader.
    Wet,
    /// The master's mix at the meter point, before the hard clip: where overs are counted.
    /// One per main pass that writes a master, under no track's id.
    PreClip,
}

/// One stem's tap: the samples its track produced in the callback that just
/// ran, interleaved. The render sink drains it after every callback.
struct StemTap {
    track_id: u64,
    point: TapPoint,
    samples: Mutex<Vec<f32>>,
    /// How late the tapped signal is against song time, as the latest
    /// recorded block saw it (a `Dry` or `Wet` tap; unused post-fader).
    lateness: AtomicU32,
}

/// The stems' taps, preallocated before the render starts (one stereo
/// buffer per stem track) so the audio thread never allocates for them.
pub(super) struct StemTaps {
    taps: Vec<StemTap>,
}

impl StemTaps {
    fn new(taps: impl Iterator<Item = (u64, TapPoint)>, capacity: usize) -> Self {
        Self {
            taps: taps
                .map(|(track_id, point)| StemTap {
                    track_id,
                    point,
                    samples: Mutex::new(Vec::with_capacity(capacity)),
                    lateness: AtomicU32::new(0),
                })
                .collect(),
        }
    }
}

/// A track to render as its own file: by default its post-fader output
/// (after its own insert chain, before its routes), or the `Dry` / `Wet`
/// tap of a track render.
#[derive(Clone, Debug)]
pub struct StemTrack {
    pub track_id: u64,
    pub tap: TapPoint,
    /// The track's place in the track list, counted from 1 (the number in
    /// its file name).
    pub number: usize,
    pub name: String,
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
    /// Whether the master mix is written.
    pub master: bool,
    /// The tracks written as stems, each beside the master from the same
    /// pass.
    pub stems: Vec<StemTrack>,
    /// Render each stem alone through Master (its fader, balance, effects
    /// and clip), one more pass per stem, instead of tapping it before
    /// Master from the master's own pass.
    pub stems_through_master: bool,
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

/// The temporary file name of the stem at `index` in `RenderJob::stems`.
fn stem_file_name(index: usize) -> String {
    format!("stem-{index}.wav")
}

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
}

/// A running render's progress, for the GUI; the cancel switch.
pub struct RenderProgress {
    phase: AtomicU8,
    /// Frames written to every file so far (the least of them).
    frames_done: AtomicU64,
    /// Frames the finished passes wrote (for the speed reading).
    frames_before: AtomicU64,
    /// The running pass, counted from 1, of `passes`.
    pass: AtomicU32,
    passes: u32,
    range_frames: u64,
    sample_rate: u32,
    latency_frames: AtomicU32,
    paced_by: Option<String>,
    started: Instant,
    cancel: AtomicBool,
    error: Mutex<Option<String>>,
    /// The main pass's overs, stored when it completes.
    overs: Mutex<Overs>,
}

impl RenderProgress {
    fn new(range_frames: u64, passes: u32, sample_rate: u32, paced_by: Option<String>) -> Self {
        Self {
            phase: AtomicU8::new(RenderPhase::Rendering as u8),
            frames_done: AtomicU64::new(0),
            frames_before: AtomicU64::new(0),
            pass: AtomicU32::new(1),
            passes,
            range_frames,
            sample_rate,
            latency_frames: AtomicU32::new(0),
            paced_by,
            started: Instant::now(),
            cancel: AtomicBool::new(false),
            error: Mutex::new(None),
            overs: Mutex::new(Overs::default()),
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

    /// How far through the range, 0..=1 (1 while ringing out).
    pub fn fraction(&self) -> f32 {
        (self.frames_done() as f64 / self.range_frames.max(1) as f64).min(1.0) as f32
    }

    /// Audio rendered per second of wall time ("14x realtime").
    pub fn speed(&self) -> f64 {
        let frames = self.frames_before.load(Ordering::Relaxed) + self.frames_done();
        let audio = frames as f64 / self.sample_rate.max(1) as f64;
        audio / self.started.elapsed().as_secs_f64().max(1e-6)
    }

    /// The running pass, counted from 1: a render has one pass, plus one per
    /// stem when the stems go through Master.
    pub fn pass(&self) -> u32 {
        self.pass.load(Ordering::Relaxed)
    }

    pub fn passes(&self) -> u32 {
        self.passes
    }

    /// Moves on to the next pass: the finished one's frames join the speed
    /// reading and the progress starts over.
    fn next_pass(&self) {
        self.frames_before
            .fetch_add(self.frames_done(), Ordering::Relaxed);
        self.frames_done.store(0, Ordering::Relaxed);
        self.pass.fetch_add(1, Ordering::Relaxed);
        self.set_phase(RenderPhase::Rendering);
    }

    /// The latency trimmed off the master's start (off the stems' alone when
    /// there is no master), once the first playing block told it.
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

/// The master's samples above full scale at the meter point, before the hard clip (the file's
/// limit: `|x| > 1.0`). A frame counts once however many channels exceed. Positions are file
/// frames: 0 is the first frame of the range, so the timeline position is the range start plus
/// the frame. Only a main pass that writes a master counts: stems, through-master passes,
/// freezes and bakes report none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Overs {
    pub frames: u64,
    pub first_frame: Option<u64>,
    pub worst_frame: Option<u64>,
    /// The largest magnitude seen, linear (0 with no overs).
    pub worst_peak: f32,
}

/// One stem's temporary file.
#[derive(Debug)]
pub struct RenderedStem {
    /// The track's place in the track list, counted from 1.
    pub number: usize,
    pub name: String,
    pub path: PathBuf,
    /// The file's length: the pass's range plus its tail.
    pub frames: u64,
}

/// A finished render's temporary files. Nothing removes them on their own:
/// the export's output stage converts them and then calls `remove_files`.
/// The files of one pass share a length; through-master stems each have
/// their own (`RenderedStem::frames`).
#[derive(Debug)]
pub struct RenderedAudio {
    /// `None` when the job asked for stems alone.
    pub master: Option<PathBuf>,
    pub stems: Vec<RenderedStem>,
    pub temp_dir: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    /// The master's length, the range plus the tail (the longest stem's
    /// when there is no master).
    pub frames: u64,
    pub range_frames: u64,
    /// Latency trimmed off the master's start (the stems': see
    /// [`RenderProgress::latency_frames`]).
    pub latency_frames: u32,
    pub elapsed: Duration,
    /// The master's overs before the hard clip.
    pub overs: Overs,
}

impl RenderedAudio {
    pub fn tail_frames(&self) -> u64 {
        self.frames - self.range_frames
    }

    /// Removes the files, and the temporary folder if that leaves it empty.
    pub fn remove_files(&self) {
        remove_temp_files(
            self.master.iter().chain(self.stems.iter().map(|s| &s.path)),
            &self.temp_dir,
        );
    }
}

fn remove_temp_files<'a>(files: impl Iterator<Item = &'a PathBuf>, dir: &Path) {
    for file in files {
        let _ = std::fs::remove_file(file);
    }
    let _ = std::fs::remove_dir(dir);
}

#[derive(Debug, PartialEq, Eq)]
pub enum RenderError {
    Cancelled,
    Failed(String),
}

/// A render that ended whose device stream is still closed (`AudioEngine::end_render`).
pub struct EndedRender {
    active: ActiveRender,
    dropouts: DropoutSnapshot,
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
            .filter(|(counter, _)| counter.gap_when_offline)
            .map(|(_, n)| n)
            .sum()
    }

    /// Blocks in which a plugin wrote invalid audio and was silenced (`AudioGuard`): the file
    /// is finite, a plugin's sound is missing from it, and rendering again does not help.
    pub fn bad_audio_blocks(&self) -> u64 {
        self.dropouts
            .iter()
            .filter(|(counter, _)| counter.name == super::dropouts::PLUGIN_BAD_AUDIO)
            .map(|(_, n)| n)
            .sum()
    }
}

/// The temporary files and folder of a render not handed over yet: removed
/// when dropped (a cancel, a failure, the engine closing mid-render).
struct TempFiles {
    master: Option<PathBuf>,
    stems: Vec<RenderedStem>,
    dir: PathBuf,
    keep: bool,
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        if !self.keep {
            remove_temp_files(
                self.master.iter().chain(self.stems.iter().map(|s| &s.path)),
                &self.dir,
            );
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
    job: RenderJob,
    /// The passes in order, and the index of the next to start.
    passes: Vec<Pass>,
    next_pass: usize,
    block_frames: u32,
    /// Whether the finished passes wrote a master or tapped stems.
    main_frames: u64,
}

/// What one pass of a render writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    /// The normal pass: the master, and the stems tapped before Master
    /// unless they go through it.
    Main,
    /// One stem (the index into `RenderJob::stems`) through Master alone.
    ThroughMaster(usize),
}

fn passes_of(job: &RenderJob) -> Vec<Pass> {
    let mut passes = Vec::new();
    if job.master || (!job.stems_through_master && !job.stems.is_empty()) {
        passes.push(Pass::Main);
    }
    if job.stems_through_master {
        passes.extend((0..job.stems.len()).map(Pass::ThroughMaster));
    }
    passes
}

/// One file the sink writes: the master, or a stem read from its tap.
struct SinkOutput {
    /// The index into `RenderJob::stems`; `None` for the master.
    stem: Option<usize>,
    file: Option<wav_writer::WavFile>,
    /// Frames of the render's start dropped: set by the first playing block.
    trim: u64,
    /// Frames written to the file.
    written: u64,
    /// One past the last written frame above the quiet threshold.
    last_loud: u64,
}

/// The count of overs in the `PreClip` tap, with its own trim: the signal is late by the path and
/// the master chain, not by the hard clip's delay the master file also drops.
struct OverScan {
    /// The tap's index in `StemTaps`.
    tap: usize,
    trim: u64,
    /// Frames of the file scanned.
    written: u64,
    overs: Overs,
}

impl OverScan {
    /// Counts `block`'s frames from `skip` on, `take` of them, as file frames from `written`.
    fn scan(&mut self, block: &[f32], channels: usize, skip: usize, take: usize) {
        let frames = block.chunks_exact(channels).skip(skip).take(take);
        for (i, frame) in frames.enumerate() {
            let peak = frame.iter().fold(0.0f32, |p, s| p.max(s.abs()));
            if peak > 1.0 {
                let at = self.written + i as u64;
                self.overs.frames += 1;
                self.overs.first_frame.get_or_insert(at);
                if peak > self.overs.worst_peak {
                    self.overs.worst_peak = peak;
                    self.overs.worst_frame = Some(at);
                }
            }
        }
        self.written += take as u64;
    }
}

/// Moves a tap's samples into `block`, padded with silence or cut to `len` (a track that was
/// not rendered, or an append that was skipped, leaves the tap short), and empties the tap.
fn drain_to_block(tap: &mut Vec<f32>, len: usize, block: &mut Vec<f32>) {
    block.clear();
    block.extend_from_slice(tap);
    block.resize(len, 0.0);
    tap.clear();
}

/// Runs on the render thread after each block: see the module doc.
struct RenderSink {
    shared: Arc<EngineShared>,
    progress: Arc<RenderProgress>,
    taps: Arc<StemTaps>,
    outputs: Vec<SinkOutput>,
    /// Counts the master's overs; `None` without a `PreClip` tap.
    overs: Option<OverScan>,
    bytes: Vec<u8>,
    /// A stem's block, padded or cut to the callback's length.
    stem_block: Vec<f32>,
    /// The stopped first block ran.
    settled: bool,
    /// The trims are set (by the first playing block).
    trimmed: bool,
    /// Frames rendered since the transport started.
    rendered: u64,
    range_frames: u64,
    tail: TailMode,
    cap_frames: u64,
    quiet_frames: u64,
    threshold: f32,
}

impl RenderSink {
    /// The files' common final length if the render is complete: the range
    /// plus the tail, which ends once the master and every stem have stayed
    /// quiet.
    fn final_length(&self) -> Option<u64> {
        let least = self.outputs.iter().map(|o| o.written).min().unwrap_or(0);
        if least < self.range_frames {
            return None;
        }
        let length = match self.tail {
            TailMode::Cut => self.range_frames,
            TailMode::RingOut => {
                let capped = self.range_frames + self.cap_frames;
                if least >= capped {
                    capped
                } else if self
                    .outputs
                    .iter()
                    .all(|o| o.written - o.last_loud >= self.quiet_frames)
                {
                    let loud = self.outputs.iter().map(|o| o.last_loud).max().unwrap_or(0);
                    loud.max(self.range_frames)
                } else {
                    return None;
                }
            }
        };
        (least >= length).then_some(length)
    }

    /// The trims, from the latencies the first playing block measured: the
    /// master's output is late by the path into Master, the master chain and
    /// the master clip's delay, a post-fader stem's (taken after its
    /// track's compensation) by the path alone, a dry or wet tap's by its
    /// own lateness.
    fn set_trims(&mut self) {
        let path = self.shared.master_path_latency.load(Ordering::Relaxed);
        let chain = path.saturating_add(self.shared.master_effects.total_latency_samples());
        let master = chain.saturating_add(crate::oversampling::latency_frames(
            RENDER_CLIP_OVERSAMPLING,
        ));
        for output in &mut self.outputs {
            output.trim = match output.stem {
                None => master,
                Some(i) => match self.taps.taps[i].point {
                    TapPoint::PostFader => path,
                    // Never a stem's point; its signal is as late as the chain's output.
                    TapPoint::PreClip => chain,
                    TapPoint::Dry | TapPoint::Wet => {
                        self.taps.taps[i].lateness.load(Ordering::Relaxed)
                    }
                },
            } as u64;
        }
        if let Some(scan) = &mut self.overs {
            scan.trim = chain as u64;
        }
        let shown = if self.outputs.iter().any(|o| o.stem.is_none()) {
            master
        } else {
            path
        };
        self.progress.latency_frames.store(shown, Ordering::Relaxed);
    }

    fn write(&mut self, master: &[f32], channels: usize) -> std::io::Result<OfflineFlow> {
        let frames = master.len() / channels.max(1);
        if !self.trimmed {
            self.trimmed = true;
            self.set_trims();
        }
        let limit = match self.tail {
            TailMode::Cut => self.range_frames,
            TailMode::RingOut => self.range_frames + self.cap_frames,
        };
        for output in &mut self.outputs {
            let samples = match output.stem {
                None => master,
                Some(i) => {
                    // The tap holds what the callback's chunks appended; a
                    // track that was not rendered leaves it short.
                    let mut tap = self.taps.taps[i].samples.lock_ignore_poison();
                    drain_to_block(&mut tap, master.len(), &mut self.stem_block);
                    &self.stem_block
                }
            };
            let skip = (output.trim.saturating_sub(self.rendered) as usize).min(frames);
            let take = ((frames - skip) as u64).min(limit - output.written) as usize;
            let samples = &samples[skip * channels..(skip + take) * channels];
            for (i, frame) in samples.chunks_exact(channels).enumerate() {
                if frame.iter().any(|s| s.abs() > self.threshold) {
                    output.last_loud = output.written + i as u64 + 1;
                }
            }
            if let Some(file) = output.file.as_mut() {
                file.append_samples(samples, &mut self.bytes)?;
            }
            output.written += take as u64;
        }
        if let Some(scan) = &mut self.overs {
            let mut tap = self.taps.taps[scan.tap].samples.lock_ignore_poison();
            // Padded or cut to the master block like a stem, so one skipped append cannot
            // shift every later position.
            drain_to_block(&mut tap, master.len(), &mut self.stem_block);
            drop(tap);
            let skip = (scan.trim.saturating_sub(self.rendered) as usize).min(frames);
            let take = ((frames - skip) as u64).min(limit - scan.written) as usize;
            scan.scan(&self.stem_block, channels, skip, take);
        }
        self.rendered += frames as u64;
        let least = self.outputs.iter().map(|o| o.written).min().unwrap_or(0);
        self.progress.frames_done.store(least, Ordering::Relaxed);
        let Some(length) = self.final_length() else {
            if least >= self.range_frames {
                self.progress.set_phase(RenderPhase::RingingOut);
            }
            return Ok(OfflineFlow::Continue);
        };
        for output in &mut self.outputs {
            if let Some(mut file) = output.file.take() {
                file.truncate_frames(length)?;
                file.flush_header()?;
            }
        }
        if let Some(scan) = &self.overs {
            *self.progress.overs.lock_ignore_poison() = scan.overs;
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
        if let Some(name) = STALLED_PLUGIN.take() {
            self.progress.fail(format!("{name} stopped answering."));
            return OfflineFlow::Stop;
        }
        if !self.settled {
            // The stopped block applied the reset and the panic; play from
            // the next one on (this thread is the only one running blocks).
            self.settled = true;
            for tap in &self.taps.taps {
                tap.samples.lock_ignore_poison().clear();
            }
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
        if self.shared.audio_take.load(Ordering::Relaxed)
            || self.shared.midi_take.load(Ordering::Relaxed)
        {
            return Err("Stop recording before exporting.".to_string());
        }
        let rate = self.sample_rate;
        // The published copy: the map the first block of the render will run on.
        let map = self.shared.tempo_map.with_published(|m| m.clone());
        let song = crate::tempo_map::SongClock::new(&map, rate as f64);
        let to_sample = |beats: f64| song.frame_at_beat(beats).max(0) as u64;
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
        if !job.master && job.stems.is_empty() {
            return Err("Nothing to render: no master and no stems.".to_string());
        }
        std::fs::create_dir_all(&job.temp_dir)
            .map_err(|e| format!("Could not create {}: {e}", job.temp_dir.display()))?;
        let mut files = TempFiles {
            master: job.master.then(|| job.temp_dir.join(MASTER_FILE_NAME)),
            stems: Vec::new(),
            dir: job.temp_dir.clone(),
            keep: false,
        };
        for (i, stem) in job.stems.iter().enumerate() {
            // Registered before it is created, so a failure removes it too.
            files.stems.push(RenderedStem {
                number: stem.number,
                name: stem.name.clone(),
                path: job.temp_dir.join(stem_file_name(i)),
                frames: 0,
            });
        }
        let passes = passes_of(&job);
        let outputs = Self::open_outputs(&job, passes[0], &files, rate)?;
        let block_frames = self
            .observed_buffer_frames()
            .or(self.buffer_size_frames)
            .unwrap_or(crate::audio_backend::offline::DEFAULT_BLOCK_FRAMES);

        let return_beats = self.transport_beats();
        let dropouts_before = self.shared.dropouts.snapshot();
        // The master clip is the engine's one quality setting. It delays the
        // master by `latency_frames` of this factor, clipping or not, and
        // `set_trims` takes that off the master file (not the tapped stems).
        let clip_factor_before = self
            .shared
            .oversampling_factor
            .swap(RENDER_CLIP_OVERSAMPLING, Ordering::Relaxed);
        let progress = Arc::new(RenderProgress::new(
            range_frames,
            passes.len() as u32,
            rate,
            job.paced_by.clone(),
        ));
        let started = self.launch_pass(&job, passes[0], outputs, &progress, block_frames);
        let finished = match started {
            Ok(finished) => finished,
            Err(e) => {
                drop(files);
                self.shared.render.leave();
                self.shared
                    .oversampling_factor
                    .store(clip_factor_before, Ordering::Relaxed);
                self.shared.stop_transport_at(return_beats as f64);
                let _ = self.rebuild_stream(rate, self.buffer_size_frames);
                return Err(e);
            }
        };
        self.active_render = Some(ActiveRender {
            progress: progress.clone(),
            finished,
            dropouts_before,
            clip_factor_before,
            return_beats,
            files,
            job,
            passes,
            next_pass: 1,
            block_frames,
            main_frames: 0,
        });
        Ok(progress)
    }

    /// The files `pass` writes, created.
    fn open_outputs(
        job: &RenderJob,
        pass: Pass,
        files: &TempFiles,
        rate: u32,
    ) -> Result<Vec<SinkOutput>, String> {
        let create = |path: &Path| {
            wav_writer::WavFile::create(path, 2, rate)
                .map_err(|e| format!("Could not create {}: {e}", path.display()))
        };
        let new_output = |stem, file| SinkOutput {
            stem,
            file: Some(file),
            trim: 0,
            written: 0,
            last_loud: 0,
        };
        let mut outputs = Vec::new();
        match pass {
            Pass::Main => {
                if let Some(path) = &files.master {
                    outputs.push(new_output(None, create(path)?));
                }
                if !job.stems_through_master {
                    for (i, stem) in files.stems.iter().enumerate() {
                        outputs.push(new_output(Some(i), create(&stem.path)?));
                    }
                }
            }
            Pass::ThroughMaster(i) => {
                outputs.push(new_output(None, create(&files.stems[i].path)?));
            }
        }
        Ok(outputs)
    }

    /// Starts the render thread for one pass: a fresh Play from the range
    /// start after a Stop, every plugin reset, the device stream (or the
    /// finished pass's) closed. Returns the thread's finished flag.
    fn launch_pass(
        &mut self,
        job: &RenderJob,
        pass: Pass,
        outputs: Vec<SinkOutput>,
        progress: &Arc<RenderProgress>,
        block_frames: u32,
    ) -> Result<Arc<AtomicBool>, String> {
        let rate = self.sample_rate;
        // A callback is rendered in chunks of `MAX_BLOCK_FRAMES`, each
        // appending to the taps, so a tap holds up to one whole callback.
        let tap_capacity = 2 * block_frames.max(crate::effects::MAX_BLOCK_FRAMES as u32) as usize;
        let tapped = matches!(pass, Pass::Main) && !job.stems_through_master;
        // Overs are counted in the main pass of a job with a master, after the stems' taps so
        // their indices stay the stems'.
        let counts_overs = matches!(pass, Pass::Main) && job.master;
        let pre_clip = counts_overs.then_some((PRE_CLIP_TAP, TapPoint::PreClip));
        let stem_taps = job
            .stems
            .iter()
            .filter(|_| tapped)
            .map(|s| (s.track_id, s.tap));
        let taps = Arc::new(StemTaps::new(stem_taps.chain(pre_clip), tap_capacity));
        let overs = counts_overs.then(|| OverScan {
            tap: taps.taps.len() - 1,
            trim: 0,
            written: 0,
            overs: Overs::default(),
        });
        let range_frames = progress.range_frames;
        self.stream = None;
        *self.shared.render.taps.lock_ignore_poison() = Some(taps.clone());
        self.shared.render.enter(job.end_beats);
        self.shared.render.through_master.store(
            match pass {
                Pass::ThroughMaster(i) => job.stems[i].track_id,
                Pass::Main => NO_STEM,
            },
            Ordering::Relaxed,
        );
        self.shared.preview.replace_source(None);
        self.shared.stop_transport_at(job.start_beats);
        self.shared.panic_generation.fetch_add(1, Ordering::Release);
        // Audio-thread state, safe to touch with no stream running: the
        // compensation delays' contents from playback would leak in.
        for track in self.shared.published_tracks() {
            track.clear_compensation_delays();
        }
        self.shared.master_effects.clear_latency_lines();
        let sink = RenderSink {
            shared: self.shared.clone(),
            progress: progress.clone(),
            taps,
            outputs,
            overs,
            bytes: Vec::new(),
            stem_block: Vec::with_capacity(tap_capacity),
            settled: false,
            trimmed: false,
            rendered: 0,
            range_frames,
            tail: job.tail,
            cap_frames: (TAIL_CAP_SECONDS * rate as f64) as u64,
            quiet_frames: (TAIL_QUIET_SECONDS * rate as f64) as u64,
            threshold: decibel::db_to_gain(TAIL_QUIET_DBFS),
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
        stream.start()?;
        self.stream = Some(Box::new(stream));
        Ok(finished)
    }

    /// A finished pass was not the last: records its length and starts the
    /// next. `false` when the render is over (the last pass, a cancel or a
    /// failure).
    fn advance_pass(&mut self, active: &mut ActiveRender) -> bool {
        let progress = active.progress.clone();
        if progress.phase() != RenderPhase::Done {
            return false;
        }
        let length = progress.frames_done();
        let Some(&done) = active.passes.get(active.next_pass - 1) else {
            return false;
        };
        match done {
            Pass::Main => {
                active.main_frames = length;
                if !active.job.stems_through_master {
                    for stem in &mut active.files.stems {
                        stem.frames = length;
                    }
                }
            }
            Pass::ThroughMaster(i) => active.files.stems[i].frames = length,
        }
        let Some(&next) = active.passes.get(active.next_pass) else {
            return false;
        };
        if progress.cancel.load(Ordering::Acquire) {
            progress.set_phase(RenderPhase::Cancelled);
            return false;
        }
        let started = Self::open_outputs(&active.job, next, &active.files, self.sample_rate)
            .and_then(|outputs| {
                progress.next_pass();
                self.launch_pass(&active.job, next, outputs, &progress, active.block_frames)
            });
        match started {
            Ok(finished) => {
                active.finished = finished;
                active.next_pass += 1;
                true
            }
            Err(e) => {
                progress.fail(e);
                false
            }
        }
    }

    /// Whether a render runs (until `end_render` reported its end).
    pub fn is_rendering(&self) -> bool {
        self.active_render.is_some()
    }

    /// Tests: both halves at once, `end_render` then `reopen_after_render`. The app calls them
    /// itself, with the plugins switched back to real time in between.
    #[cfg(test)]
    pub fn poll_render(&mut self) -> Option<RenderEnd> {
        let ended = self.end_render()?;
        Some(self.reopen_after_render(ended))
    }

    /// GUI, once a frame while rendering: `None` while the render runs (or none does); once it
    /// ended, joins its thread and hands the transport back (playhead where it was before the
    /// render, every plugin reset as by Stop), with the device stream still closed, so the
    /// caller can put every plugin back in real-time mode before a live callback can run one.
    pub fn end_render(&mut self) -> Option<EndedRender> {
        if !self
            .active_render
            .as_ref()?
            .finished
            .load(Ordering::Acquire)
        {
            return None;
        }
        let mut active = self.active_render.take()?;
        if self.advance_pass(&mut active) {
            self.active_render = Some(active);
            return None;
        }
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
        Some(EndedRender { active, dropouts })
    }

    /// Reopens the device stream and says how the render went. A cancelled or failed render's file
    /// is removed.
    pub fn reopen_after_render(&mut self, ended: EndedRender) -> RenderEnd {
        let EndedRender {
            mut active,
            dropouts,
        } = ended;
        let stream_error = self
            .rebuild_stream(self.sample_rate, self.buffer_size_frames)
            .err();
        let progress = &active.progress;
        let result = match progress.phase() {
            RenderPhase::Done => {
                active.files.keep = true;
                let stems = std::mem::take(&mut active.files.stems);
                let frames = if active.job.master {
                    active.main_frames
                } else {
                    stems.iter().map(|s| s.frames).max().unwrap_or(0)
                };
                Ok(RenderedAudio {
                    master: active.files.master.clone(),
                    stems,
                    temp_dir: active.files.dir.clone(),
                    sample_rate: progress.sample_rate,
                    channels: 2,
                    frames,
                    range_frames: progress.range_frames,
                    latency_frames: progress.latency_frames(),
                    elapsed: progress.started.elapsed(),
                    overs: *progress.overs.lock_ignore_poison(),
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
        RenderEnd {
            result,
            dropouts,
            stream_error,
        }
    }

    /// Blocks until the running render ends, then `poll_render`'s result;
    /// `None` when none runs.
    #[cfg(test)]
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
