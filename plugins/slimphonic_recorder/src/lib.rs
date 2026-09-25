//! The bundled Recorder, a CLAP effect that passes audio through
//! unchanged and captures it to a WAV while armed and playing.
//!
//! Synchronization: arming is a param; a take starts on the first block
//! where `armed && transport.is_playing` (the transport event the host
//! sends via `Effect::set_transport`), recomputed fresh every block.
//! Transport state only changes at a block boundary, so this is
//! sample-accurate with no edge-triggered state machine. Armed is sticky
//! across play/stop cycles, each its own take.
//!
//! Capture: the audio thread never touches the filesystem or blocks.
//! Captured samples go into a `Mutex` ring via `try_lock` (a miss is
//! counted as an overrun); a dedicated writer thread drains it into a
//! hand-rolled 32-bit-float WAV, re-writing the header periodically so a
//! crash mid-take still leaves a playable file. No WAV crate.
//!
//! Main-thread callbacks (`params.*`, the recorder status/control
//! extensions) touch only the param atomics and `CaptureShared`; the
//! per-block state is the audio thread's alone (see `PluginInstance`).

use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;

// Parameters

const PARAM_ARM: u32 = 0;
const PARAM_INPUT_MODE: u32 = 1;
/// Punch-in/out: gates `should_record` by song position on top of
/// armed+playing. Each pair is independent.
const PARAM_PUNCH_IN_ENABLED: u32 = 2;
const PARAM_PUNCH_IN_BEAT: u32 = 3;
const PARAM_PUNCH_OUT_ENABLED: u32 = 4;
const PARAM_PUNCH_OUT_BEAT: u32 = 5;
const PARAM_IDS: [u32; 6] = [
    PARAM_ARM,
    PARAM_INPUT_MODE,
    PARAM_PUNCH_IN_ENABLED,
    PARAM_PUNCH_IN_BEAT,
    PARAM_PUNCH_OUT_ENABLED,
    PARAM_PUNCH_OUT_BEAT,
];
/// A finite upper bound for a punch point (~8 hours at 120 BPM).
const PUNCH_BEAT_MAX: f64 = 100_000.0;

/// What gets written to disk; the output is always the untouched stereo
/// input. `Stereo` writes 2 channels, everything else mono.
#[derive(Clone, Copy, PartialEq)]
enum InputMode {
    Stereo,
    MonoSum,
    MonoLeft,
    MonoRight,
}

impl InputMode {
    fn from_param_value(v: f32) -> Self {
        match v.round() as i64 {
            1 => InputMode::MonoSum,
            2 => InputMode::MonoLeft,
            3 => InputMode::MonoRight,
            _ => InputMode::Stereo,
        }
    }
    fn label(self) -> &'static str {
        match self {
            InputMode::Stereo => "Stereo",
            InputMode::MonoSum => "Mono (Sum)",
            InputMode::MonoLeft => "Mono (Left)",
            InputMode::MonoRight => "Mono (Right)",
        }
    }
    fn channels(self) -> u16 {
        if self == InputMode::Stereo {
            2
        } else {
            1
        }
    }
}

// Hand-rolled 32-bit-float WAV writer with periodic header re-flush

struct WavFile {
    file: File,
    channels: u16,
    sample_rate: u32,
    frames_written: u64,
}

const WAV_HEADER_LEN: u64 = 44;
const WAV_BITS_PER_SAMPLE: u16 = 32;
const WAV_FORMAT_IEEE_FLOAT: u16 = 3;

impl WavFile {
    fn create(path: &std::path::Path, channels: u16, sample_rate: u32) -> std::io::Result<Self> {
        let mut file = File::create(path)?;
        Self::write_header(&mut file, channels, sample_rate, 0)?;
        Ok(Self {
            file,
            channels,
            sample_rate,
            frames_written: 0,
        })
    }

    /// Writes the 44-byte header from the start; `frames` sets the two
    /// size fields. Leaves the cursor after the header; a mid-recording
    /// caller restores it.
    fn write_header(
        file: &mut File,
        channels: u16,
        sample_rate: u32,
        frames: u64,
    ) -> std::io::Result<()> {
        let block_align: u16 = channels * (WAV_BITS_PER_SAMPLE / 8);
        let byte_rate: u32 = sample_rate * block_align as u32;
        let data_size = frames.saturating_mul(block_align as u64);
        // A `u32` size can't express a take past ~4GB; clamp rather than
        // wrap.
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

    /// Appends interleaved samples; `scratch` is caller-owned so repeated
    /// calls don't allocate.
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

    /// Re-writes the header's size fields and restores the cursor: a crash
    /// right after leaves a valid file up to this point.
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

// Capture pipeline: audio-thread-safe handoff to a writer thread

/// Everything the audio thread and the writer thread share, in an `Arc`.
/// Take start/stop are two monotonic counters, not a single target flag:
/// a start and a stop both landing before the writer's next poll would
/// leave a target flag showing only the final state and the take in
/// between never written. The writer replays every transition in order.
/// Not a mutex-guarded command queue either: the audio thread would have
/// to `try_lock` it, and losing a start/stop to contention is the same
/// bug. Atomic increments can't fail to register.
struct CaptureShared {
    /// Interleaved samples awaiting write, in the current take's channel
    /// count; bounded by `RING_CAPACITY_FRAMES`.
    ring: Mutex<VecDeque<f32>>,
    output_dir: Mutex<PathBuf>,
    running: AtomicBool,
    /// Incremented on every false -> true `should_record` transition.
    start_count: AtomicU64,
    /// Incremented on every true -> false transition. Transitions strictly
    /// alternate, so pending starts and stops can be applied in two passes.
    stop_count: AtomicU64,
    /// "Captured so far this take", counted as pushed into the ring, reset
    /// at the start of each take.
    frames_captured: AtomicU64,
    overrun_count: AtomicU32,
    peak_level: AtomicF32,
    last_take_path: Mutex<Option<PathBuf>>,
    /// Channel count/sample rate for the take about to start, set just
    /// before bumping `start_count`. One slot: two starts inside one poll
    /// interval would let the second win for both, an accepted gap.
    take_channels: AtomicU32,
    take_sample_rate: AtomicU32,
    /// Mirrors `was_recording` for other threads (the `[main-thread]`
    /// status/capture calls).
    is_recording: AtomicBool,
    /// Set in `plugin_activate`; `capture_now` can run before any normal
    /// take has set `take_sample_rate`.
    sample_rate: AtomicU32,
    /// A rolling buffer of the last `PRE_ROLL_SECONDS` of stereo audio,
    /// independent of arm state, for "Capture". Best-effort: a missed
    /// block only shortens a capture slightly.
    pre_roll: Mutex<VecDeque<f32>>,
    /// The same monotonic-counter scheme as `start_count`, bumped by
    /// `capture_now` on the main thread.
    capture_count: AtomicU64,
}

/// Several seconds of stereo headroom, so capture stays lossless even
/// against a multi-second disk stall.
const RING_CAPACITY_FRAMES: usize = 192_000 * 10; // ~10s of stereo @ 192kHz-equivalent sample count
/// How far back "Capture" reaches; always stereo.
const PRE_ROLL_SECONDS: u32 = 20;
const PRE_ROLL_CAPACITY_SAMPLES: usize = 192_000 * PRE_ROLL_SECONDS as usize * 2;
/// Short enough that the writer polls well within one block; a late
/// poll can't lose a transition, only delay noticing it.
const WRITER_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
const HEADER_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Swaps the ring out for an empty one under the lock (an `O(1)` swap),
/// converting to a `Vec` after releasing it, so the audio thread's
/// `try_lock` contends for nanoseconds; a lock held for the whole copy
/// used to cost a dropped block right when there was most to lose.
fn take_ring(shared: &CaptureShared) -> Vec<f32> {
    let taken: VecDeque<f32> = {
        let mut ring = shared.ring.lock().unwrap();
        std::mem::take(&mut *ring)
    };
    taken.into()
}

/// The same swap-then-convert shape for the pre-roll: a snapshot, and
/// the pre-roll keeps rolling.
fn take_pre_roll(shared: &CaptureShared) -> Vec<f32> {
    let taken: VecDeque<f32> = {
        let mut ring = shared.pre_roll.lock().unwrap();
        std::mem::take(&mut *ring)
    };
    taken.into()
}

fn writer_thread_body(shared: Arc<CaptureShared>) {
    let mut current_file: Option<WavFile> = None;
    let mut current_path: Option<PathBuf> = None;
    let mut scratch = Vec::new();
    let mut since_last_flush = std::time::Instant::now();
    let mut applied_starts: u64 = 0;
    let mut applied_stops: u64 = 0;
    let mut applied_captures: u64 = 0;

    while shared.running.load(Ordering::Relaxed) {
        // Replays every start/stop in strict alternating order, so a start
        // immediately followed by a stop still produces a complete take.
        loop {
            if applied_starts == applied_stops
                && applied_starts < shared.start_count.load(Ordering::Acquire)
            {
                let dir = shared.output_dir.lock().unwrap().clone();
                let _ = std::fs::create_dir_all(&dir);
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                let path = dir.join(format!(
                    "Recording {}.{:03}.wav",
                    now.as_secs(),
                    now.subsec_millis()
                ));
                let channels = shared.take_channels.load(Ordering::Relaxed) as u16;
                let sample_rate = shared.take_sample_rate.load(Ordering::Relaxed);
                match WavFile::create(&path, channels.max(1), sample_rate.max(1)) {
                    Ok(f) => {
                        current_file = Some(f);
                        current_path = Some(path);
                    }
                    Err(_) => {
                        current_file = None;
                        current_path = None;
                    }
                }
                since_last_flush = std::time::Instant::now();
                applied_starts += 1;
            } else if applied_stops < applied_starts
                && applied_stops < shared.stop_count.load(Ordering::Acquire)
            {
                // Drain this take's audio before finalizing, and before the
                // next take's start can add more.
                if let Some(file) = &mut current_file {
                    let drained = take_ring(&shared);
                    if !drained.is_empty() {
                        let _ = file.append_samples(&drained, &mut scratch);
                    }
                }
                if let Some(file) = current_file.take() {
                    file.finalize();
                }
                if let Some(path) = current_path.take() {
                    *shared.last_take_path.lock().unwrap() = Some(path);
                }
                applied_stops += 1;
            } else {
                break;
            }
        }

        // "Capture", only when no normal take is open (`capture_now`
        // already refuses otherwise; re-checked cheaply).
        if current_file.is_none() && applied_captures < shared.capture_count.load(Ordering::Acquire)
        {
            let snapshot = take_pre_roll(&shared);
            let dir = shared.output_dir.lock().unwrap().clone();
            let _ = std::fs::create_dir_all(&dir);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let path = dir.join(format!(
                "Capture {}.{:03}.wav",
                now.as_secs(),
                now.subsec_millis()
            ));
            let sample_rate = shared.sample_rate.load(Ordering::Relaxed);
            if let Ok(mut file) = WavFile::create(&path, 2, sample_rate.max(1)) {
                if !snapshot.is_empty() {
                    let _ = file.append_samples(&snapshot, &mut scratch);
                }
                file.finalize();
                *shared.last_take_path.lock().unwrap() = Some(path);
            }
            applied_captures += 1;
        }

        if let Some(file) = &mut current_file {
            let drained = take_ring(&shared);
            if !drained.is_empty() {
                let _ = file.append_samples(&drained, &mut scratch);
            }
            if since_last_flush.elapsed() >= HEADER_FLUSH_INTERVAL {
                let _ = file.flush_header();
                since_last_flush = std::time::Instant::now();
            }
        }

        std::thread::sleep(WRITER_POLL_INTERVAL);
    }

    if let Some(file) = current_file.take() {
        file.finalize();
    }
}

// Plugin state

/// The peak meter's release per block: instant attack, timed release.
const PEAK_DECAY_PER_BLOCK: f32 = 0.01;

/// Matches the host's `MAX_BLOCK_FRAMES`; `scratch`'s capacity and a
/// defensive clamp.
const MAX_BLOCK_FRAMES: usize = 8192;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    arm: AtomicF32,
    input_mode: AtomicF32,
    punch_in_enabled: AtomicF32,
    punch_in_beat: AtomicF32,
    punch_out_enabled: AtomicF32,
    punch_out_beat: AtomicF32,
    capture: Arc<CaptureShared>,
}

impl Shared {
    fn apply_param_value(&self, param_id: u32, value: f64) {
        match param_id {
            PARAM_ARM => self.arm.set(value as f32),
            PARAM_INPUT_MODE => self.input_mode.set(value as f32),
            PARAM_PUNCH_IN_ENABLED => self.punch_in_enabled.set(value as f32),
            PARAM_PUNCH_IN_BEAT => self.punch_in_beat.set(value as f32),
            PARAM_PUNCH_OUT_ENABLED => self.punch_out_enabled.set(value as f32),
            PARAM_PUNCH_OUT_BEAT => self.punch_out_beat.set(value as f32),
            _ => {}
        }
    }

    fn param_value(&self, param_id: u32) -> Option<f64> {
        match param_id {
            PARAM_ARM => Some(self.arm.get() as f64),
            PARAM_INPUT_MODE => Some(self.input_mode.get() as f64),
            PARAM_PUNCH_IN_ENABLED => Some(self.punch_in_enabled.get() as f64),
            PARAM_PUNCH_IN_BEAT => Some(self.punch_in_beat.get() as f64),
            PARAM_PUNCH_OUT_ENABLED => Some(self.punch_out_enabled.get() as f64),
            PARAM_PUNCH_OUT_BEAT => Some(self.punch_out_beat.get() as f64),
            _ => None,
        }
    }

    fn stop_take(&self) {
        self.capture.stop_count.fetch_add(1, Ordering::Release);
    }
}

/// What only the audio-thread callbacks touch (see `audio_of`).
struct AudioState {
    sample_rate: u32,
    /// Audio-thread-only: whether the last block was recording, for
    /// detecting the transition block.
    was_recording: bool,
    /// Reused per-block scratch for the current Input Mode's own
    /// interleaved samples, sized once so `process()` never allocates.
    scratch: Vec<f32>,
}

impl AudioState {
    /// Begins a take: sets the channel count/rate, resets the frame
    /// counter, bumps `start_count`.
    fn start_take(&mut self, shared: &Shared) {
        let mode = InputMode::from_param_value(shared.input_mode.get());
        shared
            .capture
            .take_channels
            .store(mode.channels() as u32, Ordering::Relaxed);
        shared
            .capture
            .take_sample_rate
            .store(self.sample_rate, Ordering::Relaxed);
        shared.capture.frames_captured.store(0, Ordering::Relaxed);
        // Reset per take: an old overrun used to stay displayed forever.
        shared.capture.overrun_count.store(0, Ordering::Relaxed);
        shared.capture.start_count.fetch_add(1, Ordering::Release);
    }
}

/// The instance behind `plugin_data`, split by who may touch what. No
/// `&mut PluginInstance` is ever formed.
struct PluginInstance {
    writer_thread: Option<std::thread::JoinHandle<()>>,
    shared: Shared,
    audio: UnsafeCell<AudioState>,
}

// SAFETY: `shared` is the param atomics plus `CaptureShared` (atomics and
// `Mutex`es), all `Sync`; the writer thread holds only its own `Arc` of
// `CaptureShared`. `audio` is only ever dereferenced through `audio_of`, and
// only from `process` and `reset` (audio thread) or
// `activate`/`deactivate`/`destroy` (main thread, while no processing can
// happen); CLAP never runs two of those at once, so at most one
// `&mut AudioState` exists. The main-thread callbacks that may run alongside
// `process` (`params.*`, the recorder status/control extensions) read and
// write only `shared`.
unsafe impl Sync for PluginInstance {}
unsafe impl Send for PluginInstance {}
impl PluginInstance {
    fn new() -> Self {
        let capture = Arc::new(CaptureShared {
            ring: Mutex::new(VecDeque::with_capacity(RING_CAPACITY_FRAMES)),
            output_dir: Mutex::new(std::env::temp_dir().join("slimphonic_recordings")),
            running: AtomicBool::new(true),
            start_count: AtomicU64::new(0),
            stop_count: AtomicU64::new(0),
            frames_captured: AtomicU64::new(0),
            overrun_count: AtomicU32::new(0),
            peak_level: AtomicF32::new(0.0),
            last_take_path: Mutex::new(None),
            take_channels: AtomicU32::new(2),
            take_sample_rate: AtomicU32::new(48_000),
            is_recording: AtomicBool::new(false),
            sample_rate: AtomicU32::new(48_000),
            pre_roll: Mutex::new(VecDeque::with_capacity(PRE_ROLL_CAPACITY_SAMPLES)),
            capture_count: AtomicU64::new(0),
        });
        let writer_thread = {
            let capture = capture.clone();
            std::thread::Builder::new()
                .name("slimphonic-recorder-writer".to_string())
                .spawn(move || writer_thread_body(capture))
                .ok()
        };
        Self {
            writer_thread,
            shared: Shared {
                arm: AtomicF32::new(0.0),
                input_mode: AtomicF32::new(0.0),
                punch_in_enabled: AtomicF32::new(0.0),
                punch_in_beat: AtomicF32::new(0.0),
                punch_out_enabled: AtomicF32::new(0.0),
                punch_out_beat: AtomicF32::new(0.0),
                capture,
            },
            audio: UnsafeCell::new(AudioState {
                sample_rate: 48_000,
                was_recording: false,
                scratch: Vec::with_capacity(MAX_BLOCK_FRAMES * 2),
            }),
        }
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        // Finalize any take in progress before the writer thread exits.
        self.shared.stop_take();
        self.shared.capture.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.writer_thread.take() {
            // Bounded by the poll interval plus a flush; main thread only.
            let _ = handle.join();
        }
    }
}

// clap_plugin vtable

/// The instance, shared: for every callback. Never `&mut`.
unsafe fn shared_of<'a>(plugin: *const ClapPlugin) -> &'a PluginInstance {
    &*((*plugin).plugin_data as *const PluginInstance)
}

/// The audio-thread state. Only from `activate`, `deactivate`, `reset`
/// and `process` (see `PluginInstance`'s `Sync` argument), once per call.
#[allow(clippy::mut_from_ref)]
unsafe fn audio_of<'a>(plugin: *const ClapPlugin) -> &'a mut AudioState {
    &mut *shared_of(plugin).audio.get()
}

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    true
}

unsafe extern "C" fn plugin_destroy(plugin: *const ClapPlugin) {
    let inst = Box::from_raw((*plugin).plugin_data as *mut PluginInstance);
    drop(inst);
    drop(Box::from_raw(plugin as *mut ClapPlugin));
}

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    let shared = &shared_of(plugin).shared;
    let inst = audio_of(plugin);
    inst.sample_rate = sample_rate.max(1.0) as u32;
    shared
        .capture
        .sample_rate
        .store(inst.sample_rate, Ordering::Relaxed);
    true
}

unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_start_processing(_plugin: *const ClapPlugin) -> bool {
    true
}
unsafe extern "C" fn plugin_stop_processing(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_reset(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    const CLAP_PROCESS_CONTINUE: i32 = 1;
    let shared = &shared_of(plugin).shared;
    let inst = audio_of(plugin);
    let proc = &*process;
    let frame_count = (proc.frames_count as usize).min(MAX_BLOCK_FRAMES);

    if !proc.in_events.is_null() {
        let events = &*proc.in_events;
        let n = (events.size)(proc.in_events);
        for i in 0..n {
            let header = (events.get)(proc.in_events, i);
            if header.is_null()
                || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID
                || (*header).event_type != CLAP_EVENT_PARAM_VALUE
            {
                continue;
            }
            let ev = &*(header as *const ClapEventParamValue);
            shared.apply_param_value(ev.param_id, ev.value);
        }
    }

    // `process->transport` is a plain struct pointer; `IS_PLAYING` read
    // fresh every block is already sample-accurate here.
    let (is_playing, song_pos_beats) = if !proc.transport.is_null() {
        let t = &*(proc.transport as *const ClapEventTransport);
        let playing = t.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
        // Punch-in/out needs song position; `HAS_BEATS_TIMELINE` is
        // always set by this host, checked defensively.
        let beats = if t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0 {
            t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR
        } else {
            0.0
        };
        (playing, beats)
    } else {
        (false, 0.0)
    };

    if proc.audio_inputs_count == 0 || proc.audio_outputs_count == 0 || frame_count == 0 {
        return CLAP_PROCESS_CONTINUE;
    }
    let input = &*proc.audio_inputs;
    let output = &mut *proc.audio_outputs;
    if input.channel_count < 2
        || output.channel_count < 2
        || input.data32.is_null()
        || output.data32.is_null()
    {
        return CLAP_PROCESS_CONTINUE;
    }
    let in_l = std::slice::from_raw_parts(*input.data32, frame_count);
    let in_r = std::slice::from_raw_parts(*input.data32.add(1), frame_count);
    let out_l = std::slice::from_raw_parts_mut(*output.data32, frame_count);
    let out_r = std::slice::from_raw_parts_mut(*output.data32.add(1), frame_count);

    // Fully transparent.
    out_l.copy_from_slice(in_l);
    out_r.copy_from_slice(in_r);

    // The live peak meter, updated whether or not a take is running.
    let mut peak = 0.0f32;
    for i in 0..frame_count {
        peak = peak.max(in_l[i].abs()).max(in_r[i].abs());
    }
    let decayed = (shared.capture.peak_level.get() - PEAK_DECAY_PER_BLOCK).max(0.0);
    shared.capture.peak_level.set(peak.max(decayed));

    // The "Capture" pre-roll, always rolling; best-effort `try_lock`.
    if let Ok(mut pre_roll) = shared.capture.pre_roll.try_lock() {
        for i in 0..frame_count {
            pre_roll.push_back(in_l[i]);
            pre_roll.push_back(in_r[i]);
        }
        while pre_roll.len() > PRE_ROLL_CAPACITY_SAMPLES {
            pre_roll.pop_front();
        }
    }

    // The arm/sync model: no edge detection beyond "did this change since
    // last block"; punch-in/out layer on as two more gates.
    let armed = shared.arm.get() >= 0.5;
    let punch_in_ok =
        shared.punch_in_enabled.get() < 0.5 || song_pos_beats >= shared.punch_in_beat.get() as f64;
    let punch_out_ok =
        shared.punch_out_enabled.get() < 0.5 || song_pos_beats < shared.punch_out_beat.get() as f64;
    let should_record = armed && is_playing && punch_in_ok && punch_out_ok;
    if should_record != inst.was_recording {
        if should_record {
            inst.start_take(shared);
        } else {
            shared.stop_take();
        }
        inst.was_recording = should_record;
        shared
            .capture
            .is_recording
            .store(should_record, Ordering::Relaxed);
    }

    if should_record {
        let mode = InputMode::from_param_value(shared.input_mode.get());
        inst.scratch.clear();
        match mode {
            InputMode::Stereo => {
                for i in 0..frame_count {
                    inst.scratch.push(in_l[i]);
                    inst.scratch.push(in_r[i]);
                }
            }
            InputMode::MonoSum => {
                for i in 0..frame_count {
                    inst.scratch.push((in_l[i] + in_r[i]) * 0.5);
                }
            }
            InputMode::MonoLeft => inst.scratch.extend_from_slice(in_l),
            InputMode::MonoRight => inst.scratch.extend_from_slice(in_r),
        }
        // Never blocks: a failed `try_lock` or a full ring drops this block
        // and counts it.
        match shared.capture.ring.try_lock() {
            Ok(mut ring) if ring.len() + inst.scratch.len() <= RING_CAPACITY_FRAMES * 2 => {
                ring.extend(inst.scratch.iter().copied());
                shared
                    .capture
                    .frames_captured
                    .fetch_add(frame_count as u64, Ordering::Relaxed);
            }
            _ => {
                shared.capture.overrun_count.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

fn write_c_string(dst: &mut [c_char], s: &str) {
    let bytes = s.as_bytes();
    let n = bytes.len().min(dst.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as c_char;
    }
    dst[n] = 0;
}

// clap.audio-ports: one stereo input, one stereo output, always stereo
// regardless of Input Mode

unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn audio_ports_get(
    _plugin: *const ClapPlugin,
    index: u32,
    is_input: bool,
    info: *mut ClapAudioPortInfo,
) -> bool {
    if index != 0 || info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = 0;
    write_c_string(&mut info.name, if is_input { "Input" } else { "Output" });
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = c"stereo".as_ptr();
    info.in_place_pair = 0;
    true
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = ClapPluginAudioPorts {
    count: audio_ports_count,
    get: audio_ports_get,
};

// clap.params

unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
    PARAM_IDS.len() as u32
}

unsafe extern "C" fn params_get_info(
    _plugin: *const ClapPlugin,
    index: u32,
    info: *mut ClapParamInfo,
) -> bool {
    let Some(&id) = PARAM_IDS.get(index as usize) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    let info = &mut *info;
    info.id = id;
    info.cookie = std::ptr::null_mut();
    write_c_string(&mut info.module, "");
    match id {
        PARAM_ARM => {
            write_c_string(&mut info.name, "Arm");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            info.default_value = 0.0;
        }
        PARAM_INPUT_MODE => {
            write_c_string(&mut info.name, "Input Mode");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 3.0;
            info.default_value = 0.0;
        }
        PARAM_PUNCH_IN_ENABLED => {
            write_c_string(&mut info.name, "Punch In Enabled");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            info.default_value = 0.0;
        }
        PARAM_PUNCH_IN_BEAT => {
            write_c_string(&mut info.name, "Punch In Beat");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = 0.0;
            info.max_value = PUNCH_BEAT_MAX;
            info.default_value = 0.0;
        }
        PARAM_PUNCH_OUT_ENABLED => {
            write_c_string(&mut info.name, "Punch Out Enabled");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
            info.min_value = 0.0;
            info.max_value = 1.0;
            info.default_value = 0.0;
        }
        PARAM_PUNCH_OUT_BEAT => {
            write_c_string(&mut info.name, "Punch Out Beat");
            info.flags = CLAP_PARAM_IS_AUTOMATABLE;
            info.min_value = 0.0;
            info.max_value = PUNCH_BEAT_MAX;
            info.default_value = 0.0;
        }
        _ => return false,
    }
    true
}

unsafe extern "C" fn params_get_value(
    plugin: *const ClapPlugin,
    param_id: u32,
    out_value: *mut f64,
) -> bool {
    let inst = &shared_of(plugin).shared;
    match inst.param_value(param_id) {
        Some(v) => {
            *out_value = v;
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_value_to_text(
    _plugin: *const ClapPlugin,
    param_id: u32,
    value: f64,
    out_buf: *mut c_char,
    out_size: u32,
) -> bool {
    let text = match param_id {
        PARAM_ARM => {
            if value >= 0.5 {
                "Armed".to_string()
            } else {
                "Off".to_string()
            }
        }
        PARAM_INPUT_MODE => InputMode::from_param_value(value as f32)
            .label()
            .to_string(),
        PARAM_PUNCH_IN_ENABLED | PARAM_PUNCH_OUT_ENABLED => {
            if value >= 0.5 {
                "On".to_string()
            } else {
                "Off".to_string()
            }
        }
        PARAM_PUNCH_IN_BEAT | PARAM_PUNCH_OUT_BEAT => format!("{value:.2}"),
        _ => return false,
    };
    let out = std::slice::from_raw_parts_mut(out_buf as *mut u8, out_size as usize);
    let bytes = text.as_bytes();
    let n = bytes.len().min(out.len().saturating_sub(1));
    out[..n].copy_from_slice(&bytes[..n]);
    if n < out.len() {
        out[n] = 0;
    }
    true
}

unsafe extern "C" fn params_text_to_value(
    _plugin: *const ClapPlugin,
    _param_id: u32,
    text: *const c_char,
    out_value: *mut f64,
) -> bool {
    let Ok(text) = CStr::from_ptr(text).to_str() else {
        return false;
    };
    let numeric: String = text
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
        .collect();
    match numeric.parse::<f64>() {
        Ok(v) => {
            *out_value = v;
            true
        }
        Err(_) => false,
    }
}

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    _out_events: *const ClapOutputEvents,
) {
    if in_events.is_null() {
        return;
    }
    let inst = &shared_of(plugin).shared;
    let events = &*in_events;
    let n = (events.size)(in_events);
    for i in 0..n {
        let header = (events.get)(in_events, i);
        if header.is_null() || (*header).event_type != CLAP_EVENT_PARAM_VALUE {
            continue;
        }
        let ev = &*(header as *const ClapEventParamValue);
        inst.apply_param_value(ev.param_id, ev.value);
    }
}

static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    count: params_count,
    get_info: params_get_info,
    get_value: params_get_value,
    value_to_text: params_value_to_text,
    text_to_value: params_text_to_value,
    flush: params_flush,
};

// com.slimphonic.recorder.status / .control

unsafe extern "C" fn recorder_status_get(
    plugin: *const ClapPlugin,
    out: *mut ClapRecorderStatus,
) -> bool {
    if out.is_null() {
        return false;
    }
    let inst = &shared_of(plugin).shared;
    let armed = inst.arm.get() >= 0.5;
    // `capture.is_recording`, not the audio state's `was_recording`: this
    // is a main-thread call.
    let state = if inst.capture.is_recording.load(Ordering::Relaxed) {
        2
    } else if armed {
        1
    } else {
        0
    };
    *out = ClapRecorderStatus {
        state,
        frames_captured: inst.capture.frames_captured.load(Ordering::Relaxed),
        peak_level: inst.capture.peak_level.get(),
        overrun_count: inst.capture.overrun_count.load(Ordering::Relaxed),
        pre_roll_seconds: PRE_ROLL_SECONDS as f32,
    };
    true
}

unsafe extern "C" fn recorder_status_get_last_take_path(
    plugin: *const ClapPlugin,
    out_buf: *mut u8,
    out_size: u32,
) -> u32 {
    let inst = &shared_of(plugin).shared;
    let Some(path) = inst.capture.last_take_path.lock().unwrap().clone() else {
        return 0;
    };
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if !out_buf.is_null() && out_size > 0 {
        let out = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
    }
    bytes.len() as u32
}

static RECORDER_STATUS_EXT: ClapPluginRecorderStatus = ClapPluginRecorderStatus {
    get: recorder_status_get,
    get_last_take_path: recorder_status_get_last_take_path,
};

unsafe extern "C" fn recorder_control_set_output_dir(
    plugin: *const ClapPlugin,
    path: *const u8,
    len: u32,
) -> bool {
    if path.is_null() {
        return false;
    }
    let bytes = std::slice::from_raw_parts(path, len as usize);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let inst = &shared_of(plugin).shared;
    *inst.capture.output_dir.lock().unwrap() = PathBuf::from(text);
    true
}

unsafe extern "C" fn recorder_control_capture_now(plugin: *const ClapPlugin) -> bool {
    let inst = &shared_of(plugin).shared;
    if inst.capture.is_recording.load(Ordering::Relaxed) {
        return false;
    }
    inst.capture.capture_count.fetch_add(1, Ordering::Release);
    true
}

static RECORDER_CONTROL_EXT: ClapPluginRecorderControl = ClapPluginRecorderControl {
    set_output_dir: recorder_control_set_output_dir,
    capture_now: recorder_control_capture_now,
};

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    let id = CStr::from_ptr(id).to_bytes_with_nul();
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS_EXT as *const ClapPluginAudioPorts as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const ClapPluginParams as *const c_void
    } else if id == CLAP_EXT_RECORDER_STATUS {
        &RECORDER_STATUS_EXT as *const ClapPluginRecorderStatus as *const c_void
    } else if id == CLAP_EXT_RECORDER_CONTROL {
        &RECORDER_CONTROL_EXT as *const ClapPluginRecorderControl as *const c_void
    } else {
        std::ptr::null()
    }
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.recorder";
const PLUGIN_NAME: &CStr = c"Slim Recorder";
const PLUGIN_VENDOR: &CStr = c"Slimphonic";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"Records whatever's flowing through this chain slot to a WAV file, armed and synced to the transport";
// Not `"instrument"`: this plugin belongs on an effect chain only.
const FEATURE_AUDIO_EFFECT: &CStr = c"audio-effect";
const FEATURE_UTILITY: &CStr = c"utility";

fn descriptor() -> ClapPluginDescriptor {
    let features: &'static [*const c_char] = Box::leak(
        vec![
            FEATURE_AUDIO_EFFECT.as_ptr(),
            FEATURE_UTILITY.as_ptr(),
            std::ptr::null(),
        ]
        .into_boxed_slice(),
    );
    ClapPluginDescriptor {
        clap_version: CLAP_VERSION,
        id: PLUGIN_ID.as_ptr(),
        name: PLUGIN_NAME.as_ptr(),
        vendor: PLUGIN_VENDOR.as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: PLUGIN_VERSION.as_ptr(),
        description: PLUGIN_DESCRIPTION.as_ptr(),
        features: features.as_ptr(),
    }
}

unsafe extern "C" fn factory_get_plugin_count(_factory: *const ClapPluginFactory) -> u32 {
    1
}

unsafe extern "C" fn factory_get_plugin_descriptor(
    _factory: *const ClapPluginFactory,
    index: u32,
) -> *const ClapPluginDescriptor {
    if index != 0 {
        return std::ptr::null();
    }
    static DESC: std::sync::OnceLock<ClapPluginDescriptor> = std::sync::OnceLock::new();
    DESC.get_or_init(descriptor) as *const ClapPluginDescriptor
}

unsafe extern "C" fn factory_create_plugin(
    _factory: *const ClapPluginFactory,
    _host: *const ClapHost,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    let Ok(id) = CStr::from_ptr(plugin_id).to_str() else {
        return std::ptr::null();
    };
    if id != PLUGIN_ID.to_str().unwrap() {
        return std::ptr::null();
    }
    let instance = Box::new(PluginInstance::new());
    let plugin = ClapPlugin {
        desc: factory_get_plugin_descriptor(std::ptr::null(), 0),
        plugin_data: Box::into_raw(instance) as *mut c_void,
        init: plugin_init,
        destroy: plugin_destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: plugin_start_processing,
        stop_processing: plugin_stop_processing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    };
    Box::into_raw(Box::new(plugin))
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_get_plugin_count,
    get_plugin_descriptor: factory_get_plugin_descriptor,
    create_plugin: factory_create_plugin,
};

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    let id = CStr::from_ptr(factory_id).to_bytes_with_nul();
    if id == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        std::ptr::null()
    }
}

/// The one symbol a CLAP host looks for by name (`b"clap_entry\0"`) in a
/// `.clap` file — a `static`, not a function, per the CLAP spec.
#[no_mangle]
#[allow(non_upper_case_globals)] // the CLAP spec's own required symbol name
static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: CLAP_VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};

#[cfg(test)]
mod thread_safety_tests {
    #[test]
    fn process_runs_safely_while_state_is_loaded_and_read() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }
}
