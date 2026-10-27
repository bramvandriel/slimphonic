//! A test backend with no sound server: the test itself pumps each block
//! (`FakeDriver::pump`), with scripted input channels, and reads back
//! what the engine rendered. Streams open, start, stop and reopen through
//! the real [`AudioBackend`] trait, so the engine's stream handling is
//! exercised exactly as on a real device.
//!
//! [`FakeInputBackend`] is the per-device-capture side: scripted capture
//! devices whose blocks the test pumps too, with the wall-clock time and
//! latency each block reports, so take timing runs end to end on two
//! clocks the test controls.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::worker_context::{next_generation, WorkerContext, WorkerContextKind};
use super::{
    frames_to_ns, run_block, AudioBackend, AudioStream, DeviceInfo, FrameClock, InputDelivery,
    Process, StreamCallbacks, StreamEvents, StreamFormat, StreamRequest,
};
use crate::audio_input::{
    AudioInputBackend, DeviceProducer, DeviceRegistry, InputCapture, InputPick, InputSource,
    InputSourceKind,
};
use crate::lock::LockIgnorePoison;

/// The most input channels a fake device can script.
pub const MAX_INPUTS: usize = 8;

/// See the module doc. Clone-free: pair it with the [`FakeDriver`] from
/// [`FakeBackend::new`].
pub struct FakeBackend {
    device: Arc<Mutex<FakeDevice>>,
}

/// The test's handle on the fake device: pumps blocks into whatever
/// stream is open on it.
#[derive(Clone)]
pub struct FakeDriver {
    device: Arc<Mutex<FakeDevice>>,
}

struct FakeDevice {
    rate_range: (u32, u32),
    out_channels: usize,
    /// Every stream request, in order.
    requests: Vec<StreamRequest>,
    stream: Option<OpenStream>,
    next_stream_id: u64,
    /// One `Vec` per scripted input channel, each at least one block long.
    inputs: Vec<Vec<f32>>,
    output: Vec<f32>,
    /// The reported output latency of every block.
    output_latency_ns: u64,
    /// Per-device captures instead of in-block inputs, when set.
    capture_inputs: Option<Arc<FakeInputBackend>>,
}

struct OpenStream {
    id: u64,
    process: Box<dyn Process>,
    clock: Arc<FrameClock>,
    events: Arc<dyn StreamEvents>,
    sample_rate: u32,
    out_channels: usize,
    running: Arc<AtomicBool>,
    observed: Arc<AtomicU32>,
}

impl FakeBackend {
    /// A stereo device offering `rate_range`, with `input_channels`
    /// scripted (silent) input channels delivered in every block.
    pub fn new(rate_range: (u32, u32), input_channels: usize) -> (Self, FakeDriver) {
        assert!(input_channels <= MAX_INPUTS);
        let device = Arc::new(Mutex::new(FakeDevice {
            rate_range,
            out_channels: 2,
            requests: Vec::new(),
            stream: None,
            next_stream_id: 0,
            inputs: vec![Vec::new(); input_channels],
            output: Vec::new(),
            output_latency_ns: 0,
            capture_inputs: None,
        }));
        (
            Self {
                device: device.clone(),
            },
            FakeDriver { device },
        )
    }
}

impl FakeBackend {
    /// A stereo device whose inputs come through `inputs`' per-device
    /// captures, as the cpal/libpulse fallback's do.
    pub fn with_capture_inputs(
        rate_range: (u32, u32),
        inputs: Arc<FakeInputBackend>,
    ) -> (Self, FakeDriver) {
        let (backend, driver) = Self::new(rate_range, 0);
        backend.device.lock_ignore_poison().capture_inputs = Some(inputs);
        (backend, driver)
    }
}

impl AudioBackend for FakeBackend {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        let device = self.device.lock_ignore_poison();
        Ok(vec![DeviceInfo {
            name: "Fake device".to_string(),
            input_channels: (1..=device.inputs.len())
                .map(|n| format!("In {n}"))
                .collect(),
            output_channels: (1..=device.out_channels)
                .map(|n| format!("Out {n}"))
                .collect(),
            rate_range: device.rate_range,
            preferred_rate: 48_000.clamp(device.rate_range.0, device.rate_range.1),
        }])
    }

    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        let mut device = self.device.lock_ignore_poison();
        device.requests.push(request);
        let (min, max) = device.rate_range;
        if !(min..=max).contains(&request.sample_rate) {
            return Err(format!("{} Hz not supported", request.sample_rate));
        }
        assert!(
            device.stream.is_none(),
            "the engine must close a stream before opening the next"
        );
        let format = StreamFormat {
            sample_rate: request.sample_rate,
            out_channels: device.out_channels,
            rate_range: device.rate_range,
        };
        let running = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicU32::new(0));
        let id = device.next_stream_id;
        device.next_stream_id += 1;
        device.stream = Some(OpenStream {
            id,
            process: (callbacks.make_process)(&format),
            clock: callbacks.clock,
            events: callbacks.events,
            sample_rate: format.sample_rate,
            out_channels: format.out_channels,
            running: running.clone(),
            observed: observed.clone(),
        });
        Ok(Box::new(FakeStream {
            device: self.device.clone(),
            worker_context: WorkerContext::new(next_generation(), WorkerContextKind::Test),
            id,
            format,
            running,
            observed,
        }))
    }

    fn inputs(&self) -> InputDelivery {
        match &self.device.lock_ignore_poison().capture_inputs {
            Some(inputs) => InputDelivery::PerDeviceCapture(inputs.clone()),
            None => InputDelivery::InBlock,
        }
    }
}

struct FakeStream {
    device: Arc<Mutex<FakeDevice>>,
    id: u64,
    format: StreamFormat,
    running: Arc<AtomicBool>,
    observed: Arc<AtomicU32>,
    worker_context: WorkerContext,
}

impl AudioStream for FakeStream {
    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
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

    fn output_latency_ns(&self) -> u64 {
        self.device.lock_ignore_poison().output_latency_ns
    }

    fn start(&mut self) -> Result<(), String> {
        self.running.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        self.running.store(false, Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for FakeStream {
    /// Like a real stream: once the drop returns, no block runs (a pump in
    /// progress holds the device lock this waits on).
    fn drop(&mut self) {
        let mut device = self.device.lock_ignore_poison();
        if device.stream.as_ref().is_some_and(|s| s.id == self.id) {
            device.stream = None;
        }
    }
}

impl FakeDriver {
    /// Runs one `frames`-frame block through the open stream, as the
    /// backend's audio thread would. Returns `false` (nothing ran) with
    /// no stream open or the stream stopped. Allocates nothing once the
    /// output buffer has grown to `frames`.
    ///
    /// The fake's wall clock is the output's frames: a block's callback
    /// runs at `frames_to_ns` of its first frame, and
    /// its first frame is heard the scripted output latency later.
    pub fn pump(&self, frames: usize) -> bool {
        let mut device = self.device.lock_ignore_poison();
        let FakeDevice {
            stream,
            inputs,
            output,
            output_latency_ns,
            ..
        } = &mut *device;
        let Some(stream) = stream else { return false };
        if !stream.running.load(Ordering::Relaxed) {
            return false;
        }
        output.resize(frames * stream.out_channels, 0.0);
        stream.observed.store(frames as u32, Ordering::Relaxed);
        let input_count = inputs.len();
        for channel in inputs.iter_mut().filter(|c| c.len() < frames) {
            channel.resize(frames, 0.0);
        }
        let mut input_refs: [&[f32]; MAX_INPUTS] = [&[]; MAX_INPUTS];
        for (r, channel) in input_refs.iter_mut().zip(inputs.iter()) {
            *r = &channel[..frames];
        }
        let callback_ns = frames_to_ns(stream.clock.frames(), stream.sample_rate) as u64;
        run_block(
            &mut *stream.process,
            &stream.clock,
            &input_refs[..input_count],
            output,
            stream.out_channels,
            stream.sample_rate,
            callback_ns,
            *output_latency_ns,
            0,
            0,
        );
        true
    }

    /// Pumps `blocks` blocks of `frames` each.
    pub fn pump_blocks(&self, blocks: usize, frames: usize) {
        for _ in 0..blocks {
            assert!(self.pump(frames), "a stream is open and running");
        }
    }

    /// The last pumped block's interleaved output.
    pub fn output(&self) -> Vec<f32> {
        self.device.lock_ignore_poison().output.clone()
    }

    /// Scripts input channel `channel`: each pump hands the block its
    /// first `frames` samples.
    pub fn set_input(&self, channel: usize, samples: Vec<f32>) {
        self.device.lock_ignore_poison().inputs[channel] = samples;
    }

    /// Every later block reports `ns` of output latency.
    pub fn set_output_latency_ns(&self, ns: u64) {
        self.device.lock_ignore_poison().output_latency_ns = ns;
    }

    /// Every stream request so far, in order.
    pub fn requests(&self) -> Vec<StreamRequest> {
        self.device.lock_ignore_poison().requests.clone()
    }

    /// Whether a stream is open on the device.
    pub fn has_stream(&self) -> bool {
        self.device.lock_ignore_poison().stream.is_some()
    }

    /// Reports an xrun, as the backend's audio thread would.
    pub fn xrun(&self) {
        self.events().xrun();
    }

    /// Ends the stream from the backend's side.
    pub fn shutdown(&self, reason: &str) {
        self.events().shutdown(reason);
    }

    /// Reports a stream error.
    pub fn stream_error(&self, message: &str) {
        self.events().stream_error(message);
    }

    fn events(&self) -> Arc<dyn StreamEvents> {
        let device = self.device.lock_ignore_poison();
        device
            .stream
            .as_ref()
            .expect("a stream is open")
            .events
            .clone()
    }
}

/// Scripted per-device captures: `open` taps a [`DeviceRegistry`] like the
/// libpulse backend, but each device's blocks come from
/// [`FakeInputBackend::pump`], not a thread.
pub struct FakeInputBackend {
    sources: Vec<InputSource>,
    devices: DeviceRegistry,
    producers: Mutex<HashMap<String, Arc<Mutex<DeviceProducer>>>>,
    opened: AtomicU64,
}

impl FakeInputBackend {
    /// One interface per `(source id, channel count)`.
    pub fn new(sources: &[(&str, u8)]) -> Arc<Self> {
        Arc::new(Self {
            sources: sources
                .iter()
                .map(|&(id, channels)| InputSource {
                    id: id.to_string(),
                    display_name: id.to_string(),
                    product_name: None,
                    mic_port: None,
                    channels,
                    kind: InputSourceKind::Interface,
                    monitors_default_output: false,
                })
                .collect(),
            devices: DeviceRegistry::default(),
            producers: Mutex::new(HashMap::new()),
            opened: AtomicU64::new(0),
        })
    }

    /// `source`'s capture thread read `raw` (interleaved, all channels),
    /// the read returning at `read_done_ns` with `latency_ns` still to
    /// read. `false` while no device is open on `source`.
    pub fn pump(&self, source: &str, raw: &[f32], read_done_ns: u64, latency_ns: u64) -> bool {
        let Some(producer) = self.producers.lock_ignore_poison().get(source).cloned() else {
            return false;
        };
        let mut producer = producer.lock_ignore_poison();
        if producer.device().should_stop() {
            return false;
        }
        producer.produce(raw, read_done_ns, latency_ns);
        true
    }

    /// Devices opened so far (each one a stream and a thread on a real
    /// backend).
    pub fn devices_opened(&self) -> u64 {
        self.opened.load(Ordering::Relaxed)
    }

    pub fn source(&self, id: &str) -> InputSource {
        self.sources
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .expect("a scripted source")
    }
}

impl AudioInputBackend for FakeInputBackend {
    fn list_sources(&self) -> Vec<InputSource> {
        self.sources.clone()
    }

    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        self.devices.tap(pick, output_rate, 512, &mut |producer| {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let producer = Arc::new(Mutex::new(producer));
            self.producers
                .lock_ignore_poison()
                .insert(pick.source_id.clone(), producer.clone());
            Ok(Box::new(producer))
        })
    }
}

/// Counts processed blocks and keeps the last block's stamps and first
/// input channel, for testing the backend plumbing without the engine.
#[derive(Default)]
pub struct Recorder {
    pub blocks: AtomicU64,
    pub last_block_index: AtomicU64,
    pub last_first_frame: AtomicU64,
    pub last_input: Mutex<Vec<f32>>,
}

/// A [`Process`] that records into a shared [`Recorder`].
pub struct RecordingProcess(pub Arc<Recorder>);

impl Process for RecordingProcess {
    fn process(&mut self, block: &mut super::DuplexBlock<'_>) {
        let r = &self.0;
        r.blocks.fetch_add(1, Ordering::Relaxed);
        r.last_block_index
            .store(block.block_index, Ordering::Relaxed);
        r.last_first_frame
            .store(block.first_frame, Ordering::Relaxed);
        if let Some(first) = block.inputs.first() {
            *r.last_input.lock_ignore_poison() = first.to_vec();
        }
        block.output.fill(0.25);
    }
}

/// Stream events that only count.
#[derive(Default)]
pub struct CountingEvents {
    pub xruns: AtomicU64,
    pub errors: AtomicU64,
    pub shutdowns: AtomicU64,
}

impl StreamEvents for CountingEvents {
    fn xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
    }
    fn stream_error(&self, _message: &str) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }
    fn shutdown(&self, _reason: &str) {
        self.shutdowns.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_recording(
        backend: &mut FakeBackend,
        rate: u32,
    ) -> (Box<dyn AudioStream>, Arc<Recorder>, Arc<FrameClock>) {
        let recorder = Arc::new(Recorder::default());
        let clock = Arc::new(FrameClock::default());
        let for_process = recorder.clone();
        let stream = backend
            .open(
                StreamRequest {
                    sample_rate: rate,
                    buffer_frames: Some(256),
                },
                StreamCallbacks {
                    make_process: Box::new(move |_| Box::new(RecordingProcess(for_process))),
                    events: Arc::new(CountingEvents::default()),
                    clock: clock.clone(),
                },
            )
            .expect("opens");
        (stream, recorder, clock)
    }

    #[test]
    fn a_stream_processes_only_while_started() {
        let (mut backend, driver) = FakeBackend::new((44_100, 96_000), 0);
        let (mut stream, recorder, _clock) = open_recording(&mut backend, 48_000);
        assert!(!driver.pump(64), "opened, not started");
        stream.start().unwrap();
        assert!(driver.pump(64));
        stream.stop().unwrap();
        assert!(!driver.pump(64));
        stream.start().unwrap();
        assert!(driver.pump(64));
        assert_eq!(recorder.blocks.load(Ordering::Relaxed), 2);
        assert_eq!(driver.output(), vec![0.25; 128]);
        drop(stream);
        assert!(!driver.has_stream());
        assert!(!driver.pump(64), "closed");
    }

    #[test]
    fn scripted_inputs_arrive_in_the_block_with_its_stamps() {
        let (mut backend, driver) = FakeBackend::new((48_000, 48_000), 2);
        let (mut stream, recorder, clock) = open_recording(&mut backend, 48_000);
        stream.start().unwrap();
        driver.set_input(0, (0..100).map(|i| i as f32).collect());
        driver.pump_blocks(3, 32);
        assert_eq!(
            *recorder.last_input.lock_ignore_poison(),
            (0..32).map(|i| i as f32).collect::<Vec<_>>()
        );
        assert_eq!(recorder.last_block_index.load(Ordering::Relaxed), 2);
        assert_eq!(recorder.last_first_frame.load(Ordering::Relaxed), 64);
        assert_eq!((clock.blocks(), clock.frames()), (3, 96));
    }

    #[test]
    fn a_rate_outside_the_device_range_is_refused() {
        let (mut backend, _driver) = FakeBackend::new((44_100, 48_000), 0);
        let result = backend.open(
            StreamRequest {
                sample_rate: 96_000,
                buffer_frames: None,
            },
            StreamCallbacks {
                make_process: Box::new(|_| Box::new(RecordingProcess(Default::default()))),
                events: Arc::new(CountingEvents::default()),
                clock: Default::default(),
            },
        );
        assert!(result.is_err());
    }
}
