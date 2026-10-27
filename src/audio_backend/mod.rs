//! The audio backend seam (`plans/20260927.JackAndRecordingRobustness.md`
//! sections 8a-8c): everything that talks to a platform audio API sits
//! behind [`AudioBackend`], so the engine (`audio::mix_callback` and
//! everything it calls), the tracks, takes and UI never name one.
//!
//! The shape is the one every pro-audio API shares: one callback per
//! block, on the API's own real-time thread, handed a [`DuplexBlock`]
//! with the block's input channels and its output to fill. The engine
//! supplies that callback as a [`Process`].
//!
//! Inputs reach the engine one of two ways ([`InputDelivery`]): in the
//! block itself, on the output's clock (a duplex API such as JACK), or
//! through per-device captures with their own threads and rings
//! (`audio_input::InputCapture`, today's libpulse fallback). The engine
//! handles both; a backend says which it does.
//!
//! Backends: [`cpal_pulse::CpalPulseBackend`] (cpal output, libpulse
//! input capture; the default, and later the no-JACK fallback) and, in
//! tests, [`fake::FakeBackend`] (blocks pumped by the test itself, no
//! sound server). [`offline::OfflineStream`] is no backend but a stream of
//! its own: an export renders on it, as fast as it can, with no device.
//! Platform `#[cfg]`s belong in the backend files and `rt_priority.rs`,
//! nowhere else.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::audio_input::AudioInputBackend;
use crate::clock_drift::{DriftCell, DriftFit};

pub mod cpal_pulse;
#[cfg(test)]
pub mod fake;
#[allow(dead_code)] // reached through `audio::render`, which waits for its dialog.
pub mod offline;
pub(crate) mod worker_context;
use worker_context::WorkerContext;

/// One block, as the backend hands it to [`Process::process`] on its
/// real-time thread.
// The inputs, block index and input latency are for in-block recording
// (the JACK backend); today only the tests read them.
#[allow(dead_code)]
pub struct DuplexBlock<'a> {
    /// One slice per opened input channel, each `frames` long, captured
    /// on the output's clock. Empty for a backend whose inputs arrive
    /// through per-device captures ([`InputDelivery::PerDeviceCapture`]).
    pub inputs: &'a [&'a [f32]],
    /// The output, interleaved, `frames * out_channels` samples, to be
    /// fully written. Interleaved because the whole engine is; a backend
    /// whose API is per-channel (JACK) interleaves at its edge.
    pub output: &'a mut [f32],
    pub out_channels: usize,
    pub frames: usize,
    pub sample_rate: u32,
    /// This block's index on the engine's [`FrameClock`].
    pub block_index: u64,
    /// The frame clock's index of this block's first output frame.
    pub first_frame: u64,
    /// When the callback started, on `live_events::now_ns`'s clock: with
    /// `output_latency_ns`, when this block's first frame is heard.
    pub callback_ns: u64,
    /// From the callback's start until this block's first frame is
    /// heard, as the API reports it.
    pub output_latency_ns: u64,
    /// From the inputs' first frame reaching the converter until the
    /// callback started; 0 without in-block inputs.
    pub input_latency_ns: u64,
    /// The device buffer size the stream asked for, in frames; 0 when the
    /// backend chose it or has none (the cause log's slack needs it).
    pub device_buffer_frames: u32,
}

/// The engine's side of a stream: called once per block on the backend's
/// real-time thread. Must not allocate, lock or block (`CLAUDE.md`,
/// "Architecture").
pub trait Process: Send + 'static {
    fn process(&mut self, block: &mut DuplexBlock<'_>);
}

/// Builds the engine's [`Process`] once the stream's actual format is
/// known (before it starts, on the opening thread, where allocation is
/// fine).
pub type ProcessFactory = Box<dyn FnOnce(&StreamFormat) -> Box<dyn Process> + Send>;

/// What a backend reports about a running stream outside the blocks
/// themselves. Called from the backend's threads (the audio thread for
/// `xrun`), so implementations only bump atomics.
pub trait StreamEvents: Send + Sync + 'static {
    /// A gap in the output timeline: the device ran out of audio.
    fn xrun(&self);
    /// An error the API reported; the stream may or may not continue.
    fn stream_error(&self, message: &str);
    /// The API ended the stream for good (the server went away, the
    /// device vanished): no more blocks will come.
    #[allow(dead_code)] // cpal reports every failure as an error; JACK will call it.
    fn shutdown(&self, reason: &str);
}

/// The engine's monotonic block/frame clock: advanced once per block by
/// whichever stream is running, never reset, so it keeps counting across
/// stream rebuilds. One writer (the running stream's callback; the engine
/// drops the old stream before opening a new one), any number of readers.
/// Frame-stamped take timing builds on it.
#[derive(Default)]
pub struct FrameClock {
    blocks: AtomicU64,
    frames: AtomicU64,
}

impl FrameClock {
    /// Audio thread, once per block: returns `(block_index, first_frame)`
    /// for a block of `frames` and advances past it. Plain load/store, not
    /// a read-modify-write: there is one writer.
    pub fn advance(&self, frames: usize) -> (u64, u64) {
        let block = self.blocks.load(Ordering::Relaxed);
        let first = self.frames.load(Ordering::Relaxed);
        self.frames.store(first + frames as u64, Ordering::Relaxed);
        // Release: a reader that sees the new block count sees its frames.
        self.blocks.store(block + 1, Ordering::Release);
        (block, first)
    }

    /// Blocks processed so far.
    pub fn blocks(&self) -> u64 {
        self.blocks.load(Ordering::Acquire)
    }

    /// The block count itself, for a wait that only needs to see the
    /// callback move (`audio::wait_while_callback_runs`).
    pub fn block_counter(&self) -> &AtomicU64 {
        &self.blocks
    }

    /// Output frames processed so far: the index the next block starts at.
    #[allow(dead_code)] // the tests and the fake backend read it.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }
}

/// Where one stream of frames (the output's, or one capture device's)
/// sits on the wall clock (`live_events::now_ns`): the time its frame 0
/// was heard (output) or captured (input), so frames of two streams map
/// onto each other through it (`take_timing`). One writer (the thread
/// that runs the stream) feeds it an observation per block; readers get
/// the estimate. Lock-free and allocation-free.
///
/// Each observation is `wall - frame * 1e9 / rate`, which only moves by
/// scheduling jitter and slow clock drift; a running average (1/16 per
/// block) smooths the jitter. A jump past [`FrameTiming::RESET_NS`] (an
/// xrun, a dropped capture block, a rebuilt stream at another rate) is a
/// new timeline and replaces the estimate outright.
///
/// The writer also runs a `clock_drift::DriftEstimator`, whose line --
/// the stream's actual rate -- is published here too (`publish_fit`,
/// `fit`). A capture device's reported latency wanders too slowly for
/// that average, so its writer sets the estimate itself once it has a
/// line (`set_frame0`, from `clock_drift::CaptureLatency`), and only
/// observes until then or while the line is stale.
#[derive(Debug)]
pub struct FrameTiming {
    frame0_ns: std::sync::atomic::AtomicI64,
    valid: std::sync::atomic::AtomicBool,
    fit: DriftCell,
}

impl Default for FrameTiming {
    fn default() -> Self {
        Self {
            frame0_ns: std::sync::atomic::AtomicI64::new(0),
            valid: std::sync::atomic::AtomicBool::new(false),
            fit: DriftCell::default(),
        }
    }
}

impl FrameTiming {
    /// An observation this far from the estimate starts a new one.
    pub const RESET_NS: i64 = 5_000_000;

    /// Writer, once per block: frame `frame` was heard (or captured) at
    /// `wall_ns`.
    pub fn observe(&self, frame: u64, wall_ns: i64, sample_rate: u32) {
        let x = wall_ns - frames_to_ns(frame, sample_rate);
        let estimate = if self.valid.load(Ordering::Relaxed) {
            let current = self.frame0_ns.load(Ordering::Relaxed);
            if (x - current).abs() > Self::RESET_NS {
                x
            } else {
                current + (x - current) / 16
            }
        } else {
            x
        };
        self.frame0_ns.store(estimate, Ordering::Relaxed);
        self.valid.store(true, Ordering::Release);
    }

    /// Writer, instead of `observe`: frame 0 was heard or captured at
    /// `frame0_ns`, as estimated elsewhere. A later `observe` averages on
    /// from it.
    pub fn set_frame0(&self, frame0_ns: i64) {
        self.frame0_ns.store(frame0_ns, Ordering::Relaxed);
        self.valid.store(true, Ordering::Release);
    }

    /// Writer: the stream's latest drift line.
    pub(crate) fn publish_fit(&self, fit: &DriftFit) {
        self.fit.publish(fit);
    }

    /// The stream's measured line (rate and position on the wall clock);
    /// `None` until a first quarter second was observed.
    pub(crate) fn fit(&self) -> Option<DriftFit> {
        self.fit.read()
    }

    /// When frame 0 was heard or captured; `None` before the first block.
    pub fn frame0_ns(&self) -> Option<i64> {
        self.valid
            .load(Ordering::Acquire)
            .then(|| self.frame0_ns.load(Ordering::Relaxed))
    }
}

/// `frames` at `sample_rate` in whole nanoseconds (rounded down).
pub fn frames_to_ns(frames: u64, sample_rate: u32) -> i64 {
    (frames as i128 * 1_000_000_000 / sample_rate.max(1) as i128) as i64
}

/// What the engine asks [`AudioBackend::open`] for. The backend may
/// clamp either value to what the device supports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StreamRequest {
    pub sample_rate: u32,
    /// Frames per block; `None` = the device's default.
    pub buffer_frames: Option<u32>,
}

/// A stream's actual format, fixed for its lifetime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    pub sample_rate: u32,
    pub out_channels: usize,
    /// Rates the device advertises; the Audio popup only offers rates
    /// inside it.
    pub rate_range: (u32, u32),
}

/// Everything [`AudioBackend::open`] needs from the engine.
pub struct StreamCallbacks {
    pub make_process: ProcessFactory,
    pub events: Arc<dyn StreamEvents>,
    pub clock: Arc<FrameClock>,
}

/// One output device, as a backend lists it.
#[derive(Clone, Debug)]
#[allow(dead_code)] // the channel names are for the input dialog once inputs come in-block.
pub struct DeviceInfo {
    pub name: String,
    /// Input channel names, when inputs arrive in the block; empty when
    /// they come through per-device captures (listed by
    /// `AudioInputBackend::list_sources` instead).
    pub input_channels: Vec<String>,
    pub output_channels: Vec<String>,
    pub rate_range: (u32, u32),
    /// The rate this backend would pick for this device by default.
    pub preferred_rate: u32,
}

/// How a backend delivers live input to the engine.
pub enum InputDelivery {
    /// In every [`DuplexBlock`], on the output's clock.
    #[allow(dead_code)] // the JACK backend's; only the fake reports it yet.
    InBlock,
    /// Through per-device captures opened via this input backend, each
    /// with its own thread and rings (`audio_input::InputCapture`).
    PerDeviceCapture(Arc<dyn AudioInputBackend>),
}

/// A running (or stopped) stream; dropping it closes it, joining its
/// callback thread, so no block runs after the drop returns.
pub trait AudioStream {
    fn format(&self) -> &StreamFormat;
    /// Frames per block as actually observed; `None` before the first.
    fn observed_block_frames(&self) -> Option<u32>;
    /// The most recent block's reported output latency, in ns.
    #[allow(dead_code)] // a diagnostic: takes read it per block, from `DuplexBlock`.
    fn output_latency_ns(&self) -> u64;
    /// (Re)starts calling the process callback.
    fn start(&mut self) -> Result<(), String>;
    /// Stops calling it until the next `start`.
    #[allow(dead_code)] // the engine closes streams by dropping them.
    fn stop(&mut self) -> Result<(), String>;
    /// The context the engine's helper threads join to run in this
    /// stream's real-time class; its generation is newer than the previous
    /// stream's.
    fn worker_context(&self) -> WorkerContext;
}

/// One platform audio API (see the module doc).
pub trait AudioBackend {
    fn name(&self) -> &'static str;
    /// The output devices this backend can open; the first is the one
    /// `open` uses.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String>;
    /// Opens (but doesn't start) a stream on the first device. The engine
    /// keeps at most one stream open at a time.
    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String>;
    fn inputs(&self) -> InputDelivery;
}

/// The backend the app runs on.
pub fn default_backend() -> Box<dyn AudioBackend> {
    Box::new(cpal_pulse::CpalPulseBackend::new())
}

/// The default backend's input capture, for when no engine could be
/// opened (inputs can still be listed).
pub fn default_input_backend() -> Arc<dyn AudioInputBackend> {
    cpal_pulse::CpalPulseBackend::input_backend()
}

/// Calls `process` with one block stamped on `clock`: the one place a
/// backend turns its callback into a [`DuplexBlock`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_block(
    process: &mut dyn Process,
    clock: &FrameClock,
    inputs: &[&[f32]],
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    callback_ns: u64,
    output_latency_ns: u64,
    input_latency_ns: u64,
    device_buffer_frames: u32,
) {
    let frames = output.len() / out_channels.max(1);
    let (block_index, first_frame) = clock.advance(frames);
    process.process(&mut DuplexBlock {
        inputs,
        output,
        out_channels,
        frames,
        sample_rate,
        block_index,
        first_frame,
        callback_ns,
        output_latency_ns,
        input_latency_ns,
        device_buffer_frames,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_clock_stamps_each_block_where_the_last_one_ended() {
        let clock = FrameClock::default();
        assert_eq!(clock.advance(256), (0, 0));
        assert_eq!(clock.advance(100), (1, 256));
        assert_eq!(clock.advance(512), (2, 356));
        assert_eq!((clock.blocks(), clock.frames()), (3, 868));
    }

    #[test]
    fn frame_timing_smooths_jitter_and_restarts_on_a_jump() {
        let timing = FrameTiming::default();
        assert_eq!(timing.frame0_ns(), None);
        let rate = 48_000;
        // Steady blocks: exact.
        for block in 0..10u64 {
            let frame = block * 480;
            timing.observe(frame, 1_000_000 + frames_to_ns(frame, rate), rate);
        }
        assert_eq!(timing.frame0_ns(), Some(1_000_000));
        // One late wakeup moves it by a sixteenth only.
        timing.observe(4800, 1_000_000 + frames_to_ns(4800, rate) + 160_000, rate);
        assert_eq!(timing.frame0_ns(), Some(1_010_000));
        // A new timeline (a dropped block): taken over at once.
        timing.observe(5280, 50_000_000 + frames_to_ns(5280, rate), rate);
        assert_eq!(timing.frame0_ns(), Some(50_000_000));
    }
}
