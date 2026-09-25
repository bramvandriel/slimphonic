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
/// them. Only `Interface` is ever shown today (`plans/20260919.
/// AudioInput.md`'s "Desktop audio" section documents the other two but
/// explicitly defers building them).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputSourceKind {
    Interface,
    #[allow(dead_code)] // not populated by `PulseInputBackend` yet; see the module doc.
    DesktopMonitor,
    #[allow(dead_code)]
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
    /// The source's own channel count.
    pub channels: u8,
    pub kind: InputSourceKind,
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

/// A live, connected input: the audio thread's own view (rings, meter,
/// underruns) plus the recording control `take_writer.rs` drives.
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
    /// Starts (`true`) or stops (`false`) feeding the take ring; the
    /// monitor ring always runs regardless. Idempotent.
    fn set_recording(&self, recording: bool);
    /// Instantaneous input peak (0..~a few, unclamped) for the input
    /// knob's VU disc.
    fn peak(&self) -> f32;
    /// Capture + output latency, in output-device frames, for take
    /// placement math.
    fn latency_frames(&self) -> u32;
    /// Ring overruns (producer outran a consumer) since connection.
    fn underruns(&self) -> u32;
    /// Whether the capture thread is still alive (a vanished device, a
    /// Pulse server restart).
    fn is_alive(&self) -> bool;
}

/// Discovers sources and opens a capture; the seam a Windows backend
/// (`plans/20260919.AudioInput.md`'s "Windows alternative") would
/// implement instead of `PulseInputBackend`.
pub trait AudioInputBackend: Send {
    fn list_sources(&self) -> Vec<InputSource>;
    fn open(&self, pick: &InputPick, output_rate: u32) -> Result<Arc<dyn InputCapture>, String>;
}

// ---------------------------------------------------------------------
// Pulse backend
// ---------------------------------------------------------------------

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
}
