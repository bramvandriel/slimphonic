//! A running driver stream: the state its callbacks play, the conversion from the engine's
//! samples to the driver's, and the `AudioStream` that owns both.

use std::cell::UnsafeCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::api::{Buffers, DriverError, Instance, SampleType};
use super::callbacks::Slot;
use super::driver_thread::{Barred, DriverThread, Limits};
use crate::audio_backend::cpal::is_timeline_gap;
use crate::audio_backend::worker_context::{next_generation, WorkerContext, WorkerContextKind};
use crate::audio_backend::{
    frames_to_ns, run_block_caught, AudioStream, BlockTiming, ExtraOutputs, FrameClock, Process,
    StreamCallbacks, StreamEvents, StreamFormat, StreamRequest,
};
use crate::platform::rt::{current_thread_id, raise_self_before_handover};
use crate::rt_priority::{
    enable_flush_denormals, raise_audio_thread_priority_async, realtime_disabled, tid_channel,
};

/// What only the buffer callback touches while a slot holds the state.
struct AudioSide {
    process: Box<dyn Process>,
    /// One block, interleaved.
    block: Vec<f32>,
    buffers: Buffers,
    /// Where the thread's id goes in its first callback after a start.
    tid_tx: SyncSender<i32>,
    tid_sent: bool,
    previous_position: Option<u64>,
    trial: Trial,
}

/// How long a driver may go without a callback in its trial.
const SILENCE_LIMIT: Duration = Duration::from_secs(1);

/// Measures a driver's real rate from when it calls back.
#[derive(Default)]
pub struct Trial {
    callbacks: u64,
    from_ns: u64,
}

impl Trial {
    /// One callback at `now_ns`: the rate in Hz, once enough have come to tell. The first four
    /// only settle it; half a second evens out drivers that call back in bursts.
    pub fn callback(&mut self, now_ns: u64, frames: u32) -> Option<u32> {
        if self.callbacks == 4 {
            self.from_ns = now_ns;
        }
        let blocks = self.callbacks.saturating_sub(4);
        self.callbacks += 1;
        let elapsed = now_ns.saturating_sub(self.from_ns);
        (blocks >= 8 && elapsed >= 500_000_000)
            .then(|| (blocks * u64::from(frames) * 1_000_000_000 / elapsed) as u32)
    }
}

pub struct StreamState {
    audio: UnsafeCell<AudioSide>,
    /// Guards `audio`: a driver that calls again before the last call returned is turned away.
    busy: AtomicBool,
    blocks: AtomicU64,
    clock: Arc<FrameClock>,
    pub events: Arc<dyn StreamEvents>,
    sample_rate: u32,
    frames: u32,
    channels: usize,
    output_latency_ns: AtomicU64,
    /// During a trial and until the `start` after it: the engine is not asked for blocks.
    silent: AtomicBool,
    /// The rate a trial found, in Hz; 0 until it has.
    measured: AtomicU32,
    /// Read at open: the answer reads the environment, which the callback must not.
    may_raise: bool,
    /// The `reset_requested` reason, made at open because a callback must not allocate.
    reset_text: String,
}

// SAFETY: `audio` is reached through `busy` alone, or by the owner while no slot holds the
// state; the raw addresses in it are the driver's (see `Buffers`).
unsafe impl Sync for StreamState {}

impl StreamState {
    /// One block into the half-buffer `half`. `position`: the driver's sample count, if it has
    /// one. No allocation, no lock.
    pub fn buffer_switch(&self, half: i32, position: Option<u64>) {
        let callback_ns = crate::live_events::now_ns();
        if self.busy.swap(true, Ordering::Acquire) {
            // The skipped block is an audible gap.
            self.events.xrun();
            return;
        }
        // SAFETY: `busy` was free, so this is the only reference.
        let audio = unsafe { &mut *self.audio.get() };
        self.render(audio, (half & 1) as usize, callback_ns, position);
        self.busy.store(false, Ordering::Release);
    }

    fn render(&self, audio: &mut AudioSide, half: usize, callback_ns: u64, position: Option<u64>) {
        if !audio.tid_sent {
            if self.may_raise {
                raise_self_before_handover();
            }
            let _ = audio.tid_tx.try_send(current_thread_id());
            audio.tid_sent = true;
            enable_flush_denormals();
        }
        if self.silent.load(Ordering::Relaxed) {
            if let Some(rate) = audio.trial.callback(callback_ns, self.frames) {
                self.measured.store(rate, Ordering::Relaxed);
            }
            audio.block.fill(0.0);
        } else {
            self.engine_block(audio, callback_ns, position);
        }
        for (channel, output) in audio.buffers.outputs.iter().enumerate() {
            let samples = audio.block.iter().skip(channel).step_by(self.channels);
            let bytes = self.frames as usize * output.sample_type.bytes();
            // SAFETY: the driver's buffer of `frames` samples, ours until this callback returns.
            let out = unsafe { std::slice::from_raw_parts_mut(output.halves[half], bytes) };
            convert(samples, output.sample_type, out);
        }
        if let Some((driver, output_ready)) = audio.buffers.ready {
            // SAFETY: this is that driver's buffer callback, where the interface places the call.
            unsafe { output_ready(driver) };
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    fn engine_block(&self, audio: &mut AudioSide, callback_ns: u64, position: Option<u64>) {
        if let (Some(now), Some(before)) = (position, audio.previous_position) {
            // The driver's own count, not the clock: healthy drivers call back in bursts.
            let ns = frames_to_ns(now.saturating_sub(before), self.sample_rate) as u64;
            let step = Duration::from_nanos(ns);
            if is_timeline_gap(step, self.frames as usize, self.sample_rate) {
                self.events.xrun();
            }
        }
        audio.previous_position = position;
        let rendered = run_block_caught(
            &mut *audio.process,
            &self.clock,
            &mut audio.block,
            self.channels,
            self.sample_rate,
            BlockTiming {
                callback_ns,
                output_latency_ns: self.output_latency_ns.load(Ordering::Relaxed),
                device_buffer_frames: self.frames,
                deadline_ns: None,
                capture_ns: 0,
            },
            ExtraOutputs::empty(),
        );
        if !rendered {
            audio.block.fill(0.0);
            // No reason: the watchdog then words it as the engine's own error, which it is.
            self.events.shutdown("");
        }
    }

    pub fn reset_requested(&self) {
        self.events.reset_requested(&self.reset_text);
    }

    /// Drivers also announce the rate they already run at, and 0 while their clock is lost.
    pub fn rate_changed(&self, rate: f64) {
        let rate = rate.round() as u32;
        if rate != 0 && rate != self.sample_rate {
            self.reset_requested();
        }
    }
}

/// Writes `samples` as `to`, little-endian, clipped at full scale.
pub fn convert<'a>(samples: impl Iterator<Item = &'a f32>, to: SampleType, out: &mut [u8]) {
    // f64, because an f32 cannot hold 32-bit full scale.
    let samples = samples.map(|s| f64::from(s.clamp(-1.0, 1.0)));
    fn write<const N: usize>(
        out: &mut [u8],
        samples: impl Iterator<Item = f64>,
        bytes: impl Fn(f64) -> [u8; N],
    ) {
        for (cell, sample) in out.as_chunks_mut::<N>().0.iter_mut().zip(samples) {
            *cell = bytes(sample);
        }
    }
    match to {
        SampleType::Int16 => write(out, samples, |s| {
            ((s * f64::from(i16::MAX)).round() as i16).to_le_bytes()
        }),
        SampleType::Int24 => write(out, samples, |s| {
            let [a, b, c, _] = ((s * 8_388_607.0).round() as i32).to_le_bytes();
            [a, b, c]
        }),
        SampleType::Int32 => write(out, samples, |s| {
            ((s * f64::from(i32::MAX)).round() as i32).to_le_bytes()
        }),
        SampleType::Float32 => write(out, samples, |s| (s as f32).to_le_bytes()),
    }
}

pub struct DriverStream {
    format: StreamFormat,
    /// The driver's own buffer size when it was opened.
    pub preferred: u32,
    worker_context: WorkerContext,
    thread: DriverThread,
    slot: &'static Slot,
    /// Freed in `Drop`, or never when the driver hangs.
    state: NonNull<StreamState>,
}

impl DriverStream {
    /// Opens the driver `create` makes, not started. A rate the driver does not take, rate 0
    /// and size `None` become the driver's own; another size becomes the nearest it allows, or
    /// the driver's own when that is no longer `preferred_before`.
    pub fn open(
        name: &str,
        create: impl FnOnce() -> Result<Instance, DriverError> + Send + 'static,
        limits: Limits,
        barred: Barred,
        request: StreamRequest,
        preferred_before: Option<u32>,
        callbacks: StreamCallbacks,
    ) -> Result<Self, String> {
        let mut thread = DriverThread::open(name, create, limits, barred)?;
        let rate = request.sample_rate;
        let prepared = thread.call(move |driver| driver.prepare(rate))?;
        let preferred = prepared.sizes.preferred as u32;
        let changed = preferred_before.is_some_and(|before| before != preferred);
        let asked = request.buffer_frames.filter(|_| !changed);
        let frames = asked.map_or(preferred, |n| prepared.sizes.snap(n));
        let channels = prepared.outputs.len();
        let none_free = DriverError::Own("too many drivers were tried; restart Slimphonic");
        let slot = Slot::take().ok_or_else(|| none_free.text(name))?;
        let buffers = match thread
            .call(move |driver| driver.create_buffers(&prepared.outputs, frames, slot))
        {
            Ok(buffers) => buffers,
            Err(e) => {
                if thread.close() {
                    slot.release();
                }
                return Err(e);
            }
        };
        let sample_rate = prepared.sample_rate;
        eprintln!(
            "Audio output: driver {name}, {channels} channel(s) @ {sample_rate}Hz, \
             buffer {frames}"
        );
        let format = StreamFormat {
            sample_rate,
            out_channels: channels,
            rates: prepared.rates,
            rate_fixed_by_server: false,
        };
        let state = Box::new(StreamState {
            audio: UnsafeCell::new(AudioSide {
                process: (callbacks.make_process)(&format),
                block: vec![0.0; frames as usize * channels],
                buffers,
                tid_tx: tid_channel().0,
                tid_sent: false,
                previous_position: None,
                trial: Trial::default(),
            }),
            busy: AtomicBool::new(false),
            blocks: AtomicU64::new(0),
            clock: callbacks.clock,
            events: callbacks.events,
            sample_rate,
            frames,
            channels,
            // Until the driver has said better, one buffer.
            output_latency_ns: AtomicU64::new(frames_to_ns(frames.into(), sample_rate) as u64),
            silent: AtomicBool::new(false),
            measured: AtomicU32::new(0),
            may_raise: realtime_disabled().is_none(),
            reset_text: format!("{name} asked to be restarted."),
        });
        Ok(Self {
            format,
            preferred,
            worker_context: WorkerContext::new(next_generation(), WorkerContextKind::realtime()),
            thread,
            slot,
            state: NonNull::from(Box::leak(state)),
        })
    }

    pub fn state(&self) -> &StreamState {
        // SAFETY: alive until `Drop`.
        unsafe { self.state.as_ref() }
    }
}

impl AudioStream for DriverStream {
    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn observed_block_frames(&self) -> Option<u32> {
        let state = self.state();
        (state.blocks.load(Ordering::Relaxed) > 0).then_some(state.frames)
    }

    fn taken_buffer_frames(&self, asked: Option<u32>) -> Option<u32> {
        asked.map(|_| self.state().frames)
    }

    fn start(&mut self) -> Result<(), String> {
        // After a trial the driver runs already.
        if self.state().silent.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        self.start_driver(false)
    }

    fn stop(&mut self) -> Result<(), String> {
        let stopped = self.thread.call(|driver| {
            driver.stop();
            Ok(())
        });
        // Whatever the driver answered, no block runs after this returns; a callback that does
        // not come back bars the driver.
        if !self.slot.detach(self.thread.limit) {
            return Err(self.thread.bar());
        }
        stopped
    }

    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn backend_threads(&self) -> usize {
        0
    }
}

impl DriverStream {
    /// Starts the driver, silent, and measures the rate it really runs at: some call back a
    /// quarter too slowly, which distorts everything. It keeps running, silent, until `start`.
    pub fn trial(&mut self, name: &str) -> Result<(), String> {
        self.start_driver(true)?;
        let state = self.state();
        let mut progress = (0, Instant::now());
        let measured = loop {
            std::thread::sleep(Duration::from_millis(2));
            let measured = state.measured.load(Ordering::Relaxed);
            if measured > 0 {
                break measured;
            }
            let blocks = state.blocks.load(Ordering::Relaxed);
            if blocks != progress.0 {
                progress = (blocks, Instant::now());
            } else if progress.1.elapsed() > SILENCE_LIMIT {
                return Err(format!("{name} never started playing and cannot be used."));
            }
        };
        let stated = state.sample_rate;
        if measured.abs_diff(stated) > stated / 10 {
            let measured = (measured + 50) / 100 * 100;
            return Err(format!(
                "{name} runs at {measured} Hz, not the {stated} Hz it reports, and cannot be used."
            ));
        }
        Ok(())
    }

    fn start_driver(&mut self, silent: bool) -> Result<(), String> {
        self.stop()?;
        self.state().silent.store(silent, Ordering::Relaxed);
        let (tid_tx, tid_rx) = tid_channel();
        // SAFETY: `stop` detached the state and no callback is inside.
        let audio = unsafe { &mut *self.state().audio.get() };
        // A driver may call back on another thread after every start.
        audio.tid_tx = tid_tx;
        audio.tid_sent = false;
        audio.previous_position = None;
        // The driver plays them before its first callback.
        for output in &audio.buffers.outputs {
            for half in output.halves {
                let bytes = self.state().frames as usize * output.sample_type.bytes();
                // SAFETY: the stopped driver's own buffer of that many bytes.
                unsafe { half.write_bytes(0, bytes) };
            }
        }
        raise_audio_thread_priority_async(tid_rx, None);
        self.slot.attach(self.state.as_ptr());
        let started = self.thread.call(|driver| {
            driver.start()?;
            Ok(driver.output_latency())
        });
        match started {
            Ok(latency) => {
                if let Some(frames) = latency {
                    let ns = frames_to_ns(frames.into(), self.format.sample_rate) as u64;
                    self.state().output_latency_ns.store(ns, Ordering::Relaxed);
                }
                Ok(())
            }
            Err(e) => {
                let _ = self.stop();
                Err(e)
            }
        }
    }
}

impl Drop for DriverStream {
    fn drop(&mut self) {
        let _ = self.stop();
        if self.thread.close() {
            self.slot.release();
            // SAFETY: made by `Box::leak` in `open`; no slot holds it and no callback is inside,
            // or `stop` had barred the driver and `close` answered `false`.
            drop(unsafe { Box::from_raw(self.state.as_ptr()) });
        }
    }
}
