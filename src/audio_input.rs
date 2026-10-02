//! Audio input capture: a Recording track's external input (`plans/
//! 20260919.AudioInput.md`) — see `app_inputs.rs` for the
//! connect/disconnect model glue and `take_writer.rs` for turning
//! captured audio into a project sample.
//!
//! Everything platform-specific sits behind [`AudioInputBackend`]/
//! [`InputCapture`] so a future Windows (WASAPI) backend, documented but
//! **not built** in `plans/20260919.AudioInput.md`, can plug in without
//! touching the model, UI or `audio::mix_callback`. Today only
//! [`PulseInputBackend`] exists, built on `libpulse-binding`/
//! `libpulse-simple-binding` — plain FFI, no bindgen, against
//! `libpulse.so.0`/`libpulse-simple.so.0`, present on every PulseAudio or
//! PipeWire desktop.
//!
//! The capture thread runs independently of `audio::mix_callback`: it
//! blocks on `Simple::read`, so it must never be the audio callback
//! itself. It's raised to the callback's own real-time priority (see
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
    #[allow(dead_code)] // not populated by `PulseInputBackend` yet; see the module doc.
    Application,
}

/// One selectable row before a mono/stereo pick is made.
#[derive(Clone, Debug)]
pub struct InputSource {
    /// Backend-stable id (a Pulse source name).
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
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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

/// A live, connected input: the audio thread's own view (rings, meter,
/// losses) plus the recording control `take_writer.rs` drives.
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
    /// Starts (`true`) or stops (`false`) feeding the take ring; the
    /// monitor ring always runs regardless. Idempotent.
    fn set_recording(&self, recording: bool);
    /// Instantaneous input peak (0..~a few, unclamped) for the input
    /// knob's VU disc.
    fn peak(&self) -> f32;
    /// Capture latency, in frames at `sample_rate`, for take placement
    /// math.
    fn latency_frames(&self) -> u32;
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
}

/// Discovers sources and opens a capture; the seam a Windows backend
/// (`plans/20260919.AudioInput.md`'s "Windows alternative") would
/// implement instead of `PulseInputBackend`.
pub trait AudioInputBackend: Send + Sync {
    fn list_sources(&self) -> Vec<InputSource>;
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String>;
}

// ---------------------------------------------------------------------
// Pulse backend
// ---------------------------------------------------------------------

mod capture_core;
pub(crate) use capture_core::{CaptureCore, ProducerState};

mod pulse_backend;
pub use pulse_backend::PulseInputBackend;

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
            channels: 2,
            kind: InputSourceKind::DesktopMonitor,
            monitors_default_output: true,
        };
        let message = feedback_risk_message(&source).expect("a warning");
        assert!(message.contains("Monitor of M4") && message.contains("headphones"));
        source.monitors_default_output = false;
        assert!(feedback_risk_message(&source).is_none());
    }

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
}
