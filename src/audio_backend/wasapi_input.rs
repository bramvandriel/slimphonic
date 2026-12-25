//! The WASAPI input capture: `WasapiInputBackend` (list/open), the cpal
//! backend's per-device inputs on Windows, through cpal's input streams.
//! One stream per device, all its channels, shared by every track bound to
//! it (`audio_input::DeviceRegistry`); cpal's own thread runs the callback.
//! What a block goes through is in [`CaptureFeed`], which needs no device.

use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::audio_input::{
    AudioInputBackend, DeviceProducer, DeviceRegistry, InputCapture, InputPick, InputSource,
    InputSourceKind,
};
use crate::rt_priority::{enable_flush_denormals, raise_current_thread_priority, RtRole};

/// The most frames the taps get at once; WASAPI's shared-mode packets are
/// about this long (10 ms at 48 kHz).
const BLOCK_FRAMES: usize = 480;

/// How long a device gives only zeros before it counts as silent.
const SILENCE_SECS: usize = 2;

#[derive(Default)]
pub struct WasapiInputBackend {
    devices: DeviceRegistry,
}

impl WasapiInputBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioInputBackend for WasapiInputBackend {
    fn list_sources(&self) -> Vec<InputSource> {
        cpal::default_host()
            .input_devices()
            .map(|devices| devices.filter_map(|d| input_source_from(&d)).collect())
            .unwrap_or_default()
    }

    /// A tap on the device's shared capture, opening it first if no track
    /// uses it yet.
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        self.devices
            .tap(pick, output_rate, BLOCK_FRAMES, &mut |producer| {
                open_device(&pick.source_id, pick.source_channels, output_rate, producer)
            })
    }
}

/// `device` as a row; `None` when Windows gives it no id, name or format
/// (it could not be opened either).
fn input_source_from(device: &cpal::Device) -> Option<InputSource> {
    let description = device.description().ok()?;
    Some(InputSource {
        id: device.id().ok()?.id().to_string(),
        display_name: description.name().to_string(),
        // The sound card's name ("Realtek(R) Audio"), which groups its inputs in the dialog.
        product_name: description.driver().map(str::to_string),
        mic_port: None,
        card: None,
        port_description: None,
        channels: device.default_input_config().ok()?.channels().min(255) as u8,
        kind: InputSourceKind::Interface,
        monitors_default_output: false,
    })
}

/// Why a device running at `device_rate` cannot record for an engine at
/// `engine_rate`, if it cannot.
fn rate_refusal(device: &str, device_rate: u32, engine_rate: u32) -> Option<String> {
    (device_rate != engine_rate).then(|| {
        format!(
            "{device} runs at {device_rate} Hz and Slimphonic at {engine_rate} Hz. \
             Set the device to {engine_rate} Hz in Windows, or pick {device_rate} Hz under \
             Settings > Audio… > Sample Rate."
        )
    })
}

/// Opens `source_id`'s stream, every channel at `rate`, running `producer`
/// in its callback. Dropping the returned runner ends the stream and joins
/// its thread.
fn open_device(
    source_id: &str,
    source_channels: u8,
    rate: u32,
    producer: DeviceProducer,
) -> Result<Box<dyn Send + Sync>, String> {
    let device = cpal::default_host()
        .input_devices()
        .map_err(|e| format!("Failed to open {source_id}: {e}"))?
        .find(|d| d.id().is_ok_and(|id| id.id() == source_id))
        .ok_or_else(|| format!("Failed to open {source_id}: not found"))?;
    let name = device
        .description()
        .map_or_else(|_| source_id.to_string(), |d| d.name().to_string());
    let failed = |e: cpal::Error| format!("Failed to open {name}: {e}");
    // A shared-mode capture runs only at the rate Windows has set for the device.
    let native = device.default_input_config().map_err(failed)?;
    if let Some(refusal) = rate_refusal(&name, native.sample_rate(), rate) {
        return Err(refusal);
    }
    let mut config = native.config();
    // What the producer was made for; a device that changed since refuses it here.
    config.channels = source_channels.max(1) as u16;

    let on_error = producer.device().clone();
    let mut feed = CaptureFeed::new(producer, rate, config.channels as usize);
    let mut registration = None;
    let stream = device
        .build_input_stream_raw(
            config,
            native.sample_format(),
            move |data: &cpal::Data, info: &cpal::InputCallbackInfo| {
                let read_done_ns = crate::live_events::now_ns();
                // Only a thread itself can raise its priority on Windows, so the first block does.
                registration.get_or_insert_with(|| {
                    enable_flush_denormals();
                    raise_current_thread_priority(RtRole::InputCapture, None)
                });
                let at = info.timestamp();
                feed.block(data, read_done_ns, at.callback.duration_since(at.capture));
            },
            // cpal ends the thread after every error but an xrun.
            move |err: cpal::Error| {
                if err.kind() != cpal::ErrorKind::Xrun {
                    eprintln!("Audio input: {err}");
                    on_error.mark_dead();
                }
            },
            None,
        )
        .map_err(failed)?;
    stream.play().map_err(failed)?;
    Ok(Box::new(stream))
}

/// The audio captured after a block of `frames`, in nanoseconds, which is what
/// `produce` wants: WASAPI stamps the block's first frame, `since_capture` ago.
/// Over a second is a stamp WASAPI flagged as invalid (cpal drops the flag): 0,
/// or it would set the latency mean and every good block after it be rejected.
fn latency_ns(since_capture: Duration, frames: usize, rate: u32) -> u64 {
    let block = Duration::from_nanos(frames as u64 * 1_000_000_000 / rate as u64);
    let latency = since_capture.saturating_sub(block);
    if latency > Duration::from_secs(1) {
        return 0;
    }
    latency.as_nanos() as u64
}

/// What the capture callback does with a block. Allocation- and lock-free.
struct CaptureFeed {
    producer: DeviceProducer,
    /// The block as the producer takes it; room for a second, far past any packet.
    raw: Vec<f32>,
    silence: SilenceWatch,
    rate: u32,
    channels: usize,
}

impl CaptureFeed {
    fn new(producer: DeviceProducer, rate: u32, channels: usize) -> Self {
        let second = rate as usize * channels;
        Self {
            producer,
            raw: Vec::with_capacity(second),
            silence: SilenceWatch {
                zeros: 0,
                limit: second * SILENCE_SECS,
            },
            rate,
            channels,
        }
    }

    /// One block, whose callback began at `read_done_ns`, `since_capture`
    /// after its first frame was captured.
    fn block(&mut self, data: &cpal::Data, read_done_ns: u64, since_capture: Duration) {
        to_f32(data, &mut self.raw);
        let latency = latency_ns(since_capture, self.raw.len() / self.channels, self.rate);
        self.producer.produce(&self.raw, read_done_ns, latency);
        self.producer
            .device()
            .set_silent(self.silence.observe(&self.raw));
    }
}

/// Counts the exact zeros a device gives in a row: Windows' microphone
/// privacy switch gives silence, not an error.
/// WASAPI's own "this packet is silent" flag is not seen: cpal does not pass it on.
struct SilenceWatch {
    zeros: usize,
    limit: usize,
}

impl SilenceWatch {
    /// Whether the device has given only zeros for `limit` samples, `raw` the newest.
    fn observe(&mut self, raw: &[f32]) -> bool {
        self.zeros = if raw.iter().all(|&s| s == 0.0) {
            self.zeros.saturating_add(raw.len())
        } else {
            0
        };
        self.zeros >= self.limit
    }
}

/// `data` as `f32` in `out`, whatever format the device runs in. The match
/// holds every format cpal's WASAPI host names; another one leaves `out` empty.
fn to_f32(data: &cpal::Data, out: &mut Vec<f32>) {
    fn convert<T: SizedSample>(data: &cpal::Data, out: &mut Vec<f32>)
    where
        f32: FromSample<T>,
    {
        let samples = data.as_slice::<T>().unwrap_or_default();
        out.extend(samples.iter().map(|&s| f32::from_sample_(s)));
    }
    out.clear();
    match data.sample_format() {
        SampleFormat::U8 => convert::<u8>(data, out),
        SampleFormat::I16 => convert::<i16>(data, out),
        SampleFormat::I24 => convert::<cpal::I24>(data, out),
        SampleFormat::I32 => convert::<i32>(data, out),
        SampleFormat::I64 => convert::<i64>(data, out),
        SampleFormat::F32 => convert::<f32>(data, out),
        SampleFormat::F64 => convert::<f64>(data, out),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
