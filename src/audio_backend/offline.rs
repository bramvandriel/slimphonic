//! A stream with no device: its own thread pumps blocks through the
//! engine's [`Process`] as fast as it can and hands each finished block to
//! an [`OfflineSink`], which decides when to stop. What an export renders
//! on (`audio::render`); the non-test sibling of `fake`.
//!
//! [`OfflineStream::set_paced`] makes it sleep to the wall clock, one second
//! of audio per second, for a plugin that only runs in real time.
//!
//! The thread is not real-time (normal priority; the sink may block on
//! file I/O) but sets the same denormal mode as a device's callback
//! thread, so a render computes what playback computes. Callback times are
//! synthetic (the frames rendered so far, `frames_to_ns`), the output
//! latency is 0 and there are no inputs.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::worker_context::{next_generation, WorkerContext, WorkerContextKind};

use super::{
    frames_to_ns, run_block, AudioBackend, AudioStream, BlockTiming, DeviceInfo, ExtraOutputs,
    FrameClock, Process, StreamCallbacks, StreamFormat, StreamRequest,
};
use crate::audio_input::AudioInputBackend;

/// What the sink wants after a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfflineFlow {
    Continue,
    Stop,
}

/// Receives every rendered block on the render thread, right after the
/// engine filled it.
pub trait OfflineSink: Send + 'static {
    /// `output` is interleaved, `out_channels` wide.
    fn block(&mut self, output: &[f32], out_channels: usize) -> OfflineFlow;
}

/// Frames per block when the request leaves it to the device.
pub const DEFAULT_BLOCK_FRAMES: u32 = 512;

/// See the module doc. `start` spawns the thread; dropping the stream asks
/// it to stop and joins it, so no block runs after the drop returns.
pub struct OfflineStream {
    format: StreamFormat,
    block_frames: u32,
    /// The process and sink until `start` moves them onto the thread.
    pending: Option<(Box<dyn Process>, Box<dyn OfflineSink>)>,
    clock: Arc<FrameClock>,
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    observed: Arc<AtomicU32>,
    worker_context: WorkerContext,
    paced: bool,
    thread: Option<JoinHandle<()>>,
}

impl OfflineStream {
    /// A stereo stream at the requested rate and block size; the engine's
    /// process is built here, on the opening thread, as a device's is.
    pub fn open(
        request: StreamRequest,
        callbacks: StreamCallbacks,
        sink: Box<dyn OfflineSink>,
    ) -> Self {
        let rate = request.sample_rate.max(1);
        let format = StreamFormat {
            sample_rate: rate,
            out_channels: 2,
            rates: vec![rate],
            rate_fixed_by_server: false,
        };
        let process = (callbacks.make_process)(&format);
        Self {
            format,
            block_frames: request.buffer_frames.unwrap_or(DEFAULT_BLOCK_FRAMES).max(1),
            pending: Some((process, sink)),
            clock: callbacks.clock,
            stop: Arc::new(AtomicBool::new(false)),
            finished: Arc::new(AtomicBool::new(false)),
            observed: Arc::new(AtomicU32::new(0)),
            // An export is not real time: the Test kind never asks the OS for it.
            worker_context: WorkerContext::new(next_generation(), WorkerContextKind::Test),
            paced: false,
            thread: None,
        }
    }

    /// Whether the thread paces itself at 1x (before `start`).
    pub fn set_paced(&mut self, paced: bool) {
        self.paced = paced;
    }

    /// Set once the thread has ended, whatever ended it (the sink, a stop
    /// request, a panic in the sink).
    pub fn finished_flag(&self) -> Arc<AtomicBool> {
        self.finished.clone()
    }
}

impl AudioStream for OfflineStream {
    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn backend_threads(&self) -> usize {
        0
    }

    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn observed_block_frames(&self) -> Option<u32> {
        match self.observed.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let Some((mut process, mut sink)) = self.pending.take() else {
            return Err("an offline stream runs once".to_string());
        };
        let (clock, stop, finished, observed) = (
            self.clock.clone(),
            self.stop.clone(),
            self.finished.clone(),
            self.observed.clone(),
        );
        let paced = self.paced;
        let (frames, channels, rate) = (
            self.block_frames as usize,
            self.format.out_channels,
            self.format.sample_rate,
        );
        // no settings on this thread: renders audio
        let thread = std::thread::Builder::new()
            .name("slimphonic-render".to_string())
            .spawn(move || {
                crate::rt_priority::enable_flush_denormals();
                let mut output = vec![0.0f32; frames * channels];
                let begun = std::time::Instant::now();
                let mut done = 0u64;
                // The engine catches its own panics per block; this one
                // catches the sink's, so `finished` is always set.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    while !stop.load(Ordering::Acquire) {
                        let callback_ns = frames_to_ns(clock.frames(), rate) as u64;
                        run_block(
                            &mut *process,
                            &clock,
                            &mut output,
                            channels,
                            rate,
                            BlockTiming {
                                callback_ns,
                                ..BlockTiming::default()
                            },
                            ExtraOutputs::empty(),
                        );
                        observed.store(frames as u32, Ordering::Relaxed);
                        if sink.block(&output, channels) == OfflineFlow::Stop {
                            break;
                        }
                        done += frames as u64;
                        if paced {
                            let due = begun + Duration::from_secs_f64(done as f64 / rate as f64);
                            // Short sleeps so a stop request is heard promptly.
                            while !stop.load(Ordering::Acquire) {
                                let left = due.saturating_duration_since(Instant::now());
                                if left.is_zero() {
                                    break;
                                }
                                std::thread::sleep(left.min(Duration::from_millis(20)));
                            }
                        }
                    }
                }));
                finished.store(true, Ordering::Release);
            })
            .map_err(|e| format!("could not start the render thread: {e}"))?;
        self.thread = Some(thread);
        Ok(())
    }

    /// Ends the thread for good (an offline stream doesn't restart).
    fn stop(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        Ok(())
    }
}

impl Drop for OfflineStream {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// A backend for a run with no sound device (`--self-test`): one "no device" output whose
/// stream renders a single block and ends. The engine only needs it to exist, since a render
/// opens its own [`OfflineStream`]. Nothing else constructs it: neither `AutoBackend`, the
/// Audio popup nor `SLIMPHONIC_BACKEND` offers it.
pub struct HeadlessBackend;

struct StopAtOnce;

impl OfflineSink for StopAtOnce {
    fn block(&mut self, _output: &[f32], _out_channels: usize) -> OfflineFlow {
        OfflineFlow::Stop
    }
}

impl AudioBackend for HeadlessBackend {
    fn name(&self) -> &'static str {
        "headless"
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        Ok(vec![DeviceInfo {
            name: "no device".to_string(),
            rates: vec![48_000],
            preferred_rate: 48_000,
        }])
    }

    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        Ok(Box::new(OfflineStream::open(
            request,
            callbacks,
            Box::new(StopAtOnce),
        )))
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        None
    }

    fn startup_buffer(&self) -> Option<u32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::fake::{CountingEvents, Recorder, RecordingProcess};

    /// Stops after `blocks` blocks, keeping the last one.
    struct CountingSink {
        blocks: usize,
        seen: Arc<std::sync::Mutex<Vec<f32>>>,
    }

    impl OfflineSink for CountingSink {
        fn block(&mut self, output: &[f32], _out_channels: usize) -> OfflineFlow {
            *self.seen.lock().unwrap() = output.to_vec();
            self.blocks -= 1;
            if self.blocks == 0 {
                OfflineFlow::Stop
            } else {
                OfflineFlow::Continue
            }
        }
    }

    fn open(blocks: usize) -> (OfflineStream, Arc<Recorder>, Arc<FrameClock>) {
        let recorder = Arc::new(Recorder::default());
        let clock = Arc::new(FrameClock::default());
        let for_process = recorder.clone();
        let stream = OfflineStream::open(
            StreamRequest {
                sample_rate: 48_000,
                buffer_frames: Some(64),
            },
            StreamCallbacks {
                make_process: Box::new(move |_| Box::new(RecordingProcess(for_process))),
                events: Arc::new(CountingEvents::default()),
                clock: clock.clone(),
            },
            Box::new(CountingSink {
                blocks,
                seen: Default::default(),
            }),
        );
        (stream, recorder, clock)
    }

    #[test]
    fn the_thread_pumps_until_the_sink_stops_it_on_the_shared_clock() {
        let (mut stream, recorder, clock) = open(5);
        assert!(!stream.finished_flag().load(Ordering::Acquire));
        stream.start().unwrap();
        let finished = stream.finished_flag();
        while !finished.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert_eq!(recorder.blocks.load(Ordering::Relaxed), 5);
        assert_eq!((clock.blocks(), clock.frames()), (5, 320));
        assert_eq!(stream.observed_block_frames(), Some(64));
        assert!(stream.start().is_err(), "runs once");
    }

    #[test]
    fn a_paced_stream_takes_as_long_as_the_audio_it_renders() {
        // 30 blocks of 64 frames at 48 kHz is 40 ms of audio.
        let (mut stream, _recorder, _clock) = open(30);
        stream.set_paced(true);
        let begun = Instant::now();
        stream.start().unwrap();
        let finished = stream.finished_flag();
        while !finished.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert!(
            begun.elapsed() >= Duration::from_millis(36),
            "paced to the wall clock, took {:?}",
            begun.elapsed()
        );
    }

    #[test]
    fn dropping_a_running_stream_stops_and_joins_its_thread() {
        let (mut stream, recorder, _clock) = open(usize::MAX);
        stream.start().unwrap();
        let finished = stream.finished_flag();
        drop(stream);
        assert!(finished.load(Ordering::Acquire));
        let blocks = recorder.blocks.load(Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(
            recorder.blocks.load(Ordering::Relaxed),
            blocks,
            "no block after the drop"
        );
    }
}
