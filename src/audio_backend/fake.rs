//! A test backend with no sound server: the test itself pumps each block
//! (`FakeDriver::pump`) and reads back
//! what the engine rendered. Streams open, start, stop and reopen through
//! the real [`AudioBackend`] trait, so the engine's stream handling is
//! exercised exactly as on a real device.
//!
//! [`FakeInputBackend`] is the per-device-capture side: scripted capture
//! devices whose blocks the test pumps too, with the wall-clock time and
//! latency each block reports, so take timing runs end to end on two
//! clocks the test controls.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::worker_context::{next_generation, CallbackPriority, WorkerContext, WorkerContextKind};
use super::{
    frames_to_ns, run_block, AudioBackend, AudioStream, BlockTiming, DeviceInfo, ExtraOutput,
    ExtraOutputs, ExtraOutputsError, FrameClock, OutputDevice, OutputLinks, Process, Relink,
    StreamCallbacks, StreamEvents, StreamFormat, StreamRequest, MAX_EXTRA_OUTPUTS,
};
use crate::audio_input::{
    AudioInputBackend, DeviceProducer, DeviceRegistry, InputCapture, InputPick, InputSource,
    InputSourceKind,
};
use crate::lock::LockIgnorePoison;

/// See the module doc. Clone-free: pair it with the [`FakeDriver`] from
/// [`FakeBackend::new`].
pub struct FakeBackend {
    device: Arc<Mutex<FakeDevice>>,
    name: &'static str,
    drivers: Vec<String>,
    picked: Option<String>,
    /// The next stream is asked for at rate 0: the driver's own.
    own_rate: bool,
}

/// The test's handle on the fake device: pumps blocks into whatever
/// stream is open on it.
#[derive(Clone)]
pub struct FakeDriver {
    device: Arc<Mutex<FakeDevice>>,
}

struct FakeDevice {
    range: (u32, u32),
    out_channels: usize,
    /// Every stream request, in order.
    requests: Vec<StreamRequest>,
    stream: Option<OpenStream>,
    next_stream_id: u64,
    output: Vec<f32>,
    /// The reported output latency of every block.
    output_latency_ns: u64,
    deadline_ns: Option<u64>,
    capture_ns: u64,
    /// The per-device captures this device hands out, when set.
    capture_inputs: Option<Arc<FakeInputBackend>>,
    /// The rate the next `open` grants instead of the requested one, as a
    /// server that dictates its own rate does.
    grant_next: Option<u32>,
    /// The next `open` fails with this message.
    fail_next: Option<String>,
    /// What streams report as `backend_threads`.
    backend_threads: usize,
    /// JACK-shaped: streams wait for their callback's priority (`callback_priority`).
    callback_priority: Option<Arc<CallbackPriority>>,
    /// What `request_buffer_frames` answers; `Ok(false)` (rebuild) unless scripted.
    request_result: Result<bool, String>,
    /// Every buffer request a stream received, in order.
    buffer_requests: Vec<Option<u32>>,
    /// The extra outputs the engine asked for; they outlive a stream, as JACK's do.
    extra_outputs: Vec<ExtraOutput>,
    /// Each extra output's last block, by slot.
    extra_blocks: Vec<(u32, Vec<f32>)>,
    /// What `outputs()` lists.
    output_devices: Vec<OutputDevice>,
    /// What streams report as `output_links` (`Unchecked`, as cpal, unless scripted).
    output_links: OutputLinks,
    /// What streams report as `default_sink_description`.
    sink_description: Option<String>,
    /// What `relink_outputs` answers; `Unsupported` unless scripted. A `Linked` answer also
    /// sets `output_links` to `Linked`, as a real relink does.
    relink_result: Relink,
    /// The `wait` of every `relink_outputs` call, in order.
    relinks: Vec<std::time::Duration>,
    /// Runs at the start of every `open` (the device lock held: it must not call the driver).
    on_open: Option<Box<dyn FnMut() + Send>>,
    /// The size streams take for any that is asked.
    only_size: Option<u32>,
    /// What the open stream reports as `default_moved_away`, until the next `open`.
    default_moved_away: bool,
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
    freewheeling: Arc<AtomicBool>,
}

impl FakeBackend {
    /// A stereo device offering `range`.
    pub fn new(range: (u32, u32)) -> (Self, FakeDriver) {
        let device = Arc::new(Mutex::new(FakeDevice {
            range,
            out_channels: 2,
            requests: Vec::new(),
            stream: None,
            next_stream_id: 0,
            output: Vec::new(),
            output_latency_ns: 0,
            deadline_ns: None,
            capture_ns: 0,
            capture_inputs: None,
            grant_next: None,
            fail_next: None,
            backend_threads: 0,
            callback_priority: None,
            request_result: Ok(false),
            buffer_requests: Vec::new(),
            extra_outputs: Vec::new(),
            extra_blocks: Vec::new(),
            output_devices: Vec::new(),
            output_links: OutputLinks::Unchecked,
            sink_description: None,
            relink_result: Relink::Unsupported,
            relinks: Vec::new(),
            on_open: None,
            only_size: None,
            default_moved_away: false,
        }));
        (
            Self {
                device: device.clone(),
                name: "fake",
                drivers: Vec::new(),
                picked: None,
                own_rate: false,
            },
            FakeDriver { device },
        )
    }
}

impl FakeBackend {
    /// Answers to `name` instead of "fake" (two candidates told apart).
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// What Windows runs on: `drivers` with `picked` before the system's own audio. The device
    /// under the drivers, then the system's.
    pub fn windows(
        drivers: &[&str],
        picked: Option<&str>,
    ) -> (super::auto::AutoBackend, FakeDriver, FakeDriver) {
        let (first, driver) = Self::new((44_100, 48_000));
        let (second, system) = Self::new((44_100, 48_000));
        let second = second.named(super::BackendId::Cpal.name());
        let candidates: Vec<Box<dyn AudioBackend>> = vec![
            Box::new(first.with_drivers(drivers, picked)),
            Box::new(second),
        ];
        let auto = super::auto::AutoBackend::new(candidates, None);
        (auto, driver, system)
    }

    /// The low-latency driver backend, with `drivers` installed and `picked` the saved pick.
    pub fn with_drivers(mut self, drivers: &[&str], picked: Option<&str>) -> Self {
        self.name = super::BackendId::Driver.name();
        self.drivers = drivers.iter().map(|name| name.to_string()).collect();
        self.pick_driver(picked.map(str::to_string));
        self
    }

    /// A stereo device whose inputs come through `inputs`' per-device
    /// captures, as the cpal/libpulse fallback's do.
    pub fn with_capture_inputs(
        range: (u32, u32),
        inputs: Arc<FakeInputBackend>,
    ) -> (Self, FakeDriver) {
        let (backend, driver) = Self::new(range);
        backend.device.lock_ignore_poison().capture_inputs = Some(inputs);
        (backend, driver)
    }
}

impl AudioBackend for FakeBackend {
    fn name(&self) -> &'static str {
        self.name
    }

    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        if let Some(name) = self.picked.as_ref().filter(|p| !self.drivers.contains(p)) {
            return Err(format!("{name} could not be opened (not installed)."));
        }
        let device = self.device.lock_ignore_poison();
        Ok(vec![DeviceInfo {
            name: "Fake device".to_string(),
            rates: super::known_rates_in_ranges(&[device.range]),
            preferred_rate: 48_000.clamp(device.range.0, device.range.1),
        }])
    }

    fn open(
        &mut self,
        mut request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        let mut device = self.device.lock_ignore_poison();
        let own_rate = std::mem::take(&mut self.own_rate);
        if own_rate {
            request.sample_rate = 0;
        }
        device.requests.push(request);
        device.default_moved_away = false;
        if own_rate {
            request.sample_rate = 48_000;
        }
        if let Some(hook) = device.on_open.as_mut() {
            hook();
        }
        if let Some(message) = device.fail_next.take() {
            return Err(message);
        }
        let (min, max) = device.range;
        if !(min..=max).contains(&request.sample_rate) {
            return Err(format!("{} Hz not supported", request.sample_rate));
        }
        assert!(
            device.stream.is_none(),
            "the engine must close a stream before opening the next"
        );
        let granted = device.grant_next.take().unwrap_or(request.sample_rate);
        let format = StreamFormat {
            sample_rate: granted,
            out_channels: device.out_channels,
            rates: super::known_rates_in_ranges(&[(min, max)]),
            rate_fixed_by_server: false,
        };
        let running = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicU32::new(0));
        let freewheeling = Arc::new(AtomicBool::new(false));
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
            freewheeling: freewheeling.clone(),
        });
        Ok(Box::new(FakeStream {
            device: self.device.clone(),
            worker_context: WorkerContext::new(next_generation(), WorkerContextKind::Test),
            id,
            format,
            running,
            observed,
            freewheeling,
        }))
    }

    fn startup_buffer(&self) -> Option<u32> {
        match &self.picked {
            Some(name) => crate::settings::load_driver_buffer(name),
            None => Some(512),
        }
    }

    fn drivers(&self) -> Vec<String> {
        self.drivers.clone()
    }

    fn picked_driver(&self) -> Option<String> {
        self.picked.clone()
    }

    fn pick_driver(&mut self, name: Option<String>) {
        if !self.drivers.is_empty() {
            self.picked = name;
            self.own_rate = true;
        }
    }

    fn follow_driver(&mut self) {
        self.own_rate = !self.drivers.is_empty();
    }

    fn outputs(&self) -> Vec<OutputDevice> {
        self.device.lock_ignore_poison().output_devices.clone()
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        let inputs = self.device.lock_ignore_poison().capture_inputs.clone()?;
        Some(inputs)
    }
}

struct FakeStream {
    device: Arc<Mutex<FakeDevice>>,
    id: u64,
    format: StreamFormat,
    running: Arc<AtomicBool>,
    observed: Arc<AtomicU32>,
    freewheeling: Arc<AtomicBool>,
    worker_context: WorkerContext,
}

impl AudioStream for FakeStream {
    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn backend_threads(&self) -> usize {
        self.device.lock_ignore_poison().backend_threads
    }

    fn taken_buffer_frames(&self, asked: Option<u32>) -> Option<u32> {
        let only = self.device.lock_ignore_poison().only_size;
        asked.map(|frames| only.unwrap_or(frames))
    }

    fn callback_priority(&self) -> Option<Arc<CallbackPriority>> {
        self.device.lock_ignore_poison().callback_priority.clone()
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

    fn freewheeling(&self) -> bool {
        self.freewheeling.load(Ordering::Relaxed)
    }

    fn request_buffer_frames(&mut self, frames: Option<u32>) -> Result<bool, String> {
        let mut device = self.device.lock_ignore_poison();
        device.buffer_requests.push(frames);
        device.request_result.clone()
    }

    fn applies_buffer_requests(&self) -> bool {
        matches!(self.device.lock_ignore_poison().request_result, Ok(true))
    }

    fn set_extra_outputs(&mut self, outputs: &[ExtraOutput]) -> Result<(), ExtraOutputsError> {
        let mut device = self.device.lock_ignore_poison();
        let kept = outputs.len().min(MAX_EXTRA_OUTPUTS);
        device.extra_outputs = outputs[..kept].to_vec();
        device.extra_blocks = outputs[..kept]
            .iter()
            .map(|o| (o.slot, Vec::new()))
            .collect();
        if outputs.len() > kept {
            return Err(ExtraOutputsError::Failed(format!(
                "at most {MAX_EXTRA_OUTPUTS} extra outputs"
            )));
        }
        Ok(())
    }

    fn default_moved_away(&self) -> bool {
        self.device.lock_ignore_poison().default_moved_away
    }

    fn output_links(&self) -> OutputLinks {
        self.device.lock_ignore_poison().output_links
    }

    fn default_sink_description(&self) -> Option<String> {
        self.device.lock_ignore_poison().sink_description.clone()
    }

    fn relink_outputs(&self, wait: std::time::Duration) -> Relink {
        let mut device = self.device.lock_ignore_poison();
        device.relinks.push(wait);
        if matches!(device.relink_result, Relink::Linked { .. }) {
            device.output_links = OutputLinks::Linked;
        }
        device.relink_result.clone()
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
            output,
            output_latency_ns,
            deadline_ns,
            capture_ns,
            extra_blocks,
            ..
        } = &mut *device;
        let Some(stream) = stream else { return false };
        if !stream.running.load(Ordering::Relaxed) {
            return false;
        }
        output.resize(frames * stream.out_channels, 0.0);
        let mut extra = ExtraOutputs::empty();
        for (slot, block) in extra_blocks.iter_mut() {
            block.resize(frames, 0.0);
            extra.push(*slot, block);
        }
        stream.observed.store(frames as u32, Ordering::Relaxed);
        let callback_ns = frames_to_ns(stream.clock.frames(), stream.sample_rate) as u64;
        run_block(
            &mut *stream.process,
            &stream.clock,
            output,
            stream.out_channels,
            stream.sample_rate,
            BlockTiming {
                callback_ns,
                output_latency_ns: *output_latency_ns,
                device_buffer_frames: 0,
                deadline_ns: *deadline_ns,
                capture_ns: *capture_ns,
            },
            extra,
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

    /// Every later block reports `ns` of output latency.
    pub fn set_output_latency_ns(&self, ns: u64) {
        self.device.lock_ignore_poison().output_latency_ns = ns;
    }

    /// Every later block reports `ns` as the backend's own deadline (`None` = unknown).
    pub fn set_deadline_ns(&self, ns: Option<u64>) {
        self.device.lock_ignore_poison().deadline_ns = ns;
    }

    /// Every later block reports `ns` spent delivering inputs before `process`.
    pub fn set_capture_ns(&self, ns: u64) {
        self.device.lock_ignore_poison().capture_ns = ns;
    }

    /// The last pumped block of extra output `slot`; `None` when no such output is set.
    pub fn extra_output(&self, slot: u32) -> Option<Vec<f32>> {
        let device = self.device.lock_ignore_poison();
        let (_, block) = device.extra_blocks.iter().find(|(s, _)| *s == slot)?;
        Some(block.clone())
    }

    /// Drops the extra outputs, as opening a stream on another backend (cpal to JACK) does.
    pub fn forget_extra_outputs(&self) {
        let mut device = self.device.lock_ignore_poison();
        device.extra_outputs.clear();
        device.extra_blocks.clear();
    }

    /// The extra outputs the engine last asked for.
    pub fn extra_outputs(&self) -> Vec<ExtraOutput> {
        self.device.lock_ignore_poison().extra_outputs.clone()
    }

    /// What `outputs()` lists from now on.
    pub fn set_output_devices(&self, devices: Vec<OutputDevice>) {
        self.device.lock_ignore_poison().output_devices = devices;
    }

    /// Every stream request so far, in order.
    pub fn requests(&self) -> Vec<StreamRequest> {
        self.device.lock_ignore_poison().requests.clone()
    }

    /// Calls `hook` at the start of every stream `open`, to see what the app has done by then.
    pub fn on_open(&self, hook: impl FnMut() + Send + 'static) {
        self.device.lock_ignore_poison().on_open = Some(Box::new(hook));
    }

    pub fn set_only_size(&self, frames: u32) {
        self.device.lock_ignore_poison().only_size = Some(frames);
    }

    /// Whether a stream is open on the device.
    pub fn has_stream(&self) -> bool {
        self.device.lock_ignore_poison().stream.is_some()
    }

    /// The next `open` grants `rate` whatever it was asked for.
    pub fn grant_on_next_open(&self, rate: u32) {
        self.device.lock_ignore_poison().grant_next = Some(rate);
    }

    /// The thread count every fake stream reports as `backend_threads`.
    pub fn set_backend_threads(&self, threads: usize) {
        self.device.lock_ignore_poison().backend_threads = threads;
    }

    /// Makes every fake stream wait for its callback's priority, as JACK's does: pending until
    /// `settle_callback_priority`.
    pub fn wait_for_callback_priority(&self) {
        self.device.lock_ignore_poison().callback_priority = Some(Arc::default());
    }

    /// Settles the priority the streams wait for (0 = the callback is not real-time).
    pub fn settle_callback_priority(&self, priority: u32) {
        let device = self.device.lock_ignore_poison();
        device
            .callback_priority
            .as_ref()
            .expect("wait_for_callback_priority first")
            .settle(priority);
    }

    /// What every fake stream answers to a buffer request: `Ok(true)` applies it in place,
    /// `Ok(false)` asks for a rebuild, `Err` refuses.
    pub fn set_request_result(&self, result: Result<bool, String>) {
        self.device.lock_ignore_poison().request_result = result;
    }

    /// Every buffer request the streams received, in order.
    pub fn buffer_requests(&self) -> Vec<Option<u32>> {
        self.device.lock_ignore_poison().buffer_requests.clone()
    }

    /// The default output is another device than the open stream's, or not.
    pub fn set_default_moved_away(&self, moved: bool) {
        self.device.lock_ignore_poison().default_moved_away = moved;
    }

    /// What every fake stream reports as its main outputs' links.
    pub fn set_output_links(&self, links: OutputLinks) {
        self.device.lock_ignore_poison().output_links = links;
    }

    /// The sound server's name for its default sink, on every fake stream.
    pub fn set_sink_description(&self, name: &str) {
        self.device.lock_ignore_poison().sink_description = Some(name.to_string());
    }

    /// What every fake stream answers to `relink_outputs`.
    pub fn set_relink_result(&self, result: Relink) {
        self.device.lock_ignore_poison().relink_result = result;
    }

    /// The `wait` of every relink the streams were asked for, in order.
    pub fn relinks(&self) -> Vec<std::time::Duration> {
        self.device.lock_ignore_poison().relinks.clone()
    }

    /// The next `open` fails with `message`.
    pub fn fail_next_open(&self, message: &str) {
        self.device.lock_ignore_poison().fail_next = Some(message.to_string());
    }

    /// Reports an xrun, as the backend's audio thread would.
    pub fn xrun(&self) {
        self.events().xrun();
    }

    /// Reports a stream error.
    pub fn stream_error(&self, message: &str) {
        self.events().stream_error(message);
    }

    /// Reports that the server went away.
    pub fn shutdown(&self, reason: &str) {
        self.events().shutdown(reason);
    }

    /// Reports that the stream wants a reopen.
    pub fn reset_requested(&self, reason: &str) {
        self.events().reset_requested(reason);
    }

    /// Reports a changed output latency.
    pub fn latency_changed(&self) {
        self.events().latency_changed();
    }

    /// The server enters or leaves freewheel mode, as JACK's callback reports it.
    pub fn set_freewheeling(&self, on: bool) {
        let events = self.events();
        let device = self.device.lock_ignore_poison();
        if let Some(stream) = &device.stream {
            stream.freewheeling.store(on, Ordering::Relaxed);
        }
        drop(device);
        events.freewheel(on);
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
    /// Sources on the output's clock, with their input latency in frames.
    output_clock: Mutex<HashMap<String, u32>>,
    /// The system input gain every source has (`None`: the backend has no gain).
    system_gain: Mutex<Option<f32>>,
    /// Sources the backend does not list (and cannot open) right now: a device unplugged.
    unlisted: Mutex<HashSet<String>>,
    /// Sources that are listed and refuse to open.
    refusing: Mutex<HashSet<String>>,
    listings: AtomicU64,
}

impl FakeInputBackend {
    /// Takes `source` out of the listing and refuses to open it, or puts it back.
    pub fn set_listed(&self, source: &str, listed: bool) {
        let mut unlisted = self.unlisted.lock_ignore_poison();
        if listed {
            unlisted.remove(source);
        } else {
            unlisted.insert(source.to_string());
        }
    }

    /// Lists `source` still, but its next opens fail (a device that is not ready).
    pub fn set_refusing(&self, source: &str, refusing: bool) {
        let mut set = self.refusing.lock_ignore_poison();
        if refusing {
            set.insert(source.to_string());
        } else {
            set.remove(source);
        }
    }

    /// How many times `list_sources` has been asked.
    pub fn listings(&self) -> u64 {
        self.listings.load(Ordering::Relaxed)
    }

    /// Gives every source a system input gain of `db` (`None` takes it away).
    pub fn set_system_gain(&self, db: Option<f32>) {
        *self.system_gain.lock_ignore_poison() = db;
    }

    /// The system input gain as it stands.
    pub fn system_gain(&self) -> Option<f32> {
        *self.system_gain.lock_ignore_poison()
    }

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
                    card: None,
                    port_description: None,
                    channels,
                    kind: InputSourceKind::Interface,
                    monitors_default_output: false,
                })
                .collect(),
            devices: DeviceRegistry::default(),
            producers: Mutex::new(HashMap::new()),
            opened: AtomicU64::new(0),
            output_clock: Mutex::new(HashMap::new()),
            system_gain: Mutex::new(None),
            unlisted: Mutex::new(HashSet::new()),
            refusing: Mutex::new(HashSet::new()),
            listings: AtomicU64::new(0),
        })
    }

    /// One mono-or-more interface per `(source id, display name, channel count)`: ids and
    /// names shaped like a real backend's (a JACK port name, a Pulse node name).
    pub fn described(sources: &[(&str, &str, u8)]) -> Arc<Self> {
        let plain: Vec<(&str, u8)> = sources.iter().map(|&(id, _, ch)| (id, ch)).collect();
        let mut backend = Arc::into_inner(Self::new(&plain)).expect("just made");
        for (source, &(_, name, _)) in backend.sources.iter_mut().zip(sources) {
            source.display_name = name.to_string();
        }
        Arc::new(backend)
    }

    /// `source`'s device is gone (unplugged, its port unregistered): its taps read as
    /// disconnected. `false` while no device is open on it.
    pub fn kill(&self, source: &str) -> bool {
        let Some(producer) = self.producers.lock_ignore_poison().get(source).cloned() else {
            return false;
        };
        producer.lock_ignore_poison().mark_dead();
        true
    }

    /// `source` opens as a device on the output's clock with `input_latency_frames` of input
    /// latency (what JACK's inputs are), fed by [`Self::pump_on_output_clock`]. Before the
    /// first `open`.
    pub fn set_output_clock(&self, source: &str, input_latency_frames: u32) {
        self.output_clock
            .lock_ignore_poison()
            .insert(source.to_string(), input_latency_frames);
    }

    /// `pump` for a source on the output's clock: `raw`'s first frame is input frame
    /// `first_frame`.
    pub fn pump_on_output_clock(&self, source: &str, raw: &[f32], first_frame: u64) -> bool {
        let Some(producer) = self.producers.lock_ignore_poison().get(source).cloned() else {
            return false;
        };
        let mut producer = producer.lock_ignore_poison();
        if producer.device().should_stop() {
            return false;
        }
        producer.produce_on_output_clock(raw, first_frame);
        true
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
        self.listings.fetch_add(1, Ordering::Relaxed);
        let unlisted = self.unlisted.lock_ignore_poison();
        self.sources
            .iter()
            .filter(|s| !unlisted.contains(&s.id))
            .cloned()
            .collect()
    }

    fn gain(&self, _source_id: &str) -> Result<crate::audio_input::SourceGain, String> {
        self.system_gain()
            .map(|db| crate::audio_input::SourceGain {
                db,
                min_db: -20.0,
                max_db: 30.0,
            })
            .ok_or_else(|| "no input gain".to_string())
    }

    fn set_gain(&self, _source_id: &str, db: f32) -> Result<(), String> {
        let mut gain = self.system_gain.lock_ignore_poison();
        if gain.is_none() {
            return Err("no input gain".to_string());
        }
        *gain = Some(db);
        Ok(())
    }

    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        if !self.sources.iter().any(|s| s.id == pick.source_id)
            || self.unlisted.lock_ignore_poison().contains(&pick.source_id)
            || self.refusing.lock_ignore_poison().contains(&pick.source_id)
        {
            return Err(format!("no source \"{}\"", pick.source_id));
        }
        let mut open = |producer: DeviceProducer| -> Result<Box<dyn Send + Sync>, String> {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let producer = Arc::new(Mutex::new(producer));
            self.producers
                .lock_ignore_poison()
                .insert(pick.source_id.clone(), producer.clone());
            Ok(Box::new(producer))
        };
        let latency = self
            .output_clock
            .lock_ignore_poison()
            .get(&pick.source_id)
            .copied();
        match latency {
            Some(latency) => {
                self.devices
                    .tap_on_output_clock(pick, output_rate, 512, latency, &mut open)
            }
            None => self.devices.tap(pick, output_rate, 512, &mut open),
        }
    }
}

/// Counts processed blocks and keeps the last block's first frame, for
/// testing the backend plumbing without the engine.
#[derive(Default)]
pub struct Recorder {
    pub blocks: AtomicU64,
    pub last_first_frame: AtomicU64,
}

/// A [`Process`] that records into a shared [`Recorder`].
pub struct RecordingProcess(pub Arc<Recorder>);

impl Process for RecordingProcess {
    fn process(&mut self, block: &mut super::DuplexBlock<'_>) {
        let r = &self.0;
        r.blocks.fetch_add(1, Ordering::Relaxed);
        r.last_first_frame
            .store(block.first_frame, Ordering::Relaxed);
        block.output.fill(0.25);
    }
}

/// Stream events that only count.
#[derive(Default)]
pub struct CountingEvents {
    pub xruns: AtomicU64,
    pub errors: AtomicU64,
    /// Shutdowns and resets: what makes the engine open the stream again.
    pub rebuilds: AtomicU64,
}

impl StreamEvents for CountingEvents {
    fn xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
    }
    fn stream_error(&self, _message: &str) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }
    fn shutdown(&self, _reason: &str) {
        self.rebuilds.fetch_add(1, Ordering::Relaxed);
    }
    fn reset_requested(&self, _reason: &str) {
        self.rebuilds.fetch_add(1, Ordering::Relaxed);
    }
    fn latency_changed(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::DuplexBlock;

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
        let (mut backend, driver) = FakeBackend::new((44_100, 96_000));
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
    fn the_scripted_deadline_and_capture_time_reach_the_block() {
        struct Seen(Arc<(AtomicU64, AtomicU64)>);
        impl Process for Seen {
            fn process(&mut self, block: &mut DuplexBlock<'_>) {
                self.0
                     .0
                    .store(block.deadline_ns.map_or(0, |d| d + 1), Ordering::Relaxed);
                self.0 .1.store(block.capture_ns, Ordering::Relaxed);
            }
        }
        let (mut backend, driver) = FakeBackend::new((48_000, 48_000));
        let seen = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        let for_process = seen.clone();
        let mut stream = backend
            .open(
                StreamRequest {
                    sample_rate: 48_000,
                    buffer_frames: Some(256),
                },
                StreamCallbacks {
                    make_process: Box::new(move |_| Box::new(Seen(for_process))),
                    events: Arc::new(CountingEvents::default()),
                    clock: Arc::new(FrameClock::default()),
                },
            )
            .expect("opens");
        stream.start().unwrap();
        driver.set_deadline_ns(Some(777));
        driver.set_capture_ns(55);
        driver.pump(32);
        assert_eq!(seen.0.load(Ordering::Relaxed), 778);
        assert_eq!(seen.1.load(Ordering::Relaxed), 55);
        driver.set_deadline_ns(None);
        driver.pump(32);
        assert_eq!(seen.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn each_block_is_stamped_where_the_last_one_ended() {
        let (mut backend, driver) = FakeBackend::new((48_000, 48_000));
        let (mut stream, recorder, clock) = open_recording(&mut backend, 48_000);
        stream.start().unwrap();
        driver.pump_blocks(3, 32);
        assert_eq!(recorder.last_first_frame.load(Ordering::Relaxed), 64);
        assert_eq!((clock.blocks(), clock.frames()), (3, 96));
    }

    #[test]
    fn a_rate_outside_the_device_range_is_refused() {
        let (mut backend, _driver) = FakeBackend::new((44_100, 48_000));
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
