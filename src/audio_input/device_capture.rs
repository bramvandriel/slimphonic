//! One capture per device (`plans/20260927.JackAndRecordingRobustness.md`
//! S2): a backend opens one stream and one capture thread per source, all
//! its channels, and every track bound to that source gets a tap
//! ([`DeviceTap`], its `InputCapture`) fed from the same blocks. Tracks on
//! one interface are thereby sample-aligned by construction, and a band
//! on a 16-input interface costs one stream and one real-time thread, not
//! sixteen.
//!
//! - [`CaptureDevice`]: what the device's thread and its taps share: the
//!   tap list (a `Published` list, so the thread never locks), the frame
//!   count and its wall-clock timing (`FrameTiming`), alive/stop flags.
//! - [`DeviceProducer`]: the capture thread's side. The thread hands each
//!   block it read to `produce`, with when the read returned and the
//!   latency the API reported; it keeps the history takes are cut from.
//! - [`DeviceRegistry`]: shares one device per source id, refcounted by
//!   its taps; the last tap's drop stops and joins the thread.
//!
//! Backend-agnostic: the libpulse backend (`audio_backend::
//! pulse_input`) runs `DeviceProducer` on its own thread, the tests on
//! scripted blocks (`audio_backend::fake::FakeInputBackend`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::capture_core::{take_budget, CaptureCore, History, TakeScratch};
use super::{InputCapture, InputClock, InputLosses, InputNotice, InputPick};
use crate::audio_backend::FrameTiming;
use crate::clock_drift::{CaptureLatency, DriftEstimator, DriftFit, Reduce};
use crate::lock::LockIgnorePoison;
use crate::published::Published;

/// How far back a take can start: the GUI resolves a take's start frame a
/// GUI frame or so after the audio callback stamps it, usually before the
/// input even got there; the history covers a GUI stall of this long.
const HISTORY_SECONDS: usize = 3;

/// See the module doc.
pub(crate) struct CaptureDevice {
    sample_rate: u32,
    channels: usize,
    taps: Published<Vec<Arc<CaptureCore>>>,
    /// When input frame 0 was captured.
    timing: FrameTiming,
    frames_captured: AtomicU64,
    /// `Some(input latency in frames)` for a device delivering inside the output callback on
    /// the output's frame clock (`InputClock::output_clock`); its backend sets it at
    /// construction and may update it when the server's latency changes.
    output_clock_latency: Option<AtomicU32>,
    /// Shared with every tap's `CaptureCore`.
    alive: Arc<AtomicBool>,
    stop: AtomicBool,
    /// Gives only exact zeros right now, as its backend judges it, and whether the user was told.
    silent: AtomicBool,
    silence_told: AtomicBool,
    /// The rate the device runs at when its backend converts it to `sample_rate`; 0 when it
    /// does not, or once the user was told.
    converted_from: AtomicU32,
}

impl CaptureDevice {
    /// A device delivering `channels` interleaved channels at
    /// `sample_rate`, and the producer its capture thread runs, which
    /// reads at most `max_block_frames` per call to `produce` without
    /// allocating (larger blocks are split).
    pub(crate) fn new(
        sample_rate: u32,
        channels: usize,
        max_block_frames: usize,
    ) -> (Arc<Self>, DeviceProducer) {
        Self::with_clock(sample_rate, channels, max_block_frames, None)
    }

    /// `new` for a device on the output's clock, fed through
    /// [`DeviceProducer::produce_on_output_clock`], whose input latency is
    /// `input_latency_frames`.
    pub(crate) fn new_on_output_clock(
        sample_rate: u32,
        channels: usize,
        max_block_frames: usize,
        input_latency_frames: u32,
    ) -> (Arc<Self>, DeviceProducer) {
        Self::with_clock(
            sample_rate,
            channels,
            max_block_frames,
            Some(input_latency_frames),
        )
    }

    fn with_clock(
        sample_rate: u32,
        channels: usize,
        max_block_frames: usize,
        output_clock_latency: Option<u32>,
    ) -> (Arc<Self>, DeviceProducer) {
        let channels = channels.max(1);
        let device = Arc::new(Self {
            sample_rate: sample_rate.max(1),
            channels,
            taps: Published::new(Vec::new()),
            timing: FrameTiming::default(),
            frames_captured: AtomicU64::new(0),
            output_clock_latency: output_clock_latency.map(AtomicU32::new),
            alive: Arc::new(AtomicBool::new(true)),
            stop: AtomicBool::new(false),
            silent: AtomicBool::new(false),
            silence_told: AtomicBool::new(false),
            converted_from: AtomicU32::new(0),
        });
        let producer = DeviceProducer {
            device: device.clone(),
            history: History::new_at(channels, sample_rate.max(1) as usize * HISTORY_SECONDS, 0),
            max_block_frames: max_block_frames.max(1),
            monitor_buf: Vec::with_capacity(max_block_frames.max(1) * 2),
            take_scratch: TakeScratch::default(),
            drift: DriftEstimator::new(sample_rate, Reduce::LowerEnvelope),
            latency: CaptureLatency::new(sample_rate),
        };
        (device, producer)
    }

    /// A device on the output's clock: the server's input latency changed (its latency
    /// callback). Read by the next take that starts.
    pub(crate) fn set_output_clock_latency(&self, frames: u32) {
        if let Some(latency) = &self.output_clock_latency {
            latency.store(frames, Ordering::Relaxed);
        }
    }

    /// The capture thread should end (the last tap is gone).
    pub(crate) fn should_stop(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// The source is gone: every tap reads as disconnected from now on.
    pub(crate) fn mark_dead(&self) {
        self.alive.store(false, Ordering::Relaxed);
    }

    /// Capture thread, from a backend whose system answers a blocked microphone with silence:
    /// whether the device has given only zeros for a while.
    #[cfg(any(windows, test))]
    pub(crate) fn set_silent(&self, silent: bool) {
        self.silent.store(silent, Ordering::Relaxed);
    }

    /// A backend that converts the device itself: the rate the device runs at.
    #[cfg(any(windows, test))]
    pub(crate) fn set_converted_from(&self, device_rate: u32) {
        self.converted_from.store(device_rate, Ordering::Relaxed);
    }

    /// A new tap for `pick`, fed from the next block on.
    fn tap(self: &Arc<Self>, pick: &InputPick, keep: Arc<DeviceOwner>) -> Arc<DeviceTap> {
        let core = CaptureCore::new(pick.channels, self.sample_rate, self.alive.clone())
            .settled_by(self.frames_captured.load(Ordering::Acquire));
        let core = Arc::new(self.kind_of(core));
        self.taps.edit(|taps| taps.push(core.clone()));
        Arc::new(DeviceTap { core, owner: keep })
    }

    /// A tap with a take ring of `take_samples`, on a device the test
    /// pumps through the producer `new` returned; small rings overflow.
    #[cfg(test)]
    pub(crate) fn test_tap(
        self: &Arc<Self>,
        pick: super::InputChannels,
        take_samples: usize,
    ) -> Arc<dyn InputCapture> {
        let core = CaptureCore::with_ring_samples(
            pick,
            self.sample_rate,
            self.alive.clone(),
            1 << 14,
            take_samples,
        );
        let core = Arc::new(self.kind_of(core));
        self.taps.edit(|taps| taps.push(core.clone()));
        let owner = Arc::new(DeviceOwner {
            device: self.clone(),
            _runner: Box::new(()),
        });
        Arc::new(DeviceTap { core, owner })
    }

    /// `core` set up for this device's kind of clock.
    fn kind_of(&self, core: CaptureCore) -> CaptureCore {
        if self.output_clock_latency.is_some() {
            core.on_output_clock()
        } else {
            core
        }
    }

    fn clock(&self) -> InputClock {
        InputClock {
            device: self as *const Self as usize,
            frame0_ns: self.timing.frame0_ns(),
            frames_captured: self.frames_captured.load(Ordering::Acquire),
            output_clock: self
                .output_clock_latency
                .as_ref()
                .map(|latency| latency.load(Ordering::Relaxed)),
        }
    }
}

/// The capture thread's side of a [`CaptureDevice`]: everything it needs
/// per block, allocated once.
pub(crate) struct DeviceProducer {
    device: Arc<CaptureDevice>,
    history: History,
    max_block_frames: usize,
    monitor_buf: Vec<f32>,
    take_scratch: TakeScratch,
    /// The device's rate against the wall clock (`clock_drift`), from when
    /// each block's read returned.
    drift: DriftEstimator,
    /// When the device's frames were captured, from that line
    /// (`clock_drift::CaptureLatency`).
    latency: CaptureLatency,
}

impl DeviceProducer {
    pub(crate) fn device(&self) -> &Arc<CaptureDevice> {
        &self.device
    }

    /// One block the capture thread read: `raw` in the device's channel
    /// count, whose read returned at `read_done_ns` (`live_events::now_ns`)
    /// with `latency_ns` of audio captured but not yet read (the API's
    /// reported capture latency). Feeds every tap's monitor and take,
    /// then stamps the device's timing. Allocation- and lock-free.
    pub(crate) fn produce(&mut self, raw: &[f32], read_done_ns: u64, latency_ns: u64) {
        let device = self.device.clone();
        self.feed_taps(raw);
        let end = self.history.end();
        device.frames_captured.store(end, Ordering::Release);
        // The read time alone: see `clock_drift`'s module doc for why not
        // with the latency.
        if let Some(fit) = self.drift.observe(end, read_done_ns as i64) {
            device.timing.publish_fit(&fit);
        }
        let frames = (raw.len() / device.channels) as u64;
        match self.latency.observe(
            self.drift.line_at(end),
            end,
            read_done_ns as i64,
            latency_ns as i64,
            frames,
        ) {
            Some(frame0_ns) => device.timing.set_frame0(frame0_ns),
            // No usable line yet: at `read_done_ns`, `latency_ns` of audio
            // still waited to be read, so frame `end` was captured that
            // long before.
            None => device.timing.observe(
                end,
                read_done_ns as i64 - latency_ns as i64,
                device.sample_rate,
            ),
        }
    }

    /// One block of a device on the output's clock, delivered inside the audio callback:
    /// `raw`'s first frame is input frame `first_frame` (the engine's output frame). Feeds
    /// the taps like `produce`, but there is no wall-clock timing to fit: no drift line, no
    /// latency estimate, `frame0_ns` stays unset. Allocation- and lock-free.
    pub(crate) fn produce_on_output_clock(&mut self, raw: &[f32], first_frame: u64) {
        self.history.fill_to(first_frame);
        self.feed_taps(raw);
        self.device
            .frames_captured
            .store(self.history.end(), Ordering::Release);
    }

    /// Appends `raw` to the history and feeds every tap's monitor and take from it, in blocks
    /// of at most `max_block_frames`.
    fn feed_taps(&mut self, raw: &[f32]) {
        let channels = self.device.channels;
        self.device.taps.refresh();
        let taps = self.device.taps.current();
        for chunk in raw.chunks(self.max_block_frames * channels) {
            self.history.append(chunk);
            if let Some(taps) = &taps {
                for tap in taps.iter() {
                    tap.produce_monitor(chunk, channels, &mut self.monitor_buf);
                    tap.produce_take(
                        &self.history,
                        &mut self.take_scratch,
                        take_budget(self.max_block_frames),
                    );
                }
            }
        }
    }

    /// The capture thread is ending (a read failed, or it was asked to):
    /// every tap reads as disconnected from now on.
    pub(crate) fn mark_dead(&self) {
        self.device.mark_dead();
    }
}

/// Keeps a device's capture running while any tap exists: the device,
/// plus whatever owns its thread (`runner`, which joins it on drop).
pub(crate) struct DeviceOwner {
    device: Arc<CaptureDevice>,
    _runner: Box<dyn Send + Sync>,
}

impl Drop for DeviceOwner {
    fn drop(&mut self) {
        // Before `_runner` drops (fields drop after this), so its join
        // finds the thread on its way out.
        self.device.stop.store(true, Ordering::Relaxed);
    }
}

/// One track's live input: its own rings and take window on a shared
/// device. Dropping it unsubscribes; dropping the device's last tap
/// closes the device.
pub(crate) struct DeviceTap {
    core: Arc<CaptureCore>,
    owner: Arc<DeviceOwner>,
}

impl Drop for DeviceTap {
    fn drop(&mut self) {
        let core = &self.core;
        self.owner
            .device
            .taps
            .edit(|taps| taps.retain(|t| !Arc::ptr_eq(t, core)));
    }
}

impl InputCapture for DeviceTap {
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        self.core.pop_monitor_stereo(out)
    }
    fn pop_take(&self, out: &mut [f32]) -> usize {
        self.core.pop_take(out)
    }
    fn clear_take(&self) {
        self.core.clear_take()
    }
    fn begin_take(&self, start_frame: u64) {
        self.core.begin_take(start_frame)
    }
    fn end_take(&self, stop_frame: u64) {
        self.core.end_take(stop_frame)
    }
    fn take_complete(&self) -> bool {
        self.core.take_complete()
    }
    fn clock(&self) -> InputClock {
        self.owner.device.clock()
    }
    fn drift_fit(&self) -> Option<DriftFit> {
        self.owner.device.timing.fit()
    }
    fn take_notice(&self) -> Option<InputNotice> {
        let device = &self.owner.device;
        let device_rate = device.converted_from.swap(0, Ordering::Relaxed);
        if device_rate != 0 {
            return Some(InputNotice::Converted { device_rate });
        }
        let silent = device.silent.load(Ordering::Relaxed)
            && !device.silence_told.swap(true, Ordering::Relaxed);
        silent.then_some(InputNotice::Silent)
    }
    fn peak(&self) -> f32 {
        self.core.peak()
    }
    fn take_peak_hold(&self) -> f32 {
        self.core.take_peak_hold()
    }
    fn level_lufs(&self) -> f32 {
        self.core.level_lufs()
    }
    fn level_dba(&self) -> f32 {
        self.core.level_dba()
    }
    fn want_level_meter(&self) {
        self.core.want_level_meter()
    }
    fn sample_rate(&self) -> u32 {
        self.core.sample_rate()
    }
    fn discard_monitor(&self) {
        self.core.discard_monitor()
    }
    fn losses(&self) -> InputLosses {
        self.core.losses()
    }
    fn is_alive(&self) -> bool {
        self.core.is_alive()
    }
}

/// Opens a device's stream and starts its capture thread, given the
/// producer to run on it; returns what keeps the thread (dropped: joined).
pub(crate) type DeviceOpener<'a> =
    &'a mut dyn FnMut(DeviceProducer) -> Result<Box<dyn Send + Sync>, String>;

/// Shares one [`CaptureDevice`] per source id among the taps opened on
/// it (see the module doc).
#[derive(Default)]
pub(crate) struct DeviceRegistry {
    devices: Mutex<HashMap<String, Weak<DeviceOwner>>>,
}

impl DeviceRegistry {
    /// A tap for `pick`, on the running device for its source when there
    /// is one at `rate` with the same channel count, else on a new one
    /// `open` starts (`max_block_frames` per read). Held under the
    /// registry's lock, so two connects to one source share a device
    /// rather than racing to open two. Connect workers only (and the GUI
    /// for the welcome screen's Test), never the audio or a capture thread.
    pub(crate) fn tap(
        &self,
        pick: &InputPick,
        rate: u32,
        max_block_frames: usize,
        open: DeviceOpener<'_>,
    ) -> Result<Arc<dyn InputCapture>, String> {
        self.tap_of_kind(pick, rate, max_block_frames, None, open)
    }

    /// `tap` for a source on the output's clock (`InputClock::output_clock`) with
    /// `input_latency_frames` of input latency.
    pub(crate) fn tap_on_output_clock(
        &self,
        pick: &InputPick,
        rate: u32,
        max_block_frames: usize,
        input_latency_frames: u32,
        open: DeviceOpener<'_>,
    ) -> Result<Arc<dyn InputCapture>, String> {
        self.tap_of_kind(
            pick,
            rate,
            max_block_frames,
            Some(input_latency_frames),
            open,
        )
    }

    fn tap_of_kind(
        &self,
        pick: &InputPick,
        rate: u32,
        max_block_frames: usize,
        output_clock: Option<u32>,
        open: DeviceOpener<'_>,
    ) -> Result<Arc<dyn InputCapture>, String> {
        let channels = pick.source_channels.max(1) as usize;
        let mut devices = self.devices.lock_ignore_poison();
        devices.retain(|_, owner| owner.strong_count() > 0);
        let running = devices
            .get(&pick.source_id)
            .and_then(Weak::upgrade)
            .filter(|owner| {
                let device = &owner.device;
                device.sample_rate == rate.max(1)
                    && device.channels == channels
                    && device.output_clock_latency.is_some() == output_clock.is_some()
                    && device.is_alive()
            });
        let owner = match running {
            Some(owner) => owner,
            None => {
                let (device, producer) = match output_clock {
                    Some(latency) => CaptureDevice::new_on_output_clock(
                        rate,
                        channels,
                        max_block_frames,
                        latency,
                    ),
                    None => CaptureDevice::new(rate, channels, max_block_frames),
                };
                let runner = open(producer)?;
                let owner = Arc::new(DeviceOwner {
                    device,
                    _runner: runner,
                });
                // A device at an older rate keeps running for the taps it
                // still has (a take finishing); new taps get this one.
                devices.insert(pick.source_id.clone(), Arc::downgrade(&owner));
                owner
            }
        };
        let device = owner.device.clone();
        Ok(device.tap(pick, owner))
    }

    /// Devices currently running.
    #[cfg(test)]
    pub(crate) fn running_devices(&self) -> usize {
        self.devices
            .lock_ignore_poison()
            .values()
            .filter(|owner| owner.strong_count() > 0)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_input::InputChannels;

    fn pick(source: &str, channels: InputChannels) -> InputPick {
        InputPick {
            source_id: source.to_string(),
            source_channels: 4,
            channels,
        }
    }

    /// Opens through `registry`, keeping each new device's producer.
    fn tap(
        registry: &DeviceRegistry,
        producers: &mut Vec<DeviceProducer>,
        source: &str,
        channels: InputChannels,
    ) -> Arc<dyn InputCapture> {
        let mut opened = None;
        let capture = registry
            .tap(&pick(source, channels), 48_000, 256, &mut |producer| {
                opened = Some(producer);
                Ok(Box::new(()))
            })
            .unwrap();
        producers.extend(opened);
        capture
    }

    /// Four channels whose samples encode frame and channel.
    fn block(first: u64, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|f| (0..4).map(move |c| ((first + f as u64) * 10 + c) as f32))
            .collect()
    }

    fn drain(capture: &dyn InputCapture) -> Vec<f32> {
        let mut out = vec![0.0; 1 << 16];
        let n = capture.pop_take(&mut out);
        out.truncate(n);
        out
    }

    fn output_clock_tap(
        registry: &DeviceRegistry,
        producers: &mut Vec<DeviceProducer>,
        source: &str,
        channels: InputChannels,
    ) -> Arc<dyn InputCapture> {
        let mut opened = None;
        let capture = registry
            .tap_on_output_clock(&pick(source, channels), 48_000, 256, 100, &mut |producer| {
                opened = Some(producer);
                Ok(Box::new(()))
            })
            .unwrap();
        producers.extend(opened);
        capture
    }

    #[test]
    fn produce_on_output_clock_sets_no_frame0_and_no_drift() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let tap = output_clock_tap(&registry, &mut producers, "jack", InputChannels::Mono(0));
        for b in 0..40u64 {
            producers[0].produce_on_output_clock(&block(b * 256, 256), b * 256);
        }
        let clock = tap.clock();
        assert_eq!(clock.output_clock, Some(100));
        assert_eq!(clock.frame0_ns, None, "no wall-clock timing for this kind");
        assert_eq!(clock.frames_captured, 40 * 256);
        assert!(tap.drift_fit().is_none());
        // A device on its own clock reports neither.
        let own = tap_of(&registry, &mut producers, "m4");
        assert_eq!(own.clock().output_clock, None);
    }

    fn tap_of(
        registry: &DeviceRegistry,
        producers: &mut Vec<DeviceProducer>,
        source: &str,
    ) -> Arc<dyn InputCapture> {
        tap(registry, producers, source, InputChannels::Mono(0))
    }

    #[test]
    fn two_taps_on_one_output_clock_device_see_the_same_frames() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let a = output_clock_tap(&registry, &mut producers, "jack", InputChannels::Mono(0));
        let b = output_clock_tap(&registry, &mut producers, "jack", InputChannels::Mono(0));
        assert_eq!(producers.len(), 1, "one device");
        a.begin_take(300);
        b.begin_take(300);
        // The first block arrives at output frame 256: the gap before it is silence.
        producers[0].produce_on_output_clock(&block(256, 256), 256);
        a.end_take(700);
        b.end_take(700);
        producers[0].produce_on_output_clock(&block(512, 256), 512);
        producers[0].produce_on_output_clock(&block(768, 256), 768);
        assert!(a.take_complete() && b.take_complete());
        let (ta, tb) = (drain(&*a), drain(&*b));
        assert_eq!(ta.len(), 400);
        assert_eq!(ta, tb);
        assert_eq!(ta[0], (300 * 10) as f32);
    }

    #[test]
    fn taps_on_one_source_share_one_device_until_the_last_is_dropped() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let a = tap(&registry, &mut producers, "m4", InputChannels::Mono(0));
        let b = tap(&registry, &mut producers, "m4", InputChannels::Stereo(2, 3));
        let other = tap(&registry, &mut producers, "mic", InputChannels::Mono(0));
        assert_eq!(producers.len(), 2, "one device per source");
        assert_eq!(a.clock().device, b.clock().device);
        assert_ne!(a.clock().device, other.clock().device);
        let device = producers[0].device().clone();
        drop(a);
        assert!(!device.should_stop(), "b still taps it");
        drop(b);
        assert!(device.should_stop(), "the last tap stops the thread");
        assert_eq!(registry.running_devices(), 1);
        // A new tap opens a fresh device.
        let _c = tap(&registry, &mut producers, "m4", InputChannels::Mono(1));
        assert_eq!(producers.len(), 3);
    }

    /// Every tap on a device cuts its take from the same blocks: with one
    /// window, the takes start and end on the same frames.
    #[test]
    fn taps_with_one_window_cut_the_same_frames() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let a = tap(&registry, &mut producers, "m4", InputChannels::Mono(1));
        let b = tap(&registry, &mut producers, "m4", InputChannels::Stereo(2, 3));
        let producer = &mut producers[0];
        producer.produce(&block(0, 1000), 0, 0);
        for capture in [&a, &b] {
            capture.begin_take(300);
            capture.end_take(1700);
        }
        // Odd block sizes, and one larger than a producer block.
        producer.produce(&block(1000, 333), 0, 0);
        producer.produce(&block(1333, 700), 0, 0);
        assert!(a.take_complete() && b.take_complete());
        let (ta, tb) = (drain(&*a), drain(&*b));
        assert_eq!(ta.len(), 1400);
        assert_eq!(tb.len(), 2800);
        for (i, frame) in (300..1700u64).enumerate() {
            assert_eq!(ta[i], (frame * 10 + 1) as f32);
            assert_eq!(tb[2 * i], (frame * 10 + 2) as f32);
            assert_eq!(tb[2 * i + 1], (frame * 10 + 3) as f32);
        }
        assert_eq!(a.clock().frames_captured, 2033);
    }

    #[test]
    fn a_channel_pick_on_an_open_device_does_not_settle_again_but_a_new_device_does() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let first = tap(&registry, &mut producers, "m4", InputChannels::Mono(1));
        producers[0].produce(&block(0, 256), 0, 0);
        assert_eq!(
            first.take_peak_hold(),
            0.0,
            "a new device's opening settles"
        );
        // 300 ms at 48 kHz is 14,400 frames: the device is long past its opening.
        for start in (256..20_000).step_by(256) {
            producers[0].produce(&block(start, 256), 0, 0);
        }
        let second = tap(&registry, &mut producers, "m4", InputChannels::Mono(2));
        producers[0].produce(&block(20_000, 256), 0, 0);
        assert!(
            second.take_peak_hold() > 0.0,
            "the pick change counts at once"
        );
    }

    #[test]
    fn the_device_clock_places_frame_0_from_the_reported_latency() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let a = tap(&registry, &mut producers, "m4", InputChannels::Mono(0));
        assert_eq!(a.clock().frame0_ns, None);
        // 480 frames (10 ms) read at 1 s, with 5 ms more already captured:
        // frame 480 was captured at 995 ms, frame 0 at 985 ms.
        producers[0].produce(&block(0, 480), 1_000_000_000, 5_000_000);
        assert_eq!(a.clock().frame0_ns, Some(985_000_000));
        producers[0].mark_dead();
        assert!(!a.is_alive());
    }

    /// The capture thread's per-block work allocates and frees nothing,
    /// with taps monitoring and recording.
    #[test]
    fn producing_a_block_never_allocates() {
        let registry = DeviceRegistry::default();
        let mut producers = Vec::new();
        let a = tap(&registry, &mut producers, "m4", InputChannels::Mono(0));
        let b = tap(&registry, &mut producers, "m4", InputChannels::Stereo(0, 1));
        let producer = &mut producers[0];
        let raw = block(0, 256);
        // The first block installs the tap list (allocated on the
        // subscribing thread already).
        producer.produce(&raw, 0, 0);
        a.begin_take(0);
        b.begin_take(0);
        let before = (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        );
        // Over a second of blocks, read on time: the drift estimator closes
        // its buckets and refits too.
        for block in 1..=200u64 {
            let read_ns = crate::audio_backend::frames_to_ns(block * 256, 48_000) as u64;
            producer.produce(&raw, read_ns, 0);
        }
        assert!(producer.device().timing.fit().is_some());
        assert_eq!(
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count()
            ),
            before
        );
    }
}
