//! The audio backend seam (`plans/20260927.JackAndRecordingRobustness.md`
//! sections 8a-8c): everything that talks to a platform audio API sits
//! behind [`AudioBackend`], so the engine (`audio::mix_callback` and
//! everything it calls), the tracks, takes and UI never name one.
//!
//! The shape is the one every pro-audio API shares: one callback per
//! block, on the API's own real-time thread, handed a [`DuplexBlock`]
//! with its output to fill. The engine
//! supplies that callback as a [`Process`].
//!
//! Inputs do not travel in the block: a backend hands out per-device
//! captures with their own threads and rings (`audio_input::InputCapture`,
//! such as the libpulse capture) through [`AudioBackend::inputs`].
//!
//! Backends: [`cpal::CpalBackend`] (cpal output, input capture through
//! libpulse on Linux and WASAPI on Windows, [`no_inputs::NoInputs`]
//! elsewhere; the default) and, in
//! tests, [`fake::FakeBackend`] (blocks pumped by the test itself, no
//! sound server). [`offline::OfflineStream`] is no backend but a stream of
//! its own: an export renders on it, as fast as it can, with no device.
//! Platform `#[cfg]`s belong in the backend files and `src/platform/`,
//! nowhere else.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::audio_input::AudioInputBackend;
use crate::clock_drift::{DriftCell, DriftFit};
use crate::platform::os::Os;
use crate::settings::{BackendSetting, StoredId};

#[cfg(windows)]
mod asio;
pub mod auto;
pub mod cpal;
#[cfg(test)]
pub mod fake;
#[cfg(target_os = "linux")]
pub mod jack;
pub mod no_inputs;
pub mod offline;
#[cfg(target_os = "linux")]
pub mod pulse_input;
#[cfg(target_os = "linux")]
pub(crate) mod pulse_volume;
#[cfg(windows)]
mod wasapi_input;
pub(crate) mod worker_context;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use pulse_input::{record_read_stamps, ReadStamp};
use worker_context::WorkerContext;

/// One block, as the backend hands it to [`Process::process`] on its
/// real-time thread.
pub struct DuplexBlock<'a> {
    /// The output, interleaved, `frames * out_channels` samples, to be
    /// fully written. Interleaved because the whole engine is.
    pub output: &'a mut [f32],
    pub out_channels: usize,
    pub frames: usize,
    pub sample_rate: u32,
    /// The frame clock's index of this block's first output frame.
    pub first_frame: u64,
    /// When the callback started, on `live_events::now_ns`'s clock: with
    /// `output_latency_ns`, when this block's first frame is heard.
    pub callback_ns: u64,
    /// From the callback's start until this block's first frame is
    /// heard, as the API reports it.
    pub output_latency_ns: u64,
    /// The device buffer size the stream asked for, in frames; 0 when the
    /// backend chose it or has none (the cause log's slack needs it).
    pub device_buffer_frames: u32,
    /// When the backend needs this block's output back, on
    /// `platform::clock::now_ns`'s clock (JACK knows it); `None` when it
    /// does not (cpal).
    pub deadline_ns: Option<u64>,
    /// Nanoseconds the backend spent delivering inputs to the engine before
    /// calling `process`; 0 when it delivers none.
    pub capture_ns: u64,
    /// Mono buffers for the hardware outputs beyond the main pair, already zeroed.
    pub extra_outputs: ExtraOutputs<'a>,
}

/// The most hardware outputs besides the main pair a stream carries: a fixed capacity so a
/// block's list is built on the audio thread without allocating.
pub const MAX_EXTRA_OUTPUTS: usize = 32;

/// One extra output's buffer for one block.
pub struct ExtraBuffer<'a> {
    /// The slot the engine addresses this output by.
    pub slot: u32,
    /// `frames` samples, zero-filled by the backend before `process`.
    pub samples: &'a mut [f32],
}

/// The extra outputs of one block: planar mono buffers, at most [`MAX_EXTRA_OUTPUTS`].
pub struct ExtraOutputs<'a> {
    buffers: [Option<ExtraBuffer<'a>>; MAX_EXTRA_OUTPUTS],
    len: usize,
}

impl<'a> ExtraOutputs<'a> {
    pub fn empty() -> Self {
        Self {
            buffers: std::array::from_fn(|_| None),
            len: 0,
        }
    }

    /// Adds `samples` (zeroed here) as `slot`'s buffer; `false` when the list is full.
    pub fn push(&mut self, slot: u32, samples: &'a mut [f32]) -> bool {
        if self.len == MAX_EXTRA_OUTPUTS {
            return false;
        }
        samples.fill(0.0);
        self.buffers[self.len] = Some(ExtraBuffer { slot, samples });
        self.len += 1;
        true
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut ExtraBuffer<'a>> {
        self.buffers[..self.len].iter_mut().flatten()
    }

    /// The buffer of `slot`, when the backend carries it.
    pub fn slot_mut(&mut self, slot: u32) -> Option<&mut [f32]> {
        self.iter_mut()
            .find(|b| b.slot == slot)
            .map(|b| &mut *b.samples)
    }
}

/// One extra hardware output the engine asks a stream for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraOutput {
    pub slot: u32,
    /// What the backend calls the port (sanitised by the backend).
    pub name: String,
    /// The backend's port names this output connects to.
    pub links: Vec<String>,
}

/// One hardware output device with the backend's port names it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    pub ports: Vec<String>,
}

/// What a backend knows about one block's timing, for [`run_block`].
#[derive(Clone, Copy, Default)]
pub(crate) struct BlockTiming {
    pub callback_ns: u64,
    pub output_latency_ns: u64,
    pub device_buffer_frames: u32,
    pub deadline_ns: Option<u64>,
    pub capture_ns: u64,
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
    /// The server or device went away; the stream is dead and the engine
    /// should rebuild it. Never allocates (a server's shutdown callback
    /// runs on a thread that may not).
    fn shutdown(&self, reason: &str);
    /// The stream wants to be reopened (e.g. the server changed its rate).
    /// Never allocates.
    fn reset_requested(&self, reason: &str);
    /// The output latency changed; the timing fit must not read the step
    /// as drift. Never allocates.
    fn latency_changed(&self);
    /// The server entered (`true`) or left freewheel mode, where blocks run as fast as the
    /// CPU allows and the wall clock says nothing about frames. Never allocates.
    fn freewheel(&self, _on: bool) {}
    /// A capture device delivered into the callback could not be fed this cycle (its lock
    /// was busy). Counts; never allocates.
    fn input_feed_missed(&self) {}
}

/// The `reset_requested` reason a backend gives when its output device is gone for good; the
/// watchdog words its Status line for it and keeps retrying on the current default device.
pub const OUTPUT_DEVICE_LOST: &str = "output device not available";

/// Why a low-latency driver was given up. As the error of an open: it missed a time limit and is
/// not opened again in this run.
pub fn driver_stopped_responding(name: &str) -> String {
    format!("{name} stopped responding.")
}

/// The rates of [`crate::audio::KNOWN_SAMPLE_RATES`] inside any of the device's `(min, max)`
/// ranges (WASAPI lists one per rate, PipeWire one wide range), ascending, once; the lowest
/// minimum when none is, so a device always offers something.
pub fn known_rates_in_ranges(ranges: &[(u32, u32)]) -> Vec<u32> {
    let mut rates: Vec<u32> = crate::audio::KNOWN_SAMPLE_RATES
        .into_iter()
        .filter(|r| ranges.iter().any(|(min, max)| (min..=max).contains(&r)))
        .collect();
    rates.sort_unstable();
    if rates.is_empty() {
        rates.extend(ranges.iter().map(|(min, _)| *min).min());
    }
    rates
}

/// Why a backend asked for a rebuild, written from a backend thread and
/// taken by the GUI. A fixed byte array rather than a `String`: a JACK
/// shutdown callback runs on a thread that may not allocate. Written by
/// one thread at a time in practice; a racing pair could interleave bytes,
/// which only garbles a message printed once.
pub struct RebuildReason {
    bytes: [std::sync::atomic::AtomicU8; Self::CAPACITY],
    len: std::sync::atomic::AtomicUsize,
}

impl Default for RebuildReason {
    fn default() -> Self {
        Self {
            bytes: std::array::from_fn(|_| std::sync::atomic::AtomicU8::new(0)),
            len: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl RebuildReason {
    pub const CAPACITY: usize = 96;

    /// Any thread, no allocation: stores `reason`, cut to the capacity at
    /// a character boundary.
    pub fn set(&self, reason: &str) {
        let mut n = reason.len().min(Self::CAPACITY);
        while !reason.is_char_boundary(n) {
            n -= 1;
        }
        for (cell, byte) in self.bytes.iter().zip(&reason.as_bytes()[..n]) {
            cell.store(*byte, Ordering::Relaxed);
        }
        self.len.store(n, Ordering::Release);
    }

    /// GUI: the stored reason, cleared by the read.
    pub fn take(&self) -> Option<String> {
        let n = self.len.swap(0, Ordering::Acquire);
        if n == 0 {
            return None;
        }
        let bytes: Vec<u8> = self.bytes[..n]
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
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

    /// Writer: the next observation starts a new estimate (the output
    /// latency stepped, which is not drift).
    pub fn restart(&self) {
        self.valid.store(false, Ordering::Release);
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
    /// Rates the Audio popup offers, ascending and never empty.
    pub rates: Vec<u32>,
    /// The server dictates the rate (JACK): the popup shows it read-only.
    pub rate_fixed_by_server: bool,
}

/// Everything [`AudioBackend::open`] needs from the engine.
pub struct StreamCallbacks {
    pub make_process: ProcessFactory,
    pub events: Arc<dyn StreamEvents>,
    pub clock: Arc<FrameClock>,
}

/// One output device, as a backend lists it.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    /// Rates this device offers, ascending and never empty.
    pub rates: Vec<u32>,
    /// The rate this backend would pick for this device by default.
    pub preferred_rate: u32,
}

/// A running (or stopped) stream; dropping it closes it, joining its
/// callback thread, so no block runs after the drop returns.
pub trait AudioStream {
    fn format(&self) -> &StreamFormat;
    /// Frames per block as actually observed; `None` before the first.
    fn observed_block_frames(&self) -> Option<u32>;
    /// (Re)starts calling the process callback.
    fn start(&mut self) -> Result<(), String>;
    /// Stops calling it until the next `start`.
    fn stop(&mut self) -> Result<(), String>;
    /// The context the engine's helper threads join to run in this
    /// stream's real-time class; its generation is newer than the previous
    /// stream's.
    fn worker_context(&self) -> WorkerContext;
    /// The priority this backend's callback settles at, when its workers must wait for it and
    /// match it (JACK): `None` for a backend whose workers use the role constants (cpal).
    fn callback_priority(&self) -> Option<Arc<worker_context::CallbackPriority>> {
        None
    }
    /// Threads the backend keeps busy every block besides the callback (a
    /// PipeWire data loop), which the graph cap leaves cores for.
    fn backend_threads(&self) -> usize;
    /// The server runs faster than real time (JACK freewheel): no take may start and the
    /// timing fit pauses.
    fn freewheeling(&self) -> bool {
        false
    }
    /// Asks the server for a block size without a rebuild (JACK's `jack_set_buffer_size`).
    /// `Ok(true)`: applied here, no rebuild needed. `Ok(false)`: only a rebuild at the new
    /// size changes it (the default). `Err`: the server refused.
    fn request_buffer_frames(&mut self, _frames: Option<u32>) -> Result<bool, String> {
        Ok(false)
    }
    /// Whether `request_buffer_frames` applies a request itself, read without applying one.
    fn applies_buffer_requests(&self) -> bool {
        false
    }
    /// Whether this stream holds a quantum it forced on the server (until it closes).
    fn buffer_force_active(&self) -> bool {
        false
    }
    /// Sets the hardware outputs beside the main pair (replacing the previous set). Only JACK
    /// carries them; they outlive a rebuild. `Err` when some could not be made.
    fn set_extra_outputs(&mut self, _outputs: &[ExtraOutput]) -> Result<(), ExtraOutputsError> {
        Err(ExtraOutputsError::Unsupported)
    }
    /// The buffer size in force when `asked` was requested: a driver takes only some sizes.
    fn taken_buffer_frames(&self, asked: Option<u32>) -> Option<u32> {
        asked
    }
    /// Whether the main outputs still reach anything. The GUI asks about once a second, never
    /// the callback; a backend whose output is a device rather than links has nothing to check.
    fn output_links(&self) -> OutputLinks {
        OutputLinks::Unchecked
    }
    /// Whether the system's default output is now another device than this stream's, and nothing
    /// else will report it. The GUI asks about once a second, never the callback.
    fn default_moved_away(&self) -> bool {
        false
    }
    /// The hardware the main outputs are linked to as "<device>: <port>, <port>"; `None` when
    /// the backend has no links to read (it then names its device). GUI thread.
    fn output_hardware(&self) -> Option<String> {
        None
    }
    /// The sound server's name for its default output, for a stream that only knows it plays
    /// "the default device". Asks the server: GUI thread, not every frame.
    fn default_sink_description(&self) -> Option<String> {
        None
    }
    /// Links the main outputs again: the remembered routing, else the default playback ports.
    /// A refused link is retried until `wait` has passed (zero: one attempt, so the per-frame
    /// check never waits). Main thread.
    fn relink_outputs(&self, _wait: std::time::Duration) -> Relink {
        Relink::Unsupported
    }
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
    /// Where this backend's live inputs are listed and opened (per-device
    /// captures, each with its own thread and rings); `None` for a backend
    /// with no inputs.
    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>>;
    /// The hardware outputs this backend could link an extra output to, grouped by device;
    /// empty when it has none to offer.
    fn outputs(&self) -> Vec<OutputDevice> {
        Vec::new()
    }
    /// The block size the engine first asks for; `None` lets the backend
    /// follow its server or device (what a JACK quantum does).
    fn startup_buffer(&self) -> Option<u32>;
    /// Which backend runs and why, for the Audio popup, the `[smoke]` line
    /// and the cost log.
    fn report(&self) -> auto::BackendReport {
        auto::BackendReport {
            backend: self.name().to_string(),
            preferred: self.name().to_string(),
            ..Default::default()
        }
    }
    /// Forgets a fallback: the next open tries the preferred backend again, under `Auto`.
    fn retry_preferred(&mut self) {}
    /// Pins or frees the backend choice; the next `open` selects accordingly.
    fn set_policy(&mut self, _policy: auto::BackendPolicy) -> Result<(), String> {
        Err("this backend cannot be switched".to_string())
    }
    /// Pins the selection to the named backend without walking the auto order.
    fn reselect(&mut self, _name: &str) {}
    fn policy(&self) -> auto::BackendPolicy {
        auto::BackendPolicy::Auto
    }
    /// How many times a failure moved the selection to a later backend.
    fn fallback_count(&self) -> u32 {
        0
    }
    /// The installed low-latency drivers, by name.
    fn drivers(&self) -> Vec<String> {
        Vec::new()
    }
    /// The driver the user picked, installed or not.
    fn picked_driver(&self) -> Option<String> {
        None
    }
    /// The next `open` is of this driver, at its own rate.
    fn pick_driver(&mut self, _name: Option<String>) {}
    /// The next `open` takes the driver's own rate, and its preferred size when that is not
    /// the one of the last `open`: the user changed it in the driver's panel.
    fn follow_driver(&mut self) {}
    /// The next `open` fails without moving the selection on.
    fn stay_on_driver(&mut self) {}
    /// The driver running now is lost: the next `open` is of the backend after it, and the
    /// driver is measured again before it plays another time.
    fn give_up_driver(&mut self, _why: &str) {}
}

/// The audio APIs this app can run on: the one spelling of a backend's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendId {
    Cpal,
    Jack,
    /// A low-latency driver on Windows (`asio.rs`).
    Driver,
}

impl BackendId {
    /// What `Auto` tries on `os`, most preferred first, which is also all it has. JACK before
    /// cpal since its A/B passed (Bram, 2026-11-07: switching smooth, no more dropouts than
    /// cpal, strong CPU performance), so a machine with a JACK server runs on it and one
    /// without falls back to cpal with the Status bar saying so. A driver is tried only when
    /// the user picked one.
    pub fn auto_order(os: Os) -> &'static [BackendId] {
        match os {
            Os::Linux => &[BackendId::Jack, BackendId::Cpal],
            Os::Windows => &[BackendId::Driver, BackendId::Cpal],
            Os::MacOs => &[BackendId::Cpal],
        }
    }

    pub fn label(self) -> &'static str {
        self.label_on(Os::CURRENT)
    }

    /// The cpal path is named after the system API under it, as Ardour does: ALSA on Linux (on
    /// a desktop, PipeWire's ALSA layer), WASAPI on Windows.
    fn label_on(self, os: Os) -> &'static str {
        match (self, os) {
            (BackendId::Driver, _) => "Low-latency driver",
            (BackendId::Jack, _) => "JACK",
            (BackendId::Cpal, Os::Windows) => "WASAPI",
            (BackendId::Cpal, Os::Linux | Os::MacOs) => "ALSA",
        }
    }

    /// What this backend's `AudioBackend::name` returns.
    pub fn name(self) -> &'static str {
        match self {
            BackendId::Cpal => cpal::CpalBackend::NAME,
            BackendId::Jack => self.id(),
            BackendId::Driver => self.label(),
        }
    }
}

impl StoredId for BackendId {
    const ALL: &'static [Self] = &[BackendId::Cpal, BackendId::Jack, BackendId::Driver];

    fn id(self) -> &'static str {
        match self {
            BackendId::Cpal => "cpal",
            BackendId::Jack => "jack",
            BackendId::Driver => "driver",
        }
    }
}

/// Why a stream could not carry the hardware outputs beside the main pair.
#[derive(Debug, PartialEq, Eq)]
pub enum ExtraOutputsError {
    /// Only `extra_outputs_need` carries them.
    Unsupported,
    Failed(String),
}

/// What an Audio Output Bus needs on `os`, inside a sentence.
pub fn extra_outputs_need(os: Os) -> &'static str {
    match os {
        Os::Windows => "a low-latency driver",
        Os::Linux | Os::MacOs => BackendId::Jack.label(),
    }
}

impl std::fmt::Display for ExtraOutputsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => write!(f, "needs {}", extra_outputs_need(Os::CURRENT)),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// What a check of the main outputs' links found (`AudioStream::output_links`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLinks {
    /// Nothing to check: the outputs are a device, not links (cpal), or the stream links
    /// nothing itself.
    Unchecked,
    Linked,
    /// No main output port has any link: the stream renders into nothing.
    Lost,
}

/// What `AudioStream::relink_outputs` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relink {
    /// The backend has no links to make.
    Unsupported,
    /// At least one main output is linked; `to` names where, for the Status bar.
    Linked { to: String },
    /// Nothing could be linked; `why` finishes "Audio output is disconnected; ...".
    NotLinked { why: String },
}

/// Parses `SLIMPHONIC_BACKEND` (`None`: unset). A forced `jack` that cannot start is an
/// error, never a fallback: someone who forced it wants to know it is not there.
fn backend_choice(env: Option<&str>, os: Os) -> Result<BackendSetting, String> {
    let Some(value) = env else {
        return Ok(BackendSetting::Auto);
    };
    let offered = BackendSetting::offered(os);
    BackendSetting::from_id(value)
        .filter(|choice| offered.contains(choice))
        .ok_or_else(|| {
            let ids: Vec<_> = offered.iter().map(|s| s.id()).collect();
            format!(
                "SLIMPHONIC_BACKEND={value}: expected one of {}",
                ids.join(", ")
            )
        })
}

/// The policy the process starts with: `SLIMPHONIC_BACKEND` wins, else the saved setting.
/// `forced` says the variable decided. A saved backend `os` lacks runs as Auto.
fn initial_policy(
    env: Option<&str>,
    saved: crate::settings::BackendSetting,
    os: Os,
) -> Result<(auto::BackendPolicy, bool), String> {
    let setting = if env.is_some() {
        backend_choice(env, os)?
    } else if BackendSetting::offered(os).contains(&saved) {
        saved
    } else {
        BackendSetting::Auto
    };
    Ok((setting.policy(), env.is_some()))
}

/// `Auto`'s order as indices into `candidates`: [`BackendId::auto_order`] over those that
/// loaded.
fn auto_order(candidates: &[Box<dyn AudioBackend>], os: Os) -> Vec<usize> {
    BackendId::auto_order(os)
        .iter()
        .filter_map(|id| candidates.iter().position(|c| c.name() == id.name()))
        .collect()
}

/// The backend the app runs on: an [`auto::AutoBackend`] over this OS's candidates, its
/// policy from `SLIMPHONIC_BACKEND` or else the saved Backend setting; the automatic
/// order is [`auto_order`]'s.
pub fn default_backend() -> Result<Box<dyn AudioBackend>, String> {
    let env = std::env::var("SLIMPHONIC_BACKEND").ok();
    let saved = crate::settings::load_backend();
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut, unused_variables))]
    let (mut policy, forced) = initial_policy(env.as_deref(), saved, Os::CURRENT)?;
    #[allow(unused_mut)]
    let mut candidates: Vec<Box<dyn AudioBackend>> = vec![Box::new(cpal::CpalBackend::new())];
    #[allow(unused_mut)]
    let mut unavailable: Vec<(&str, String)> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let kind = jack::ClientKind::for_process();
        let jack_pinned = auto::BackendPolicy::Only(BackendId::Jack.name());
        if forced && policy == jack_pinned {
            // Forced JACK that cannot start is an error, never a fallback.
            let jack = jack::JackBackend::new(kind, true)
                .map_err(|e| format!("SLIMPHONIC_BACKEND={}: {e}", BackendId::Jack.id()))?;
            candidates.push(Box::new(jack));
        } else {
            match jack::JackBackend::without_server_probe(kind, true) {
                // A saved JACK choice with no server up starts on Auto instead of without audio.
                Ok(jack) => {
                    if policy == jack_pinned {
                        if let Err(e) = jack.server_answers() {
                            unavailable.push((BackendId::Jack.name(), e));
                            policy = auto::BackendPolicy::Auto;
                        }
                    }
                    candidates.push(Box::new(jack));
                }
                Err(e) => {
                    unavailable.push((BackendId::Jack.name(), e));
                    policy = auto::BackendPolicy::Auto;
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let drivers = asio::DriverBackend::installed(crate::settings::load_audio_driver());
        // A picked driver that is gone still answers `open`, with why.
        if drivers.drivers().is_empty() && drivers.picked_driver().is_none() {
            let why = crate::texts::text("audio.no_driver").to_string();
            unavailable.push((BackendId::Driver.name(), why));
        } else {
            candidates.push(Box::new(drivers));
        }
    }
    let order = auto_order(&candidates, Os::CURRENT);
    let mut backend = auto::AutoBackend::new(candidates, env)
        .with_auto_order(order)
        .with_policy(policy);
    for (name, error) in unavailable {
        backend = backend.with_unavailable(name, error);
    }
    Ok(Box::new(backend))
}

/// The default backend's input capture, for when no engine could be
/// opened (inputs can still be listed).
pub fn default_input_backend() -> Arc<dyn AudioInputBackend> {
    cpal::CpalBackend::input_backend()
}

/// Calls `process` with one block stamped on `clock`: the one place a
/// backend turns its callback into a [`DuplexBlock`].
pub(crate) fn run_block(
    process: &mut dyn Process,
    clock: &FrameClock,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    timing: BlockTiming,
    extra_outputs: ExtraOutputs<'_>,
) {
    let frames = output.len() / out_channels.max(1);
    let (_, first_frame) = clock.advance(frames);
    process.process(&mut DuplexBlock {
        output,
        out_channels,
        frames,
        sample_rate,
        first_frame,
        callback_ns: timing.callback_ns,
        output_latency_ns: timing.output_latency_ns,
        device_buffer_frames: timing.device_buffer_frames,
        deadline_ns: timing.deadline_ns,
        capture_ns: timing.capture_ns,
        extra_outputs,
    });
}

/// [`run_block`] behind `catch_unwind`: `false` when the block panicked (the caller silences
/// its output and reports the stream dead). A panic must not unwind into the backend's C
/// callback frames.
pub(crate) fn run_block_caught(
    process: &mut dyn Process,
    clock: &FrameClock,
    output: &mut [f32],
    out_channels: usize,
    sample_rate: u32,
    timing: BlockTiming,
    extra_outputs: ExtraOutputs<'_>,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_block(
            process,
            clock,
            output,
            out_channels,
            sample_rate,
            timing,
            extra_outputs,
        );
    }))
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_block_hands_the_timing_struct_to_the_block() {
        struct Probe(Option<(Option<u64>, u64, u64, u64, u32)>);
        impl Process for Probe {
            fn process(&mut self, b: &mut DuplexBlock<'_>) {
                self.0 = Some((
                    b.deadline_ns,
                    b.capture_ns,
                    b.callback_ns,
                    b.output_latency_ns,
                    b.device_buffer_frames,
                ));
            }
        }
        let mut probe = Probe(None);
        let mut output = [0.0f32; 8];
        let timing = BlockTiming {
            callback_ns: 5,
            output_latency_ns: 6,
            device_buffer_frames: 7,
            deadline_ns: Some(1_234),
            capture_ns: 99,
        };
        run_block(
            &mut probe,
            &FrameClock::default(),
            &mut output,
            2,
            48_000,
            timing,
            ExtraOutputs::empty(),
        );
        assert_eq!(probe.0, Some((Some(1_234), 99, 5, 6, 7)));
        run_block(
            &mut probe,
            &FrameClock::default(),
            &mut output,
            2,
            48_000,
            BlockTiming::default(),
            ExtraOutputs::empty(),
        );
        assert_eq!(probe.0, Some((None, 0, 0, 0, 0)));
    }

    #[test]
    fn run_block_caught_reports_a_panicking_block_instead_of_unwinding() {
        struct Panics;
        impl Process for Panics {
            fn process(&mut self, _: &mut DuplexBlock<'_>) {
                panic!("a plugin bug");
            }
        }
        let mut output = [0.0f32; 8];
        let rendered = run_block_caught(
            &mut Panics,
            &FrameClock::default(),
            &mut output,
            2,
            48_000,
            BlockTiming::default(),
            ExtraOutputs::empty(),
        );
        assert!(!rendered);
    }

    #[test]
    fn the_thread_id_channel_takes_the_first_send_without_allocating() {
        let (tx, rx) = crate::rt_priority::tid_channel();
        let before = alloc_counter::thread_alloc_count();
        tx.try_send(7).unwrap();
        assert_eq!(alloc_counter::thread_alloc_count(), before);
        assert_eq!(rx.recv().unwrap(), 7);
    }

    #[test]
    fn extra_outputs_zero_their_buffers_and_stop_at_the_cap() {
        let mut buffers: Vec<Vec<f32>> = (0..=MAX_EXTRA_OUTPUTS).map(|_| vec![1.0; 8]).collect();
        let mut extra = ExtraOutputs::empty();
        let mut refused = 0;
        for (slot, buffer) in buffers.iter_mut().enumerate() {
            if !extra.push(slot as u32 * 2, buffer) {
                refused += 1;
            }
        }
        assert_eq!((extra.len(), refused), (MAX_EXTRA_OUTPUTS, 1));
        assert_eq!(MAX_EXTRA_OUTPUTS, 32);
        assert!(extra
            .slot_mut(6)
            .is_some_and(|b| b.iter().all(|v| *v == 0.0)));
        assert!(
            extra.slot_mut(7).is_none(),
            "slots are the tags, not indices"
        );
    }

    #[test]
    fn cpal_refuses_extra_outputs() {
        // The stream's default is what cpal's stream uses; the backend lists no outputs.
        struct Stub(StreamFormat);
        impl AudioStream for Stub {
            fn format(&self) -> &StreamFormat {
                &self.0
            }
            fn observed_block_frames(&self) -> Option<u32> {
                None
            }
            fn start(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn stop(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn worker_context(&self) -> WorkerContext {
                unreachable!()
            }
            fn backend_threads(&self) -> usize {
                0
            }
        }
        let mut stub = Stub(StreamFormat {
            sample_rate: 48_000,
            out_channels: 2,
            rates: vec![48_000],
            rate_fixed_by_server: false,
        });
        let output = ExtraOutput {
            slot: 1,
            name: "x".to_string(),
            links: Vec::new(),
        };
        assert_eq!(
            stub.set_extra_outputs(&[output]),
            Err(ExtraOutputsError::Unsupported)
        );
        assert!(cpal::CpalBackend::new().outputs().is_empty());
    }

    #[test]
    fn rebuild_reason_round_trips_and_truncates() {
        let reason = RebuildReason::default();
        assert_eq!(reason.take(), None);
        reason.set("server went away");
        assert_eq!(reason.take().as_deref(), Some("server went away"));
        assert_eq!(reason.take(), None);
        // Multi-byte characters are cut whole, never in the middle.
        reason.set(&"é".repeat(100));
        let got = reason.take().unwrap();
        assert_eq!(got.chars().count(), RebuildReason::CAPACITY / 2);
        reason.set(&"x".repeat(500));
        assert_eq!(reason.take().unwrap().len(), RebuildReason::CAPACITY);
    }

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

#[cfg(test)]
mod choice_tests {
    use super::*;

    #[test]
    fn auto_prefers_jack_when_it_loaded_and_cpal_alone_otherwise() {
        let candidates: Vec<Box<dyn AudioBackend>> = vec![
            Box::new(cpal::CpalBackend::new()),
            Box::new(
                fake::FakeBackend::new((48_000, 48_000))
                    .0
                    .named(BackendId::Jack.name()),
            ),
        ];
        assert_eq!(auto_order(&candidates, Os::Linux), vec![1, 0]);
        assert_eq!(auto_order(&candidates[..1], Os::Linux), vec![0]);
    }

    #[test]
    fn every_backend_id_round_trips_and_each_system_offers_its_own() {
        for &id in BackendId::ALL {
            assert_eq!(BackendId::from_id(id.id()), Some(id));
            assert_eq!(
                BackendSetting::from_id(id.id()),
                Some(BackendSetting::Only(id))
            );
        }
        for (os, order) in [
            (Os::Linux, vec![BackendId::Jack, BackendId::Cpal]),
            (Os::Windows, vec![BackendId::Driver, BackendId::Cpal]),
            (Os::MacOs, vec![BackendId::Cpal]),
        ] {
            assert_eq!(BackendId::auto_order(os), order, "{os:?}");
            let offered = BackendSetting::offered(os);
            assert_eq!(offered[0], BackendSetting::Auto);
            let pinned: Vec<_> = order.into_iter().map(BackendSetting::Only).collect();
            assert_eq!(offered[1..], pinned, "{os:?}");
        }
    }

    #[test]
    fn the_cpal_backend_is_labelled_after_each_systems_audio_api() {
        for (os, cpal) in [(Os::Linux, "ALSA"), (Os::Windows, "WASAPI")] {
            assert_eq!(BackendId::Cpal.label_on(os), cpal);
            assert_eq!(BackendId::Jack.label_on(os), "JACK");
        }
    }

    #[test]
    fn an_unsupported_extra_output_names_what_the_system_needs() {
        assert_eq!(extra_outputs_need(Os::Linux), "JACK");
        assert_eq!(extra_outputs_need(Os::Windows), "a low-latency driver");
        let said = ExtraOutputsError::Unsupported.to_string();
        assert_eq!(said, format!("needs {}", extra_outputs_need(Os::CURRENT)));
    }

    #[test]
    fn env_jack_selects_the_jack_backend() {
        assert_eq!(
            backend_choice(Some("jack"), Os::Linux),
            Ok(BackendSetting::Only(BackendId::Jack))
        );
        let err = backend_choice(Some("jack"), Os::Windows).unwrap_err();
        assert!(err.ends_with("expected one of auto, driver, cpal"), "{err}");
    }

    #[test]
    fn an_unknown_env_value_errors_naming_it() {
        let err = backend_choice(Some("alsa2"), Os::Linux).unwrap_err();
        assert!(err.contains("alsa2"), "{err}");
    }

    #[test]
    fn env_cpal_and_unset_both_run_cpal() {
        for (env, choice) in [
            (None, BackendSetting::Auto),
            (Some("auto"), BackendSetting::Auto),
            (Some("cpal"), BackendSetting::Only(BackendId::Cpal)),
        ] {
            assert_eq!(backend_choice(env, Os::Linux), Ok(choice));
        }
    }
}

#[cfg(test)]
mod initial_policy_tests {
    use super::auto::BackendPolicy;
    use super::*;

    #[test]
    fn the_saved_setting_decides_when_the_variable_is_unset() {
        let jack = BackendSetting::Only(BackendId::Jack);
        for (saved, os, policy) in [
            (jack, Os::Linux, jack.policy()),
            (BackendSetting::Auto, Os::Linux, BackendPolicy::Auto),
            // Saved on another system.
            (jack, Os::Windows, BackendPolicy::Auto),
        ] {
            assert_eq!(initial_policy(None, saved, os), Ok((policy, false)));
        }
    }

    #[test]
    fn slimphonic_backend_wins_over_the_saved_setting() {
        let [jack, cpal] = [BackendId::Jack, BackendId::Cpal].map(BackendSetting::Only);
        let policy = |env, saved| initial_policy(Some(env), saved, Os::Linux);
        assert_eq!(policy("jack", cpal), Ok((jack.policy(), true)));
        assert_eq!(policy("auto", jack), Ok((BackendPolicy::Auto, true)));
        assert!(policy("alsa2", jack).is_err());
    }
}
