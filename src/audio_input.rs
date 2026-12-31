//! Audio input capture: a Recording track's external input (`plans/
//! 20260919.AudioInput.md`) — see `app_inputs.rs` for the
//! connect/disconnect model glue and `take_writer.rs` for turning
//! captured audio into a project sample.
//!
//! This is the backend-agnostic half of a backend's per-device captures
//! (`audio_backend::AudioBackend::inputs`): the [`AudioInputBackend`]/[`InputCapture`] traits,
//! `DeviceRegistry`/`CaptureDevice` (one capture per device, fanned out
//! to a tap per bound track) and `CaptureCore`, each tap's rings,
//! counters and take window. The backends live with their output,
//! such as `audio_backend::pulse_input::PulseInputBackend` (libpulse).
//!
//! A capture thread runs independently of `audio::mix_callback` (it
//! blocks on its API's read), so it must never be the audio callback
//! itself. It runs at the callback's own real-time priority (see
//! `thread_pool.rs`'s workers for the same pattern) so a capture stall
//! can't be starved by ordinary-priority threads, and it never touches a
//! lock the audio thread might hold — only wait-free
//! `rt_handoff::SpscRing`s.

use std::sync::Arc;

// ---------------------------------------------------------------------
// Backend-agnostic model
// ---------------------------------------------------------------------

/// What kind of source a `list_sources` row is, so the dialog can group
/// them. `Application` is documented in `plans/20260919.AudioInput.md`'s
/// "Desktop audio" section but not built.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputSourceKind {
    /// A capture device: an audio interface's inputs, a microphone.
    Interface,
    /// A sink's `.monitor`: whatever the computer plays on that output.
    DesktopMonitor,
}

/// One selectable row before a mono/stereo pick is made.
#[derive(Clone, Debug, PartialEq)]
pub struct InputSource {
    /// Backend-stable id, opaque to the engine; a Pulse source name today.
    pub id: String,
    pub display_name: String,
    /// The hardware's own short name, when one can be found (`pulse_
    /// backend::short_hardware_name`'s own doc comment has the full
    /// priority order and why it differs for USB vs. PCI/onboard
    /// devices) — usually shorter and more specific than `display_name`
    /// (PulseAudio's own "MOTU M4 Analog Stereo"-style description,
    /// which appends the port/channel config). `None` only when the
    /// source's property list has none of the properties that priority
    /// order checks at all.
    pub product_name: Option<String>,
    /// The active port's own name when it is a microphone ("Internal
    /// Microphone"): an onboard codec's product name ("Realtek ALC285")
    /// doesn't tell a user this row is the computer's built-in mic.
    pub mic_port: Option<String>,
    /// The sound card the source belongs to (PulseAudio's card index); sources sharing one are
    /// one device in the dialog. `None` for a backend that has no cards.
    pub card: Option<u32>,
    /// The active port's own description ("Mic In 1L", "Line In L"): what tells apart the
    /// several sources one interface publishes.
    pub port_description: Option<String>,
    /// The source's own channel count.
    pub channels: u8,
    pub kind: InputSourceKind,
    /// Records what the default output plays, which is where this app's
    /// own output goes (cpal's ALSA "default" device lands on the sound
    /// server's default sink): monitoring it while recording feeds the
    /// input back into itself. See [`feedback_risk_message`].
    pub monitors_default_output: bool,
}

/// Whether a source named `source_name` (the monitor of `monitor_of_sink`,
/// if any) captures what `default_sink` plays. With no known default sink
/// every monitor counts: it could be the one this app plays to.
pub fn monitors_default_output(
    source_name: &str,
    monitor_of_sink: Option<&str>,
    default_sink: Option<&str>,
) -> bool {
    let Some(default_sink) = default_sink else {
        return monitor_of_sink.is_some() || source_name.ends_with(".monitor");
    };
    monitor_of_sink == Some(default_sink)
        || source_name.strip_suffix(".monitor") == Some(default_sink)
}

/// The warning the input dialog shows, and asks the user to confirm,
/// before connecting a source that records this app's own output; `None`
/// when connecting `source` is safe.
pub fn feedback_risk_message(source: &InputSource) -> Option<String> {
    source.monitors_default_output.then(|| {
        format!(
            "\"{}\" records everything this computer plays, Slimphonic included.\n\n\
             While this track monitors its input, what it records is played back out and \
             recorded again, over and over: a feedback loop that can build into a very loud \
             howl within seconds, hard on your ears and your speakers.\n\n\
             To stay safe, listen on headphones, or mute this track (the take still records) \
             or turn its input knob down before you start recording.",
            source.display_name
        )
    })
}

/// Which raw channel(s) of a source a binding actually uses, as 0-based
/// indices into its interleaved stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum InputChannels {
    Mono(u8),
    Stereo(u8, u8),
}

impl InputChannels {
    /// How many channels this pick reads from the source stream.
    pub fn count(self) -> u8 {
        match self {
            InputChannels::Mono(_) => 1,
            InputChannels::Stereo(_, _) => 2,
        }
    }
}

/// What the dialog asks `AudioInputBackend::open` to connect.
#[derive(Clone, Debug)]
pub struct InputPick {
    pub source_id: String,
    pub source_channels: u8,
    pub channels: InputChannels,
}

/// The dialog's row list for a source with `channels` raw channels: every
/// mono channel, then every adjacent stereo pair -- "In 1".."In N" plus
/// "In 1+2", "In 3+4", ...; a plain stereo source instead gets "L"/"R"/
/// "L+R", the more familiar labels for the common case. Pure, so it's
/// unit-tested without touching Pulse at all.
pub fn channel_picks(channels: u8) -> Vec<(String, InputChannels)> {
    if channels == 2 {
        return vec![
            ("L".to_string(), InputChannels::Mono(0)),
            ("R".to_string(), InputChannels::Mono(1)),
            ("L+R".to_string(), InputChannels::Stereo(0, 1)),
        ];
    }
    let mut picks = Vec::new();
    for ch in 0..channels {
        picks.push((format!("In {}", ch + 1), InputChannels::Mono(ch)));
    }
    let mut ch = 0u8;
    while ch + 1 < channels {
        picks.push((
            format!("In {}+{}", ch + 1, ch + 2),
            InputChannels::Stereo(ch, ch + 1),
        ));
        ch += 2;
    }
    picks
}

/// `frames` at `sample_rate` as whole milliseconds, rounded up: a loss is
/// never shown as "0 ms".
pub fn lost_ms(frames: u64, sample_rate: u32) -> u64 {
    (frames * 1000).div_ceil(sample_rate.max(1) as u64)
}

/// Something a capture device has to tell the user ([`InputCapture::take_notice`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputNotice {
    /// It gives only silence; never from a system that reports a blocked input.
    Silent,
    /// It runs at `device_rate`, converted to the capture's `sample_rate`.
    Converted { device_rate: u32 },
}

/// Everything a capture lost since it was opened, as counts that only
/// grow.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct InputLosses {
    /// Captured take frames that didn't fit the take ring (the writer
    /// fell behind): written as silence instead, so the take keeps its
    /// length and timing.
    pub take_lost_frames: u64,
    /// Capture blocks that lost take frames.
    pub take_loss_blocks: u64,
    /// Monitor audio dropped while the monitor ran: the ring was full, or
    /// so far behind that the pop skipped ahead (a click).
    pub monitor_overflows: u64,
    /// Audio blocks that found too little monitor audio queued (a gap).
    pub monitor_starved: u64,
}

impl InputLosses {
    /// The growth from `earlier` to `self`, both readings of the same
    /// capture.
    pub fn since(self, earlier: InputLosses) -> InputLosses {
        InputLosses {
            take_lost_frames: self
                .take_lost_frames
                .saturating_sub(earlier.take_lost_frames),
            take_loss_blocks: self
                .take_loss_blocks
                .saturating_sub(earlier.take_loss_blocks),
            monitor_overflows: self
                .monitor_overflows
                .saturating_sub(earlier.monitor_overflows),
            monitor_starved: self.monitor_starved.saturating_sub(earlier.monitor_starved),
        }
    }

    /// One line for the track's tooltip, or `None` when nothing was lost.
    pub fn describe(&self, sample_rate: u32) -> Option<String> {
        let mut parts = Vec::new();
        if self.take_lost_frames > 0 {
            let ms = lost_ms(self.take_lost_frames, sample_rate);
            parts.push(format!("{ms} ms of recording lost (filled with silence)"));
        }
        let gaps = self.monitor_overflows + self.monitor_starved;
        if gaps > 0 {
            parts.push(format!("{gaps} monitoring glitch(es)"));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Where a capture's frames sit in time, for frame-stamped takes
/// (`take_timing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputClock {
    /// Which device: captures with one id cut their frames from the same
    /// stream, so one frame index means one instant on all of them.
    pub device: usize,
    /// When the device captured its input frame 0, on `live_events::
    /// now_ns`'s clock; `None` before its first block.
    pub frame0_ns: Option<i64>,
    /// Frames the device captured so far.
    pub frames_captured: u64,
    /// The one place the kinds of device are told apart. `Some(input latency in frames)`: the
    /// frames arrive inside the audio callback on the engine's own frame clock (JACK, ASIO,
    /// Core Audio), so a take's delta is fixed (`input + output latency + record offset`),
    /// nothing is fitted, steered or resampled, and the monitor is one block behind. `None`: a
    /// device on its own clock (`frame0_ns`, drift fit); a rope is told apart by `routed_source`.
    pub output_clock: Option<u32>,
}

/// A live, connected input: the audio thread's own view (rings, meter,
/// losses) plus the take window `app_inputs` drives and `take_writer.rs`
/// drains.
/// `Send + Sync`: shared behind `Arc` in `TrackHandle::input`.
pub trait InputCapture: Send + Sync {
    /// Consumer (audio thread): pops up to `out.len() / 2` frames of
    /// stereo-interleaved, mono-duplicated-if-needed audio into `out`;
    /// returns frames actually popped. A short pop is silence for the
    /// rest, exactly like every other `try_lock` miss in `mix_callback`.
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize;
    /// Consumer (the take writer thread): pops up to `out.len()` samples
    /// in the pick's own channel count (1 for Mono, 2 for Stereo).
    fn pop_take(&self, out: &mut [f32]) -> usize;
    /// Consumer side too: drops whatever the take ring still holds. Only
    /// while no take writer drains it (right before a take starts).
    fn clear_take(&self);
    /// GUI: starts a take at `start_frame` on the capture's device clock
    /// (`clock`), the window open-ended until `end_take`; frames before
    /// it never reach the take ring, frames from it on do, even ones
    /// already captured. Only while no take writer drains the ring.
    fn begin_take(&self, start_frame: u64);
    /// GUI: ends the running take before `stop_frame` (one past its last
    /// frame); a frame at or before what was already cut ends it at once.
    fn end_take(&self, stop_frame: u64);
    /// Whether the latest take's whole window has reached the take ring,
    /// so its writer can finish once the ring is empty.
    fn take_complete(&self) -> bool;
    /// Where this capture's frames sit in time (see [`InputClock`]).
    fn clock(&self) -> InputClock;
    /// The device's measured line on the wall clock (`clock_drift`), for
    /// drift between it and the output; `None` until measured, or for a
    /// capture that has none.
    fn drift_fit(&self) -> Option<crate::clock_drift::DriftFit> {
        None
    }
    /// The latest block's peak (0..~a few, unclamped) for the input knob's VU disc; 0 for a
    /// capture without one.
    fn peak(&self) -> f32 {
        0.0
    }
    /// The largest block peak since the last call (the Recording dialog's
    /// Level chart; a frame misses most blocks). 0 for a capture without one.
    fn take_peak_hold(&self) -> f32 {
        0.0
    }
    /// The Level chart's loudness readings of the picked channels, in dB: the short-term LUFS
    /// (3 s) and the A-weighted level (400 ms). Silence for a capture without a meter.
    fn level_lufs(&self) -> f32 {
        f32::NEG_INFINITY
    }
    fn level_dba(&self) -> f32 {
        f32::NEG_INFINITY
    }
    /// GUI: a Level chart for this capture is on screen, so the meter behind `level_lufs` and
    /// `level_dba` runs for the next second; without a request it does no work and reads
    /// silence. Called every frame the chart is drawn.
    fn want_level_meter(&self) {}
    /// The rate this capture delivers, fixed when it was opened: a take's
    /// WAV header and length use it, and a capture at another rate than
    /// the engine's is reconnected (`app_inputs::reconcile_input_rates`).
    fn sample_rate(&self) -> u32;
    /// Audio thread, for a muted track: drops the queued monitor audio, so
    /// the ring neither overflows meanwhile nor plays stale audio on
    /// unmute.
    fn discard_monitor(&self);
    /// What this capture lost since it was opened.
    fn losses(&self) -> InputLosses;
    /// Whether the capture thread is still alive (a vanished device, a
    /// Pulse server restart).
    fn is_alive(&self) -> bool;
    /// GUI: what to tell the user about the device now, each notice once per opened device,
    /// however many tracks share it.
    fn take_notice(&self) -> Option<InputNotice> {
        None
    }
    /// The track whose rope this capture records: `Some` only for an in-engine
    /// [`track_feed::TrackFeed`], whose clock is the engine's output frames.
    fn routed_source(&self) -> Option<u64> {
        None
    }
    /// Audio thread, once per block, for a capture that has a `routed_source`: the rope's
    /// audio for this block. Nothing for a device.
    fn push_routed(&self, _block: track_feed::RoutedBlock) {}
    /// GUI: the capture is being replaced or removed (`TrackHandle::set_input`). An in-engine
    /// feed stops being alive, so a take still draining from it finishes with what it has
    /// instead of waiting for blocks that no longer come. Nothing for a device.
    fn release(&self) {}
    /// The latency the routed audio arrives with against the song, as the last block saw it.
    fn routed_latency(&self) -> u32 {
        0
    }
}

/// A source's input gain as the system holds it: dB over the source's neutral point
/// (`audio_backend::pulse_volume`), with the range the dialog offers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceGain {
    pub db: f32,
    pub min_db: f32,
    pub max_db: f32,
}

pub(crate) fn first_interface(sources: Vec<InputSource>) -> Option<InputSource> {
    (sources.into_iter()).find(|s| s.kind == InputSourceKind::Interface)
}

/// Discovers sources and opens a capture: what a backend hands out
/// through `audio_backend::AudioBackend::inputs`.
pub trait AudioInputBackend: Send + Sync {
    fn list_sources(&self) -> Vec<InputSource>;
    /// The input the system records from by default, never a monitor of an output; `None`
    /// without an input device. A backend that knows no default names its first interface.
    fn default_source(&self) -> Option<InputSource> {
        first_interface(self.list_sources())
    }
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String>;
    /// Whether the set of sources changed since this was last asked (a device plugged in
    /// or out), so the GUI lists again. Consumes the news.
    fn sources_changed(&self) -> bool {
        false
    }
    /// The system's input gain for `source_id`, blocking (call from a worker).
    fn gain(&self, _source_id: &str) -> Result<SourceGain, String> {
        Err("this backend has no input gain".to_string())
    }
    /// Sets the system's input gain for `source_id` to `db` over its neutral point, blocking.
    fn set_gain(&self, _source_id: &str, _db: f32) -> Result<(), String> {
        Err("this backend has no input gain".to_string())
    }
}

pub(crate) mod capture_core;
mod device_capture;
mod monitor_rate;
pub(crate) mod track_feed;
#[cfg(any(target_os = "linux", test))]
pub(crate) use device_capture::CaptureDevice;
#[cfg(any(target_os = "linux", windows, test))]
pub(crate) use device_capture::{DeviceProducer, DeviceRegistry};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_channel_interface_yields_mono_and_paired_stereo_rows() {
        let picks = channel_picks(4);
        assert_eq!(
            picks,
            vec![
                ("In 1".to_string(), InputChannels::Mono(0)),
                ("In 2".to_string(), InputChannels::Mono(1)),
                ("In 3".to_string(), InputChannels::Mono(2)),
                ("In 4".to_string(), InputChannels::Mono(3)),
                ("In 1+2".to_string(), InputChannels::Stereo(0, 1)),
                ("In 3+4".to_string(), InputChannels::Stereo(2, 3)),
            ]
        );
    }

    #[test]
    fn stereo_source_yields_l_r_and_l_plus_r() {
        let picks = channel_picks(2);
        assert_eq!(
            picks,
            vec![
                ("L".to_string(), InputChannels::Mono(0)),
                ("R".to_string(), InputChannels::Mono(1)),
                ("L+R".to_string(), InputChannels::Stereo(0, 1)),
            ]
        );
    }

    #[test]
    fn mono_source_yields_a_single_row() {
        assert_eq!(
            channel_picks(1),
            vec![("In 1".to_string(), InputChannels::Mono(0))]
        );
    }

    #[test]
    fn odd_channel_count_leaves_the_last_channel_unpaired() {
        let picks = channel_picks(3);
        assert_eq!(
            picks,
            vec![
                ("In 1".to_string(), InputChannels::Mono(0)),
                ("In 2".to_string(), InputChannels::Mono(1)),
                ("In 3".to_string(), InputChannels::Mono(2)),
                ("In 1+2".to_string(), InputChannels::Stereo(0, 1)),
            ]
        );
    }

    #[test]
    fn losses_describe_only_what_was_lost() {
        assert_eq!(InputLosses::default().describe(48_000), None);
        let losses = InputLosses {
            take_lost_frames: 480,
            take_loss_blocks: 1,
            monitor_overflows: 1,
            monitor_starved: 2,
        };
        assert_eq!(
            losses.describe(48_000).as_deref(),
            Some("10 ms of recording lost (filled with silence), 3 monitoring glitch(es)")
        );
        // A single lost frame still reads as a loss.
        assert_eq!(lost_ms(1, 48_000), 1);
        assert_eq!(
            losses.since(InputLosses {
                take_lost_frames: 480,
                ..Default::default()
            }),
            InputLosses {
                take_lost_frames: 0,
                ..losses
            }
        );
    }

    #[test]
    fn only_the_default_outputs_monitor_is_a_feedback_risk() {
        let default = Some("alsa_output.usb-M4");
        assert!(monitors_default_output(
            "alsa_output.usb-M4.monitor",
            Some("alsa_output.usb-M4"),
            default
        ));
        // Recognized by name alone, too, should the server not say.
        assert!(monitors_default_output(
            "alsa_output.usb-M4.monitor",
            None,
            default
        ));
        // Another output's monitor, or a real capture device: safe.
        assert!(!monitors_default_output(
            "alsa_output.pci-onboard.monitor",
            Some("alsa_output.pci-onboard"),
            default
        ));
        assert!(!monitors_default_output("alsa_input.usb-M4", None, default));
    }

    #[test]
    fn without_a_known_default_output_every_monitor_is_a_risk() {
        assert!(monitors_default_output(
            "alsa_output.pci-onboard.monitor",
            Some("alsa_output.pci-onboard"),
            None
        ));
        assert!(!monitors_default_output(
            "alsa_input.pci-onboard",
            None,
            None
        ));
    }

    #[test]
    fn only_a_risky_source_gets_a_warning() {
        let mut source = InputSource {
            id: "alsa_output.usb-M4.monitor".to_string(),
            display_name: "Monitor of M4".to_string(),
            product_name: Some("M4".to_string()),
            mic_port: None,
            card: None,
            port_description: None,
            channels: 2,
            kind: InputSourceKind::DesktopMonitor,
            monitors_default_output: true,
        };
        let message = feedback_risk_message(&source).expect("a warning");
        assert!(message.contains("Monitor of M4") && message.contains("headphones"));
        source.monitors_default_output = false;
        assert!(feedback_risk_message(&source).is_none());
    }
}
