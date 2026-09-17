//! Slimphony's own bundled Recorder — a real CLAP **effect** plugin
//! (`plans/I.RecorderAndWaveEditor.md`), not an instrument: it sits in a
//! track's or Master's Filters & Effects chain to tap whatever audio is
//! already flowing through that point, always passing it straight
//! through unchanged (fully transparent — this plugin never alters the
//! signal, only copies it), and captures it to a WAV file while armed
//! and the transport is playing.
//!
//! ## Synchronization: why this is sample-accurate, not "close enough"
//!
//! Arming is a plain `clap.params` toggle. Actually *starting* a take
//! depends on the transport, delivered as a real `clap.process`
//! `transport` event exactly like `ClapInstrument::render` already
//! sends for instruments (`src/effects.rs`'s `Effect::set_transport` —
//! added specifically for this plugin, but usable by any hosted CLAP
//! effect). Each block, this plugin computes `should_record = armed &&
//! transport.is_playing` fresh — no edge-triggered state machine, no
//! separate "just started" flag to get out of sync. Because Slimphony's
//! own audio callback (`src/audio.rs::mix_callback`) reads its `playing`
//! atomic exactly once per callback, transport state can only ever
//! change at a block boundary as observed here — so the very first
//! sample of the very first block where `should_record` is true is
//! genuinely the first sample after playback started (or after arming,
//! if armed while already playing), with zero drift. Recording stops
//! the same way: the first block where `should_record` goes false
//! (transport stopped, or disarmed) is where the take ends. "Armed"
//! itself is sticky across multiple play/stop cycles — each one becomes
//! its own take — rather than a one-shot that disarms itself, matching
//! a hardware mixer's own record-arm behavior.
//!
//! ## Capture pipeline
//!
//! The audio thread never touches the filesystem and never blocks:
//! every block's captured samples (already reduced to the current
//! Input Mode's own channel count) go into a small `Mutex`-guarded ring
//! buffer via `try_lock` (never `.lock()`) — same "audio thread never
//! blocks, just skips this block and counts it as an overrun" contract
//! `src/effects.rs::SpectrumRing` already establishes elsewhere in this
//! codebase, not a bespoke lock-free structure. A dedicated writer
//! thread (spawned once, for this plugin instance's whole lifetime)
//! drains it and appends to a hand-rolled 32-bit-float WAV file,
//! periodically re-writing the header's size fields so a crash mid-take
//! still leaves a valid, playable file up to the last flush (`plans/
//! G.BetterSampler.md` section 8's own durability requirement) — not
//! just once at the end via a library's own `finalize()`.
//!
//! No `hound`/other WAV-writing dependency: the format is simple enough
//! (RIFF/WAVE, one `fmt ` chunk, one `data` chunk) that hand-rolling it
//! is both simpler than adapting a library to periodic in-place header
//! patching and keeps this plugin dependency-free, matching every other
//! bundled plugin's own "hand-rolled DSP/formats, minimal dependencies"
//! convention.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

// Raw FFI struct/vtable layout lives in `crates/clap_abi` — see that
// crate's own doc comment for why (shared, byte-for-byte, with
// `src/clap_host.rs` and every other Rust-authored bundled plugin).
use clap_abi::*;

// ============================================================
// Parameters
// ============================================================

const PARAM_ARM: u32 = 0;
const PARAM_INPUT_MODE: u32 = 1;
/// Punch-in/out (`plans/I.RecorderAndWaveEditor.md` decision 8): when
/// enabled, gates `should_record` by song position (in beats) on top of
/// armed+playing — recording starts no earlier than `PUNCH_IN_BEAT` and
/// ends at `PUNCH_OUT_BEAT`, letting a take be scoped to a specific
/// section of the song instead of "from whenever I hit play." Each pair
/// is independent — punch-in alone, punch-out alone, both, or neither
/// (plain arm/play behavior, unchanged) are all valid combinations.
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
/// Generous upper bound for a punch point, in beats — at 120 BPM this is
/// roughly 8 hours of song position, far past any real use, just a
/// finite `clap.params` range rather than `f64::MAX`.
const PUNCH_BEAT_MAX: f64 = 100_000.0;

/// What gets written to disk while recording — independent of the
/// output, which is *always* the untouched stereo input (this plugin is
/// always transparent, regardless of Input Mode). `Stereo` writes a
/// 2-channel file, everything else writes mono.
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

// ============================================================
// Hand-rolled 32-bit-float WAV writer with periodic header re-flush —
// see this file's own top-of-file doc comment for why no `hound`.
// ============================================================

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

    /// Writes (or re-writes, from the start) the full 44-byte header —
    /// `frames` determines the two size fields (`RIFF`'s own chunk size
    /// and `data`'s), everything else is fixed for the lifetime of one
    /// file. Leaves the file cursor right after the header; callers that
    /// call this mid-recording (`flush_header`) must restore the cursor
    /// themselves afterward.
    fn write_header(
        file: &mut File,
        channels: u16,
        sample_rate: u32,
        frames: u64,
    ) -> std::io::Result<()> {
        let block_align: u16 = channels * (WAV_BITS_PER_SAMPLE / 8);
        let byte_rate: u32 = sample_rate * block_align as u32;
        let data_size = frames.saturating_mul(block_align as u64);
        // A `u32` size field can't express a take past ~4GB (well over a
        // day at 48kHz stereo float) — clamp rather than wrap, so an
        // absurdly long take just stops growing its *header* (the file
        // itself keeps recording) instead of producing a corrupt size.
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

    /// Appends already-interleaved samples (in this file's own channel
    /// count) to the end of the file. `scratch` is reused byte buffer
    /// space the caller owns, so repeated calls don't allocate.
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

    /// Re-writes the header's size fields to reflect `frames_written` so
    /// far, then restores the cursor to the end of the file — the
    /// crash-durability behavior `plans/G.BetterSampler.md` section 8
    /// asks for: a crash right after this call still leaves a valid,
    /// playable file (missing only whatever was captured after it),
    /// rather than a file whose header claims zero data until a clean
    /// `finalize()` that never happens.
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

// ============================================================
// Capture pipeline: audio-thread-safe handoff to a dedicated writer
// thread. See this file's own top-of-file doc comment for the "never
// block the audio thread" contract this follows.
// ============================================================

/// Everything the audio thread and the writer thread share — owned by
/// an `Arc` so the writer thread (spawned once, outliving any single
/// `process()` call) can keep a clone independent of `PluginInstance`
/// itself.
///
/// Take start/stop is signaled with two monotonically-increasing
/// counters, `start_count`/`stop_count` — deliberately *not* a single
/// "current target" flag plus a generation number (an earlier version
/// of this used exactly that, and a standalone harness caught the real
/// bug in it: if a start *and* a stop both happen before the writer
/// thread's next poll — trivially possible if it's ever scheduled late,
/// not just in a pathological test — a single "what's the target now"
/// flag can only see the *final* state, and the whole take in between
/// silently never gets written at all). Two counters that only ever go
/// up can't lose a transition that way: the writer thread compares how
/// many starts/stops it's *applied* against how many have actually
/// happened and replays every one of them, in order, however late it
/// gets to look — see `writer_thread_body`'s own two `while` loops.
/// Also deliberately *not* a `Mutex`-guarded command queue: that would
/// need the audio thread to `try_lock()` it, and losing a start/stop to
/// lock contention (rare, but the audio thread must never block to
/// guarantee it doesn't happen) is the exact same class of bug — a take
/// that never starts, or never stops, or (worse) starts using the
/// *next* take's own channel count. Plain atomic increments can't fail
/// to register.
struct CaptureShared {
    /// Interleaved samples awaiting write, in whatever channel count
    /// the take currently being written uses. Bounded loosely by
    /// `RING_CAPACITY_FRAMES` below — the writer thread drains it every
    /// `WRITER_POLL_INTERVAL` in ordinary operation, so this only
    /// matters if the disk stalls.
    ring: Mutex<VecDeque<f32>>,
    output_dir: Mutex<PathBuf>,
    running: AtomicBool,
    /// Incremented by the audio thread every time `should_record` goes
    /// false -> true (see `plugin_process`) — see this struct's own doc
    /// comment for why two counters instead of one target flag.
    start_count: AtomicU64,
    /// Incremented on every true -> false transition. Transitions
    /// strictly alternate (a second start can't happen before the
    /// matching stop, since `should_record` is a plain boolean), so the
    /// writer thread can safely apply pending starts and pending stops
    /// in two separate passes each poll rather than needing an
    /// interleaved log of which happened in what order.
    stop_count: AtomicU64,
    /// Optimistic "captured so far this take" count, incremented by the
    /// audio thread as it *pushes* into the ring (not by the writer
    /// thread as it drains) — same "as captured", not "as confirmed on
    /// disk", convention a live level meter already uses elsewhere in
    /// this app. Reset to `0` by the audio thread at the start of each
    /// take.
    frames_captured: AtomicU64,
    overrun_count: AtomicU32,
    peak_level: AtomicF32,
    last_take_path: Mutex<Option<PathBuf>>,
    /// Channel count/sample rate for the take about to start — set by
    /// the audio thread just before bumping `start_count`. Only one
    /// slot, not a per-take queue: two starts landing before the writer
    /// thread processes either of them (meaning two full play/stop
    /// cycles inside one `WRITER_POLL_INTERVAL`, far faster than any
    /// real transport interaction) would let the second start's values
    /// win for both — an accepted, extremely narrow gap given how short
    /// the poll interval already is, rather than a full per-take
    /// metadata queue for a scenario ordinary use can't reach.
    take_channels: AtomicU32,
    take_sample_rate: AtomicU32,
    /// Mirrors `PluginInstance::was_recording`, but readable from other
    /// threads — `was_recording` itself is a plain, audio-thread-owned
    /// `bool` field, not something `recorder_status_get`/`capture_now`
    /// (both `[main-thread]` CLAP calls, a different thread) may read
    /// directly without a data race. The audio thread stores here
    /// alongside updating `was_recording` itself.
    is_recording: AtomicBool,
    /// Set once, in `plugin_activate` — `take_sample_rate` above is only
    /// meaningful once a normal take has actually started (`start_take`
    /// sets it fresh each time), so `capture_now`'s own snapshot (which
    /// can happen before any normal take ever has) needs its own always-
    /// current copy instead.
    sample_rate: AtomicU32,
    /// Always-filling rolling buffer of the last `PRE_ROLL_SECONDS` of
    /// (always stereo, regardless of Input Mode) audio, independent of
    /// arm/record state — Ableton's "Capture MIDI" idea applied to audio
    /// (`plans/I.RecorderAndWaveEditor.md` decision 3). `capture_now`
    /// finalizes whatever's in here as a brand-new take retroactively.
    /// Best-effort, not sample-accurate like the main `ring` above: a
    /// missed block here just makes an occasional capture very slightly
    /// shorter, not a correctness problem worth an audio-thread-visible
    /// overrun counter for.
    pre_roll: Mutex<VecDeque<f32>>,
    /// Same "monotonic counter the writer thread replays, never a
    /// command queue" reasoning as `start_count`/`stop_count` — bumped
    /// by `capture_now` (a `[main-thread]` call, not the audio thread,
    /// but atomics don't care which thread increments them).
    capture_count: AtomicU64,
}

/// Several seconds of stereo headroom at a generous sample rate — cheap
/// relative to modern RAM, and sized so a genuinely "practically
/// lossless" claim (`plans/G.BetterSampler.md` section 8) holds even
/// against a multi-second disk stall, not just an ordinary scheduling
/// hiccup.
const RING_CAPACITY_FRAMES: usize = 192_000 * 10; // ~10s of stereo @ 192kHz-equivalent sample count
/// How far back "Capture" can reach — several seconds to tens-of-MB
/// range per `plans/G.BetterSampler.md` section 8's own sizing
/// guidance; always stereo (2 samples/frame) regardless of Input Mode.
const PRE_ROLL_SECONDS: u32 = 20;
const PRE_ROLL_CAPACITY_SAMPLES: usize = 192_000 * PRE_ROLL_SECONDS as usize * 2;
/// Short enough that, at any ordinary audio block size/rate, the writer
/// thread checks in well within a single block's own duration — the
/// margin that keeps a same-block start-then-stop (a vanishingly rare
/// but real possibility if this thread is ever scheduled late) from
/// slipping past a single poll uncaught. Harmless either way: see this
/// module's own `CaptureShared` doc comment for why a late poll still
/// can't *lose* a transition, just delay noticing it.
const WRITER_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
const HEADER_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Swaps the ring buffer out for a fresh empty one under the lock — an
/// `O(1)` pointer swap, not an `O(n)` drain-and-copy — and only
/// converts the taken-out queue into a contiguous `Vec` (the `O(n)`
/// part) after the lock has already been released. The audio thread's
/// own `try_lock` (`plugin_process`) should only ever have to contend
/// with this for a handful of nanoseconds, not for however long copying
/// out a large backlog would otherwise take — a real gap the previous
/// `ring.lock().unwrap().drain(..).collect()` had: that held the lock
/// for the *entire* copy, so a writer thread that woke up late to a
/// large backlog could occasionally still cost the audio thread a
/// dropped block right when there was the most audio to lose.
fn take_ring(shared: &CaptureShared) -> Vec<f32> {
    let taken: VecDeque<f32> = {
        let mut ring = shared.ring.lock().unwrap();
        std::mem::take(&mut *ring)
    };
    taken.into()
}

/// Same `O(1)`-swap-then-convert-outside-the-lock shape as [`take_ring`],
/// for the pre-roll buffer `capture_now` reads from — a snapshot, not a
/// drain: the pre-roll keeps rolling immediately afterward (a fresh
/// empty `VecDeque` left in its place, same as an ordinary drain would
/// leave, just without needing the audio thread's own push loop to know
/// anything happened).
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
        // Replays every start/stop transition in strict alternating
        // order, one at a time — not "jump straight to whatever the
        // latest state is" — so a start immediately followed by a stop,
        // both landing before this thread's next look (a real
        // possibility if it's ever scheduled late, not just a
        // pathological test), still produces a real, complete take
        // instead of silently vanishing. See `CaptureShared`'s own doc
        // comment for the full reasoning.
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
                // Drain whatever's queued for *this* take before
                // finalizing it — both so the last fraction of a second
                // isn't dropped, and (when a start and stop are being
                // replayed back to back here) so this take's own audio
                // is pulled out of the ring before the *next* take's
                // own start below has a chance to add more to it.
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

        // "Capture" — see `CaptureShared::pre_roll`'s own doc comment.
        // Only meaningful when no normal take is open (`capture_now`
        // itself already refuses to bump `capture_count` in that case,
        // but re-checking here costs nothing and keeps this loop honest
        // even if that ever changes).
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

// ============================================================
// Plugin state
// ============================================================

/// How fast the live peak meter's held value falls back toward the
/// current level, per block at a typical session rate — instant attack
/// (a new peak shows immediately, same block), timed release, same
/// ballistics idea `metering::VU_DECAY_DB_PER_SECOND` uses host-side,
/// just expressed directly in linear amplitude per block since this
/// plugin has no access to that host-side constant.
const PEAK_DECAY_PER_BLOCK: f32 = 0.01;

struct PluginInstance {
    sample_rate: u32,
    arm: AtomicF32,
    input_mode: AtomicF32,
    punch_in_enabled: AtomicF32,
    punch_in_beat: AtomicF32,
    punch_out_enabled: AtomicF32,
    punch_out_beat: AtomicF32,
    shared: Arc<CaptureShared>,
    writer_thread: Option<std::thread::JoinHandle<()>>,
    /// Audio-thread-only record of whether the *last* block was
    /// recording — comparing `should_record` against this each block is
    /// what detects the exact block a transition happens on. Not shared
    /// state: `shared.start_count`/`stop_count` are what the writer
    /// thread watches instead.
    was_recording: bool,
    /// Reused per-block scratch for the current Input Mode's own
    /// interleaved samples, sized once so `process()` never allocates.
    scratch: Vec<f32>,
}

/// Matches `effects::MAX_BLOCK_FRAMES` on the host side (`src/
/// effects.rs`) — `scratch`'s own capacity, and a defensive clamp on
/// `frames_count` even though a well-behaved host never exceeds it.
const MAX_BLOCK_FRAMES: usize = 8192;

impl PluginInstance {
    fn new() -> Self {
        let shared = Arc::new(CaptureShared {
            ring: Mutex::new(VecDeque::with_capacity(RING_CAPACITY_FRAMES)),
            output_dir: Mutex::new(std::env::temp_dir().join("slimphony_recordings")),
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
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("slimphony-recorder-writer".to_string())
                .spawn(move || writer_thread_body(shared))
                .ok()
        };
        Self {
            sample_rate: 48_000,
            arm: AtomicF32::new(0.0),
            input_mode: AtomicF32::new(0.0),
            punch_in_enabled: AtomicF32::new(0.0),
            punch_in_beat: AtomicF32::new(0.0),
            punch_out_enabled: AtomicF32::new(0.0),
            punch_out_beat: AtomicF32::new(0.0),
            shared,
            writer_thread,
            was_recording: false,
            scratch: Vec::with_capacity(MAX_BLOCK_FRAMES * 2),
        }
    }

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

    /// Begins a new take: tells the writer thread what channel count/
    /// sample rate to open the file at, resets the visible frame
    /// counter, then registers the start — see `CaptureShared`'s own
    /// doc comment for why this is a monotonic counter, not a command
    /// queue or a single "current target" flag.
    fn start_take(&mut self) {
        let mode = InputMode::from_param_value(self.input_mode.get());
        self.shared
            .take_channels
            .store(mode.channels() as u32, Ordering::Relaxed);
        self.shared
            .take_sample_rate
            .store(self.sample_rate, Ordering::Relaxed);
        self.shared.frames_captured.store(0, Ordering::Relaxed);
        // Reset per take, same as `frames_captured` — an overrun from
        // one take (a one-off scheduling hiccup, or the writer thread's
        // very first file-create syscall) used to stay displayed as a
        // permanent warning for every future take that session, long
        // after it stopped being true of anything currently happening.
        self.shared.overrun_count.store(0, Ordering::Relaxed);
        self.shared.start_count.fetch_add(1, Ordering::Release);
    }

    fn stop_take(&mut self) {
        self.shared.stop_count.fetch_add(1, Ordering::Release);
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        // Make sure any take in progress is finalized (not silently
        // truncated with a stale header) before the writer thread exits
        // — `stop_take` is safe to call unconditionally, it's a no-op
        // status-wise if nothing was recording.
        self.stop_take();
        self.shared.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.writer_thread.take() {
            // Bounded by `WRITER_POLL_INTERVAL` plus one file flush —
            // milliseconds in practice, not a real-time-thread concern
            // since plugin destruction only ever happens on the main
            // thread.
            let _ = handle.join();
        }
    }
}

// ============================================================
// clap_plugin vtable
// ============================================================

unsafe fn instance_of<'a>(plugin: *const ClapPlugin) -> &'a mut PluginInstance {
    &mut *((*plugin).plugin_data as *mut PluginInstance)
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
    let inst = instance_of(plugin);
    inst.sample_rate = sample_rate.max(1.0) as u32;
    inst.shared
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
    let inst = instance_of(plugin);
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
            inst.apply_param_value(ev.param_id, ev.value);
        }
    }

    // `process->transport` is a plain struct pointer (not delivered via
    // the timed event list) per the CLAP spec — `src/clap_host.rs`'s own
    // `Effect::set_transport` populates it with a real event now,
    // mirroring what `ClapInstrument::render` already sends for
    // instruments. `IS_PLAYING` is the only flag this plugin needs: see
    // this file's own top-of-file doc comment for why checking it fresh
    // every block, with no separate edge-detection state, is already
    // sample-accurate given how this host's own audio callback works.
    let (is_playing, song_pos_beats) = if !proc.transport.is_null() {
        let t = &*(proc.transport as *const ClapEventTransport);
        let playing = t.flags & CLAP_TRANSPORT_IS_PLAYING != 0;
        // Punch-in/out (below) needs song position, not just play/stop —
        // `HAS_BEATS_TIMELINE` is the flag `src/clap_host.rs::Effect::
        // set_transport` always sets alongside it, so this is really
        // just defensive against some other, future host that doesn't.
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

    // Fully transparent — the whole point of this plugin: whatever's
    // flowing through this chain slot reaches the next one completely
    // unchanged, regardless of arm/record state.
    out_l.copy_from_slice(in_l);
    out_r.copy_from_slice(in_r);

    // Live peak meter (drives `ui/recorder_ui.rs`'s own level display)
    // — updates whether or not a take is actually running, so opening
    // the panel and arming shows real signal presence immediately.
    let mut peak = 0.0f32;
    for i in 0..frame_count {
        peak = peak.max(in_l[i].abs()).max(in_r[i].abs());
    }
    let decayed = (inst.shared.peak_level.get() - PEAK_DECAY_PER_BLOCK).max(0.0);
    inst.shared.peak_level.set(peak.max(decayed));

    // "Capture" pre-roll: always rolling, regardless of arm/record state
    // — see `CaptureShared::pre_roll`'s own doc comment. Best-effort
    // (`try_lock`, silently skip this block on contention) since it's
    // explicitly not the sample-accurate path.
    if let Ok(mut pre_roll) = inst.shared.pre_roll.try_lock() {
        for i in 0..frame_count {
            pre_roll.push_back(in_l[i]);
            pre_roll.push_back(in_r[i]);
        }
        while pre_roll.len() > PRE_ROLL_CAPACITY_SAMPLES {
            pre_roll.pop_front();
        }
    }

    // The entire arm/sync model — see this file's own top-of-file doc
    // comment. No edge detection needed beyond "did this change since
    // last block", since `is_playing` itself can only change at a block
    // boundary as this host's own audio callback observes it. Punch-in/
    // out (`PARAM_PUNCH_IN_*`/`PARAM_PUNCH_OUT_*`) layers on top as two
    // more gates, each a no-op when its own "enabled" flag is off — same
    // "recompute fresh every block" reasoning applies to them too, since
    // `song_pos_beats` is just as block-boundary-quantized as `is_
    // playing` is.
    let armed = inst.arm.get() >= 0.5;
    let punch_in_ok =
        inst.punch_in_enabled.get() < 0.5 || song_pos_beats >= inst.punch_in_beat.get() as f64;
    let punch_out_ok =
        inst.punch_out_enabled.get() < 0.5 || song_pos_beats < inst.punch_out_beat.get() as f64;
    let should_record = armed && is_playing && punch_in_ok && punch_out_ok;
    if should_record != inst.was_recording {
        if should_record {
            inst.start_take();
        } else {
            inst.stop_take();
        }
        inst.was_recording = should_record;
        inst.shared
            .is_recording
            .store(should_record, Ordering::Relaxed);
    }

    if should_record {
        let mode = InputMode::from_param_value(inst.input_mode.get());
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
        // Never blocks — see `CaptureShared`'s own doc comment. A failed
        // `try_lock` (the writer thread mid-drain) or a full ring both
        // just drop this block's audio and count it, rather than stall.
        match inst.shared.ring.try_lock() {
            Ok(mut ring) if ring.len() + inst.scratch.len() <= RING_CAPACITY_FRAMES * 2 => {
                ring.extend(inst.scratch.iter().copied());
                inst.shared
                    .frames_captured
                    .fetch_add(frame_count as u64, Ordering::Relaxed);
            }
            _ => {
                inst.shared.overrun_count.fetch_add(1, Ordering::Relaxed);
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

// ============================================================
// clap.audio-ports — one stereo input, one stereo output. Always
// stereo regardless of Input Mode: what the *plugin* does with the
// signal (capture mono or stereo) is independent of the ports it
// exposes to the host, and this plugin is always fully transparent —
// the output port always carries the untouched input.
// ============================================================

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

// ============================================================
// clap.params — Arm, Input Mode
// ============================================================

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
    let inst = instance_of(plugin);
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
    let inst = instance_of(plugin);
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

// ============================================================
// com.slimphony.recorder.status / .control — see `crates/clap_abi`'s
// own doc comment on these two extensions for why they exist.
// ============================================================

unsafe extern "C" fn recorder_status_get(
    plugin: *const ClapPlugin,
    out: *mut ClapRecorderStatus,
) -> bool {
    if out.is_null() {
        return false;
    }
    let inst = instance_of(plugin);
    let armed = inst.arm.get() >= 0.5;
    // Reads `shared.is_recording`, not `inst.was_recording` directly —
    // this is a `[main-thread]` CLAP call, a different thread than the
    // one that owns `was_recording` (see that field's own doc comment).
    let state = if inst.shared.is_recording.load(Ordering::Relaxed) {
        2
    } else if armed {
        1
    } else {
        0
    };
    *out = ClapRecorderStatus {
        state,
        frames_captured: inst.shared.frames_captured.load(Ordering::Relaxed),
        peak_level: inst.shared.peak_level.get(),
        overrun_count: inst.shared.overrun_count.load(Ordering::Relaxed),
        pre_roll_seconds: PRE_ROLL_SECONDS as f32,
    };
    true
}

unsafe extern "C" fn recorder_status_get_last_take_path(
    plugin: *const ClapPlugin,
    out_buf: *mut u8,
    out_size: u32,
) -> u32 {
    let inst = instance_of(plugin);
    let Some(path) = inst.shared.last_take_path.lock().unwrap().clone() else {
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
    let inst = instance_of(plugin);
    *inst.shared.output_dir.lock().unwrap() = PathBuf::from(text);
    true
}

unsafe extern "C" fn recorder_control_capture_now(plugin: *const ClapPlugin) -> bool {
    let inst = instance_of(plugin);
    if inst.shared.is_recording.load(Ordering::Relaxed) {
        return false;
    }
    inst.shared.capture_count.fetch_add(1, Ordering::Release);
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

// ============================================================
// Descriptor, factory, entry point
// ============================================================

const PLUGIN_ID: &CStr = c"com.slimphony.recorder";
const PLUGIN_NAME: &CStr = c"Slimphony Recorder";
const PLUGIN_VENDOR: &CStr = c"Slimphony";
const PLUGIN_VERSION: &CStr = c"0.1.0";
const PLUGIN_DESCRIPTION: &CStr = c"Records whatever's flowing through this chain slot to a WAV file, armed and synced to the transport";
// Deliberately *not* `"instrument"` — see `src/clap_host.rs::descriptor_
// is_instrument`'s own doc comment on how that's detected. This plugin
// must only ever be offered on a track's/Master's effect chain, never
// as something droppable onto a track's instrument slot.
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
