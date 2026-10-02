//! The libpulse backend: `PulseInputBackend` (list/open) and
//! `PulseInputCapture` (the per-binding capture thread + rings). See the
//! parent module's doc comment for the overall shape.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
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

use super::{
    AudioInputBackend, InputCapture, InputChannels, InputPick, InputSource, InputSourceKind,
};
use crate::atomic_value::AtomicF32;
use crate::lock::LockIgnorePoison;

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
/// Monitor ring headroom, in seconds of stereo audio, ahead of whatever
/// `mix_callback` drains per block.
const MONITOR_RING_SECONDS: usize = 2;
/// Take ring headroom: generous, since a disk stall on the writer thread
/// must not lose audio (`take_writer.rs` drains it, not the audio
/// thread). 20 s of mono 48 kHz is 3.8 MB per connected input.
const TAKE_RING_SECONDS: usize = 20;
/// The most monitor audio allowed to queue ahead of a pop, in frames
/// (~40 ms at 48 kHz). Anything older is dropped on the next pop: a track
/// that wasn't drained for a while (muted tracks skip their pops, and
/// the capture runs before `TrackHandle::set_input` lands) would
/// otherwise monitor seconds behind the input, forever.
const MONITOR_MAX_BACKLOG_FRAMES: usize = 2048;

/// The record stream's `BufferAttr::fragsize`, in bytes: one capture
/// block (`BLOCK_FRAMES`) of interleaved `f32` samples at the source's
/// own raw channel count. Pulled out as its own pure function so the
/// arithmetic has a direct test -- see `open`'s own doc comment on why
/// this can't be left as the server's default.
fn record_fragment_bytes(source_channels: u8) -> u32 {
    (BLOCK_FRAMES * source_channels.max(1) as usize * std::mem::size_of::<f32>()) as u32
}

#[derive(Default)]
pub struct PulseInputBackend;

impl PulseInputBackend {
    pub fn new() -> Self {
        Self
    }
}

impl AudioInputBackend for PulseInputBackend {
    fn list_sources(&self) -> Vec<InputSource> {
        list_sources_impl()
    }

    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        let source_channels = pick.source_channels.max(1);
        let spec = Spec {
            format: Format::FLOAT32NE,
            channels: source_channels,
            rate: output_rate,
        };
        if !spec.is_valid() {
            return Err(format!(
                "Can't capture {source_channels} channel(s) at {output_rate} Hz"
            ));
        }
        // `fragsize` (record-only) is how large a chunk the server
        // accumulates before handing it to the client at all -- leaving
        // `attr` as `None` lets the server pick its own default, which in
        // practice (confirmed live: recording itself was fine, but both
        // the live monitor and the input VU meter ran 1-1.5s stale) can
        // land far higher than this app wants, on top of the PipeWire
        // pulse-compat layer's own history of surprising defaults (see
        // `audio::pick_target_sample_rate`'s doc comment for the other,
        // unrelated one already found). Pin it to one capture block
        // (`BLOCK_FRAMES`, the same granularity `capture_thread_body`
        // already reads in) instead. This only shortens the delay before
        // audio becomes readable at all; it doesn't touch what actually
        // gets recorded, which was never the affected path -- the take's
        // own placement math (`take_writer::take_start_placement`) already
        // corrects for whatever `get_latency()` reports, live monitoring
        // has no equivalent correction and so is the only place a large
        // fragsize is actually audible as delay.
        let fragment_bytes = record_fragment_bytes(source_channels);
        let attr = BufferAttr {
            maxlength: u32::MAX,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: fragment_bytes,
        };
        let simple = Simple::new(
            None,
            "Slimphonic",
            Direction::Record,
            Some(&pick.source_id),
            "Recording track",
            &spec,
            None,
            Some(&attr),
        )
        .map_err(|e| format!("Failed to open {}: {e}", pick.source_id))?;

        let shared = Arc::new(CaptureShared::new(pick.channels, output_rate));
        let thread_shared = shared.clone();
        let handle = std::thread::Builder::new()
            .name("audio-input-capture".to_string())
            .spawn(move || {
                capture_thread_body(simple, thread_shared, source_channels as usize, output_rate)
            })
            .map_err(|e| format!("Failed to start the capture thread: {e}"))?;
        Ok(Arc::new(PulseInputCapture {
            shared,
            handle: Mutex::new(Some(handle)),
        }))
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
    let mic_port = info
        .active_port
        .as_ref()
        .and_then(|p| mic_port_label(p.name.as_deref(), p.description.as_deref()));
    Some(InputSource {
        monitors_default_output: is_monitor
            && super::monitors_default_output(&id, monitor_of_sink, default_sink),
        id,
        display_name,
        product_name,
        mic_port: if is_monitor { None } else { mic_port },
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

/// Connects just long enough to list sources, then disconnects. Returns
/// an empty list rather than blocking or panicking when no server
/// answers in time -- exercised by `audio_input::tests::
/// listing_sources_never_panics_or_hangs_without_a_server`, which runs
/// in CI with no Pulse server present at all.
fn list_sources_impl() -> Vec<InputSource> {
    let Some(mut mainloop) = Mainloop::new() else {
        return Vec::new();
    };
    let Some(mut proplist) = Proplist::new() else {
        return Vec::new();
    };
    let _ = proplist.set_str(pulse::proplist::properties::APPLICATION_NAME, "Slimphonic");
    let Some(mut context) = Context::new_with_proplist(&mainloop, "SlimphonicInputList", &proplist)
    else {
        return Vec::new();
    };
    // No autospawn: with no server (CI, a bare session) this must fail
    // fast, not try to start a PulseAudio daemon.
    if context
        .connect(None, ContextFlagSet::NOAUTOSPAWN, None)
        .is_err()
    {
        return Vec::new();
    }

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match mainloop.iterate(false) {
            IterateResult::Quit(_) | IterateResult::Err(_) => return Vec::new(),
            IterateResult::Success(_) => {}
        }
        match context.get_state() {
            ContextState::Ready => break,
            ContextState::Failed | ContextState::Terminated => return Vec::new(),
            _ => {}
        }
        if Instant::now() > deadline {
            return Vec::new();
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    // The default sink first: it is where this app's own output plays
    // (cpal's ALSA "default" device), so its monitor is a feedback risk.
    let default_sink: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let done = Rc::new(Cell::new(false));
    let cb_default_sink = default_sink.clone();
    let cb_done = done.clone();
    let _op = context.introspect().get_server_info(move |info| {
        *cb_default_sink.borrow_mut() = info.default_sink_name.as_ref().map(|n| n.to_string());
        cb_done.set(true);
    });
    iterate_until(&mut mainloop, &done);
    let default_sink = default_sink.borrow().clone();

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
    iterate_until(&mut mainloop, &done);

    context.disconnect();
    drop(context);
    Rc::try_unwrap(sources)
        .map(|c| c.into_inner())
        .unwrap_or_default()
}

/// Runs `mainloop` until `done` is set, or for at most [`CONNECT_TIMEOUT`].
fn iterate_until(mainloop: &mut Mainloop, done: &Cell<bool>) {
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

/// A live Pulse capture, as `TrackHandle::input` holds it. Owns the
/// capture thread: dropping the last handle stops and joins it, which
/// is what disconnecting (or undoing past a connect) relies on to close
/// the Pulse stream.
pub struct PulseInputCapture {
    shared: Arc<CaptureShared>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// What the capture thread and the consumers share: the two rings
/// `mix_callback` (monitor) and `take_writer.rs` (take) drain, plus the
/// readouts. The thread holds its own `Arc` to this, never to
/// `PulseInputCapture` itself, so the owner's drop can run while the
/// thread is still inside a blocking read.
struct CaptureShared {
    pick: InputChannels,
    /// The record stream's rate (Pulse resamples to it if the source
    /// runs at another).
    sample_rate: u32,
    monitor: rt_handoff::SpscRing,
    take: rt_handoff::SpscRing,
    peak: AtomicF32,
    latency_frames: AtomicU32,
    underruns: AtomicU32,
    recording: AtomicBool,
    stop: AtomicBool,
    alive: AtomicBool,
}

impl CaptureShared {
    fn new(pick: InputChannels, output_rate: u32) -> Self {
        let rate = output_rate.max(1) as usize;
        Self {
            pick,
            sample_rate: output_rate.max(1),
            monitor: rt_handoff::SpscRing::new(rate * MONITOR_RING_SECONDS * 2),
            take: rt_handoff::SpscRing::new(rate * TAKE_RING_SECONDS * pick.count() as usize),
            peak: AtomicF32::new(0.0),
            latency_frames: AtomicU32::new(0),
            underruns: AtomicU32::new(0),
            recording: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
        }
    }

    /// The monitor pop, with the backlog cap: whatever queued beyond
    /// `MONITOR_MAX_BACKLOG_FRAMES` plus this block is dropped first, so
    /// the monitor stays close behind the input however long the
    /// consumer was away. Wait-free, like the pop itself.
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        let max_queued = MONITOR_MAX_BACKLOG_FRAMES * 2 + out.len();
        let queued = self.monitor.queued();
        if queued > max_queued {
            self.monitor.discard(queued - max_queued);
        }
        self.monitor.pop(out) / 2
    }
}

impl InputCapture for PulseInputCapture {
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        self.shared.pop_monitor_stereo(out)
    }

    fn pop_take(&self, out: &mut [f32]) -> usize {
        self.shared.take.pop(out)
    }

    fn clear_take(&self) {
        self.shared.take.discard(self.shared.take.queued());
    }

    fn set_recording(&self, recording: bool) {
        self.shared.recording.store(recording, Ordering::Relaxed);
    }

    fn peak(&self) -> f32 {
        self.shared.peak.get()
    }

    fn latency_frames(&self) -> u32 {
        self.shared.latency_frames.load(Ordering::Relaxed)
    }

    fn sample_rate(&self) -> u32 {
        self.shared.sample_rate
    }

    fn underruns(&self) -> u32 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
    }
}

impl Drop for PulseInputCapture {
    fn drop(&mut self) {
        // The capture thread only notices between reads (`Simple::read`
        // blocks for one block's duration), so this can briefly stall
        // the caller -- always the GUI thread's disconnect path here,
        // never `mix_callback`.
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.lock_ignore_poison().take() {
            let _ = handle.join();
        }
    }
}

/// One captured frame's picked channel(s), de-interleaved from the raw
/// source-channel-count frame `raw`.
fn pick_frame(raw: &[f32], pick: InputChannels) -> (f32, f32) {
    match pick {
        InputChannels::Mono(ch) => {
            let v = raw.get(ch as usize).copied().unwrap_or(0.0);
            (v, v)
        }
        InputChannels::Stereo(l, r) => (
            raw.get(l as usize).copied().unwrap_or(0.0),
            raw.get(r as usize).copied().unwrap_or(0.0),
        ),
    }
}

fn capture_thread_body(
    simple: Simple,
    capture: Arc<CaptureShared>,
    source_channels: usize,
    output_rate: u32,
) {
    // Same real-time class as the audio callback: a capture thread that
    // gets starved by ordinary-priority work is exactly the underrun
    // this pattern (see `thread_pool.rs`'s workers) exists to avoid.
    let _rt =
        crate::rt_priority::raise_current_thread_priority(crate::rt_priority::RtRole::InputCapture);
    crate::rt_priority::enable_flush_denormals();

    let source_channels = source_channels.max(1);
    let mut raw_bytes = vec![0u8; BLOCK_FRAMES * source_channels * 4];
    let mut raw = vec![0.0f32; BLOCK_FRAMES * source_channels];
    let mut monitor_buf = Vec::with_capacity(BLOCK_FRAMES * 2);
    let mut take_buf = Vec::with_capacity(BLOCK_FRAMES * capture.pick.count() as usize);

    while !capture.stop.load(Ordering::Relaxed) {
        if simple.read(&mut raw_bytes).is_err() {
            break;
        }
        for (chunk, sample) in raw_bytes.as_chunks::<4>().0.iter().zip(raw.iter_mut()) {
            *sample = f32::from_ne_bytes(*chunk);
        }

        monitor_buf.clear();
        take_buf.clear();
        let recording = capture.recording.load(Ordering::Relaxed);
        let mut peak = 0.0f32;
        for frame in raw.chunks_exact(source_channels) {
            let (l, r) = pick_frame(frame, capture.pick);
            peak = peak.max(l.abs()).max(r.abs());
            monitor_buf.push(l);
            monitor_buf.push(r);
            if recording {
                match capture.pick {
                    InputChannels::Mono(_) => take_buf.push(l),
                    InputChannels::Stereo(_, _) => {
                        take_buf.push(l);
                        take_buf.push(r);
                    }
                }
            }
        }
        capture.peak.set(peak);
        if capture.monitor.push(&monitor_buf) < monitor_buf.len() {
            capture.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if !take_buf.is_empty() && capture.take.push(&take_buf) < take_buf.len() {
            capture.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if let Ok(latency) = simple.get_latency() {
            let frames = latency.0.saturating_mul(output_rate as u64) / 1_000_000;
            capture
                .latency_frames
                .store(frames.min(u32::MAX as u64) as u32, Ordering::Relaxed);
        }
    }
    capture.alive.store(false, Ordering::Relaxed);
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
mod backlog_tests {
    use super::*;

    #[test]
    fn a_monitor_pop_drops_everything_older_than_the_backlog_cap() {
        // No Pulse involved: `CaptureShared` alone owns the rings.
        let shared = CaptureShared::new(InputChannels::Mono(0), 48_000);
        // Half a second nobody drained (a muted track), stamped so the
        // pop's contents show where in the stream it came from.
        let stale: Vec<f32> = (0..48_000).map(|i| i as f32).collect();
        assert_eq!(shared.monitor.push(&stale), stale.len());
        let mut out = vec![0.0f32; 512 * 2];
        assert_eq!(shared.pop_monitor_stereo(&mut out), 512);
        let expected_first = (stale.len() - MONITOR_MAX_BACKLOG_FRAMES * 2 - out.len()) as f32;
        assert_eq!(out[0], expected_first, "the oldest samples were skipped");
        assert!(shared.monitor.queued() <= MONITOR_MAX_BACKLOG_FRAMES * 2);
    }

    #[test]
    fn a_monitor_pop_within_the_cap_drops_nothing() {
        let shared = CaptureShared::new(InputChannels::Mono(0), 48_000);
        let fresh: Vec<f32> = (0..1024).map(|i| i as f32).collect();
        shared.monitor.push(&fresh);
        let mut out = vec![0.0f32; 512 * 2];
        assert_eq!(shared.pop_monitor_stereo(&mut out), 512);
        assert_eq!(out[0], 0.0);
        assert_eq!(shared.monitor.queued(), 0);
    }
}
