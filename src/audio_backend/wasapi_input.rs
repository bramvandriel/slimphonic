//! The WASAPI input capture: `WasapiInputBackend` (list/open), the cpal
//! backend's per-device inputs on Windows, through cpal's input streams.
//! One stream per device, all its channels, shared by every track bound to
//! it (`audio_input::DeviceRegistry`); cpal's own thread runs the callback.
//! What a block goes through is in [`CaptureFeed`], which needs no device.

use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use resampling::SampleRateConverter;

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

    fn default_source(&self) -> Option<InputSource> {
        input_source_from(&cpal::default_host().default_input_device()?)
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

/// Opens `source_id`'s stream, every channel, running `producer` (which takes
/// `engine_rate`) in its callback. Dropping the returned runner ends the
/// stream and joins its thread.
fn open_device(
    source_id: &str,
    source_channels: u8,
    engine_rate: u32,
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
    // A shared-mode capture runs only at the rate Windows has set for the device;
    // `CaptureFeed` converts another one.
    let native = device.default_input_config().map_err(failed)?;
    let mut config = native.config();
    // What the producer was made for; a device that changed since refuses it here.
    config.channels = source_channels.max(1) as u16;

    let on_error = producer.device().clone();
    let channels = config.channels as usize;
    let mut feed = CaptureFeed::new(producer, native.sample_rate(), engine_rate, channels);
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
/// The `held_back` newest frames, which the converter still keeps, always count.
/// All at the device's `rate`.
fn latency_ns(since_capture: Duration, frames: usize, held_back: usize, rate: u32) -> u64 {
    let lasting = |frames: usize| Duration::from_nanos(frames as u64 * 1_000_000_000 / rate as u64);
    let mut latency = since_capture.saturating_sub(lasting(frames));
    if latency > Duration::from_secs(1) {
        latency = Duration::ZERO;
    }
    (latency + lasting(held_back)).as_nanos() as u64
}

/// What the capture callback does with a block. Allocation- and lock-free.
struct CaptureFeed {
    producer: DeviceProducer,
    /// The device's block as `f32`; room for a second, far past any packet.
    raw: Vec<f32>,
    /// For a device at another rate than the engine: the converter, and its output for one
    /// block, both with room for the same second.
    conversion: Option<(SampleRateConverter, Vec<f32>)>,
    silence: SilenceWatch,
    device_rate: u32,
    channels: usize,
}

impl CaptureFeed {
    fn new(producer: DeviceProducer, device_rate: u32, engine_rate: u32, channels: usize) -> Self {
        let second = device_rate as usize;
        let conversion = (device_rate != engine_rate).then(|| {
            producer.device().set_converted_from(device_rate);
            let mut converter = SampleRateConverter::new(channels, device_rate, engine_rate);
            converter.reserve(second);
            // A second in gives a second out, and a frame more by the rounding.
            let out = Vec::with_capacity((engine_rate as usize + 1) * channels);
            (converter, out)
        });
        Self {
            producer,
            raw: Vec::with_capacity(second * channels),
            conversion,
            silence: SilenceWatch {
                zeros: 0,
                limit: second * channels * SILENCE_SECS,
            },
            device_rate,
            channels,
        }
    }

    /// One block, whose callback began at `read_done_ns`, `since_capture`
    /// after its first frame was captured.
    fn block(&mut self, data: &cpal::Data, read_done_ns: u64, since_capture: Duration) {
        to_f32(data, &mut self.raw);
        let frames = self.raw.len() / self.channels;
        let (block, held_back) = match &mut self.conversion {
            Some((converter, out)) => {
                out.clear();
                converter.push(&self.raw, out);
                (&*out, converter.lookahead())
            }
            None => (&self.raw, 0),
        };
        // The converter's first blocks can give nothing yet, and so no frame to put a time on.
        if !block.is_empty() {
            let latency = latency_ns(since_capture, frames, held_back, self.device_rate);
            self.producer.produce(block, read_done_ns, latency);
        }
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
