//! The cpal backend: output through cpal's default device (ALSA on
//! Linux, which PipeWire's ALSA layer usually serves). Inputs, on Linux,
//! are one libpulse capture per device (`pulse_input.rs`), on Windows one
//! cpal input stream per device (`wasapi_input.rs`); elsewhere there are
//! none yet (`no_inputs.rs`). The default backend.

use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::worker_context::{next_generation, WorkerContext, WorkerContextKind};
use super::{
    run_block_caught, AudioBackend, AudioStream, BlockTiming, DeviceInfo, ExtraOutputs,
    StreamCallbacks, StreamFormat, StreamRequest,
};
use crate::audio_input::AudioInputBackend;
use crate::platform::rt::{current_thread_id, raise_self_before_handover};
use crate::rt_priority::{
    enable_flush_denormals, raise_audio_thread_priority_async, realtime_disabled, tid_channel,
};

/// See the module doc.
pub struct CpalBackend {
    input: Arc<dyn AudioInputBackend>,
}

impl CpalBackend {
    pub fn new() -> Self {
        Self {
            input: Self::input_backend(),
        }
    }

    /// This backend's input capture, on its own (it needs no output).
    pub fn input_backend() -> Arc<dyn AudioInputBackend> {
        #[cfg(target_os = "linux")]
        {
            Arc::new(super::pulse_input::PulseInputBackend::new())
        }
        #[cfg(windows)]
        {
            Arc::new(super::wasapi_input::WasapiInputBackend::new())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Arc::new(super::no_inputs::NoInputs)
        }
    }
}

impl CpalBackend {
    pub const NAME: &'static str = if cfg!(target_os = "linux") {
        "cpal/libpulse"
    } else if cfg!(windows) {
        // The "Fell back to" line shows it.
        "WASAPI"
    } else {
        "cpal"
    };
}

impl AudioBackend for CpalBackend {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// Only the default output device: that's the one `open` uses.
    fn devices(&self) -> Result<Vec<DeviceInfo>, String> {
        let device = default_output_device()?;
        let ranges = rate_ranges(&output_configs(&device)?);
        Ok(vec![DeviceInfo {
            name: device
                .description()
                .map_or_else(|_| "<unknown>".to_string(), |d| d.name().to_string()),
            rates: super::known_rates_in_ranges(&ranges),
            preferred_rate: pick_target_sample_rate(&ranges),
        }])
    }

    /// Re-queries the default device every time, so a rebuild picks up a
    /// changed default.
    fn open(
        &mut self,
        request: StreamRequest,
        callbacks: StreamCallbacks,
    ) -> Result<Box<dyn AudioStream>, String> {
        let device = default_output_device()?;
        let configs = output_configs(&device)?;
        let supported = output_config(&configs, request.sample_rate);
        let mut config: cpal::StreamConfig = supported.config();
        config.buffer_size = match request.buffer_frames {
            Some(n) => match supported.buffer_size() {
                cpal::SupportedBufferSize::Range { min, max } => {
                    cpal::BufferSize::Fixed(n.clamp(*min, *max))
                }
                cpal::SupportedBufferSize::Unknown => cpal::BufferSize::Fixed(n),
            },
            None => cpal::BufferSize::Default,
        };
        let out_channels = config.channels as usize;
        let sample_rate = config.sample_rate;
        let device_buffer_frames = match config.buffer_size {
            cpal::BufferSize::Fixed(n) => n,
            cpal::BufferSize::Default => 0,
        };
        eprintln!(
            "Audio output: {out_channels} channel(s) @ {sample_rate}Hz, buffer {:?}",
            config.buffer_size
        );
        let format = StreamFormat {
            sample_rate,
            out_channels,
            rates: super::known_rates_in_ranges(&rate_ranges(&configs)),
            rate_fixed_by_server: false,
        };

        let StreamCallbacks {
            make_process,
            events,
            clock,
        } = callbacks;
        let mut process = make_process(&format);
        let error_events = events.clone();
        let mut priority_tid_sent = false;
        // Priority escalation happens on the helper thread, but on Windows a thread only
        // raises itself: the first block does that, then sends its id.
        let (tid_tx, tid_rx) = tid_channel();
        raise_audio_thread_priority_async(tid_rx, None);
        // Asked here: the answer reads the environment, which the callback must not.
        let may_raise = realtime_disabled().is_none();
        // The previous callback's output timestamp and frame count, for xrun
        // detection. Fresh per stream, so the first callback after a rebuild
        // is never compared against the old stream's.
        let mut previous_callback: Option<(cpal::StreamInstant, usize)> = None;

        let stream = device
            .build_output_stream(
                config,
                move |output: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    // First, so the reported latency is measured from about
                    // the same instant.
                    let callback_ns = crate::live_events::now_ns();
                    if !priority_tid_sent {
                        if may_raise {
                            raise_self_before_handover();
                        }
                        let _ = tid_tx.try_send(current_thread_id());
                        priority_tid_sent = true;
                        enable_flush_denormals();
                    }
                    let frames = output.len() / out_channels.max(1);
                    // cpal's ALSA backend, measured here: playback
                    // timestamps advance by frames/rate per callback (jitter
                    // well under 0.1 ms), so a longer step is a real gap.
                    let playback = info.timestamp().playback;
                    if let Some((previous, previous_frames)) = previous_callback {
                        if is_timeline_gap(
                            playback.duration_since(previous),
                            previous_frames,
                            sample_rate,
                        ) {
                            events.xrun();
                        }
                    }
                    previous_callback = Some((playback, frames));
                    // cpal's own output latency, or one buffer if it has none
                    // to report.
                    let latency_ns = playback
                        .checked_duration_since(info.timestamp().callback)
                        .map_or(
                            frames as u64 * 1_000_000_000 / sample_rate.max(1) as u64,
                            |d| d.as_nanos() as u64,
                        );
                    // Inputs come through the per-device captures, not here.
                    let rendered = run_block_caught(
                        &mut *process,
                        &clock,
                        output,
                        out_channels,
                        sample_rate,
                        BlockTiming {
                            callback_ns,
                            output_latency_ns: latency_ns,
                            device_buffer_frames,
                            deadline_ns: None,
                            capture_ns: 0,
                        },
                        // Extra outputs need JACK (the trait default refuses them).
                        ExtraOutputs::empty(),
                    );
                    if !rendered {
                        output.fill(0.0);
                        events.shutdown("cpal callback panicked");
                    }
                },
                // cpal's ALSA host calls this on the stream's own worker thread (the one that
                // runs the callback above), between periods; `reset_requested` only stores atomics.
                move |err: cpal::Error| {
                    error_events.stream_error(&err.to_string());
                    if error_needs_rebuild(err.kind()) {
                        error_events.reset_requested(super::OUTPUT_DEVICE_LOST);
                    }
                },
                None,
            )
            .map_err(|e| e.to_string())?;
        Ok(Box::new(CpalStream {
            stream,
            format,
            worker_context: WorkerContext::new(next_generation(), WorkerContextKind::realtime()),
        }))
    }

    /// 512 frames: responsive, and clear of the sizes that crackle.
    fn startup_buffer(&self) -> Option<u32> {
        Some(512)
    }

    fn inputs(&self) -> Option<Arc<dyn AudioInputBackend>> {
        Some(self.input.clone())
    }
}

/// A cpal output stream; dropping it closes the device and joins its
/// callback thread.
struct CpalStream {
    stream: cpal::Stream,
    format: StreamFormat,
    worker_context: WorkerContext,
}

impl AudioStream for CpalStream {
    fn worker_context(&self) -> WorkerContext {
        self.worker_context.clone()
    }

    fn backend_threads(&self) -> usize {
        usize::from(crate::rt_priority::rt_status().backend_thread.is_some())
    }

    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn observed_block_frames(&self) -> Option<u32> {
        self.stream.buffer_size().ok().filter(|&n| n > 0)
    }

    #[cfg(target_os = "linux")]
    fn default_sink_description(&self) -> Option<String> {
        super::pulse_input::default_sink_description()
    }

    fn start(&mut self) -> Result<(), String> {
        self.stream.play().map_err(|e| e.to_string())
    }

    fn stop(&mut self) -> Result<(), String> {
        self.stream.pause().map_err(|e| e.to_string())
    }
}

fn default_output_device() -> Result<cpal::Device, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    // cpal opens the default through an activation Windows completes on a thread of its own,
    // which can fail with a changed thread mode after a device change; a listed device is
    // activated on this thread. The listed one does not follow a later change of default.
    #[cfg(windows)]
    let device = {
        let opens = device.default_output_config().map(drop);
        if let Err(e) = &opens {
            eprintln!("Audio output: the default device failed ({e}); trying it by its id");
        }
        let listed = || cpal::default_host().output_devices().into_iter().flatten();
        default_or_listed(device, opens.map_err(|e| e.to_string()), listed, |d| {
            d.id().ok()
        })?
    };
    Ok(device)
}

/// `default` when it `opens`, else the listed device with its id, else why it did not open.
#[cfg(any(windows, test))]
fn default_or_listed<D, I: PartialEq, L: Iterator<Item = D>>(
    default: D,
    opens: Result<(), String>,
    listed: impl FnOnce() -> L,
    id: impl Fn(&D) -> Option<I>,
) -> Result<D, String> {
    let Err(why) = opens else { return Ok(default) };
    id(&default)
        .and_then(|wanted| listed().find(|d| id(d).as_ref() == Some(&wanted)))
        .ok_or(why)
}

/// Whether a stream error means the output is gone for good, so the stream must be rebuilt
/// (on whatever the default device is now). `DeviceNotAvailable`: the device was unplugged
/// or vanished, and ALSA's worker thread ends after reporting it, so no block comes again.
/// `StreamInvalidated`: cpal says the stream must be rebuilt. `HostUnavailable`: the sound
/// server under the stream is gone. Every other kind (an xrun, a busy device, a rerouted
/// default, a backend error the worker carries on after) is counted and logged only.
fn error_needs_rebuild(kind: cpal::ErrorKind) -> bool {
    use cpal::ErrorKind as Kind;
    matches!(
        kind,
        Kind::DeviceNotAvailable | Kind::StreamInvalidated | Kind::HostUnavailable
    )
}

/// Picks a well-known rate inside one of the device's `(min, max)` rate ranges, preferring
/// 48kHz. "Always take the highest rate" was tried first: on a
/// PipeWire/PulseAudio desktop the default device advertises a range
/// like 1..384000Hz regardless of the graph's real rate (usually 48kHz),
/// and running above it made the graph resample or renegotiate
/// continuously — the cause of unexplained callback stalls. Falls back
/// to the highest maximum only if no known rate fits. WASAPI lists one range per rate, 8 kHz
/// first, so every range is asked, never only the first.
fn pick_target_sample_rate(ranges: &[(u32, u32)]) -> u32 {
    const PREFERRED_SAMPLE_RATES: [u32; 6] = [48_000, 44_100, 192_000, 176_400, 96_000, 88_200];
    let fits = |r: &u32| ranges.iter().any(|(min, max)| (min..=max).contains(&r));
    PREFERRED_SAMPLE_RATES
        .into_iter()
        .find(fits)
        .unwrap_or_else(|| ranges.iter().map(|(_, max)| *max).max().unwrap_or(48_000))
}

/// Each config's `(min, max)` sample rates, for the pickers above.
fn rate_ranges(configs: &[cpal::SupportedStreamConfigRange]) -> Vec<(u32, u32)> {
    configs
        .iter()
        .map(|c| (c.min_sample_rate(), c.max_sample_rate()))
        .collect()
}

/// The device's f32 configs, only the stereo ones when it has any: some devices list a mono
/// or multichannel config first, which silently breaks panning. Never empty.
fn output_configs(device: &cpal::Device) -> Result<Vec<cpal::SupportedStreamConfigRange>, String> {
    let f32_configs: Vec<_> = device
        .supported_output_configs()
        .map_err(|e| e.to_string())?
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .collect();
    if f32_configs.is_empty() {
        return Err("output device has no f32 stream format".to_string());
    }
    let stereo: Vec<_> = f32_configs
        .iter()
        .filter(|c| c.channels() == 2)
        .cloned()
        .collect();
    Ok(if stereo.is_empty() {
        f32_configs
    } else {
        stereo
    })
}

/// The config to open at `rate`, or when none holds it, at the first one's end of range on that side
/// (cpal panics on a rate outside the range; plain ALSA can offer a single one). `configs`
/// is never empty.
fn output_config(
    configs: &[cpal::SupportedStreamConfigRange],
    rate: u32,
) -> cpal::SupportedStreamConfig {
    // WASAPI lists one config per rate (8 kHz first), PipeWire one wide range.
    let range = configs
        .iter()
        .find(|c| (c.min_sample_rate()..=c.max_sample_rate()).contains(&rate))
        .copied()
        .unwrap_or(configs[0]);
    range.with_sample_rate(rate.clamp(range.min_sample_rate(), range.max_sample_rate()))
}

/// Whether the time between two callbacks' output timestamps shows a gap
/// in the output timeline: longer than the previous callback's frames
/// last, plus a tolerance of `max(1 ms, a quarter block)` for scheduling
/// jitter.
///
/// This measures the callback timeline, not the device's: one late
/// callback that the device buffer (several periods) absorbs, with a burst
/// of short callbacks catching up afterwards, counts too. Accepted: the
/// gaps actually seen on the dev machine were longer than the whole
/// buffer with no catch-up burst after them, i.e. real underruns.
pub(super) fn is_timeline_gap(
    elapsed: std::time::Duration,
    prev_frames: usize,
    sample_rate: u32,
) -> bool {
    let block = std::time::Duration::from_secs_f64(prev_frames as f64 / sample_rate.max(1) as f64);
    let tolerance = (block / 4).max(std::time::Duration::from_millis(1));
    elapsed > block + tolerance
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[test]
    fn a_rate_no_config_holds_opens_at_one_the_first_config_has() {
        let only = |rate| {
            let buffer = cpal::SupportedBufferSize::Unknown;
            cpal::SupportedStreamConfigRange::new(2, rate, rate, buffer, cpal::SampleFormat::F32)
        };
        let configs = [only(48_000), only(96_000)];
        for (asked, opened) in [(44_100, 48_000), (96_000, 96_000), (192_000, 48_000)] {
            assert_eq!(output_config(&configs, asked).sample_rate(), opened);
        }
    }

    #[test]
    fn a_timeline_gap_needs_more_than_the_block_plus_its_tolerance() {
        // 128 frames at 48 kHz = 2.667 ms; tolerance max(1 ms, 0.67 ms).
        assert!(!is_timeline_gap(Duration::from_micros(2_700), 128, 48_000));
        assert!(!is_timeline_gap(Duration::from_micros(3_600), 128, 48_000));
        assert!(is_timeline_gap(Duration::from_micros(3_700), 128, 48_000));
        // 2048 frames = 42.7 ms; tolerance a quarter block, 10.7 ms.
        assert!(!is_timeline_gap(Duration::from_millis(53), 2048, 48_000));
        assert!(is_timeline_gap(Duration::from_millis(54), 2048, 48_000));
    }

    /// Records each block's start and reported latency; renders silence.
    struct Stopwatch {
        log: Arc<std::sync::Mutex<Vec<(u64, usize, u64)>>>,
    }

    impl crate::audio_backend::Process for Stopwatch {
        fn process(&mut self, block: &mut crate::audio_backend::DuplexBlock<'_>) {
            block.output.fill(0.0);
            if let Ok(mut log) = self.log.try_lock() {
                log.push((block.callback_ns, block.frames, block.output_latency_ns));
            }
        }
    }

    fn median<T: Ord + Copy>(mut v: Vec<T>) -> T {
        v.sort();
        v[v.len() / 2]
    }

    #[test]
    #[ignore = "opens the default output device (silent); run by hand"]
    fn cpal_timestamp_step_matches_the_block() {
        use crate::audio_backend::fake::CountingEvents;
        use crate::audio_backend::FrameClock;

        let log = Arc::new(std::sync::Mutex::new(Vec::with_capacity(4096)));
        let for_process = log.clone();
        let events = Arc::new(CountingEvents::default());
        let rate = 48_000;
        let mut stream = CpalBackend::new()
            .open(
                StreamRequest {
                    sample_rate: rate,
                    buffer_frames: Some(512),
                },
                StreamCallbacks {
                    make_process: Box::new(move |_| Box::new(Stopwatch { log: for_process })),
                    events: events.clone(),
                    clock: Arc::new(FrameClock::default()),
                },
            )
            .expect("the default output opens");
        stream.start().expect("starts");
        std::thread::sleep(std::time::Duration::from_secs(3));
        stream.stop().expect("stops");
        let observed = stream.observed_block_frames();
        let format_rate = stream.format().sample_rate;
        drop(stream);

        let log = log.lock().unwrap().clone();
        assert!(log.len() > 100, "only {} callbacks", log.len());
        let frames = median(log.iter().map(|e| e.1).collect());
        let step_ns = median(log.windows(2).map(|w| w[1].0 - w[0].0).collect());
        let block_ns = frames as u64 * 1_000_000_000 / format_rate as u64;
        let latency_ns = median(log.iter().map(|e| e.2).collect());
        eprintln!(
            "[cpal-timestamps] rate {format_rate}, observed {observed:?}, median frames {frames}, \
             median step {step_ns} ns vs block {block_ns} ns, median latency {latency_ns} ns \
             ({:.2} buffers), xruns {}",
            latency_ns as f64 / block_ns as f64,
            events.xruns.load(Ordering::Relaxed)
        );
        assert_eq!(observed, Some(frames as u32));
        assert!(
            step_ns.abs_diff(block_ns) <= 100_000,
            "step {step_ns} vs {block_ns}"
        );
        assert!(
            (block_ns..=4 * block_ns).contains(&latency_ns),
            "latency {latency_ns}"
        );
    }

    #[test]
    fn a_device_that_is_gone_rebuilds_the_stream_and_other_errors_do_not() {
        use cpal::ErrorKind as Kind;
        for kind in [
            Kind::DeviceNotAvailable,
            Kind::StreamInvalidated,
            Kind::HostUnavailable,
        ] {
            assert!(error_needs_rebuild(kind), "{kind:?}");
        }
        for kind in [
            Kind::Xrun,
            Kind::DeviceBusy,
            Kind::DeviceChanged,
            Kind::BackendError,
            Kind::Other,
            Kind::RealtimeDenied,
            Kind::ResourceExhausted,
        ] {
            assert!(!error_needs_rebuild(kind), "{kind:?}");
        }
    }

    #[test]
    fn a_default_that_does_not_open_gives_way_to_the_listed_device_with_its_id() {
        let fails = || Err("thread mode".to_string());
        let listed = [("listed", Some(1)), ("listed", Some(2)), ("listed", None)];
        for (id, opens, picked) in [
            (Some(2), Ok(()), Ok(("default", Some(2)))),
            (Some(2), fails(), Ok(("listed", Some(2)))),
            (Some(3), fails(), Err("thread mode".to_string())),
            (None, fails(), Err("thread mode".to_string())),
        ] {
            let got = default_or_listed(("default", id), opens, || listed.into_iter(), |d| d.1);
            assert_eq!(got, picked, "{id:?}");
        }
    }

    #[test]
    fn prefers_48khz_in_a_wide_open_range() {
        // A PipeWire-style 1..384000 range: 48kHz must win over the top.
        assert_eq!(pick_target_sample_rate(&[(8_000, 192_000)]), 48_000);
    }

    #[test]
    fn prefers_48khz_even_when_a_lower_top_is_available() {
        assert_eq!(pick_target_sample_rate(&[(8_000, 96_000)]), 48_000);
    }

    #[test]
    fn does_not_blindly_chase_an_absurd_reported_maximum() {
        // 200kHz isn't a real rate; 48kHz inside the range wins.
        assert_eq!(pick_target_sample_rate(&[(44_100, 200_000)]), 48_000);
    }

    #[test]
    fn falls_back_to_max_rate_when_no_standard_rate_is_in_range() {
        assert_eq!(pick_target_sample_rate(&[(50_000, 60_000)]), 60_000);
    }

    #[test]
    fn common_44_1k_only_interface_still_gets_44_1k() {
        assert_eq!(pick_target_sample_rate(&[(44_100, 44_100)]), 44_100);
    }

    #[test]
    fn a_device_listing_one_range_per_rate_gets_48k_and_every_rate() {
        // WASAPI: one config per rate, 8 kHz first.
        let ranges = [
            (8_000, 8_000),
            (44_100, 44_100),
            (48_000, 48_000),
            (96_000, 96_000),
        ];
        assert_eq!(pick_target_sample_rate(&ranges), 48_000);
        assert_eq!(
            super::super::known_rates_in_ranges(&ranges),
            [44_100, 48_000, 96_000]
        );
    }

    #[test]
    fn an_interface_without_48k_or_44_1k_still_gets_its_own_highest_rate() {
        // No 48k/44.1k available: climb to the highest known rate in range.
        assert_eq!(pick_target_sample_rate(&[(88_200, 96_000)]), 96_000);
    }
}
