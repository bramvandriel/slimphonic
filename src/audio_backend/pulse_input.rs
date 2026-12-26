//! The libpulse input capture: `PulseInputBackend` (list/open), the
//! fallback backend's per-device inputs. One `Simple` record stream and
//! one capture thread per source, all its channels, shared by every
//! track bound to it (`audio_input::DeviceRegistry`). See `audio_input`'s
//! module doc for the backend-agnostic half.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use libpulse_binding as pulse;
use libpulse_simple_binding as psimple;
use psimple::Simple;
use pulse::callbacks::ListResult;
use pulse::context::{Context, FlagSet as ContextFlagSet, State as ContextState};
use pulse::def::BufferAttr;
use pulse::mainloop::standard::{IterateResult, Mainloop};
use pulse::proplist::Proplist;
use pulse::sample::{Format, Spec};
use pulse::stream::Direction;

use crate::audio_input::{
    first_interface, AudioInputBackend, DeviceProducer, DeviceRegistry, InputCapture, InputPick,
    InputSource, InputSourceKind, SourceGain,
};

/// How long `list_sources` waits for the context to connect, or for the
/// source list to finish, before giving up quietly. Short: a missing
/// Pulse server fails the connection attempt almost immediately, and the
/// GUI thread that calls this (via a worker, never directly -- see the
/// module doc) shouldn't be able to hang on a very slow one either.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(800);

/// One captured block's frame count; small enough to keep the monitor
/// path's latency low, large enough that the capture thread isn't
/// spinning on tiny Pulse reads.
const BLOCK_FRAMES: usize = 480;

/// The record stream's `BufferAttr::fragsize`, in bytes: one capture
/// block (`BLOCK_FRAMES`) of interleaved `f32` samples at the source's
/// own raw channel count. Pulled out as its own pure function so the
/// arithmetic has a direct test -- see `open`'s own doc comment on why
/// this can't be left as the server's default.
fn record_fragment_bytes(source_channels: u8) -> u32 {
    (BLOCK_FRAMES * source_channels.max(1) as usize * std::mem::size_of::<f32>()) as u32
}

#[derive(Default)]
pub struct PulseInputBackend {
    devices: DeviceRegistry,
}

impl PulseInputBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioInputBackend for PulseInputBackend {
    fn list_sources(&self) -> Vec<InputSource> {
        list_sources_impl().0
    }

    // LINUX-CHECK: Settings > Welcome screen… with a microphone, on both backends: its row names the system's default input, and Test plays 3 s back; with every input off in the sound settings: "No input device".
    fn default_source(&self) -> Option<InputSource> {
        default_source()
    }

    /// A tap on the source's shared capture, opening it first if no
    /// track uses it yet (see the module doc).
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        self.devices
            .tap(pick, output_rate, BLOCK_FRAMES, &mut |producer| {
                open_device(&pick.source_id, pick.source_channels, output_rate, producer)
            })
    }

    fn gain(&self, source_id: &str) -> Result<SourceGain, String> {
        super::pulse_volume::source_gain(source_id)
    }

    fn set_gain(&self, source_id: &str, db: f32) -> Result<(), String> {
        super::pulse_volume::set_source_gain(source_id, db)
    }
}

/// Opens `source_id`'s record stream, every channel at `rate`, and starts
/// its capture thread running `producer`. The returned runner joins the
/// thread when the device's last tap is gone.
fn open_device(
    source_id: &str,
    source_channels: u8,
    rate: u32,
    producer: DeviceProducer,
) -> Result<Box<dyn Send + Sync>, String> {
    let simple = open_record_stream(source_id, source_channels, rate)?;
    // no settings on this thread: captures audio
    let handle = std::thread::Builder::new()
        .name("audio-input-capture".to_string())
        .spawn(move || capture_thread_body(simple, producer, source_channels.max(1) as usize))
        .map_err(|e| format!("Failed to start the capture thread: {e}"))?;
    Ok(Box::new(CaptureThread(Some(handle))))
}

/// `source_id`'s record stream, every channel at `rate`, as a device's
/// capture thread reads it.
fn open_record_stream(source_id: &str, source_channels: u8, rate: u32) -> Result<Simple, String> {
    let source_channels = source_channels.max(1);
    let spec = Spec {
        format: Format::FLOAT32NE,
        channels: source_channels,
        rate,
    };
    if !spec.is_valid() {
        return Err(format!(
            "Can't capture {source_channels} channel(s) at {rate} Hz"
        ));
    }
    // `fragsize` (record-only) is how large a chunk the server
    // accumulates before handing it to the client at all -- leaving
    // `attr` as `None` lets the server pick its own default, which in
    // practice (confirmed live: recording itself was fine, but both the
    // live monitor and the input VU meter ran 1-1.5s stale) can land far
    // higher than this app wants, on top of the PipeWire pulse-compat
    // layer's own history of surprising defaults (see `cpal::
    // pick_target_sample_rate`'s doc comment for the other, unrelated
    // one already found). Pin it to one capture block (`BLOCK_FRAMES`,
    // the same granularity `capture_thread_body` already reads in)
    // instead. This only shortens the delay before audio becomes
    // readable at all; a take's timing comes from the reported latency
    // whatever it is (`take_timing`), live monitoring has no equivalent
    // correction and so is the only place a large fragsize is audible.
    let fragment_bytes = record_fragment_bytes(source_channels);
    let attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: fragment_bytes,
    };
    Simple::new(
        None,
        "Slimphonic",
        Direction::Record,
        Some(source_id),
        "Recording track",
        &spec,
        None,
        Some(&attr),
    )
    .map_err(|e| format!("Failed to open {source_id}: {e}"))
}

/// Joins its capture thread on drop. The thread only notices its device's
/// stop flag between reads (`Simple::read` blocks for one block's
/// duration), so this can briefly stall the caller: always a GUI-side
/// disconnect path, never `mix_callback` (the audio thread never drops a
/// capture, see `TrackHandle::set_input`).
struct CaptureThread(Option<std::thread::JoinHandle<()>>);

impl Drop for CaptureThread {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

/// Every source becomes a row, whatever its state (suspended, idle) or
/// its ports' availability: PulseAudio reports a built-in mic's port as
/// "availability unknown", and a source whose port reads "not available"
/// may still be the one the user means. Only the kind differs: a sink's
/// monitor is `DesktopMonitor`, flagged when it records `default_sink`.
fn input_source_from(
    info: &pulse::context::introspect::SourceInfo,
    default_sink: Option<&str>,
) -> Option<InputSource> {
    let id = info.name.as_ref()?.to_string();
    let display_name = info
        .description
        .as_ref()
        .map(|d| d.to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| id.clone());
    let product_name = short_hardware_name(&info.proplist);
    let monitor_of_sink = info.monitor_of_sink_name.as_deref();
    let is_monitor =
        info.monitor_of_sink.is_some() || monitor_of_sink.is_some() || id.ends_with(".monitor");
    let port_description = info
        .active_port
        .as_ref()
        .and_then(|p| p.description.as_deref())
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    let mic_port = info
        .active_port
        .as_ref()
        .and_then(|p| mic_port_label(p.name.as_deref(), p.description.as_deref()));
    Some(InputSource {
        monitors_default_output: is_monitor
            && crate::audio_input::monitors_default_output(&id, monitor_of_sink, default_sink),
        id,
        display_name,
        product_name,
        mic_port: if is_monitor { None } else { mic_port },
        card: info.card,
        port_description: if is_monitor { None } else { port_description },
        channels: info.sample_spec.channels,
        kind: if is_monitor {
            InputSourceKind::DesktopMonitor
        } else {
            InputSourceKind::Interface
        },
    })
}

/// The active port's label when it is a microphone: ALSA's port names
/// all carry "mic" for one (`analog-input-internal-mic`, `analog-input-
/// headset-mic`, UCM's `[In] Mic1`, ...).
fn mic_port_label(name: Option<&str>, description: Option<&str>) -> Option<String> {
    let name = name?;
    if !name.to_ascii_lowercase().contains("mic") {
        return None;
    }
    Some(
        description
            .filter(|d| !d.is_empty())
            .unwrap_or(name)
            .to_string(),
    )
}

/// A `device.product.name` this long or shorter is trusted as-is; past
/// it, `short_hardware_name` falls back to `alsa.mixer_name` instead.
/// Deliberately just a length check, not a USB-vs-PCI heuristic (an
/// earlier version of this function branched on `device.bus` instead --
/// simpler to reason about, and just as effective in practice: a USB
/// interface's own product name is normally well under this anyway, e.g.
/// "M4" for a MOTU M4, so it's never affected by the threshold).
const MAX_TRUSTED_PRODUCT_NAME_CHARS: usize = 30;

/// The source's own short, human hardware name, when one can be found --
/// see `InputSource::product_name`'s own doc comment for what this feeds.
/// The standard `device.product.name` property is trusted up to
/// [`MAX_TRUSTED_PRODUCT_NAME_CHARS`]; past that it's usually a PCI-
/// attached (typically onboard) codec's udev-derived *controller chip*
/// name, not the actual audio codec, and reads as a long, generic
/// mouthful ("Family 17h/19h HD Audio Controller" -- confirmed via a
/// real `pactl list sources`, not guessed). `alsa.mixer_name` (vendor +
/// codec chip, straight from ALSA's own probe of the codec, e.g.
/// "Realtek ALC285") is the shorter, more specific name for that case.
/// The final row label is truncated to fit one line regardless (`ui/
/// audio_input_ui.rs`'s own `source_row_label`) -- this function's own
/// job is just picking the best *candidate*, not guaranteeing a length.
fn short_hardware_name(proplist: &pulse::proplist::Proplist) -> Option<String> {
    let get = |key: &str| proplist.get_str(key).filter(|p| !p.is_empty());
    let product_name = get(pulse::proplist::properties::DEVICE_PRODUCT_NAME);
    if let Some(name) = &product_name {
        if name.chars().count() <= MAX_TRUSTED_PRODUCT_NAME_CHARS {
            return product_name;
        }
    }
    get("alsa.mixer_name")
        .or(product_name)
        .or_else(|| get("alsa.card_name"))
}

/// Connects to the Pulse server just long enough to run `f` on the live context, then
/// disconnects. `None` when no server answers in time (no autospawn: with no server, in CI
/// or a bare session, this fails fast instead of starting a PulseAudio daemon).
pub(super) fn with_pulse_context<T>(
    client_name: &str,
    f: impl FnOnce(&mut Mainloop, &mut Context) -> T,
) -> Option<T> {
    let mut mainloop = Mainloop::new()?;
    let mut proplist = Proplist::new()?;
    let _ = proplist.set_str(pulse::proplist::properties::APPLICATION_NAME, "Slimphonic");
    let mut context = Context::new_with_proplist(&mainloop, client_name, &proplist)?;
    context
        .connect(None, ContextFlagSet::NOAUTOSPAWN, None)
        .ok()?;

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match mainloop.iterate(false) {
            IterateResult::Quit(_) | IterateResult::Err(_) => return None,
            IterateResult::Success(_) => {}
        }
        match context.get_state() {
            ContextState::Ready => break,
            ContextState::Failed | ContextState::Terminated => return None,
            _ => {}
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let result = f(&mut mainloop, &mut context);
    context.disconnect();
    drop(context);
    Some(result)
}

/// Connects just long enough to list sources, then disconnects. Returns
/// an empty list rather than blocking or panicking when no server
/// answers in time -- exercised by `audio_input::tests::
/// listing_sources_never_panics_or_hangs_without_a_server`, which runs
/// in CI with no Pulse server present at all. With them the name of the server's default source.
fn list_sources_impl() -> (Vec<InputSource>, Option<String>) {
    with_pulse_context("SlimphonicInputList", |mainloop, context| {
        // The default sink first: it is where this app's own output plays
        // (cpal's ALSA "default" device), so its monitor is a feedback risk.
        let defaults: Rc<RefCell<(Option<String>, Option<String>)>> = Rc::default();
        let done = Rc::new(Cell::new(false));
        let cb_defaults = defaults.clone();
        let cb_done = done.clone();
        let _op = context.introspect().get_server_info(move |info| {
            *cb_defaults.borrow_mut() = (
                info.default_sink_name.as_ref().map(|n| n.to_string()),
                info.default_source_name.as_ref().map(|n| n.to_string()),
            );
            cb_done.set(true);
        });
        iterate_until(mainloop, &done);
        let (default_sink, default_source) = defaults.borrow().clone();

        let sources = Rc::new(RefCell::new(Vec::new()));
        let done = Rc::new(Cell::new(false));
        let cb_sources = sources.clone();
        let cb_done = done.clone();
        let _op = context
            .introspect()
            .get_source_info_list(move |result| match result {
                ListResult::Item(info) => {
                    if let Some(source) = input_source_from(info, default_sink.as_deref()) {
                        cb_sources.borrow_mut().push(source);
                    }
                }
                ListResult::End | ListResult::Error => cb_done.set(true),
            });
        iterate_until(mainloop, &done);

        let sources = Rc::try_unwrap(sources)
            .map(|c| c.into_inner())
            .unwrap_or_default();
        (sources, default_source)
    })
    .unwrap_or_default()
}

/// The server's default source; `None` for a monitor, which it falls back on without an input.
pub(super) fn default_source() -> Option<InputSource> {
    let (sources, default) = list_sources_impl();
    let is_default = |s: &InputSource| default.as_deref() == Some(s.id.as_str());
    first_interface(sources.into_iter().filter(is_default).collect())
}

/// What the server calls the sink it plays by default ("Built-in Audio Analog Stereo").
/// On the GUI thread, and a hung sound server can hold it: asked when the welcome screen
/// opens and on its Test only.
pub(super) fn default_sink_description() -> Option<String> {
    with_pulse_context("SlimphonicOutputName", |mainloop, context| {
        let description: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let done = Rc::new(Cell::new(false));
        let cb_description = description.clone();
        let cb_done = done.clone();
        let _op = context
            .introspect()
            .get_sink_info_by_name("@DEFAULT_SINK@", move |result| match result {
                ListResult::Item(info) => {
                    let found = info.description.as_ref().map(|d| d.to_string());
                    *cb_description.borrow_mut() = found.filter(|d| !d.is_empty());
                }
                ListResult::End | ListResult::Error => cb_done.set(true),
            });
        iterate_until(mainloop, &done);
        let description = description.borrow().clone();
        description
    })
    .flatten()
}

/// Runs `mainloop` until `done` is set, or for at most [`CONNECT_TIMEOUT`].
pub(super) fn iterate_until(mainloop: &mut Mainloop, done: &Cell<bool>) {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    while !done.get() {
        match mainloop.iterate(false) {
            IterateResult::Quit(_) | IterateResult::Err(_) => break,
            IterateResult::Success(_) => {}
        }
        if Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `Simple` hides a server-side overflow (the server drops what the
/// client didn't read in time, with no notice), but the server buffer is
/// seconds long and this thread runs real-time, so what can fill up in
/// practice is the take ring behind a slow writer, which `produce`
/// silence-fills.
fn capture_thread_body(simple: Simple, mut producer: DeviceProducer, source_channels: usize) {
    // Same real-time class as the audio callback: a capture thread that
    // gets starved by ordinary-priority work is exactly the underrun
    // this pattern (see `thread_pool.rs`'s workers) exists to avoid.
    // One per device, each one's outcome registered.
    let _rt = crate::rt_priority::raise_current_thread_priority(
        crate::rt_priority::RtRole::InputCapture,
        None,
    );
    crate::rt_priority::enable_flush_denormals();

    let source_channels = source_channels.max(1);
    let mut raw_bytes = vec![0u8; BLOCK_FRAMES * source_channels * 4];
    let mut raw = vec![0.0f32; BLOCK_FRAMES * source_channels];

    while !producer.device().should_stop() {
        if simple.read(&mut raw_bytes).is_err() {
            break;
        }
        // Stamped as soon as the read returns, with the latency reported
        // right then: together they say when this block was captured.
        let read_done_ns = crate::live_events::now_ns();
        let latency_ns = simple.get_latency().map_or(0, |l| l.0.saturating_mul(1000));
        for (chunk, sample) in raw_bytes.as_chunks::<4>().0.iter().zip(raw.iter_mut()) {
            *sample = f32::from_ne_bytes(*chunk);
        }
        producer.produce(&raw, read_done_ns, latency_ns);
    }
    producer.mark_dead();
}

/// One read as the capture thread stamps it: the input frame it ended
/// at, when it returned, and the latency reported then.
#[cfg(test)]
pub(crate) type ReadStamp = (u64, u64, u64);

/// `seconds` of reads from `source_id`, stamped as `capture_thread_body`
/// stamps them (`clock_drift`'s live tests).
#[cfg(test)]
pub(crate) fn record_read_stamps(
    source_id: &str,
    source_channels: u8,
    rate: u32,
    seconds: f64,
) -> Result<Vec<ReadStamp>, String> {
    let simple = open_record_stream(source_id, source_channels, rate)?;
    let mut raw_bytes = vec![0u8; BLOCK_FRAMES * source_channels.max(1) as usize * 4];
    let mut stamps = Vec::new();
    let start = Instant::now();
    let mut end = 0;
    while start.elapsed().as_secs_f64() < seconds {
        simple
            .read(&mut raw_bytes)
            .map_err(|e| format!("Read failed: {e}"))?;
        let read_done_ns = crate::live_events::now_ns();
        let latency_ns = simple.get_latency().map_or(0, |l| l.0.saturating_mul(1000));
        end += BLOCK_FRAMES as u64;
        stamps.push((end, read_done_ns, latency_ns));
    }
    Ok(stamps)
}

#[cfg(test)]
mod mic_port_label_tests {
    use super::mic_port_label;

    /// The onboard codec's active port, as `pactl list sources` shows it
    /// on a Zephyrus laptop: the row this label makes recognizable.
    #[test]
    fn a_microphone_port_is_labelled_by_its_description() {
        assert_eq!(
            mic_port_label(
                Some("analog-input-internal-mic"),
                Some("Internal Microphone")
            ),
            Some("Internal Microphone".to_string())
        );
        assert_eq!(
            mic_port_label(Some("[In] Mic1"), None),
            Some("[In] Mic1".to_string())
        );
    }

    #[test]
    fn a_line_or_interface_port_gets_no_mic_label() {
        assert_eq!(
            mic_port_label(Some("analog-input"), Some("Analog Input")),
            None
        );
        assert_eq!(mic_port_label(None, Some("Microphone")), None);
    }
}

#[cfg(test)]
mod short_hardware_name_tests {
    use super::*;

    fn proplist(pairs: &[(&str, &str)]) -> pulse::proplist::Proplist {
        let mut p = pulse::proplist::Proplist::new().unwrap();
        for (k, v) in pairs {
            p.set_str(k, v).unwrap();
        }
        p
    }

    /// A real onboard codec (measured via `pactl list sources` on an AMD
    /// desktop): `device.product.name` is 35 chars, past the trusted
    /// threshold, so it falls back to `alsa.mixer_name`, which names the
    /// actual codec chip concisely.
    #[test]
    fn a_too_long_product_name_falls_back_to_the_alsa_mixer_name() {
        let p = proplist(&[
            ("device.product.name", "Family 17h/19h HD Audio Controller"),
            ("alsa.mixer_name", "Realtek ALC285"),
            ("alsa.card_name", "HD-Audio Generic"),
        ]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some("Realtek ALC285"));
    }

    /// A real USB interface (measured the same way, a MOTU M4): its own
    /// `device.product.name` ("M4") is well under the trusted length, so
    /// it's kept as-is -- never reaching its own generic `alsa.mixer_
    /// name` ("USB Mixer") at all.
    #[test]
    fn a_short_product_name_is_kept_as_is() {
        let p = proplist(&[
            ("device.product.name", "M4"),
            ("alsa.mixer_name", "USB Mixer"),
            ("alsa.card_name", "M4"),
        ]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some("M4"));
    }

    #[test]
    fn a_product_name_exactly_at_the_threshold_is_kept() {
        let name = "x".repeat(MAX_TRUSTED_PRODUCT_NAME_CHARS);
        let p = proplist(&[("device.product.name", &name), ("alsa.mixer_name", "short")]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some(name.as_str()));
    }

    #[test]
    fn one_character_past_the_threshold_falls_back() {
        let name = "x".repeat(MAX_TRUSTED_PRODUCT_NAME_CHARS + 1);
        let p = proplist(&[("device.product.name", &name), ("alsa.mixer_name", "short")]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some("short"));
    }

    #[test]
    fn falls_back_to_alsa_card_name_when_nothing_else_is_present() {
        let p = proplist(&[("alsa.card_name", "HD-Audio Generic")]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some("HD-Audio Generic"));
    }

    /// A missing `device.product.name` isn't a length problem, but it's
    /// still "not usable" the same way an over-length one is -- falls
    /// through to `alsa.mixer_name` exactly the same.
    #[test]
    fn a_missing_product_name_also_falls_back_to_the_alsa_mixer_name() {
        let p = proplist(&[("alsa.mixer_name", "Realtek ALC285")]);
        assert_eq!(short_hardware_name(&p).as_deref(), Some("Realtek ALC285"));
    }

    #[test]
    fn returns_none_when_the_property_list_has_nothing_useful() {
        assert_eq!(short_hardware_name(&proplist(&[])), None);
    }
}

#[cfg(test)]
mod fragment_size_tests {
    use super::*;

    /// One capture block, not a much larger server-chosen default -- the
    /// regression this guards is a silent revert back to a multi-second
    /// `fragsize` (PulseAudio's own docs note the "sensible" default can
    /// land "something like 2s"), which was live monitoring's actual bug.
    #[test]
    fn fragment_size_is_exactly_one_capture_block() {
        assert_eq!(record_fragment_bytes(1), (BLOCK_FRAMES * 4) as u32);
        assert_eq!(record_fragment_bytes(2), (BLOCK_FRAMES * 2 * 4) as u32);
    }

    #[test]
    fn fragment_size_treats_zero_channels_as_one() {
        assert_eq!(record_fragment_bytes(0), record_fragment_bytes(1));
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    #[test]
    fn listing_sources_never_panics_or_hangs_without_a_server() {
        // No assertion on the *contents*: whether a Pulse server happens
        // to be reachable in this environment is out of this test's
        // control. What must hold either way is that it returns quickly
        // (the backend's own connect timeout) rather than blocking
        // forever or panicking when nothing answers.
        let backend = PulseInputBackend::new();
        let sources = backend.list_sources();
        let _ = sources.len();
    }

    /// Debug helper, run by hand: prints what the input dialog would list
    /// on this machine, to compare against `pactl list sources short`.
    /// `cargo test print_detected_input_sources -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn print_detected_input_sources() {
        for source in PulseInputBackend::new().list_sources() {
            println!("{source:?}");
        }
    }

    /// Live, on the real sound server: two tracks on one source (its
    /// first channel mono, and its first two as a stereo pair) share one
    /// capture thread and record one window from the same blocks, so the
    /// mono take is sample for sample the stereo take's left channel.
    /// Uses `SLIMPHONIC_LIVE_SOURCE` (a source id from
    /// `print_detected_input_sources`) or else the first source with two
    /// or more channels, preferring an interface over a monitor.
    /// `cargo test live_two_tracks_on_one_source -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_two_tracks_on_one_source_record_sample_identical_takes() {
        use crate::audio_input::InputChannels;
        const RATE: u32 = 48_000;
        let backend = PulseInputBackend::new();
        let sources = backend.list_sources();
        let wanted = std::env::var("SLIMPHONIC_LIVE_SOURCE").ok();
        let source = match &wanted {
            Some(id) => sources.iter().find(|s| &s.id == id),
            None => sources
                .iter()
                .filter(|s| s.channels >= 2)
                .min_by_key(|s| s.kind != InputSourceKind::Interface),
        }
        .expect("a source with two or more channels")
        .clone();
        println!("source: {} ({} ch)", source.id, source.channels);
        let pick = |channels| InputPick {
            source_id: source.id.clone(),
            source_channels: source.channels,
            channels,
        };
        let mono = backend.open(&pick(InputChannels::Mono(0)), RATE).unwrap();
        let stereo = backend
            .open(&pick(InputChannels::Stereo(0, 1)), RATE)
            .unwrap();
        assert_eq!(mono.clock().device, stereo.clock().device, "one device");
        let deadline = Instant::now() + Duration::from_secs(3);
        while mono.clock().frame0_ns.is_none() {
            assert!(Instant::now() < deadline, "no audio from {}", source.id);
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = crate::rt_priority::rt_status();
        println!(
            "capture threads: {} ({} real-time)",
            status.input_captures_total, status.input_captures_ok
        );
        assert_eq!(status.input_captures_total, 1, "one thread for both");

        // One second, starting 100 ms from now.
        let start = mono.clock().frames_captured + RATE as u64 / 10;
        let stop = start + RATE as u64;
        for capture in [&mono, &stereo] {
            capture.begin_take(start);
            capture.end_take(stop);
        }
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut buf = vec![0.0f32; 8192];
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let done = mono.take_complete() && stereo.take_complete();
            let n = mono.pop_take(&mut buf);
            a.extend_from_slice(&buf[..n]);
            let m = stereo.pop_take(&mut buf);
            b.extend_from_slice(&buf[..m]);
            if done && n == 0 && m == 0 {
                break;
            }
            assert!(Instant::now() < deadline, "the takes never completed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(a.len(), RATE as usize);
        assert_eq!(b.len(), 2 * RATE as usize);
        let peak = a.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        println!(
            "peak {peak:.5} (0 means the source was silent: then only the lengths prove much)"
        );
        let mismatches = (0..a.len()).filter(|&k| a[k] != b[2 * k]).count();
        assert_eq!(mismatches, 0, "the two takes differ");
    }
}
