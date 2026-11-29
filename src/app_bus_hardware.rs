//! A Bus that stands for hardware: its kind (Output or Input), signal (Audio or MIDI)
//! and port, chosen in the Bus window (`ui/bus_window.rs`). This file is the session
//! side: the types, the port lists the window offers, applying a pick as one undo step.
//! It also publishes the Buses to the engine (`sync_hardware_buses`): an Audio Output Bus gets
//! extra-output slots, a MIDI Output Bus a note sender, an Input Bus an input binding.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::app_state::{Listening, Measurement, MidiOutRun};
use crate::audio::{HardwareOut, MidiOutTarget};
use crate::audio_backend::{ExtraOutput, ExtraOutputsError, OutputDevice};
use crate::audio_input::{InputChannels, InputPick};
use crate::hardware_latency::{self, Outcome, PingPlan};
use crate::midi::note_sender::{NoteOutQueue, NoteSender};
use crate::midi::DeviceId;
use crate::one_shot::{JobPoll, OneShot};
use crate::routing_graph::would_create_cycle;
use crate::ui::bus_window::{BusAction, BusView, InputAudioView, LatencyDirection, LatencyRow};
use crate::{ArmState, AudioInputBinding, InputOrigin, SlimphonicApp, Track, TrackKind};

/// Said when ropes into a Bus that became an Input Bus are cut.
fn foreign_inputs_text(cut: usize, bus: &str) -> String {
    let ropes = if cut == 1 { "rope" } else { "ropes" };
    format!("{cut} {ropes} into {bus} removed: an Input Bus's IN takes only the hardware rope")
}

/// Said in the MIDI and audio effects pane and when an effect is dropped on an Output Bus.
pub(crate) const OUTPUT_BUS_TAKES_NO_EFFECTS: &str = "An Output Bus sends straight to its port";

/// Said for a track that makes no audio (a MIDI track): an effect would hear nothing.
pub(crate) const NO_AUDIO_TAKES_NO_EFFECTS: &str = "This track carries no audio, so no effects";

/// How long a port listing is reused, and how often a device coming or going is looked for,
/// in seconds of `ui_time`.
pub(crate) const PORT_LIST_LIFETIME: f64 = 2.0;

/// How long past the last reply window an audio measurement waits for the input to deliver
/// the frames of its take.
const SILENT_INPUT_GRACE_SECONDS: u64 = 2;

/// Whether a hardware Bus sends to the hardware or listens to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HardwareKind {
    Output,
    Input,
}

/// What a hardware Bus carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Signal {
    Audio,
    Midi,
}

/// The port a hardware Bus talks to, named so it can stay named after the hardware is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PortPick {
    /// One (mono) or two (stereo) of a device's ports, by the backend's own names.
    Audio { device: String, ports: Vec<String> },
    /// A MIDI device by its stable id; the channel (1..=16) only means something for Output.
    Midi { id: DeviceId, channel: u8 },
}

impl PortPick {
    /// What the Status line calls the port.
    fn label(&self) -> String {
        match self {
            PortPick::Audio { ports, .. } => ports.join(" + "),
            PortPick::Midi { id, .. } => id.short_label().to_string(),
        }
    }
}

/// What `settle_child` did, for the one Status line of a Bus pick.
#[derive(Default)]
struct SettleReport {
    /// The child track that was deleted: its name, its MIDI clips and its takes (both stay in
    /// the Browser).
    deleted: Option<(String, usize, usize)>,
    /// Tracks cabled into an Output Bus that turned Audio: it now sends their audio out.
    audible: Vec<String>,
}

/// `Track::hardware` on a Bus; `None` is the plain Bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BusHardware {
    pub kind: HardwareKind,
    pub signal: Signal,
    pub port: Option<PortPick>,
}

impl BusHardware {
    /// The state right after the user picks a kind: audio, no port yet.
    pub(crate) fn new(kind: HardwareKind) -> Self {
        Self {
            kind,
            signal: Signal::Audio,
            port: None,
        }
    }
}

/// One device with its ports, as the Bus window lists audio ports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PortGroup {
    /// What `PortPick::Audio::device` stores.
    pub device: String,
    /// What the window shows for the device.
    pub label: String,
    pub ports: Vec<String>,
}

impl From<OutputDevice> for PortGroup {
    fn from(d: OutputDevice) -> Self {
        Self {
            device: d.name.clone(),
            label: d.name,
            ports: d.ports,
        }
    }
}

/// The channel positions PipeWire names its ports by, as left/right pairs.
const POSITION_PAIRS: [(&str, &str); 6] = [
    ("FL", "FR"),
    ("RL", "RR"),
    ("SL", "SR"),
    ("FLC", "FRC"),
    ("TFL", "TFR"),
    ("TRL", "TRR"),
];

/// A port's channel position: the text after its last `_`, or the whole name.
pub(crate) fn port_suffix(port: &str) -> &str {
    port.rsplit('_').next().unwrap_or(port)
}

/// The number of an `AUX<n>` position (Pro Audio profiles name ports that way).
fn aux_number(suffix: &str) -> Option<u32> {
    suffix.strip_prefix("AUX")?.parse().ok()
}

pub(crate) fn names_a_position(suffix: &str) -> bool {
    aux_number(suffix).is_some()
        || POSITION_PAIRS
            .iter()
            .any(|(l, r)| suffix == *l || suffix == *r)
}

/// The indices of `ports` that form a stereo pair, in list order. Two ports whose suffixes are
/// one left/right position pair form one, and `AUX<n>` with `AUX<n+1>` for even n; a list whose
/// names say nothing about positions pairs every two consecutive ports.
pub(crate) fn stereo_pairs(ports: &[String]) -> Vec<(usize, usize)> {
    if !ports.iter().any(|p| names_a_position(port_suffix(p))) {
        return (1..ports.len()).map(|i| (i - 1, i)).collect();
    }
    let mut pairs = Vec::new();
    for (left, name) in ports.iter().enumerate() {
        let suffix = port_suffix(name);
        let partner = if let Some(n) = aux_number(suffix).filter(|n| n % 2 == 0) {
            format!("AUX{}", n + 1)
        } else if let Some((_, r)) = POSITION_PAIRS.iter().find(|(l, _)| *l == suffix) {
            r.to_string()
        } else {
            continue;
        };
        if let Some(right) = ports.iter().position(|p| port_suffix(p) == partner) {
            pairs.push((left, right));
        }
    }
    pairs
}

/// The ports the hardware offers now; only the list a Bus's kind and signal need is filled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PortLists {
    pub audio: Vec<PortGroup>,
    pub midi: Vec<(DeviceId, String)>,
    /// The audio list could not be read yet (the input sources are still being listed), so a
    /// port missing from it proves nothing.
    pub audio_unknown: bool,
}

impl PortLists {
    /// Whether `hardware` names a port these lists do not offer.
    pub(crate) fn lacks(&self, hardware: &BusHardware) -> bool {
        match &hardware.port {
            None => false,
            Some(PortPick::Audio { device, ports }) => {
                !self.audio_unknown
                    && !self
                        .audio
                        .iter()
                        .any(|g| g.device == *device && ports.iter().all(|p| g.ports.contains(p)))
            }
            Some(PortPick::Midi { id, .. }) => !self.midi.iter().any(|(listed, _)| listed == id),
        }
    }
}

/// What a Bus is, as far as its name goes: its Kind and Signal, not its port.
fn role_of(hw: Option<&BusHardware>) -> Option<(HardwareKind, Signal)> {
    hw.map(|hw| (hw.kind, hw.signal))
}

/// The name a Bus takes when its Kind or Signal changes (made unique by the caller).
pub(crate) fn bus_default_name(hw: Option<&BusHardware>) -> &'static str {
    match role_of(hw) {
        None => "Bus",
        Some((HardwareKind::Output, Signal::Audio)) => "Audio OUT",
        Some((HardwareKind::Output, Signal::Midi)) => "MIDI OUT",
        Some((HardwareKind::Input, Signal::Audio)) => "Audio IN",
        Some((HardwareKind::Input, Signal::Midi)) => "MIDI IN",
    }
}

/// How a port reads in a sentence: "Device: port + port" or the MIDI device's name.
pub(crate) fn port_text(port: &PortPick) -> String {
    match port {
        PortPick::Audio { device, ports } => format!("{device}: {}", ports.join(" + ")),
        PortPick::Midi { id, .. } => id.short_label().to_string(),
    }
}

/// The on-disk record of a Bus's hardware.
pub(crate) fn hardware_to_data(hw: &BusHardware) -> crate::project::BusHardwareData {
    use crate::project::{BusHardwareData, PortPickData};
    BusHardwareData {
        kind: match hw.kind {
            HardwareKind::Output => "output",
            HardwareKind::Input => "input",
        }
        .to_string(),
        signal: match hw.signal {
            Signal::Audio => "audio",
            Signal::Midi => "midi",
        }
        .to_string(),
        port: hw.port.as_ref().map(|p| match p {
            PortPick::Audio { device, ports } => PortPickData::Audio {
                device: device.clone(),
                ports: ports.clone(),
            },
            PortPick::Midi { id, channel } => PortPickData::Midi {
                id: id.as_str().to_string(),
                channel: *channel,
            },
        }),
    }
}

/// A Bus's hardware as loaded. A kind or signal this build does not know drops the whole
/// record, a port that cannot be right (a wrong signal, no or too many audio ports, a channel
/// outside 1..=16) drops the port; each is reported once, naming the Bus.
pub(crate) fn hardware_from_data(
    data: crate::project::BusHardwareData,
    bus: &str,
    warnings: &mut crate::load_safety::LoadWarnings,
) -> Option<BusHardware> {
    use crate::project::PortPickData;
    let kind = match data.kind.as_str() {
        "output" => HardwareKind::Output,
        "input" => HardwareKind::Input,
        other => {
            warnings.push(format!(
                "Bus \"{bus}\": unknown hardware kind \"{other}\", made a plain Bus"
            ));
            return None;
        }
    };
    let signal = match data.signal.as_str() {
        "audio" => Signal::Audio,
        "midi" => Signal::Midi,
        other => {
            warnings.push(format!(
                "Bus \"{bus}\": unknown hardware signal \"{other}\", made a plain Bus"
            ));
            return None;
        }
    };
    let port = match (data.port, signal) {
        (None, _) => None,
        (Some(PortPickData::Audio { device, ports }), Signal::Audio)
            if (1..=2).contains(&ports.len()) =>
        {
            Some(PortPick::Audio { device, ports })
        }
        (Some(PortPickData::Midi { id, channel }), Signal::Midi) if (1..=16).contains(&channel) => {
            Some(PortPick::Midi {
                id: DeviceId::new(id),
                channel,
            })
        }
        (Some(_), _) => {
            warnings.push(format!(
                "Bus \"{bus}\": its hardware port is not valid, dropped"
            ));
            None
        }
    };
    Some(BusHardware { kind, signal, port })
}

/// The input channel (0-based) a port named "Input N" is, if it is one of `1..=channels`.
fn input_channel(port: &str, channels: u8) -> Option<u8> {
    let n: u8 = port.strip_prefix("Input ")?.parse().ok()?;
    (1..=channels).contains(&n).then(|| n - 1)
}

/// The capture an Input Bus's pick means: mono is one "Input N", stereo two. `None` when
/// the ports are not channels of a device with `source_channels`.
pub(crate) fn port_pick_to_input_pick(
    device: &str,
    ports: &[String],
    source_channels: u8,
) -> Option<InputPick> {
    let channel = |p: &String| input_channel(p, source_channels);
    let channels = match ports {
        [one] => InputChannels::Mono(channel(one)?),
        [left, right] => InputChannels::Stereo(channel(left)?, channel(right)?),
        _ => return None,
    };
    Some(InputPick {
        source_id: device.to_string(),
        source_channels,
        channels,
    })
}

/// The pick an Input Bus stores for a capture: the inverse of `port_pick_to_input_pick`.
pub(crate) fn input_pick_to_port_pick(device: &str, channels: InputChannels) -> PortPick {
    let port = |c: u8| format!("Input {}", c + 1);
    let ports = match channels {
        InputChannels::Mono(c) => vec![port(c)],
        InputChannels::Stereo(l, r) => vec![port(l), port(r)],
    };
    PortPick::Audio {
        device: device.to_string(),
        ports,
    }
}

/// What a track linked under a hardware Bus is to it; kept in step with the Bus by
/// `refresh_bus_children`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BusChild {
    /// Under an Input Bus: records what it listens to.
    Take,
    /// Under a MIDI Output Bus: plays notes out to `port` (the device's short label).
    Send { port: String },
}

impl Track {
    /// A take or send track let go of its Bus: no parent, link, role, input, claim, or route
    /// into the Bus (it is not drawn as a child any more, so the route would be a stray rope).
    pub(crate) fn cut_loose_from_bus(&mut self) {
        if let Some(bus) = self.linked_to {
            self.route_targets
                .retain(|e| e.target != crate::RouteTarget::Track(bus));
        }
        self.parent_id = None;
        self.linked_to = None;
        self.bus_child = None;
        self.audio_input = None;
        self.track.set_input(None);
        self.track.set_drain_monitor(false);
        self.midi_claims.clear();
    }

    /// Whether this track's live input can be bound to a sound-card source: a Recording
    /// track, or a Bus standing for an audio Input. A take track never: its input is its
    /// Bus's (`InputOrigin::Parent`, set only by `bind_take_to_parent`).
    pub(crate) fn accepts_audio_input(&self) -> bool {
        (self.kind == TrackKind::Recording && !self.is_take_track())
            || (self.kind == TrackKind::Bus
                && self
                    .hardware()
                    .is_some_and(|hw| hw.kind == HardwareKind::Input && hw.signal == Signal::Audio))
    }

    /// A take track: the one Recording (audio) or Midi track linked under an
    /// Input Bus. `linked_to` is its Bus; it follows it (feeds it, shares its silence) and is
    /// made by arming the Bus, never dropped under it (`track_hierarchy::holds_child`).
    pub(crate) fn is_take_track(&self) -> bool {
        matches!(self.bus_child, Some(BusChild::Take))
    }

    /// A send track: the one Midi track linked under a MIDI Output Bus. Its clips and
    /// keys are the notes sent to the Bus's port, so it takes MIDI clips with no instrument.
    pub(crate) fn is_send_track(&self) -> bool {
        matches!(self.bus_child, Some(BusChild::Send { .. }))
    }

    /// Why this track's chain takes no effects, if it takes none.
    pub(crate) fn no_effects_reason(&self) -> Option<&'static str> {
        if self.sends_to_hardware() {
            Some(OUTPUT_BUS_TAKES_NO_EFFECTS)
        } else if !self.kind.makes_audio() {
            Some(NO_AUDIO_TAKES_NO_EFFECTS)
        } else {
            None
        }
    }

    /// For a hardware Bus, the kind of child track it holds: Recording under an audio Input
    /// Bus, Midi under a MIDI Input Bus (the take track) and under a MIDI Output Bus
    /// (the send track).
    pub(crate) fn child_track_kind(&self) -> Option<TrackKind> {
        let hw = self.hardware()?;
        match (hw.kind, hw.signal) {
            (HardwareKind::Input, Signal::Audio) => Some(TrackKind::Recording),
            (HardwareKind::Input, Signal::Midi) | (HardwareKind::Output, Signal::Midi) => {
                Some(TrackKind::Midi)
            }
            (HardwareKind::Output, Signal::Audio) => None,
        }
    }

    /// What a track linked under this Bus is to it, by the Bus's hardware.
    fn child_role(&self) -> Option<BusChild> {
        let hw = self.hardware()?;
        match hw.kind {
            HardwareKind::Input => Some(BusChild::Take),
            HardwareKind::Output if hw.signal == Signal::Midi => Some(BusChild::Send {
                port: match &hw.port {
                    Some(PortPick::Midi { id, .. }) => id.short_label().to_string(),
                    _ => String::new(),
                },
            }),
            HardwareKind::Output => None,
        }
    }

    /// The rope a take track feeds its Bus with: computed, never stored in `route_targets`.
    pub(crate) fn take_feed_edge(&self) -> Option<crate::RouteEdge> {
        let bus = self.linked_to.filter(|_| self.is_take_track())?;
        Some(crate::RouteEdge {
            target: crate::RouteTarget::Track(bus),
            gain: 100.0,
        })
    }

    /// Whether the MIDI device claims of this track route live events to it: not while an
    /// unmuted MIDI take track plays its clips instead of the live port.
    pub(crate) fn hears_its_claims(&self) -> bool {
        !(self.is_take_track() && !self.muted)
    }

    /// An Output Bus (either signal): its sum never reaches Master or another track.
    pub(crate) fn sends_to_hardware(&self) -> bool {
        self.hardware()
            .is_some_and(|hw| hw.kind == HardwareKind::Output)
    }

    /// Whether this track's output is audio another track or effect can take as a source: not
    /// an Output Bus (its sum goes to the port), not a Midi track (a send track included).
    pub(crate) fn carries_audio_for_routing(&self) -> bool {
        self.kind.makes_audio() && !self.sends_to_hardware()
    }

    /// A MIDI Output Bus with a port: the notes of the tracks roped into it go out there.
    pub(crate) fn forwards_notes(&self) -> bool {
        self.hardware().is_some_and(|hw| {
            hw.kind == HardwareKind::Output && matches!(hw.port, Some(PortPick::Midi { .. }))
        })
    }

    pub(crate) fn hardware(&self) -> Option<&BusHardware> {
        self.hardware.as_ref()
    }

    /// An Input Bus (either signal): its IN takes only the hardware rope of an Output Bus.
    pub(crate) fn is_input_bus(&self) -> bool {
        self.kind == TrackKind::Bus
            && self
                .hardware()
                .is_some_and(|hw| hw.kind == HardwareKind::Input)
    }

    /// The pair's round trip as the engine delays by it: the base moved by the trim, rounded,
    /// never past what the compensation delay lines hold.
    pub(crate) fn applied_latency_frames(&self) -> u32 {
        let cap = crate::audio::MAX_COMPENSATION_SAMPLES as f64;
        let trim = f64::from(self.latency_trim.clamp(-1.0, 1.0));
        (f64::from(self.latency_base_frames) * (1.0 + trim))
            .round()
            .clamp(0.0, cap) as u32
    }

    /// Only a Bus stands for hardware (a Group, which shares the Bus's behaviour, does not).
    pub(crate) fn set_hardware(&mut self, hardware: Option<BusHardware>) {
        debug_assert!(
            hardware.is_none() || self.kind == TrackKind::Bus,
            "only a Bus can be hardware"
        );
        let was_output = self.sends_to_hardware();
        self.hardware = hardware;
        // An Output Bus sends to its port only: its Master edge would be neither drawn nor
        // staged, and the eraser could not reach it. A Bus that stops being one gets it back,
        // as a new Bus has it.
        let master = |edge: &crate::RouteEdge| edge.target == crate::RouteTarget::Master;
        if self.sends_to_hardware() {
            self.route_targets.retain(|edge| !master(edge));
        } else if was_output && !self.route_targets.iter().any(master) {
            self.route_targets.push(crate::RouteEdge {
                target: crate::RouteTarget::Master,
                gain: 100.0,
            });
        }
    }
}

impl SlimphonicApp {
    /// The lists the window offers `hardware` (none for a plain Bus): only the ones its kind
    /// and signal need, so a frame does not enumerate MIDI ports for an audio Bus.
    pub(crate) fn port_lists(&self, hardware: Option<&BusHardware>) -> PortLists {
        let Some(hw) = hardware else {
            return PortLists::default();
        };
        match (hw.kind, hw.signal) {
            (HardwareKind::Output, Signal::Audio) => PortLists {
                audio: self.audio_output_ports(),
                ..Default::default()
            },
            (HardwareKind::Input, Signal::Audio) => PortLists {
                audio: self
                    .input_sources
                    .iter()
                    .map(|s| PortGroup {
                        device: s.id.clone(),
                        label: s
                            .product_name
                            .clone()
                            .unwrap_or_else(|| s.display_name.clone()),
                        ports: (1..=s.channels).map(|c| format!("Input {c}")).collect(),
                    })
                    .collect(),
                audio_unknown: self.input_sources.is_empty(),
                ..Default::default()
            },
            (HardwareKind::Output, Signal::Midi) => PortLists {
                midi: self.midi_output_ports(),
                ..Default::default()
            },
            (HardwareKind::Input, Signal::Midi) => PortLists {
                midi: self
                    .midi
                    .devices()
                    .listed()
                    .into_iter()
                    .filter(|e| e.present)
                    .map(|e| (e.id.clone(), e.id.short_label().to_string()))
                    .collect(),
                ..Default::default()
            },
        }
    }

    /// The MIDI output ports, listed again only when the last listing is a couple of seconds
    /// old: listing opens a MIDI client, and the Bus window asks every frame it is open.
    fn midi_output_ports(&self) -> Vec<(DeviceId, String)> {
        use crate::lock::LockIgnorePoison;
        let mut cache = self.hardware_buses.midi_ports.lock_ignore_poison();
        let stale = cache.ports.is_none() || self.ui_time - cache.at >= PORT_LIST_LIFETIME;
        if stale {
            cache.at = self.ui_time;
            cache.ports = Some(crate::midi::ports(crate::midi::Direction::Output));
        }
        cache.ports.clone().unwrap_or_default()
    }

    /// The audio output ports, listed again only when the last listing is a couple of seconds
    /// old: under JACK with no live session a listing opens a probe client.
    fn audio_output_ports(&self) -> Vec<PortGroup> {
        use crate::lock::LockIgnorePoison;
        let mut cache = self.hardware_buses.audio_ports.lock_ignore_poison();
        let stale = cache.ports.is_none() || self.ui_time - cache.at >= PORT_LIST_LIFETIME;
        if stale {
            cache.at = self.ui_time;
            cache.ports = Some(
                self.audio
                    .as_ref()
                    .map(|a| a.outputs())
                    .unwrap_or_default()
                    .into_iter()
                    .map(PortGroup::from)
                    .collect(),
            );
        }
        cache.ports.clone().unwrap_or_default()
    }

    /// Forgets both port listings, so the next ask lists the hardware again.
    pub(crate) fn forget_port_lists(&self) {
        use crate::lock::LockIgnorePoison;
        *self.hardware_buses.midi_ports.lock_ignore_poison() = Default::default();
        *self.hardware_buses.audio_ports.lock_ignore_poison() = Default::default();
    }

    /// After a load: one line per Bus whose saved port the hardware does not offer now. The
    /// port stays as saved, so plugging the device back in finds it again.
    pub(crate) fn warn_about_missing_ports(&self, warnings: &mut crate::load_safety::LoadWarnings) {
        for track in self.tracks.iter().filter(|t| t.hardware.is_some()) {
            let hw = track.hardware.as_ref().expect("filtered");
            let Some(port) = &hw.port else { continue };
            if self.port_lists(Some(hw)).lacks(hw) {
                warnings.push(format!(
                    "Bus \"{}\": its port {} is not connected",
                    track.name,
                    port_text(port)
                ));
            }
        }
    }

    /// What the Bus window shows for Bus `id`; `None` if there is no such Bus.
    pub(crate) fn bus_view(&self, id: u64) -> Option<BusView> {
        let track = self
            .tracks
            .iter()
            .find(|t| t.id == id && t.kind == TrackKind::Bus)?;
        let hardware = track.hardware().cloned();
        let lists = self.port_lists(hardware.as_ref());
        let input = hardware
            .as_ref()
            .is_some_and(|hw| hw.kind == HardwareKind::Input && hw.signal == Signal::Audio)
            .then(|| {
                let binding = track.audio_input.clone();
                InputAudioView {
                    sources: self.input_sources.clone(),
                    bound: crate::ui::input_source_ui::bound_picks(&self.tracks),
                    gain: binding
                        .as_ref()
                        .and_then(|b| b.device_source_id())
                        .and_then(|id| self.input_state.gains.get(id))
                        .cloned(),
                    capture: track.track.input_capture(),
                    binding,
                }
            });
        let missing_port = hardware.as_ref().is_some_and(|hw| lists.lacks(hw));
        Some(BusView {
            track_id: id,
            name: track.name.clone(),
            color: crate::ui::tracks::track_color(track),
            hardware,
            lists,
            missing_port,
            latency_rows: self.latency_rows(track),
            transport_playing: self.playing,
            input,
        })
    }

    /// The sample rate the latency rows speak in (the stream's, else a nominal one).
    fn latency_rate(&self) -> f32 {
        self.audio.as_ref().map_or(48_000, |a| a.sample_rate) as f32
    }

    /// The latency rows of `track`'s Bus window: an Output Bus has one per Input Bus it
    /// returns into, an Input Bus one for the Output Bus it returns from. Every row edits
    /// that Input Bus's fields (one source of truth for the pair).
    fn latency_rows(&self, track: &Track) -> Vec<LatencyRow> {
        let frames_per_ms = self.latency_rate() / 1000.0;
        let name_of = |id: u64| {
            self.tracks
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.name.clone())
        };
        let row = |input: &Track, other: u64, direction: LatencyDirection| {
            // `latency_measured_for` names the Output Bus, whichever end the window is.
            let output = match direction {
                LatencyDirection::ToInput => track.id,
                LatencyDirection::FromOutput => other,
            };
            Some(LatencyRow {
                other_bus_id: other,
                other_bus_name: name_of(other)?,
                direction,
                input_bus_id: input.id,
                frames_per_ms,
                applied_ms: input.applied_latency_frames() as f32 / frames_per_ms,
                trim: input.latency_trim,
                measured: input.latency_measured_for == Some(output),
                playing_takes: self.plays_takes(input.id),
                measuring: self
                    .hardware_buses
                    .measurement
                    .as_ref()
                    .filter(|m| m.input_bus == input.id)
                    .map(|m| m.countdown),
                hint: (input.latency_measured_for != Some(output))
                    .then(|| {
                        let out = self.tracks.iter().find(|t| t.id == output)?.hardware()?;
                        let channel = match out.port {
                            Some(PortPick::Midi { channel, .. }) => Some(channel),
                            _ => None,
                        };
                        hardware_latency::hint_of(out.signal, input.hardware()?.signal, channel)
                    })
                    .flatten(),
            })
        };
        match track.hardware().map(|hw| hw.kind) {
            Some(HardwareKind::Output) => self
                .tracks
                .iter()
                .filter(|t| t.is_input_bus() && t.returns_from == Some(track.id))
                .filter_map(|input| row(input, input.id, LatencyDirection::ToInput))
                .collect(),
            Some(HardwareKind::Input) => track
                .returns_from
                .filter(|_| track.is_input_bus())
                .and_then(|from| row(track, from, LatencyDirection::FromOutput))
                .into_iter()
                .collect(),
            None => Vec::new(),
        }
    }

    /// One pick in the Bus window, one undo step (none when it changes nothing). A new kind or
    /// signal clears the port: a port of the old kind means nothing to the new one.
    pub(crate) fn apply_bus_action(&mut self, id: u64, action: BusAction) {
        let Some(idx) = self
            .tracks
            .iter()
            .position(|t| t.id == id && t.kind == TrackKind::Bus)
        else {
            return;
        };
        let before = self.tracks[idx].hardware().cloned();
        if self.apply_latency_action(&action) {
            return;
        }
        // The engine plays an Output Bus's sum straight to its port: no chain to run.
        let becomes_output = matches!(action, BusAction::SetKind(Some(HardwareKind::Output)))
            && !before
                .as_ref()
                .is_some_and(|hw| hw.kind == HardwareKind::Output);
        if becomes_output && !self.tracks[idx].track.effects.snapshot().is_empty() {
            self.status.warn("Remove this Bus's effects first");
            return;
        }
        let after = match action {
            BusAction::Close
            | BusAction::SetLatencyBase(..)
            | BusAction::SetLatencyTrim(..)
            | BusAction::MeasureLatency(_) => return,
            BusAction::SetArm(arm) => {
                self.set_track_arm(idx, arm);
                return;
            }
            BusAction::SetGain(db) => {
                self.set_input_gain(idx, db);
                return;
            }
            BusAction::RecordNow => {
                self.record_now(idx);
                return;
            }
            BusAction::StopRecording => {
                self.stop_all();
                return;
            }
            BusAction::SetKind(None) => None,
            BusAction::SetKind(Some(kind)) => match &before {
                Some(hw) if hw.kind == kind => before.clone(),
                _ => Some(BusHardware {
                    signal: before.as_ref().map_or(Signal::Audio, |hw| hw.signal),
                    ..BusHardware::new(kind)
                }),
            },
            BusAction::SetSignal(signal) => before.clone().map(|hw| {
                if hw.signal == signal {
                    hw
                } else {
                    BusHardware {
                        signal,
                        port: None,
                        ..hw
                    }
                }
            }),
            BusAction::SetPort(port) => before.clone().map(|hw| {
                // A port of the other signal cannot be picked here.
                let fits = matches!(
                    (&port, hw.signal),
                    (None, _)
                        | (Some(PortPick::Audio { .. }), Signal::Audio)
                        | (Some(PortPick::Midi { .. }), Signal::Midi)
                );
                if fits {
                    BusHardware { port, ..hw }
                } else {
                    hw
                }
            }),
        };
        if after == before {
            return;
        }
        let becomes_input = after
            .as_ref()
            .is_some_and(|hw| hw.kind == HardwareKind::Input)
            && !before
                .as_ref()
                .is_some_and(|hw| hw.kind == HardwareKind::Input);
        // A new Kind or Signal names the Bus after what it now is, over any name the user
        // gave it (Bram, 2026-11-08); a port pick keeps the name.
        let renamed = (role_of(after.as_ref()) != role_of(before.as_ref()))
            .then(|| self.unique_name_excluding(bus_default_name(after.as_ref()), Some(idx)));
        self.push_app_undo();
        self.tracks[idx].set_hardware(after);
        if let Some(name) = renamed {
            // Before the settle, so a new take or send track is named after it.
            self.tracks[idx].name = name;
        }
        // One undo step, one Status line: set last, so the "Removing instrument…" a deferred
        // removal says does not hide what this pick changed.
        let (cut, settled) = self.within_last_undo_step(|app| {
            let cut = if becomes_input {
                app.clear_foreign_inputs(id)
            } else {
                Vec::new()
            };
            (cut, app.on_hardware_changed(id, before.as_ref()))
        });
        let bus_name = self
            .tracks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.clone());
        let port = self
            .tracks
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.hardware())
            .and_then(|hw| hw.port.as_ref())
            .map(|p| p.label());
        let mut lines = Vec::new();
        if let Some((name, clips, takes)) = &settled.deleted {
            lines.push(format!(
                "Deleted {name} ({clips} {}, {takes} {} stay in the Browser)",
                if *clips == 1 { "clip" } else { "clips" },
                if *takes == 1 { "take" } else { "takes" },
            ));
        }
        if !cut.is_empty() {
            lines.push(format!("cut the cables from {}", cut.join(", ")));
        }
        if !settled.audible.is_empty() {
            lines.push(format!(
                "{} now sends the audio of {} to {}",
                bus_name.unwrap_or_default(),
                settled.audible.join(", "),
                port.unwrap_or_else(|| "its port".to_string()),
            ));
        }
        if !lines.is_empty() {
            let mut line = lines.join("; ");
            line[..1].make_ascii_uppercase();
            self.status.info(line);
        }
    }

    /// D19: an Input Bus's IN takes only the hardware rope. Removes the plain ropes other
    /// tracks have into Bus `id` and a rope-fed input binding on it; how many went.
    fn clear_foreign_inputs(&mut self, id: u64) -> Vec<String> {
        let mut cut = Vec::new();
        for track in &mut self.tracks {
            let before = track.route_targets.len();
            track
                .route_targets
                .retain(|e| e.target != crate::RouteTarget::Track(id));
            // The Bus's own send track is settled by `settle_child`, not a cable of the user's.
            if before > track.route_targets.len() && track.linked_to != Some(id) {
                cut.push(track.name.clone());
            }
            if track.id == id
                && track
                    .audio_input
                    .as_ref()
                    .is_some_and(|b| matches!(b.origin, InputOrigin::Track { .. }))
            {
                if let Some(binding) = track.audio_input.take() {
                    cut.push(binding.display_name);
                }
                track.track.set_input(None);
            }
        }
        if !cut.is_empty() {
            self.stage_routes();
        }
        cut
    }

    /// The latency actions of a Bus window, each on the Input Bus whose pair it names; `true`
    /// when `action` was one of them. Typing a base resets the trim; each is one undo step.
    fn apply_latency_action(&mut self, action: &BusAction) -> bool {
        let (input, base, trim) = match *action {
            BusAction::SetLatencyBase(input, frames) => (input, Some(frames), 0.0),
            BusAction::SetLatencyTrim(input, trim) => (input, None, trim.clamp(-1.0, 1.0)),
            BusAction::MeasureLatency(input) => {
                if let Err(why) = self.begin_latency_measurement(input) {
                    self.status.warn(why);
                }
                return true;
            }
            _ => return false,
        };
        self.set_latency(input, base, trim, None);
        true
    }

    /// Sets Input Bus `input`'s latency base (if given), trim and, for a measured result, the
    /// Output Bus it was measured for, as one undo step (none when nothing changes).
    fn set_latency(&mut self, input: u64, base: Option<u32>, trim: f32, measured_for: Option<u64>) {
        let Some(idx) = self
            .tracks
            .iter()
            .position(|t| t.id == input && t.is_input_bus())
        else {
            return;
        };
        let cap = crate::audio::MAX_COMPENSATION_SAMPLES as u32;
        let track = &self.tracks[idx];
        let new_base = base.map_or(track.latency_base_frames, |b| b.min(cap));
        let new_for = measured_for.or(track.latency_measured_for);
        if (new_base, trim, new_for)
            == (
                track.latency_base_frames,
                track.latency_trim,
                track.latency_measured_for,
            )
        {
            return;
        }
        self.push_app_undo();
        let track = &mut self.tracks[idx];
        track.latency_base_frames = new_base;
        track.latency_trim = trim;
        track.latency_measured_for = new_for;
        self.publish_hardware();
    }

    /// Starts measuring the pair of Input Bus `input_id`: five pings out through the Output
    /// Bus it returns from, 300 ms apart, and a listener on the Input Bus (a take on its
    /// capture for audio, the MIDI thread's note-on tap for MIDI). `poll_latency_measurement`
    /// carries on each frame. The Output Bus sends nothing else and the Input Bus is silent
    /// meanwhile (`push_mutes_to_engine`).
    fn begin_latency_measurement(&mut self, input_id: u64) -> Result<(), String> {
        const LEAD_SECONDS: f64 = 0.2;
        if self.hardware_buses.measurement.is_some() {
            return Err("Already measuring".to_string());
        }
        if self.playing || self.recording {
            return Err("Stop the transport to measure latency".to_string());
        }
        let audio = self
            .audio
            .as_ref()
            .ok_or("No audio engine to measure with")?;
        let rate = audio.sample_rate;
        let input = self
            .tracks
            .iter()
            .find(|t| t.id == input_id && t.is_input_bus())
            .ok_or("No such Input Bus")?;
        let output_id = input
            .returns_from
            .ok_or(crate::ui::bus_window::NO_ROPE_HINT)?;
        let output = self
            .tracks
            .iter()
            .find(|t| t.id == output_id)
            .ok_or("No such Output Bus")?;
        let hardware = input.hardware().ok_or("No such Input Bus")?;
        let port = hardware
            .port
            .as_ref()
            .ok_or("Pick the Input Bus's port first")?;
        if self.plays_takes(input_id) {
            return Err(
                "Mute the take track first: a playing take track silences the Output Bus"
                    .to_string(),
            );
        }
        let out_signal = output.hardware().ok_or("No such Output Bus")?.signal;
        let sends = match out_signal {
            Signal::Audio => self.hardware_buses.slots.contains_key(&output_id),
            Signal::Midi => self.hardware_buses.midi_runs.contains_key(&output_id),
        };
        if !sends {
            return Err("Pick the Output Bus's port first".to_string());
        }
        let stamps = audio.transport_stamps();
        if stamps.latest_frames == 0 {
            return Err("The audio engine has not started yet".to_string());
        }
        let now = stamps.latest_frame + stamps.latest_frames;
        let plan = PingPlan::new(
            hardware_latency::send_of(out_signal, hardware.signal),
            now + (LEAD_SECONDS * rate as f64) as u64,
            rate,
        );
        let port_text = port_text(port);
        let count = hardware_latency::count_of(out_signal, hardware.signal);
        // Only an audio Output Bus sends the click.
        let click = if out_signal == Signal::Audio {
            hardware_latency::click(rate)
        } else {
            Vec::new()
        };
        let (listening, approximate) = match port {
            PortPick::Audio { .. } => {
                let capture = input
                    .track
                    .input_capture()
                    .ok_or("Pick the Input Bus's port first")?;
                let channels = input.audio_input.as_ref().map_or(1, |b| b.channels.count());
                let clock = capture.clock();
                // Nothing a take left in the ring is a reply.
                capture.clear_take();
                capture.begin_take(clock.frames_captured);
                let listening = Listening::Audio {
                    start_frame: clock.frames_captured,
                    take_frames: plan.ends_at(rate) - now,
                    channels: usize::from(channels),
                    click: if count == hardware_latency::Count::ClickPeak {
                        click.clone()
                    } else {
                        Vec::new()
                    },
                    count,
                    capture,
                };
                (listening, clock.output_clock.is_none())
            }
            PortPick::Midi { id, .. } => {
                let device = self
                    .midi
                    .devices()
                    .present_index_of(id)
                    .ok_or_else(|| format!("{port_text} is not connected"))?;
                self.midi.listen_for_note_ons(device);
                (Listening::Midi, false)
            }
        };
        let ping = std::sync::Arc::new(crate::audio::Ping::new(plan, click));
        output.track.set_ping(Some(ping.clone()));
        self.hardware_buses.measurement = Some(Measurement {
            input_bus: input_id,
            output_bus: output_id,
            ping,
            countdown: hardware_latency::PING_COUNT as u8,
            port: port_text,
            approximate,
            listening,
            count,
            midi_channel: match output.hardware().and_then(|h| h.port.as_ref()) {
                Some(PortPick::Midi { channel, .. }) => Some(*channel),
                _ => None,
            },
        });
        self.status.info("Measuring latency...");
        Ok(())
    }

    /// Once a frame: counts the pings down, and when the last reply window has passed hands
    /// the take to a worker (audio) or reads the tap (MIDI); then stores the result.
    pub(crate) fn poll_latency_measurement(&mut self) {
        let Some(measurement) = self.hardware_buses.measurement.as_mut() else {
            return;
        };
        let stamps = self
            .audio
            .as_ref()
            .map(|a| (a.sample_rate, a.transport_stamps()));
        let Some((rate, stamps)) = stamps.filter(|_| !self.playing && !self.recording) else {
            self.end_latency_measurement("Latency measurement stopped");
            return;
        };
        let now = stamps.latest_frame + stamps.latest_frames;
        let plan = measurement.ping.plan;
        measurement.countdown = plan.at_frames.iter().filter(|&&at| at >= now).count() as u8;
        let replies = match &mut measurement.listening {
            Listening::Reading(job) => match job.poll() {
                JobPoll::Done(replies) => Some(replies),
                JobPoll::Pending => None,
                JobPoll::Lost => {
                    self.end_latency_measurement("Latency measurement failed");
                    return;
                }
            },
            Listening::Midi => (now >= plan.ends_at(rate)).then(|| {
                let sent_ns = measurement.ping.sent_ns();
                hardware_latency::Replies {
                    onsets: hardware_latency::midi_replies(
                        &sent_ns,
                        &self.midi.stop_listening_for_note_ons(),
                    ),
                    peak_db: None,
                    sent: sent_ns.iter().flatten().count(),
                }
            }),
            Listening::Audio {
                capture,
                start_frame,
                take_frames,
                channels,
                click,
                count,
            } => {
                let stop = *start_frame + *take_frames;
                let ends = plan.ends_at(rate);
                let captured = capture.clock().frames_captured;
                // A stalled or unplugged input never reaches `stop`: the output clock still
                // runs, so the wait ends a little after the last reply window anyway.
                if now >= ends + u64::from(rate) * SILENT_INPUT_GRACE_SECONDS && captured < stop {
                    let port = measurement.port.clone();
                    self.end_latency_measurement(&format!(
                        "No signal back on {port}: the input delivered no audio"
                    ));
                    return;
                }
                if now >= ends && captured >= stop {
                    capture.end_take(stop);
                    let worker = ReadingWorker {
                        capture: capture.clone(),
                        start_frame: *start_frame,
                        channels: *channels,
                        click: std::mem::take(click),
                        count: *count,
                        started: measurement.ping.started_frames(),
                        sent_ns: measurement.ping.sent_ns(),
                        rate,
                    };
                    let Ok(job) = OneShot::spawn("latency-measure", None, move || worker.run())
                    else {
                        self.end_latency_measurement("Latency measurement failed");
                        return;
                    };
                    measurement.listening = Listening::Reading(job);
                }
                None
            }
        };
        if let Some(replies) = replies {
            self.finish_latency_measurement(replies);
        }
    }

    /// Stores the result: the median as the pair's base (the trim reset), or the reason there
    /// is none, in the Status bar.
    fn finish_latency_measurement(&mut self, replies: hardware_latency::Replies) {
        let Some(measurement) = self.hardware_buses.measurement.as_ref() else {
            return;
        };
        let (input, output) = (measurement.input_bus, measurement.output_bus);
        let outcome =
            hardware_latency::outcome(&replies, measurement.ping.plan.kind, measurement.count);
        let text = hardware_latency::outcome_text(
            outcome,
            measurement.count,
            &measurement.port,
            measurement.approximate,
        );
        if crate::env_switch::read_off_by_default("SLIMPHONIC_LATENCY_DEBUG") {
            let rate = self.audio.as_ref().map_or(48_000, |a| a.sample_rate);
            for line in hardware_latency::debug_lines(
                &measurement.ping.plan,
                rate,
                &measurement.ping.sent_ns(),
                &replies,
                measurement.midi_channel,
            ) {
                eprintln!("{line}");
            }
        }
        self.end_latency_measurement(&text);
        if let Outcome::Base(ms) = outcome {
            let frames = (ms * f64::from(self.latency_rate()) / 1000.0).round() as u32;
            self.set_latency(input, Some(frames), 0.0, Some(output));
        }
    }

    /// Ends the measurement if it involves Bus `bus` (deleted, or its hardware changed).
    pub(crate) fn end_latency_measurement_of(&mut self, bus: u64) {
        let involved = self
            .hardware_buses
            .measurement
            .as_ref()
            .is_some_and(|m| m.input_bus == bus || m.output_bus == bus);
        if involved {
            self.end_latency_measurement("Latency measurement stopped");
        }
    }

    /// Takes the pings off the Output Bus, ends the listening and says `status`.
    pub(crate) fn end_latency_measurement(&mut self, status: &str) {
        let Some(measurement) = self.hardware_buses.measurement.take() else {
            return;
        };
        if let Some(output) = self.tracks.iter().find(|t| t.id == measurement.output_bus) {
            output.track.set_ping(None);
        }
        match measurement.listening {
            Listening::Midi => {
                self.midi.stop_listening_for_note_ons();
            }
            Listening::Audio { capture, .. } => {
                capture.end_take(0);
                capture.clear_take();
            }
            Listening::Reading(_) => {}
        }
        self.status.info(status.to_string());
    }

    /// A MIDI Output Bus that turns silent (muted itself, or a track roped into it muted or
    /// soloed away) no longer logs notes, so the ones its port holds would hang: they are
    /// released once, on the frame it turns silent.
    pub(crate) fn release_notes_of_silenced_midi_buses(&mut self) {
        let silent: std::collections::BTreeSet<u64> = self
            .hardware_buses
            .midi_runs
            .keys()
            .copied()
            .filter(|&bus| {
                let muted = |t: &Track| t.effective_muted();
                self.tracks.iter().any(|t| {
                    (t.id == bus
                        || t.route_targets
                            .iter()
                            .any(|e| e.target == crate::RouteTarget::Track(bus)))
                        && muted(t)
                })
            })
            .collect();
        let newly: Vec<u64> = silent
            .difference(&self.hardware_buses.silent_midi)
            .copied()
            .collect();
        self.release_midi_output_buses_of(&newly);
        self.hardware_buses.silent_midi = silent;
    }

    /// Every MIDI Output Bus lets go of the notes its port holds (Stop and panic).
    pub(crate) fn release_midi_output_buses(&self) {
        for run in self.hardware_buses.midi_runs.values() {
            run.sender.release_held();
        }
    }

    fn release_midi_output_buses_of(&self, buses: &[u64]) {
        for run in buses
            .iter()
            .filter_map(|bus| self.hardware_buses.midi_runs.get(bus))
        {
            run.sender.release_held();
        }
    }

    /// The Input Bus silenced while its pair is measured.
    pub(crate) fn measured_input_bus(&self) -> Option<u64> {
        self.hardware_buses
            .measurement
            .as_ref()
            .map(|m| m.input_bus)
    }

    /// The Input Buses whose pair `bus_id` is an end of: itself, or the ones roped from it or
    /// measured for it. Their latency fields hold the pair's measurement.
    fn pairs_measured_through(&self, bus_id: u64) -> Vec<u64> {
        self.tracks
            .iter()
            .filter(|t| t.is_input_bus())
            .filter(|t| {
                t.id == bus_id
                    || t.returns_from == Some(bus_id)
                    || t.latency_measured_for == Some(bus_id)
            })
            .map(|t| t.id)
            .collect()
    }

    /// Forgets the latency measurement of the pair Input Bus `input` stands for: base and trim
    /// to zero, nobody measured for. The caller owns the undo step.
    fn forget_pair_measurement(&mut self, input: u64) {
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == input) {
            track.latency_base_frames = 0;
            track.latency_trim = 0.0;
            track.latency_measured_for = None;
        }
    }

    /// Where a change of a Bus's hardware reaches what depends on it: its input binding, its
    /// take track, the hardware ropes that name it and what the engine plays.
    fn on_hardware_changed(&mut self, bus_id: u64, before: Option<&BusHardware>) -> SettleReport {
        self.end_latency_measurement_of(bus_id);
        // A new port or signal makes the round trip another one. A kind change cuts the rope
        // instead and keeps the numbers for the same pair roped again (D15).
        let now = self
            .tracks
            .iter()
            .find(|t| t.id == bus_id)
            .and_then(|t| t.hardware());
        let rerouted = matches!((before, now), (Some(b), Some(n))
            if b.kind == n.kind && (b.port != n.port || b.signal != n.signal));
        if rerouted {
            for input in self.pairs_measured_through(bus_id) {
                self.forget_pair_measurement(input);
            }
        }
        self.drop_stale_hardware_ropes();
        // First: the child's fate is decided before anything binds or claims for it.
        let settled = self.settle_child(bus_id, before);
        self.sync_input_bus(bus_id);
        self.sync_child_track(bus_id);
        self.forget_port_lists();
        self.sync_hardware_buses();
        settled
    }

    /// The one place that decides what a Bus's take or send track becomes when the Bus's
    /// hardware changed. Same role (same `BusChild` variant and same `TrackKind`): kept, its
    /// route into the Bus re-applied (a send track), its Mute never touched. Role changed or
    /// gone: unlinked at once (no role, no route) and deleted as one step with the pick; its
    /// library clips and samples stay in the Browser. A removal that must wait a frame
    /// (`pending_track_removal`) leaves the unlinked track with no role, so the Bus is
    /// consistent meanwhile.
    fn settle_child(&mut self, bus_id: u64, before: Option<&BusHardware>) -> SettleReport {
        let mut report = SettleReport::default();
        let Some(bus) = self.tracks.iter().find(|t| t.id == bus_id) else {
            return report;
        };
        let (wants, send) = (bus.child_track_kind(), bus.sends_to_hardware());
        // An Output Bus that turns Audio plays what is cabled into it; say which tracks.
        let now_audio_out = bus.sends_to_hardware() && bus.child_track_kind().is_none();
        if now_audio_out && before.is_some_and(|hw| hw.signal == Signal::Midi) {
            report.audible = self
                .tracks
                .iter()
                .filter(|t| {
                    t.route_targets
                        .iter()
                        .any(|e| e.target == crate::RouteTarget::Track(bus_id))
                })
                // The send track goes in this step; its notes were never audio.
                .filter(|t| !(t.linked_to == Some(bus_id) && !t.kind.makes_audio()))
                .map(|t| t.name.clone())
                .collect();
        }
        let Some(child) = self
            .tracks
            .iter()
            .position(|t| t.linked_to == Some(bus_id) && t.kind.is_hardware_child_kind())
        else {
            return report;
        };
        let same_role =
            wants == Some(self.tracks[child].kind) && self.tracks[child].is_send_track() == send;
        if same_role {
            if send {
                let id = self.tracks[child].id;
                self.connect_route(id, crate::RouteTarget::Track(bus_id), 100.0);
            }
            return report;
        }
        let track = &self.tracks[child];
        report.deleted = Some((
            track.name.clone(),
            track.midi_instances.len(),
            track.sample_instances.len(),
        ));
        let doomed = crate::track_hierarchy::subtree(&self.tracks, track.id);
        self.unlink_child_track(child);
        self.stage_routes();
        self.delete_tracks(&doomed, false);
        report
    }

    /// Binds Bus `id`'s input to its chosen port when it is an audio Input Bus, and drops
    /// the binding of one that is not (or has no usable port).
    fn sync_input_bus(&mut self, id: u64) {
        let Some(idx) = self.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        let wanted = match self.tracks[idx].hardware() {
            Some(BusHardware {
                kind: HardwareKind::Input,
                signal: Signal::Audio,
                port: Some(PortPick::Audio { device, ports }),
            }) => Some((device.clone(), ports.clone())),
            _ => None,
        };
        let usable = wanted.and_then(|(device, ports)| {
            let source = self.input_sources.iter().find(|s| s.id == device)?.clone();
            let pick = port_pick_to_input_pick(&device, &ports, source.channels)?;
            Some((source, pick.channels, ports.join(" + ")))
        });
        match usable {
            Some((source, channels, label)) => {
                self.bind_track_device(idx, &source, &label, channels)
            }
            None if self.tracks[idx].audio_input.is_some() => {
                self.tracks[idx].audio_input = None;
                self.tracks[idx].track.set_input(None);
            }
            None => {}
        }
    }

    /// The index of the take track linked under Input Bus `bus_id`.
    pub(crate) fn take_track_idx(&self, bus_id: u64) -> Option<usize> {
        self.tracks
            .iter()
            .position(|t| t.is_take_track() && t.linked_to == Some(bus_id))
    }

    /// The index of the take or send track linked under hardware Bus `bus_id`.
    fn child_track_idx(&self, bus_id: u64) -> Option<usize> {
        self.tracks
            .iter()
            .position(|t| t.bus_child.is_some() && t.linked_to == Some(bus_id))
    }

    /// Hardware Bus `bus_id`'s child track, made if the Bus has none, linked right below the
    /// Bus, as one undo step. An audio Input Bus gets its take track "Take" (muted, bound to
    /// the Bus's port), a MIDI Input Bus "MIDI" (muted, claiming it); a MIDI Output Bus its
    /// send track "MIDI" (unmuted, routed into the Bus). Names are made unique. `None` when
    /// the Bus holds no child.
    pub(crate) fn ensure_child_track(&mut self, bus_id: u64) -> Option<u64> {
        let bus = self.tracks.iter().find(|t| t.id == bus_id)?;
        let kind = bus.child_track_kind()?;
        if let Some(idx) = self.child_track_idx(bus_id) {
            return Some(self.tracks[idx].id);
        }
        let send = bus.sends_to_hardware();
        let id = self.ids.fresh(crate::app_state::IdKind::Track);
        let mut order = self.track_order();
        let subtree = crate::track_hierarchy::subtree(&self.tracks, bus_id);
        let at = order
            .iter()
            .rposition(|t| subtree.contains(t))
            .map_or(order.len(), |last| last + 1);
        order.insert(at, id);
        // "Take", the word every DAW uses for a recorded pass; a notes-only child is "MIDI".
        let base = if kind == TrackKind::Recording {
            "Take"
        } else {
            "MIDI"
        };
        self.as_one_undo_step(|app| {
            let name = app.unique_instrument_name(base);
            let idx = app.add_track_unpublished(name, id);
            let track = &mut app.tracks[idx];
            track.kind = kind;
            track.parent_id = Some(bus_id);
            track.linked_to = Some(bus_id);
            track.muted = !send;
            // A take track feeds its Bus by `take_feed_edge`, not Master; a send track by a
            // route, so its notes reach the Bus's note log (`forward_roped_notes`).
            track.route_targets.clear();
            if send {
                app.connect_route(id, crate::RouteTarget::Track(bus_id), 100.0);
            }
            // Before the list is published: a take track's feed edge exists by its role.
            app.refresh_bus_children();
            app.sync_fold_heights();
            app.reorder_tracks(&order);
            app.publish_track_list();
            app.debug_check_hierarchy();
        });
        self.sync_child_track(bus_id);
        Some(id)
    }

    /// Sets every linked Recording or Midi track's role from the Bus it is linked to
    /// (a take track under an Input Bus, a send track under a MIDI Output Bus).
    pub(crate) fn refresh_bus_children(&mut self) {
        let roles: Vec<(usize, Option<BusChild>)> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind.is_hardware_child_kind())
            .filter_map(|(i, t)| {
                let bus = self.tracks.iter().find(|b| Some(b.id) == t.linked_to)?;
                Some((i, bus.child_role()))
            })
            .filter(|(i, role)| self.tracks[*i].bus_child != *role)
            .collect();
        for (i, role) in roles {
            self.tracks[i].bus_child = role;
        }
        for t in &mut self.tracks {
            if t.linked_to.is_none() && t.bus_child.is_some() {
                t.bus_child = None;
            }
        }
    }

    /// Brings Bus `bus_id`'s child track in line with the Bus's hardware: unlinked when the
    /// Bus no longer holds its kind (it keeps its takes or clips and, for a send track, its
    /// route), the MIDI claim on the Bus's port, the audio binding on the Bus's pick. A MIDI
    /// Input Bus with a port gets its take track here, a MIDI Output Bus with a port its send
    /// track; a send track claims no device.
    fn sync_child_track(&mut self, bus_id: u64) {
        let Some(bus) = self.tracks.iter().find(|t| t.id == bus_id) else {
            return;
        };
        let send = bus.sends_to_hardware();
        let wants = bus.child_track_kind();
        let port = match bus.hardware().and_then(|hw| hw.port.as_ref()) {
            Some(PortPick::Midi { id, .. }) => Some(id.clone()),
            _ => None,
        };
        let Some(child) = self.child_track_idx(bus_id) else {
            if wants == Some(TrackKind::Midi) && port.is_some() {
                self.ensure_child_track(bus_id);
            }
            return;
        };
        self.refresh_bus_children();
        match wants {
            Some(TrackKind::Midi) if send => {}
            Some(TrackKind::Midi) => {
                let claims = &mut self.tracks[child].midi_claims;
                claims.clear();
                if let Some(device) = port {
                    claims.push(crate::midi::routing::MidiClaim { device });
                }
            }
            _ => self.bind_take_to_parent(child),
        }
    }

    /// The take track at `take` records what its Bus listens to: a binding of origin
    /// `Parent` with the Bus's channels, or none when the Bus has no port yet.
    fn bind_take_to_parent(&mut self, take: usize) {
        let track_id = self.tracks[take].id;
        let Some(bus_id) = self.tracks[take].linked_to else {
            return;
        };
        let parent = self
            .tracks
            .iter()
            .find(|t| t.id == bus_id)
            .and_then(|b| b.audio_input.clone());
        self.release_track_input(track_id);
        let track = &mut self.tracks[take];
        let arm = track.audio_input.as_ref().map_or(ArmState::Off, |b| b.arm);
        track.audio_input = parent.map(|bus| AudioInputBinding {
            origin: InputOrigin::Parent,
            channels: bus.channels,
            display_name: bus.display_name,
            arm,
        });
        if self.tracks[take].audio_input.is_some() {
            self.reconnect_track_input(take);
        }
    }

    /// After a load: each take track's binding takes its Bus's channels and name, so a
    /// hand-edited file cannot leave the two apart. The reconnect that follows opens the capture.
    pub(crate) fn align_take_inputs_with_buses(&mut self) {
        let buses: Vec<(u64, Option<AudioInputBinding>)> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Bus)
            .map(|t| (t.id, t.audio_input.clone()))
            .collect();
        for take in self.tracks.iter_mut().filter(|t| t.is_take_track()) {
            let Some((_, parent)) = buses.iter().find(|(id, _)| Some(*id) == take.linked_to) else {
                continue;
            };
            if let (Some(binding), Some(parent)) = (take.audio_input.as_mut(), parent) {
                binding.channels = parent.channels;
                binding.display_name = parent.display_name.clone();
            }
        }
    }

    /// A take or send track whose Bus stopped holding it goes free: no parent, no link, no
    /// input, no claim and no route into the Bus, its clips and takes kept.
    fn unlink_child_track(&mut self, take: usize) {
        let track_id = self.tracks[take].id;
        self.finish_take(track_id);
        self.tracks[take].cut_loose_from_bus();
        self.debug_check_hierarchy();
    }

    /// Once per frame, for every hardware Bus's child track (the send track only gets its role
    /// here), and for every Input Bus's take track: its own monitor is always drained, the
    /// Bus's follows its Mute (`on_take_track_mute_changed`), a running take keeps it muted, and
    /// the Bus shows the arm the take track records with.
    pub(crate) fn sync_take_tracks(&mut self) {
        self.refresh_bus_children();
        let takes: Vec<(usize, u64)> = self
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.is_take_track().then_some((i, t.linked_to?)))
            .collect();
        for &(take, bus_id) in &takes {
            let track = &mut self.tracks[take];
            track.track.set_drain_monitor(true);
            let arm = track.audio_input.as_ref().map(|b| b.arm);
            if let (Some(arm), Some(bus)) = (arm, self.tracks.iter_mut().find(|t| t.id == bus_id)) {
                if let Some(binding) = bus.audio_input.as_mut() {
                    binding.arm = arm;
                }
            }
        }
        let buses: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Bus)
            .map(|t| t.id)
            .collect();
        for bus_id in buses {
            let drains = self
                .take_track_idx(bus_id)
                .is_some_and(|take| self.take_track_plays(take));
            let bus = self.tracks.iter().find(|t| t.id == bus_id).expect("listed");
            if bus.track.drains_monitor() != drains {
                self.on_take_track_mute_changed(bus_id);
            }
        }
    }

    /// The take track of Bus `bus_id` was unmuted or muted (or removed): an unmuted one plays
    /// the takes instead of the live input, so the Bus drains the input it would mix, adds no
    /// return latency and silences the Output Bus it returns from (`publish_returns`).
    fn on_take_track_mute_changed(&mut self, bus_id: u64) {
        let drains = self
            .take_track_idx(bus_id)
            .is_some_and(|take| !self.tracks[take].muted);
        if let Some(bus) = self.tracks.iter().find(|t| t.id == bus_id) {
            bus.track.set_drain_monitor(drains);
        }
        self.publish_hardware();
    }

    /// Whether Input Bus `bus_id` plays its take track's recorded takes (the take track is
    /// there and unmuted) instead of what comes back live.
    pub(crate) fn plays_takes(&self, bus_id: u64) -> bool {
        self.take_track_idx(bus_id)
            .is_some_and(|take| self.take_track_plays(take))
    }

    /// Whether the take track at `take` plays its takes: unmuted and not recording one (a
    /// recording take track is silent without its Mute being touched, `recompute_daw_mutes`).
    fn take_track_plays(&self, take: usize) -> bool {
        let track = &self.tracks[take];
        !track.muted && !self.takes.active_takes.contains_key(&track.id)
    }

    /// The Input Buses whose IN is roped from Output Bus `output_bus` (the rows an Output Bus
    /// shows).
    pub(crate) fn returns_into(&self, output_bus: u64) -> Vec<u64> {
        self.tracks
            .iter()
            .filter(|t| t.is_input_bus() && t.returns_from == Some(output_bus))
            .map(|t| t.id)
            .collect()
    }

    /// Every hardware rope as `(Output Bus, Input Bus)`: part of `connection_edges`, so a loop
    /// back into the Output Bus is refused (D14).
    pub(crate) fn hardware_rope_edges(&self) -> Vec<(u64, u64)> {
        self.tracks
            .iter()
            .filter_map(|t| Some((t.returns_from.filter(|_| t.is_input_bus())?, t.id)))
            .collect()
    }

    /// Roping Output Bus `from`'s OUT into Input Bus `to`'s IN, as one undo step. Refused (and
    /// said in the Status bar) when the kinds do not fit (any signal returns to any signal), when `from` already
    /// returns to an Input Bus, or when `to` already leads into `from`. Reconnecting the pair
    /// the latency was measured for applies it again, any other starts unmeasured (D15).
    pub(crate) fn connect_hardware_rope(&mut self, from: u64, to: u64) -> Result<(), String> {
        let refuse = |app: &mut Self, why: &str| {
            app.status.warn(why.to_string());
            Err(why.to_string())
        };
        let find = |id: u64| self.tracks.iter().find(|t| t.id == id);
        let (Some(out), Some(input)) = (find(from), find(to)) else {
            return Err("No such Bus".to_string());
        };
        if !out.sends_to_hardware() || !input.is_input_bus() {
            return refuse(self, "A rope runs from an Output Bus to an Input Bus");
        }
        if input.returns_from == Some(from) {
            return Ok(());
        }
        // v1 is one Output Bus to one Input Bus: delete this check to allow many Input Buses.
        if self.returns_into(from).iter().any(|&other| other != to) {
            return refuse(self, "An Output Bus returns to one Input Bus for now");
        }
        if would_create_cycle(&self.connection_edges(), from, to) {
            return refuse(
                self,
                "Can't return to this Input Bus: it already leads into that Output Bus",
            );
        }
        self.push_app_undo();
        let measured_for_other = self
            .tracks
            .iter()
            .any(|t| t.id == to && t.latency_measured_for != Some(from));
        if measured_for_other {
            self.forget_pair_measurement(to);
        }
        if let Some(input) = self.tracks.iter_mut().find(|t| t.id == to) {
            input.returns_from = Some(from);
        }
        self.publish_hardware();
        Ok(())
    }

    /// Cuts the rope into Input Bus `input_bus`, as one undo step. Its latency stays with the
    /// Bus, so roping the same pair again applies it (D15).
    pub(crate) fn disconnect_hardware_rope(&mut self, input_bus: u64) {
        if !self
            .tracks
            .iter()
            .any(|t| t.id == input_bus && t.returns_from.is_some())
        {
            return;
        }
        self.push_app_undo();
        if let Some(input) = self.tracks.iter_mut().find(|t| t.id == input_bus) {
            input.returns_from = None;
        }
        self.publish_hardware();
    }

    /// After a load, before the hierarchy repair: a Recording or Midi track linked to a
    /// Bus that does not hold its kind, or a second child of one Bus (the first in track order
    /// stays), is let go with its clips and one line each. Automation lanes are not children.
    pub(crate) fn unlink_stale_bus_children(
        &mut self,
        warnings: &mut crate::load_safety::LoadWarnings,
    ) {
        let mut held: Vec<u64> = Vec::new();
        for idx in 0..self.tracks.len() {
            let track = &self.tracks[idx];
            let Some(bus_id) = track.linked_to else {
                continue;
            };
            if !track.kind.is_hardware_child_kind() {
                continue;
            }
            let Some(bus) = self.tracks.iter().find(|t| t.id == bus_id) else {
                continue;
            };
            if bus.child_track_kind() == Some(track.kind) && !held.contains(&bus_id) {
                held.push(bus_id);
                continue;
            }
            warnings.push(format!(
                "{} was linked to {} but is not its kind: unlinked (clips kept)",
                track.name, bus.name
            ));
            self.tracks[idx].cut_loose_from_bus();
        }
    }

    /// After a load: each Input Bus's saved rope and measured-for ids become this session's.
    /// A rope naming a missing or non-Output Bus is dropped with one line, and so is a second
    /// rope from one Output Bus (v1 is one to one).
    pub(crate) fn resolve_hardware_ropes(
        &mut self,
        saved: &[(usize, Option<u64>, Option<u64>)],
        track_ids: &std::collections::HashMap<u64, u64>,
        warnings: &mut crate::load_safety::LoadWarnings,
    ) {
        // D19 and D3 on a loaded file: ropes into an Input Bus other than the hardware one, and
        // a chain on an Output Bus, are dropped with a line.
        for idx in 0..self.tracks.len() {
            let (id, name) = (self.tracks[idx].id, self.tracks[idx].name.clone());
            if self.tracks[idx].is_input_bus() {
                let cut = self.clear_foreign_inputs(id).len();
                if cut > 0 {
                    warnings.push(foreign_inputs_text(cut, &name));
                }
            }
            if self.tracks[idx].sends_to_hardware()
                && !self.tracks[idx].track.effects.snapshot().is_empty()
            {
                let removed = self.tracks[idx].track.effects.edit(std::mem::take);
                for slot in &removed {
                    slot.close_editor();
                }
                drop(removed);
                warnings.push(format!(
                    "Bus \"{name}\": {OUTPUT_BUS_TAKES_NO_EFFECTS}, its effects were dropped"
                ));
            }
        }
        for &(idx, returns_from, measured_for) in saved {
            self.tracks[idx].latency_measured_for =
                measured_for.and_then(|id| track_ids.get(&id).copied());
            let Some(saved_from) = returns_from else {
                continue;
            };
            let name = self.tracks[idx].name.clone();
            let from = track_ids.get(&saved_from).copied().filter(|&id| {
                self.tracks[idx].is_input_bus()
                    && self
                        .tracks
                        .iter()
                        .any(|t| t.id == id && t.sends_to_hardware())
            });
            match from {
                // v1 is one Output Bus to one Input Bus (see `connect_hardware_rope`).
                Some(from) if !self.returns_into(from).is_empty() => warnings.push(format!(
                    "Bus \"{name}\": its Output Bus already returns to another Input Bus, rope dropped"
                )),
                Some(from)
                    if would_create_cycle(&self.connection_edges(), from, self.tracks[idx].id) =>
                {
                    warnings.push(format!(
                        "Bus \"{name}\": its rope would make a loop through the hardware, dropped"
                    ))
                }
                Some(from) => self.tracks[idx].returns_from = Some(from),
                None => warnings.push(format!(
                    "Bus \"{name}\": the Output Bus it returns from is missing, rope dropped"
                )),
            }
        }
    }

    /// Drops every hardware rope whose end is gone or no longer the right kind (a deleted Bus,
    /// a kind change, an undo): the rope ends with the Bus, the latency stays.
    fn drop_stale_hardware_ropes(&mut self) {
        let outputs: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.sends_to_hardware())
            .map(|t| t.id)
            .collect();
        for track in &mut self.tracks {
            let stale = match track.returns_from {
                None => false,
                Some(from) => !track.is_input_bus() || !outputs.contains(&from),
            };
            if stale {
                track.returns_from = None;
            }
        }
    }

    /// What the engine needs of each Input Bus's rope, to see when to publish again: the Bus,
    /// where it returns from, the latency it adds and whether its take track plays takes.
    fn returns_picture(&self) -> Vec<(u64, u64, u32, bool)> {
        self.tracks
            .iter()
            .filter_map(|t| {
                let from = t.returns_from.filter(|_| t.is_input_bus())?;
                Some((
                    t.id,
                    from,
                    t.applied_latency_frames(),
                    self.plays_takes(t.id),
                ))
            })
            .collect()
    }

    /// Gives every Input Bus its return latency: the applied latency while it plays live, none
    /// while its take track plays takes (the Bus no longer waits for the hardware's return).
    fn publish_returns(&mut self) {
        for track in &self.tracks {
            let frames = if track.returns_from.is_some()
                && track.is_input_bus()
                && !self.plays_takes(track.id)
            {
                track.applied_latency_frames()
            } else {
                0
            };
            track.track.set_return_latency(frames);
        }
        // The Output Bus is aligned to the Input Bus it returns to, not to Master (a latency-only
        // edge the engine reads with the next graph).
        let ropes: Vec<(u64, u64)> = self
            .returns_picture()
            .into_iter()
            .filter(|&(_, _, _, plays_takes)| !plays_takes)
            .map(|(input, from, _, _)| (from, input))
            .collect();
        for track in &self.tracks {
            let rope = ropes.iter().find(|(from, _)| *from == track.id);
            track.track.set_returns_to(rope.map(|&(_, input)| input));
        }
        if let Some(audio) = self.audio.as_ref() {
            audio.commit_routes();
        }
        self.hardware_buses.returns = self.returns_picture();
    }

    /// The Input Buses with live external audio: an Audio signal, a port and an input binding.
    /// An export records these in real time first.
    pub(crate) fn live_input_buses(&self) -> Vec<u64> {
        self.tracks
            .iter()
            .filter(|t| {
                t.audio_input.is_some()
                    && t.hardware().is_some_and(|hw| {
                        hw.kind == HardwareKind::Input
                            && hw.signal == Signal::Audio
                            && hw.port.is_some()
                    })
            })
            .map(|t| t.id)
            .collect()
    }

    /// The Output Buses a playing take track silences (D12): a Bus that plays takes stands in
    /// for what the hardware would return, so the hardware gets nothing meanwhile.
    fn silenced_outputs(&self) -> Vec<u64> {
        self.returns_picture()
            .into_iter()
            .filter(|&(_, _, _, plays_takes)| plays_takes)
            .map(|(_, from, _, _)| from)
            .collect()
    }

    /// Once per frame: publishes the Buses' hardware again when any of it changed (an edit,
    /// an undo, a load, a deleted Bus).
    pub(crate) fn sync_hardware_buses(&mut self) {
        self.poll_latency_measurement();
        let appeared_or_gone = self.check_ports_present();
        let now = self.hardware_picture();
        if appeared_or_gone
            || now != self.hardware_buses.published
            || self.returns_picture() != self.hardware_buses.returns
        {
            self.drop_stale_hardware_ropes();
            self.publish_hardware();
        }
    }

    /// Every couple of seconds: whether each hardware Bus's port is offered now. A Bus whose
    /// port came or went has its MIDI sender dropped (a new one starts when the port is back,
    /// and a start that had failed is tried again); `true` when anything changed, so the
    /// engine's links are made again. The first look only records.
    fn check_ports_present(&mut self) -> bool {
        if self.ui_time - self.hardware_buses.presence_at < PORT_LIST_LIFETIME {
            return false;
        }
        self.hardware_buses.presence_at = self.ui_time;
        self.forget_port_lists();
        let now: Vec<(u64, bool)> = self
            .tracks
            .iter()
            .filter_map(|t| {
                let hw = t.hardware().filter(|hw| hw.port.is_some())?;
                Some((t.id, !self.port_lists(Some(hw)).lacks(hw)))
            })
            .collect();
        let before = std::mem::replace(&mut self.hardware_buses.presence, now.clone());
        let flipped: Vec<u64> = now
            .iter()
            .filter(|entry| before.iter().any(|b| b.0 == entry.0 && b.1 != entry.1))
            .map(|entry| entry.0)
            .collect();
        for id in &flipped {
            self.hardware_buses.midi_runs.remove(id);
        }
        now != before
    }

    /// Every hardware Bus with its name and hardware: a rename (an undone one too) republishes,
    /// as the name is the port's name on JACK.
    fn hardware_picture(&self) -> Vec<(u64, String, BusHardware)> {
        self.tracks
            .iter()
            .filter_map(|t| t.hardware().map(|hw| (t.id, t.name.clone(), hw.clone())))
            .collect()
    }

    /// Gives the engine what the Buses stand for now: the extra outputs of the Audio Output
    /// Buses (slots stay with their Bus), a running note sender per MIDI Output Bus.
    pub(crate) fn publish_hardware(&mut self) {
        self.hardware_buses.published = self.hardware_picture();
        self.publish_returns();
        self.publish_audio_outputs();
        self.publish_midi_outputs();
    }

    fn publish_audio_outputs(&mut self) {
        let known = PortLists {
            audio: self.audio_output_ports(),
            ..Default::default()
        };
        let mut outputs: Vec<ExtraOutput> = Vec::new();
        let mut live: BTreeMap<u64, HardwareOut> = BTreeMap::new();
        for track in &self.tracks {
            let Some(hw) = track.hardware() else { continue };
            let Some(PortPick::Audio { ports, .. }) = &hw.port else {
                continue;
            };
            if hw.kind != HardwareKind::Output || hw.signal != Signal::Audio {
                continue;
            }
            let state = &mut self.hardware_buses;
            let slots = *state.slots.entry(track.id).or_insert_with(|| {
                let pair = [state.next_slot, state.next_slot + 1];
                state.next_slot += 2;
                pair
            });
            // A port the hardware no longer offers stays unlinked rather than refusing the set.
            let present = !known.lacks(hw);
            for (k, port) in ports.iter().enumerate().take(2) {
                let name = match (ports.len(), k) {
                    (1, _) => track.name.clone(),
                    (_, 0) => format!("{} L", track.name),
                    _ => format!("{} R", track.name),
                };
                outputs.push(ExtraOutput {
                    slot: slots[k],
                    name,
                    links: if present {
                        vec![port.clone()]
                    } else {
                        Vec::new()
                    },
                });
            }
            live.insert(
                track.id,
                HardwareOut {
                    slots: [Some(slots[0]), (ports.len() == 2).then_some(slots[1])],
                },
            );
        }
        self.hardware_buses
            .slots
            .retain(|id, _| live.contains_key(id));
        let silenced = self.silenced_outputs();
        for track in &self.tracks {
            let out = live.get(&track.id).copied();
            track
                .track
                .set_hardware_out(out.filter(|_| !silenced.contains(&track.id)));
        }
        if outputs == self.hardware_buses.outputs {
            return;
        }
        let result = match self.audio.as_mut() {
            Some(audio) => audio.set_extra_outputs(&outputs),
            None => Ok(()),
        };
        self.hardware_buses.outputs = outputs;
        if let Err(e) = result {
            self.status.error(match e {
                ExtraOutputsError::Unsupported { backend } => {
                    format!(
                        "An Audio Output Bus needs {} on this system",
                        backend.label()
                    )
                }
                ExtraOutputsError::Failed(why) => format!("Audio Output Bus: {why}"),
            });
        }
    }

    fn publish_midi_outputs(&mut self) {
        let wanted: BTreeMap<u64, (DeviceId, u8, String)> = self
            .tracks
            .iter()
            .filter_map(|t| match t.hardware() {
                Some(BusHardware {
                    kind: HardwareKind::Output,
                    port: Some(PortPick::Midi { id, channel }),
                    ..
                }) => Some((t.id, (id.clone(), *channel, t.name.clone()))),
                _ => None,
            })
            .collect();
        self.hardware_buses
            .midi_runs
            .retain(|id, run| wanted.get(id).is_some_and(|(port, ..)| *port == run.port));
        for (bus_id, (port, _, name)) in &wanted {
            if self.hardware_buses.midi_runs.contains_key(bus_id) {
                continue;
            }
            let queue = Arc::new(NoteOutQueue::new());
            match NoteSender::start(port, queue.clone()) {
                Ok(sender) => {
                    self.hardware_buses.midi_runs.insert(
                        *bus_id,
                        MidiOutRun {
                            port: port.clone(),
                            queue,
                            sender,
                        },
                    );
                }
                Err(e) => self.status.error(format!("Bus \"{name}\": {e}")),
            }
        }
        for track in &self.tracks {
            let target = wanted.get(&track.id).and_then(|(_, channel, _)| {
                let run = self.hardware_buses.midi_runs.get(&track.id)?;
                Some(Arc::new(MidiOutTarget {
                    queue: run.queue.clone(),
                    channel: channel - 1,
                }))
            });
            track.track.set_midi_out(target);
        }
    }
}

/// What the worker reading a measurement's take needs.
struct ReadingWorker {
    capture: Arc<dyn crate::audio_input::InputCapture>,
    start_frame: u64,
    channels: usize,
    click: Vec<f32>,
    count: hardware_latency::Count,
    /// Per ping, the output frame it left at and when it was heard.
    started: [Option<u64>; hardware_latency::PING_COUNT],
    sent_ns: [Option<u64>; hardware_latency::PING_COUNT],
    rate: u32,
}

impl ReadingWorker {
    /// Reads the take to its end (or three seconds) and finds each ping's reply, in ms.
    fn run(self) -> hardware_latency::Replies {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(3);
        let channels = self.channels.max(1);
        let mut mono: Vec<f32> = Vec::new();
        let mut buffer = vec![0.0f32; 4096 * channels];
        loop {
            // Asked before the pop: the take is whole once it was complete and then ran dry.
            let complete = self.capture.take_complete();
            let popped = self.capture.pop_take(&mut buffer);
            mono.extend(
                buffer[..popped]
                    .chunks_exact(channels)
                    .map(|frame| frame.iter().sum::<f32>() / channels as f32),
            );
            if popped == 0 {
                if complete || Instant::now() > deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let clock = self.capture.clock();
        let started = if clock.output_clock.is_some() {
            self.started
        } else {
            // A device on its own clock: each ping is placed by when it was heard against when
            // the device captured its frame 0.
            let Some(frame0_ns) = clock.frame0_ns else {
                return hardware_latency::Replies::NONE;
            };
            std::array::from_fn(|i| {
                self.sent_ns[i].map(|ns| {
                    let since = (ns as i64 - frame0_ns).max(0) as u128;
                    (since * u128::from(self.rate) / 1_000_000_000) as u64
                })
            })
        };
        let onsets = match self.count {
            hardware_latency::Count::NoteAttack => {
                hardware_latency::attack_replies(&mono, self.start_frame, &started, self.rate)
            }
            _ => hardware_latency::audio_replies(
                &mono,
                self.start_frame,
                &started,
                &self.click,
                self.rate,
            ),
        };
        hardware_latency::Replies {
            onsets,
            peak_db: hardware_latency::peak_db_of(&mono),
            sent: started.iter().flatten().count(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn aux_ports_pair_even_with_odd() {
        let ports: Vec<String> = (0..4).map(|n| format!("sys:playback_AUX{n}")).collect();
        assert_eq!(stereo_pairs(&ports), [(0, 1), (2, 3)]);
        assert_eq!(
            stereo_pairs(&ports[1..]),
            [(1, 2)],
            "AUX1 has no even partner"
        );
    }

    use super::*;
    use crate::{InstrumentKind, RouteTarget};

    fn app_with_bus() -> (SlimphonicApp, u64) {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        (app, id)
    }

    fn hardware_of(app: &SlimphonicApp, id: u64) -> Option<BusHardware> {
        app.tracks
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.hardware().cloned())
    }

    #[test]
    fn stop_recording_is_the_main_windows_stop() {
        let (mut app, id) = app_with_bus();
        app.playing = true;
        app.playhead_beats = 6.0;
        app.apply_bus_action(id, BusAction::StopRecording);
        assert!(!app.playing);
        assert_eq!(app.playhead_beats, 0.0);
    }

    #[test]
    fn changing_the_kind_clears_the_port_in_one_undo_step() {
        let (mut app, id) = app_with_bus();
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        let port = PortPick::Audio {
            device: "Card".into(),
            ports: vec!["out_1".into(), "out_2".into()],
        };
        app.apply_bus_action(id, BusAction::SetPort(Some(port.clone())));
        assert_eq!(hardware_of(&app, id).unwrap().port, Some(port.clone()));

        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        let now = hardware_of(&app, id).unwrap();
        assert_eq!((now.kind, now.port), (HardwareKind::Input, None));

        app.undo();
        let back = hardware_of(&app, id).unwrap();
        assert_eq!((back.kind, back.port), (HardwareKind::Output, Some(port)));
    }

    #[test]
    fn changing_the_signal_clears_the_port_and_a_repeat_pick_is_no_undo_step() {
        let (mut app, id) = app_with_bus();
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        let depth = app.undo.undo_stack.len();
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(app.undo.undo_stack.len(), depth);
        app.apply_bus_action(
            id,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("x"),
                channel: 1,
            })),
        );
        assert_eq!(hardware_of(&app, id).unwrap().port, None, "wrong signal");
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert_eq!(hardware_of(&app, id).unwrap().signal, Signal::Midi);
        app.apply_bus_action(id, BusAction::SetKind(None));
        assert_eq!(hardware_of(&app, id), None);
    }

    #[test]
    fn a_group_takes_no_hardware_action() {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        app.tracks[idx].kind = TrackKind::Group;
        let id = app.tracks[idx].id;
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(hardware_of(&app, id), None);
        assert!(app.bus_view(id).is_none());
    }

    fn fake_app() -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let app = SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
        (app, driver)
    }

    fn two_ports() -> PortPick {
        PortPick::Audio {
            device: "Card".into(),
            ports: vec!["Card:playback_3".into(), "Card:playback_4".into()],
        }
    }

    #[test]
    fn port_pick_to_input_pick_maps_mono_and_stereo() {
        let ports = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mono = port_pick_to_input_pick("dev", &ports(&["Input 3"]), 4).unwrap();
        assert_eq!(mono.source_id, "dev");
        assert_eq!(mono.source_channels, 4);
        assert_eq!(mono.channels, InputChannels::Mono(2));
        let stereo = port_pick_to_input_pick("dev", &ports(&["Input 1", "Input 2"]), 4).unwrap();
        assert_eq!(stereo.channels, InputChannels::Stereo(0, 1));
        assert!(port_pick_to_input_pick("dev", &ports(&["Input 5"]), 4).is_none());
        assert!(port_pick_to_input_pick("dev", &ports(&["Input 0"]), 4).is_none());
        assert!(port_pick_to_input_pick("dev", &ports(&["out_1"]), 4).is_none());
        assert!(port_pick_to_input_pick("dev", &ports(&[]), 4).is_none());
        assert!(
            port_pick_to_input_pick("dev", &ports(&["Input 1", "Input 2", "Input 3"]), 4).is_none()
        );
    }

    #[test]
    fn a_hardware_input_bus_shows_its_input_knobs() {
        let (mut app, id) = app_with_bus();
        let bus = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
        assert!(!app.tracks[bus(&app)].shows_input_knobs(), "a plain Bus");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert!(!app.tracks[bus(&app)].shows_input_knobs(), "an Output Bus");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        assert!(app.tracks[bus(&app)].shows_input_knobs(), "an Input Bus");
        let listed = crate::parameters::list_parameters(&app.tracks, None)
            .iter()
            .filter(|p| {
                matches!(p.id, crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackStrip(t), index)
                    if t == id && (index == crate::parameters::strip::INPUT_GAIN
                        || index == crate::parameters::strip::INPUT_PAN))
            })
            .count();
        assert_eq!(listed, 2, "automatable again");
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert!(
            !app.tracks[bus(&app)].shows_input_knobs(),
            "a MIDI Input Bus"
        );
    }

    #[test]
    fn a_bus_of_every_kind_lists_its_input_gain_and_pan_as_parameters() {
        let (mut app, id) = app_with_bus();
        let listed = |app: &SlimphonicApp| {
            crate::parameters::list_parameters(&app.tracks, None)
                .iter()
                .filter(|p| {
                    matches!(p.id, crate::parameters::ParameterId::PluginParam(
                        crate::parameters::ParameterOwner::TrackStrip(t), index)
                        if t == id && (index == crate::parameters::strip::INPUT_GAIN
                            || index == crate::parameters::strip::INPUT_PAN))
                })
                .count()
        };
        for kind in [None, Some(HardwareKind::Output), Some(HardwareKind::Input)] {
            app.apply_bus_action(id, BusAction::SetKind(kind));
            assert_eq!(listed(&app), 2, "{kind:?}");
        }
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert_eq!(listed(&app), 2, "a MIDI Input Bus");
    }

    #[test]
    fn only_a_samples_track_has_no_input_knobs_in_the_model() {
        let (mut app, _) = app_with_bus();
        let recording = app.add_track(InstrumentKind::Recording);
        let sample = app.add_track(InstrumentKind::Sample);
        assert!(
            !app.tracks[recording].shows_input_knobs(),
            "unbound: not drawn"
        );
        assert!(app.tracks[recording].has_input_knobs());
        assert!(!app.tracks[sample].shows_input_knobs());
        assert!(!app.tracks[sample].has_input_knobs());
    }

    #[test]
    fn a_bus_keeps_its_input_gain_and_pan_when_its_role_changes() {
        let (mut app, id) = app_with_bus();
        let at = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
        let knobs = |app: &SlimphonicApp| {
            let t = &app.tracks[at(app)].track;
            (t.input_gain(), t.input_pan())
        };
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        let i = at(&app);
        app.tracks[i].track.set_input_gain(63.0);
        app.tracks[i].track.set_input_pan(20.0);
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert_eq!(knobs(&app), (63.0, 20.0), "the knobs are hidden, not reset");
        app.undo();
        assert_eq!(knobs(&app), (63.0, 20.0), "undo");
        app.redo();
        assert_eq!(knobs(&app), (63.0, 20.0), "redo");
        app.apply_bus_action(id, BusAction::SetKind(None));
        assert_eq!(knobs(&app), (63.0, 20.0), "a plain Bus again");
    }

    #[test]
    fn accepts_audio_input_for_recording_and_input_bus_only() {
        let (mut app, id) = app_with_bus();
        let bus = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
        assert!(!app.tracks[bus(&app)].accepts_audio_input(), "a plain Bus");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert!(
            !app.tracks[bus(&app)].accepts_audio_input(),
            "an Output Bus"
        );
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        assert!(app.tracks[bus(&app)].accepts_audio_input(), "an Input Bus");
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert!(
            !app.tracks[bus(&app)].accepts_audio_input(),
            "a MIDI Input Bus"
        );
        let recording = app.add_track(InstrumentKind::Recording);
        assert!(app.tracks[recording].accepts_audio_input());
        let instrument = app.add_track(InstrumentKind::Sample);
        assert!(!app.tracks[instrument].accepts_audio_input());
    }

    #[test]
    fn an_output_bus_stages_no_master_edge() {
        let (mut app, _driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.stage_routes();
        assert!(
            app.tracks[idx].track.stages_master_edge(),
            "a plain Bus feeds Master"
        );
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.stage_routes();
        assert!(!app.tracks[idx].track.stages_master_edge());
        app.apply_bus_action(id, BusAction::SetKind(None));
        app.stage_routes();
        assert!(app.tracks[idx].track.stages_master_edge(), "plain again");
    }

    #[test]
    fn publishing_an_output_bus_asks_the_stream_for_its_ports_and_keeps_its_slots() {
        let (mut app, driver) = fake_app();
        driver.set_output_devices(vec![OutputDevice {
            name: "Card".to_string(),
            ports: vec!["Card:playback_3".to_string(), "Card:playback_4".to_string()],
        }]);
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(id, BusAction::SetPort(Some(two_ports())));
        let asked = driver.extra_outputs();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].links, vec!["Card:playback_3"]);
        assert_eq!(asked[1].links, vec!["Card:playback_4"]);
        assert_ne!(asked[0].slot, asked[1].slot);
        // A repeat publish with nothing changed leaves the slots alone.
        app.publish_hardware();
        assert_eq!(driver.extra_outputs(), asked);
        app.apply_bus_action(id, BusAction::SetKind(None));
        assert!(
            driver.extra_outputs().is_empty(),
            "a plain Bus again asks for none"
        );
    }

    #[test]
    fn a_kind_change_to_output_is_refused_with_effects() {
        let (mut app, _driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = std::sync::Arc::new(
            crate::clap_host::plugins_in_file(&path)
                .expect("the bundled gate scans")
                .remove(0),
        );
        let track = app.tracks[idx].track.clone();
        app.add_effect_to_chain(
            &track.effects,
            &crate::AnyPluginInfo::from_arc(info.clone()),
        );
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(hardware_of(&app, id), None);
        assert_eq!(app.status.text(), Some("Remove this Bus's effects first"));
        // An Input Bus keeps its chain; only Output refuses.
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        assert!(hardware_of(&app, id).is_some());

        let other = app.add_track(InstrumentKind::Bus);
        let other_id = app.tracks[other].id;
        app.apply_bus_action(other_id, BusAction::SetKind(Some(HardwareKind::Output)));
        let chain = app.tracks[other].track.clone();
        app.add_effect_to_chain(&chain.effects, &crate::AnyPluginInfo::from_arc(info));
        assert!(
            chain.effects.snapshot().is_empty(),
            "no effect lands on an Output Bus"
        );
        assert_eq!(app.status.text(), Some(OUTPUT_BUS_TAKES_NO_EFFECTS));
    }

    #[test]
    fn picking_an_input_bus_port_binds_its_input_without_renaming_or_arming() {
        let (mut app, _driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.input_sources.push(crate::audio_input::InputSource {
            id: "card".to_string(),
            display_name: "Card".to_string(),
            product_name: None,
            mic_port: None,
            card: None,
            port_description: None,
            channels: 4,
            kind: crate::audio_input::InputSourceKind::Interface,
            monitors_default_output: false,
        });
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        let name = app.tracks[idx].name.clone();
        app.apply_bus_action(
            id,
            BusAction::SetPort(Some(PortPick::Audio {
                device: "card".into(),
                ports: vec!["Input 3".into(), "Input 4".into()],
            })),
        );
        let binding = app.tracks[idx].audio_input.as_ref().expect("bound");
        assert_eq!(binding.channels, InputChannels::Stereo(2, 3));
        assert!(matches!(binding.arm, crate::ArmState::Off));
        assert_eq!(app.tracks[idx].name, name);
        app.apply_bus_action(id, BusAction::SetPort(None));
        assert!(app.tracks[idx].audio_input.is_none(), "no port, no binding");
    }

    #[test]
    fn a_midi_output_bus_makes_the_tracks_roped_into_it_log_their_notes() {
        let (mut app, _driver) = fake_app();
        let source = app.add_track(InstrumentKind::Bus);
        let bus = app.add_track(InstrumentKind::Bus);
        let (source_id, bus_id) = (app.tracks[source].id, app.tracks[bus].id);
        assert!(app.connect_route(source_id, RouteTarget::Track(bus_id), 100.0));
        app.stage_routes();
        assert_eq!(app.tracks[source].track.note_listeners(), 0);
        app.apply_bus_action(bus_id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(bus_id, BusAction::SetSignal(Signal::Midi));
        app.apply_bus_action(
            bus_id,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("not-plugged-in"),
                channel: 3,
            })),
        );
        app.stage_routes();
        assert_eq!(app.tracks[source].track.note_listeners(), 1);
        assert!(
            app.status.text().is_some_and(|m| m.contains("not found")),
            "a port that cannot open says so: {:?}",
            app.status.text()
        );
    }

    #[test]
    fn the_lists_say_when_a_saved_port_is_gone() {
        let lists = PortLists {
            audio: vec![PortGroup {
                device: "Card".into(),
                label: "Card".into(),
                ports: vec!["out_1".into(), "out_2".into()],
            }],
            ..Default::default()
        };
        let audio = |device: &str, port: &str| BusHardware {
            kind: HardwareKind::Output,
            signal: Signal::Audio,
            port: Some(PortPick::Audio {
                device: device.into(),
                ports: vec![port.into()],
            }),
        };
        assert!(!lists.lacks(&audio("Card", "out_2")));
        assert!(lists.lacks(&audio("Card", "out_3")));
        assert!(lists.lacks(&audio("Other", "out_1")));
        assert!(!lists.lacks(&BusHardware::new(HardwareKind::Output)));
    }

    /// An Output Bus, an Input Bus and a plain track, as ids.
    fn rope_rig() -> (SlimphonicApp, u64, u64, u64) {
        let (mut app, out) = app_with_bus();
        let input = app.add_track(InstrumentKind::Bus);
        let input = app.tracks[input].id;
        let track = app.add_track(InstrumentKind::Sample);
        let track = app.tracks[track].id;
        app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
        (app, out, input, track)
    }

    fn bus(app: &SlimphonicApp, id: u64) -> &Track {
        app.tracks.iter().find(|t| t.id == id).unwrap()
    }

    #[test]
    fn a_hardware_rope_blocks_a_loop_back() {
        let (mut app, out, input, track) = rope_rig();
        assert!(app.connect_route(input, crate::RouteTarget::Track(track), 100.0));
        assert!(app.connect_route(track, crate::RouteTarget::Track(out), 100.0));
        assert!(app.connect_hardware_rope(out, input).is_err());
        assert_eq!(bus(&app, input).returns_from, None);
        // The other way round: with the rope there, closing the loop is refused.
        let (mut app, out, input, track) = rope_rig();
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        assert!(app.connect_route(input, crate::RouteTarget::Track(track), 100.0));
        assert!(!app.connect_route(track, crate::RouteTarget::Track(out), 100.0));
    }

    #[test]
    fn a_second_hardware_rope_is_refused() {
        let (mut app, out, input, _) = rope_rig();
        let second = app.add_track(InstrumentKind::Bus);
        let second = app.tracks[second].id;
        app.apply_bus_action(second, BusAction::SetKind(Some(HardwareKind::Input)));
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        assert_eq!(app.returns_into(out), vec![input]);
        assert!(app.connect_hardware_rope(out, second).is_err());
        assert_eq!(
            app.status.text(),
            Some("An Output Bus returns to one Input Bus for now")
        );
        assert_eq!(bus(&app, second).returns_from, None);
    }

    #[test]
    fn a_plain_rope_onto_an_input_bus_is_refused() {
        let (mut app, _, input, track) = rope_rig();
        assert!(!app.connect_route(track, crate::RouteTarget::Track(input), 100.0));
        assert_eq!(
            app.status.text(),
            Some("An Input Bus's IN takes only an Output Bus's rope")
        );
        assert!(app.tracks.iter().all(|t| t
            .route_targets
            .iter()
            .all(|e| e.target != crate::RouteTarget::Track(input))));
    }

    #[test]
    fn disconnecting_keeps_the_latency_and_reconnecting_the_same_pair_applies_it() {
        let (mut app, out, input, _) = rope_rig();
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
        app.tracks[idx].latency_base_frames = 480;
        app.tracks[idx].latency_trim = 0.1;
        app.tracks[idx].latency_measured_for = Some(out);
        assert_eq!(app.tracks[idx].applied_latency_frames(), 528);
        app.disconnect_hardware_rope(input);
        assert_eq!(app.tracks[idx].returns_from, None);
        assert_eq!(app.tracks[idx].latency_base_frames, 480);
        assert_eq!(
            app.tracks[idx].track.return_latency(),
            0,
            "no rope, no delay"
        );
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        assert_eq!(app.tracks[idx].applied_latency_frames(), 528);
        assert_eq!(app.tracks[idx].track.return_latency(), 528);
        // Disconnect is one undo step.
        app.disconnect_hardware_rope(input);
        app.undo();
        assert_eq!(bus(&app, input).returns_from, Some(out));
    }

    #[test]
    fn a_different_output_bus_starts_unmeasured() {
        let (mut app, out, input, _) = rope_rig();
        let other = app.add_track(InstrumentKind::Bus);
        let other = app.tracks[other].id;
        app.apply_bus_action(other, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
        app.tracks[idx].latency_base_frames = 480;
        app.tracks[idx].latency_measured_for = Some(out);
        app.disconnect_hardware_rope(input);
        assert_eq!(app.connect_hardware_rope(other, input), Ok(()));
        assert_eq!(app.tracks[idx].latency_base_frames, 0);
        assert_eq!(app.tracks[idx].latency_measured_for, None);
        assert_eq!(app.tracks[idx].applied_latency_frames(), 0);
    }

    #[test]
    fn the_applied_latency_is_capped_at_what_the_delay_lines_hold() {
        let (mut app, _, input, _) = rope_rig();
        let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
        app.tracks[idx].latency_base_frames = u32::MAX;
        app.tracks[idx].latency_trim = 1.0;
        assert_eq!(
            app.tracks[idx].applied_latency_frames() as usize,
            crate::audio::MAX_COMPENSATION_SAMPLES
        );
        app.tracks[idx].latency_base_frames = 100;
        app.tracks[idx].latency_trim = -1.0;
        assert_eq!(app.tracks[idx].applied_latency_frames(), 0);
    }

    #[test]
    fn an_unmuted_take_track_adds_no_latency_and_silences_the_output_bus() {
        let (mut app, out, input, _) = rope_rig();
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
        app.tracks[idx].latency_base_frames = 480;
        app.publish_hardware();
        let take = app.ensure_child_track(input).expect("an Input Bus has one");
        let take = app.tracks.iter().position(|t| t.id == take).unwrap();
        assert!(app.tracks[take].muted, "a new take track starts muted");
        let expected = match app.tracks[take].kind {
            TrackKind::Recording => "Take",
            _ => "MIDI",
        };
        assert_eq!(app.tracks[take].name, expected);
        assert_eq!(app.tracks[idx].track.return_latency(), 480, "live");
        assert!(app.silenced_outputs().is_empty());
        app.tracks[take].muted = false;
        app.sync_take_tracks();
        assert_eq!(app.tracks[idx].track.return_latency(), 0, "plays takes");
        assert_eq!(app.silenced_outputs(), vec![out]);
        app.tracks[take].muted = true;
        app.sync_take_tracks();
        assert_eq!(app.tracks[idx].track.return_latency(), 480);
    }

    #[test]
    fn deleting_the_output_bus_cuts_the_rope_and_keeps_the_latency() {
        let (mut app, out, input, _) = rope_rig();
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
        app.tracks[idx].latency_base_frames = 480;
        app.apply_bus_action(out, BusAction::SetKind(None));
        assert_eq!(bus(&app, input).returns_from, None);
        assert_eq!(bus(&app, input).latency_base_frames, 480);
    }

    /// An Output Bus whose port feeds an Input Bus's device again, delayed by `delay` frames
    /// (`None`: nothing comes back), on the fake backend; the app measures through it.
    struct Loopback {
        app: SlimphonicApp,
        driver: crate::audio_backend::fake::FakeDriver,
        inputs: Arc<crate::audio_backend::fake::FakeInputBackend>,
        out: u64,
        input: u64,
        /// The Output Bus's first extra-output slot (an audio Output Bus).
        slot: Option<u32>,
        delay: Option<usize>,
        /// Everything the Output Bus's port has played so far, by output frame.
        sent: Vec<f32>,
        /// A MIDI Output Bus: the frames its pings left at, each answered by a click.
        midi_starts: Option<Vec<u64>>,
        /// A MIDI Input Bus: the pings already answered with a note-on.
        tapped: Vec<u64>,
        audio_in: bool,
    }

    const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";

    const BLOCK: usize = 256;

    impl Loopback {
        fn new(delay: Option<usize>) -> Self {
            Self::build(delay, Signal::Audio, Signal::Audio)
        }

        /// A rig whose Output Bus has signal `out_signal` and whose Input Bus has `in_signal`.
        /// A MIDI Output Bus's note is answered by a click `delay` frames after it was due; an
        /// audio one is looped back through its port.
        fn build(delay: Option<usize>, out_signal: Signal, in_signal: Signal) -> Self {
            use crate::audio_backend::fake::{FakeBackend, FakeInputBackend};
            let inputs = FakeInputBackend::new(&[("loop", 2)]);
            inputs.set_output_clock("loop", 0);
            let (backend, driver) =
                FakeBackend::with_capture_inputs((48_000, 48_000), inputs.clone());
            driver.set_output_devices(vec![OutputDevice {
                name: "Card".to_string(),
                ports: vec!["Card:playback_3".to_string()],
            }]);
            let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
            let mut app = SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
            app.input_sources.push(crate::audio_input::InputSource {
                id: "loop".to_string(),
                display_name: "Loop".to_string(),
                product_name: None,
                mic_port: None,
                card: None,
                port_description: None,
                channels: 2,
                kind: crate::audio_input::InputSourceKind::Interface,
                monitors_default_output: false,
            });
            let out = app.add_track(InstrumentKind::Bus);
            let out = app.tracks[out].id;
            let input = app.add_track(InstrumentKind::Bus);
            let input = app.tracks[input].id;
            app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
            if out_signal == Signal::Midi {
                app.apply_bus_action(out, BusAction::SetSignal(Signal::Midi));
                let port = DeviceId::new("synth");
                app.apply_bus_action(
                    out,
                    BusAction::SetPort(Some(PortPick::Midi {
                        id: port.clone(),
                        channel: 1,
                    })),
                );
                // No MIDI port exists in a test: the run stands in for an opened one.
                let queue = Arc::new(NoteOutQueue::new());
                app.hardware_buses.midi_runs.insert(
                    out,
                    MidiOutRun {
                        port,
                        sender: NoteSender::idle_for_test(queue.clone()),
                        queue,
                    },
                );
                app.publish_hardware();
            } else {
                app.apply_bus_action(
                    out,
                    BusAction::SetPort(Some(PortPick::Audio {
                        device: "Card".into(),
                        ports: vec!["Card:playback_3".into()],
                    })),
                );
            }
            app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
            if in_signal == Signal::Midi {
                app.midi.plug_for_test(&[PAD_PORT]);
                let pad = app
                    .midi
                    .devices()
                    .inputs()
                    .find(|e| e.index == 2)
                    .unwrap()
                    .id
                    .clone();
                app.apply_bus_action(input, BusAction::SetSignal(Signal::Midi));
                app.apply_bus_action(
                    input,
                    BusAction::SetPort(Some(PortPick::Midi {
                        id: pad,
                        channel: 1,
                    })),
                );
            } else {
                app.apply_bus_action(
                    input,
                    BusAction::SetPort(Some(PortPick::Audio {
                        device: "loop".into(),
                        ports: vec!["Input 1".into()],
                    })),
                );
            }
            if in_signal == Signal::Audio {
                let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
                for _ in 0..2500 {
                    app.poll_pending_input_connects();
                    if app.tracks[idx].track.input_capture().is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                assert!(app.tracks[idx].track.input_capture().is_some(), "bound");
            }
            assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
            let slot = app.hardware_buses.slots.get(&out).map(|s| s[0]);
            let mut rig = Self {
                app,
                driver,
                inputs,
                out,
                input,
                slot,
                delay,
                sent: Vec::new(),
                midi_starts: (out_signal == Signal::Midi).then(Vec::new),
                tapped: Vec::new(),
                audio_in: in_signal == Signal::Audio,
            };
            // Both clocks running before anything is measured.
            for _ in 0..8 {
                rig.block();
            }
            rig
        }

        /// One output block, its port fed back into the input as `delay` frames later.
        fn block(&mut self) {
            assert!(self.driver.pump(BLOCK));
            let first = self
                .app
                .audio
                .as_ref()
                .unwrap()
                .transport_stamps()
                .latest_frame;
            if self.slot.is_some() {
                assert_eq!(first as usize, self.sent.len(), "blocks follow each other");
            }
            if let Some(slot) = self.slot {
                let played = self.driver.extra_output(slot).expect("the port");
                self.sent.extend_from_slice(&played);
            }
            if let (Some(starts), Some(m)) = (
                self.midi_starts.as_mut(),
                self.app.hardware_buses.measurement.as_ref(),
            ) {
                for s in m.ping.started_frames().into_iter().flatten() {
                    if !starts.contains(&s) {
                        starts.push(s);
                    }
                }
            }
            // A MIDI Input Bus hears a note-on `delay` frames after each ping left.
            if let (Some(d), Some(m)) = (self.delay, self.app.hardware_buses.measurement.as_ref()) {
                for (s, ns) in m.ping.started_frames().iter().zip(m.ping.sent_ns()) {
                    if let (Some(s), Some(ns)) = (s, ns) {
                        if !self.tapped.contains(s) {
                            self.tapped.push(*s);
                            if matches!(m.listening, Listening::Midi) {
                                let late = d as u64 * 1_000_000_000 / 48_000;
                                self.app.midi.tap_note_on_for_test(2, ns + late);
                            }
                        }
                    }
                }
            }
            let click = hardware_latency::click(48_000);
            let raw: Vec<f32> = (first as usize..first as usize + BLOCK)
                .flat_map(|k| {
                    let heard = match (&self.midi_starts, self.delay) {
                        (Some(starts), Some(d)) => starts
                            .iter()
                            .find_map(|&s| {
                                click.get((k as u64).checked_sub(s + d as u64)? as usize)
                            })
                            .copied()
                            .unwrap_or(0.0),
                        (None, Some(d)) if k >= d => self.sent[k - d],
                        _ => 0.0,
                    };
                    [heard, 0.0]
                })
                .collect();
            if self.audio_in {
                assert!(self.inputs.pump_on_output_clock("loop", &raw, first));
            }
            self.app.push_mutes_to_engine();
            self.app.sync_hardware_buses();
        }

        /// Presses Measure latency and runs the engine until the result is in.
        fn measure(&mut self) {
            self.app
                .apply_bus_action(self.input, BusAction::MeasureLatency(self.input));
            assert!(
                self.app.hardware_buses.measurement.is_some(),
                "{:?}",
                self.app.status.text()
            );
            // The measurement takes seconds; its result must not be held by a refusal.
            self.app.status.tick(10.0);
            for _ in 0..4000 {
                self.block();
                if self.app.hardware_buses.measurement.is_none() {
                    return;
                }
                // The worker reads the take in real time.
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("the measurement never finished");
        }

        fn input_bus(&self) -> &Track {
            bus(&self.app, self.input)
        }
    }

    #[test]
    fn a_loopback_on_the_fake_backend_measures_its_delay_exactly() {
        let delay = 517;
        let mut rig = Loopback::new(Some(delay));
        let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
        assert_eq!(row.hint.as_deref(), Some("Set the unit to dry or bypass"));
        assert_eq!(row.measuring, None);
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
        assert_eq!(row.measuring, Some(5), "the countdown starts at five");
        rig.measure();
        assert_eq!(rig.input_bus().latency_base_frames, delay as u32);
        assert_eq!(rig.input_bus().latency_trim, 0.0);
        assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
        assert_eq!(
            rig.app.status.text(),
            Some("Latency 10.8 ms"),
            "an output-clock input is exact, not approximate"
        );
        let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
        assert!(row.measured && row.hint.is_none());
        assert!(
            !rig.app.undo.undo_stack.is_empty(),
            "the result is an undo step"
        );
    }

    #[test]
    fn a_midi_output_bus_returns_to_an_audio_input_bus() {
        let rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
        assert_eq!(rig.input_bus().returns_from, Some(rig.out));
        let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
        assert_eq!(row.other_bus_id, rig.input);
        assert_eq!(
            row.hint.as_deref(),
            Some("Sends C4 on channel 1: use a patch that sounds it, with a fast attack")
        );
        let row = &rig.app.bus_view(rig.input).unwrap().latency_rows[0];
        assert_eq!(row.other_bus_id, rig.out);
        // The other mixed pair connects too, and carries no hint.
        let rig = Loopback::build(Some(700), Signal::Audio, Signal::Midi);
        assert_eq!(rig.input_bus().returns_from, Some(rig.out));
        assert_eq!(
            rig.app.bus_view(rig.out).unwrap().latency_rows[0].hint,
            None
        );
    }

    #[test]
    fn a_midi_ping_with_an_audio_reply_measures_the_delay() {
        let delay = 700;
        let mut rig = Loopback::build(Some(delay), Signal::Midi, Signal::Audio);
        rig.measure();
        assert_eq!(
            rig.app.status.text().map(|m| m.starts_with("Latency")),
            Some(true),
            "{:?}",
            rig.app.status.text()
        );
        // The onset is found within one detector hop of the click's first sample.
        let base = rig.input_bus().latency_base_frames as i64;
        assert!((base - delay as i64).abs() < 128, "{base}");
        assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
    }

    #[test]
    fn an_audio_ping_with_a_midi_reply_counts_the_first_note_on() {
        let delay = 480;
        let mut rig = Loopback::build(Some(delay), Signal::Audio, Signal::Midi);
        rig.measure();
        assert_eq!(rig.input_bus().latency_base_frames, delay as u32);
        assert_eq!(rig.app.status.text(), Some("Latency 10.0 ms"));
        assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
    }

    #[test]
    fn measuring_while_the_take_track_plays_is_refused() {
        let mut rig = Loopback::new(Some(100));
        let take = rig.app.ensure_child_track(rig.input).unwrap();
        let take = rig.app.tracks.iter().position(|t| t.id == take).unwrap();
        rig.app.tracks[take].muted = false;
        rig.app.sync_take_tracks();
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        assert!(rig.app.hardware_buses.measurement.is_none());
        assert_eq!(
            rig.app.status.text(),
            Some("Mute the take track first: a playing take track silences the Output Bus")
        );
    }

    #[test]
    fn nothing_back_names_the_port() {
        let mut rig = Loopback::new(None);
        rig.app
            .tracks
            .iter_mut()
            .find(|t| t.id == rig.input)
            .unwrap()
            .latency_base_frames = 99;
        rig.measure();
        let said = rig.app.status.text().unwrap().to_string();
        assert_eq!(
            said,
            "No signal back on loop: Input 1: 5 of 5 pings unanswered; check the cable"
        );
        assert_eq!(rig.input_bus().latency_base_frames, 99, "the base is kept");
        assert_eq!(rig.input_bus().latency_measured_for, None);
    }

    #[test]
    fn the_input_bus_is_silent_and_the_output_bus_sends_only_pings_while_measuring() {
        let mut rig = Loopback::new(Some(100));
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        rig.block();
        let input = rig.input_bus().track.clone();
        assert!(input.is_muted(), "the Input Bus is muted for the run");
        let mut guard = 0;
        while rig.app.hardware_buses.measurement.is_some() && guard < 4000 {
            rig.block();
            std::thread::sleep(std::time::Duration::from_millis(1));
            guard += 1;
        }
        rig.block();
        assert!(!input.is_muted(), "and heard again afterwards");
    }

    #[test]
    fn measuring_is_refused_while_the_transport_plays() {
        let mut rig = Loopback::new(Some(100));
        rig.app.playing = true;
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        assert!(rig.app.hardware_buses.measurement.is_none());
        assert_eq!(
            rig.app.status.text(),
            Some("Stop the transport to measure latency")
        );
    }

    #[test]
    fn a_silent_input_ends_the_measurement_in_time() {
        let mut rig = Loopback::new(Some(100));
        // The input stops delivering audio altogether (an unplugged device).
        rig.audio_in = false;
        rig.measure();
        assert_eq!(
            rig.app.status.text(),
            Some("No signal back on loop: Input 1: the input delivered no audio")
        );
        assert_eq!(rig.input_bus().latency_measured_for, None);
        assert_eq!(
            rig.app.measured_input_bus(),
            None,
            "the Input Bus is audible again"
        );
    }

    #[test]
    fn deleting_a_bus_ends_its_measurement() {
        for delete_output in [true, false] {
            let mut rig = Loopback::new(Some(100));
            rig.app
                .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
            assert!(rig.app.hardware_buses.measurement.is_some());
            let gone = if delete_output { rig.out } else { rig.input };
            let idx = rig.app.tracks.iter().position(|t| t.id == gone).unwrap();
            rig.app.remove_track(idx);
            assert!(
                rig.app.hardware_buses.measurement.is_none(),
                "deleted output: {delete_output}"
            );
            assert_eq!(rig.app.measured_input_bus(), None);
        }
    }

    #[test]
    fn a_kind_change_or_a_load_ends_the_measurement() {
        let mut rig = Loopback::new(Some(100));
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        rig.app
            .apply_bus_action(rig.input, BusAction::SetKind(Some(HardwareKind::Output)));
        assert!(rig.app.hardware_buses.measurement.is_none(), "kind change");
        let mut rig = Loopback::new(Some(100));
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        rig.app.reset_to_blank_project();
        assert!(
            rig.app.hardware_buses.measurement.is_none(),
            "a project load"
        );
    }

    #[test]
    fn a_measured_result_and_its_pair_are_one_undo_step() {
        let mut rig = Loopback::new(Some(300));
        // The base typed by hand already equals what the measurement finds: only the pair it
        // was measured for changes, and that is a step of its own.
        rig.app
            .apply_bus_action(rig.input, BusAction::SetLatencyBase(rig.input, 300));
        rig.app.undo.undo_stack.clear();
        rig.measure();
        assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
        assert_eq!(rig.app.undo.undo_stack.len(), 1, "one undo step");
        rig.app.undo();
        assert_eq!(rig.input_bus().latency_measured_for, None);
        assert_eq!(rig.input_bus().latency_base_frames, 300);
        rig.app.redo();
        assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
    }

    #[test]
    fn a_port_that_appears_later_is_linked() {
        let (mut app, driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        // The interface is off when the Bus gets its port.
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(id, BusAction::SetPort(Some(two_ports())));
        assert!(driver.extra_outputs().iter().all(|o| o.links.is_empty()));
        // It comes on; a couple of seconds later the next frame finds it.
        driver.set_output_devices(vec![OutputDevice {
            name: "Card".to_string(),
            ports: vec!["Card:playback_3".to_string(), "Card:playback_4".to_string()],
        }]);
        app.ui_time += 0.5;
        app.sync_hardware_buses();
        assert!(
            driver.extra_outputs().iter().all(|o| o.links.is_empty()),
            "not looked for before the interval is up"
        );
        app.ui_time += 3.0;
        app.sync_hardware_buses();
        let asked = driver.extra_outputs();
        assert_eq!(asked[0].links, vec!["Card:playback_3"]);
        assert_eq!(asked[1].links, vec!["Card:playback_4"]);
        // And it goes again: unplugged, the links are taken away.
        driver.set_output_devices(Vec::new());
        app.ui_time += 3.0;
        app.sync_hardware_buses();
        assert!(driver.extra_outputs().iter().all(|o| o.links.is_empty()));
    }

    #[test]
    fn the_bus_window_does_not_ask_the_stream_for_its_ports_every_frame() {
        let (mut app, driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        let _ = app.bus_view(id);
        driver.set_output_devices(vec![OutputDevice {
            name: "Card".to_string(),
            ports: vec!["Card:playback_3".to_string()],
        }]);
        assert!(app.bus_view(id).unwrap().lists.audio.is_empty(), "cached");
        app.ui_time += 3.0;
        assert_eq!(
            app.bus_view(id).unwrap().lists.audio.len(),
            1,
            "listed again"
        );
    }

    #[test]
    fn a_plain_rope_into_a_bus_that_becomes_an_input_bus_is_cut_in_the_same_undo_step() {
        let (mut app, bus) = app_with_bus();
        let source = app.add_track(InstrumentKind::Sample);
        let source = app.tracks[source].id;
        assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
        let depth = app.undo.undo_stack.len();
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        assert!(
            !app.tracks.iter().any(|t| t
                .route_targets
                .iter()
                .any(|e| e.target == RouteTarget::Track(bus))),
            "the IN takes only the hardware rope"
        );
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.starts_with("Cut the cables from "), "{said}");
        app.undo();
        assert_eq!(hardware_of(&app, bus), None);
        assert!(
            app.tracks.iter().any(|t| t
                .route_targets
                .iter()
                .any(|e| e.target == RouteTarget::Track(bus))),
            "undo brings the rope back with the kind"
        );
    }

    #[test]
    fn midi_clock_does_not_answer_a_ping() {
        let midi = crate::midi::MidiManager::new(eframe::egui::Context::default());
        midi.listen_for_note_ons(2);
        // Clock, start, continue and active sensing are system messages, not notes.
        for message in [[0xF8u8], [0xFA], [0xFB], [0xFE]] {
            midi.receive_from_for_test(2, &message);
        }
        midi.receive_from_for_test(3, &[0x90, 60, 100]);
        midi.receive_from_for_test(2, &[0x90, 60, 0]);
        midi.receive_from_for_test(2, &[0x80, 60, 64]);
        assert!(midi.stop_listening_for_note_ons().is_empty());

        midi.listen_for_note_ons(2);
        midi.receive_from_for_test(2, &[0x90, 60, 100]);
        let ons = midi.stop_listening_for_note_ons();
        assert_eq!(ons.len(), 1, "only a note-on from the listened device");
        midi.receive_from_for_test(2, &[0x90, 60, 100]);
        assert!(
            midi.stop_listening_for_note_ons().is_empty(),
            "not listening"
        );
    }

    #[test]
    fn a_bus_that_becomes_an_output_loses_its_master_edge_and_gets_it_back() {
        let (mut app, id) = app_with_bus();
        let has_master = |app: &SlimphonicApp| {
            bus(app, id)
                .route_targets
                .iter()
                .any(|e| e.target == RouteTarget::Master)
        };
        assert!(has_master(&app));
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert!(!has_master(&app), "an Output Bus sends to its port only");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        assert!(has_master(&app), "an Input Bus feeds Master");
        app.apply_bus_action(id, BusAction::SetKind(None));
        assert_eq!(
            bus(&app, id)
                .route_targets
                .iter()
                .filter(|e| e.target == RouteTarget::Master)
                .count(),
            1
        );
    }

    /// A send track carries notes only: no input knobs, and its chain refuses effects
    /// with the reason, in the pane and on a drop.
    #[test]
    fn a_midi_child_has_no_input_knobs_and_takes_no_effects() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let send = &app.tracks[idx];
        assert_eq!(send.kind, TrackKind::Midi);
        assert!(!send.shows_input_knobs());
        assert_eq!(send.no_effects_reason(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
        let id = send.id;
        assert!(app.refuse_effect_edit(crate::EffectChainId::Track(id)));
        assert_eq!(app.status.text(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
    }

    #[test]
    fn a_midi_track_has_no_input_knobs_takes_no_effects_and_cannot_freeze() {
        let kind = TrackKind::Midi;
        assert!(!kind.makes_audio());
        assert!(!crate::app_freeze::can_freeze(kind));
        let (app, bus) = midi_output_app();
        let send = send_track_of(&app, bus);
        assert_eq!(send.kind, kind);
        assert!(!send.shows_input_knobs());
        assert_eq!(send.no_effects_reason(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
    }

    #[test]
    fn both_midi_hardware_buses_make_a_midi_track_child() {
        let (app, bus) = midi_output_app();
        let send = send_track_of(&app, bus);
        assert_eq!((send.kind, send.name.as_str()), (TrackKind::Midi, "MIDI"));
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        app.midi.plug_for_test(&["Pad:Pad MIDI 1 20:0"]);
        let input = app.add_track(InstrumentKind::Bus);
        let input = app.tracks[input].id;
        app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
        app.apply_bus_action(input, BusAction::SetSignal(Signal::Midi));
        app.apply_bus_action(
            input,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("Pad:Pad MIDI 1"),
                channel: 1,
            })),
        );
        let take = &app.tracks[app.take_track_idx(input).expect("a take track")];
        assert_eq!((take.kind, take.name.as_str()), (TrackKind::Midi, "MIDI"));
    }

    #[test]
    fn the_add_menu_offers_no_midi_track() {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        // Exhaustive on purpose: a new "+ Add" entry has to be looked at here.
        for kind in [
            InstrumentKind::Bus,
            InstrumentKind::Sample,
            InstrumentKind::Recording,
        ] {
            match kind {
                InstrumentKind::Sampler
                | InstrumentKind::TriadicSynth
                | InstrumentKind::Bus
                | InstrumentKind::Sample
                | InstrumentKind::Recording => {}
            }
            let idx = app.add_track(kind);
            assert_ne!(app.tracks[idx].kind, TrackKind::Midi);
        }
    }

    #[test]
    fn a_new_kind_or_signal_names_the_bus_over_the_users_name_and_a_port_keeps_it() {
        let (mut app, id) = app_with_bus();
        let name = |app: &SlimphonicApp| bus(app, id).name.clone();
        let rename = |app: &mut SlimphonicApp, to: &str| {
            let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
            app.tracks[idx].name = to.to_string();
        };
        rename(&mut app, "Mine");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(name(&app), "Audio OUT");
        rename(&mut app, "Mine");
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
        assert_eq!(name(&app), "MIDI OUT");
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
        assert_eq!(name(&app), "MIDI IN");
        app.apply_bus_action(id, BusAction::SetSignal(Signal::Audio));
        assert_eq!(name(&app), "Audio IN");
        rename(&mut app, "Mine");
        let port = PortPick::Audio {
            device: "Dev".into(),
            ports: vec!["in_1".into()],
        };
        app.apply_bus_action(id, BusAction::SetPort(Some(port)));
        assert_eq!(name(&app), "Mine", "a port pick keeps the user's name");
        app.apply_bus_action(id, BusAction::SetKind(None));
        assert_eq!(name(&app), "Bus");
        app.undo();
        assert_eq!(
            name(&app),
            "Mine",
            "the rename is part of the pick's undo step"
        );
    }

    #[test]
    fn a_second_bus_of_the_same_kind_gets_its_own_name() {
        let (mut app, first) = app_with_bus();
        let idx = app.add_track(InstrumentKind::Bus);
        let second = app.tracks[idx].id;
        for id in [first, second] {
            app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        }
        assert_eq!(bus(&app, first).name, "Audio OUT");
        assert_ne!(bus(&app, second).name, "Audio OUT");
        assert!(bus(&app, second).name.starts_with("Audio OUT"));
    }

    #[test]
    fn clicking_an_open_bus_again_asks_its_window_back_to_the_front() {
        let (mut app, id) = app_with_bus();
        let editor = crate::editor_window::EditorWindow::Bus(id);
        app.open_editor(editor);
        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
        app.editor_focus = None;
        app.open_editor(editor);
        assert!(app.tracks[idx].view.show_bus_window);
        assert_eq!(
            app.editor_focus.map(|f| f.window),
            Some(editor),
            "a second click asks for focus again"
        );
    }

    #[test]
    fn an_undone_rename_republishes_the_hardware_buses() {
        let (mut app, _driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.sync_hardware_buses();
        let before = app.hardware_buses.published.clone();
        app.tracks[idx].name = "Renamed".to_string();
        assert_ne!(
            app.hardware_picture(),
            before,
            "a name is part of the picture"
        );
    }

    #[test]
    fn stop_releases_the_notes_a_midi_output_bus_holds() {
        let mut rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
        let queue = Arc::new(NoteOutQueue::new());
        let (sender, sent) = NoteSender::recording_for_test(queue.clone());
        let run = rig.app.hardware_buses.midi_runs.get_mut(&rig.out).unwrap();
        run.sender = sender;
        run.queue = queue.clone();
        queue.push(
            0,
            crate::midi::note_sender::NoteMessage::NoteOn {
                channel: 0,
                key: 60,
                velocity: 100,
            },
        );
        let wait_for = |count: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while sent.lock().unwrap().len() < count && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            sent.lock().unwrap().clone()
        };
        assert_eq!(wait_for(1), vec![vec![0x90, 60, 100]], "the note sounds");
        rig.app.stop_all();
        assert_eq!(
            wait_for(2),
            vec![vec![0x90, 60, 100], vec![0x80, 60, 0]],
            "Stop ends the note on the hardware"
        );
    }

    /// A fresh app with one MIDI Output Bus on port "synth" (channel 1), as ids.
    fn midi_output_app() -> (SlimphonicApp, u64) {
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        let bus = app.tracks[bus].id;
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
        app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("synth"),
                channel: 1,
            })),
        );
        // The setup's "port not found" error is old news: later notices replace it.
        app.status.tick(10.0);
        (app, bus)
    }

    fn send_track_of(app: &SlimphonicApp, bus: u64) -> &Track {
        let idx = app.child_track_idx(bus).expect("the Bus has a send track");
        &app.tracks[idx]
    }

    #[test]
    fn a_midi_output_bus_with_a_port_gets_a_send_track() {
        let (app, bus) = midi_output_app();
        let send = send_track_of(&app, bus);
        assert!(send.is_send_track() && !send.is_take_track());
        assert_eq!(send.kind, TrackKind::Midi);
        assert_eq!((send.linked_to, send.parent_id), (Some(bus), Some(bus)));
        assert!(!send.muted);
        assert_eq!(send.name, "MIDI");
        assert_eq!(
            send.route_targets
                .iter()
                .map(|e| e.target)
                .collect::<Vec<_>>(),
            [crate::RouteTarget::Track(bus)],
            "its notes reach the Bus by a route, not Master"
        );
        assert!(send.midi_claims.is_empty(), "a send track claims no device");
        assert_eq!(
            send.bus_child,
            Some(BusChild::Send {
                port: DeviceId::new("synth").short_label().to_string()
            })
        );
    }

    #[test]
    fn a_send_track_accepts_a_midi_clip_without_an_instrument() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        assert!(matches!(app.tracks[idx].slot, crate::InstrumentSlot::Empty));
        assert!(app.tracks[idx].kind.takes_midi_clips_without_instrument());
        let plain = app.add_track(InstrumentKind::Bus);
        assert!(!app.tracks[plain].kind.takes_midi_clips_without_instrument());
        let clip = app.add_midi_clip_at(idx, 0.0);
        assert!(app.tracks[idx]
            .midi_instances
            .iter()
            .any(|inst| inst.midi_id == clip));
    }

    #[test]
    fn a_send_tracks_notes_reach_the_bus_queue() {
        let mut rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
        // The run's sender is a recording one, so the test reads what the port is sent.
        let queue = Arc::new(NoteOutQueue::new());
        let (sender, sent) = NoteSender::recording_for_test(queue.clone());
        let run = rig.app.hardware_buses.midi_runs.get_mut(&rig.out).unwrap();
        run.sender = sender;
        run.queue = queue;
        rig.app.publish_hardware();
        let idx = rig.app.child_track_idx(rig.out).expect("a send track");
        let clip = rig.app.add_midi_clip_at(idx, 0.0);
        let clip = rig
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        clip.discard_if_closed_empty = false;
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 62,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 99,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        // The per-frame pass: routes, the Bus's note listeners, the clip's notes.
        rig.app.sync_routes_to_engine();
        rig.app.publish_midi_notes(4.0);
        rig.app.toggle_playback();
        for _ in 0..16 {
            rig.block();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while sent.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            sent.lock().unwrap().first(),
            Some(&vec![0x90, 62, 99]),
            "the clip's note-on reached the port"
        );
    }

    #[test]
    fn removing_the_port_keeps_the_send_track_and_a_new_port_reuses_it() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let id = app.tracks[idx].id;
        let clip = app.add_midi_clip_at(idx, 0.0);
        app.apply_bus_action(bus, BusAction::SetPort(None));
        let track = send_track_of(&app, bus);
        assert_eq!(track.id, id, "still linked");
        assert_eq!(
            track.bus_child,
            Some(BusChild::Send {
                port: String::new()
            }),
            "the pill reads no port"
        );
        app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("synth"),
                channel: 2,
            })),
        );
        let sends = app.tracks.iter().filter(|t| t.is_send_track()).count();
        assert_eq!(sends, 1);
        let track = send_track_of(&app, bus);
        assert_eq!(track.id, id);
        assert!(track.midi_instances.iter().any(|i| i.midi_id == clip));
    }

    #[test]
    fn undo_restores_a_send_tracks_role_in_the_same_frame() {
        let (mut app, bus) = midi_output_app();
        app.apply_bus_action(bus, BusAction::SetKind(None));
        assert!(app.tracks.iter().all(|t| !t.is_send_track()));
        app.undo();
        assert!(app.tracks.iter().any(|t| t.is_send_track()));
    }

    /// A clip kept in the library so deleting the send track cannot take it along.
    fn keep_clip(app: &mut SlimphonicApp, track: usize) -> u64 {
        let clip = app.add_midi_clip_at(track, 0.0);
        app.midi_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap()
            .discard_if_closed_empty = false;
        clip
    }

    #[test]
    fn a_signal_change_deletes_the_send_track_and_keeps_its_clips_in_the_browser() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let send = app.tracks[idx].id;
        let clip = keep_clip(&mut app, idx);
        app.apply_bus_action(bus, BusAction::SetSignal(Signal::Audio));
        assert!(
            app.tracks.iter().all(|t| t.id != send),
            "the send track is gone"
        );
        assert!(app.tracks.iter().all(|t| !t.is_send_track()));
        assert!(
            app.midi_library.iter().any(|c| c.id == clip),
            "the clip stays"
        );
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.starts_with("Deleted "), "{said}");
        assert!(
            said.contains("1 clip, 0 takes stay in the Browser"),
            "{said}"
        );
    }

    #[test]
    fn undo_brings_bus_and_child_back() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let (send, clip) = (app.tracks[idx].id, keep_clip(&mut app, idx));
        let before = hardware_of(&app, bus);
        let depth = app.undo.undo_stack.len();
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert_eq!(hardware_of(&app, bus), before);
        let back = send_track_of(&app, bus);
        assert_eq!(back.id, send);
        assert!(back.is_send_track());
        assert!(back.midi_instances.iter().any(|i| i.midi_id == clip));
        assert!(back
            .route_targets
            .iter()
            .any(|e| e.target == RouteTarget::Track(bus)));
    }

    #[test]
    fn output_to_input_midi_makes_a_fresh_take_track() {
        let (mut app, bus) = midi_output_app();
        let send = send_track_of(&app, bus).id;
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        assert!(app.child_track_idx(bus).is_none(), "no port yet, no child");
        app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("synth"),
                channel: 1,
            })),
        );
        let take = &app.tracks[app.child_track_idx(bus).expect("a take track")];
        assert!(take.is_take_track() && !take.is_send_track());
        assert_ne!(take.id, send, "a fresh track, not the old send track");
        assert!(app.tracks.iter().all(|t| t.id != send));
        assert!(take
            .route_targets
            .iter()
            .all(|e| e.target != RouteTarget::Track(bus)));
    }

    #[test]
    fn a_port_change_keeps_the_users_mute() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let id = app.tracks[idx].id;
        app.tracks[idx].muted = true;
        app.apply_bus_action(
            bus,
            BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("other"),
                channel: 3,
            })),
        );
        let send = send_track_of(&app, bus);
        assert_eq!(send.id, id, "same role: kept");
        assert!(send.muted, "the user's Mute is never touched");
        assert!(send
            .route_targets
            .iter()
            .any(|e| e.target == RouteTarget::Track(bus)));
    }

    #[test]
    fn a_pending_removal_leaves_the_bus_consistent_while_it_waits() {
        let (mut app, bus) = midi_output_app();
        let idx = app.child_track_idx(bus).unwrap();
        let send = app.tracks[idx].id;
        app.tracks[idx].view.show_editor = true;
        app.apply_bus_action(bus, BusAction::SetKind(None));
        let waiting = app.tracks.iter().find(|t| t.id == send).expect("waits");
        assert_eq!((waiting.linked_to, waiting.parent_id), (None, None));
        assert!(waiting.bus_child.is_none());
        assert!(waiting.route_targets.is_empty(), "no route into the Bus");
        assert!(app.child_track_idx(bus).is_none(), "the Bus has no child");
        assert_eq!(app.pending_track_removal, [send]);
        let waiting = app.tracks.iter().position(|t| t.id == send).unwrap();
        app.pending_track_removal.clear();
        app.finish_remove_track(waiting);
        assert!(app.tracks.iter().all(|t| t.id != send), "lands next frame");
    }

    #[test]
    fn one_status_line_names_everything_that_changed() {
        let (mut app, bus) = midi_output_app();
        let source = app.add_track(InstrumentKind::Sample);
        let source = app.tracks[source].id;
        let name = app
            .tracks
            .iter()
            .find(|t| t.id == source)
            .unwrap()
            .name
            .clone();
        assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
        app.apply_bus_action(bus, BusAction::SetSignal(Signal::Audio));
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.starts_with("Deleted "), "{said}");
        assert!(
            said.contains(&format!(
                "; Audio OUT now sends the audio of {name} to its port"
            )),
            "{said}"
        );
        let (mut app, bus) = midi_output_app();
        let source = app.add_track(InstrumentKind::Sample);
        let source = app.tracks[source].id;
        let name = app
            .tracks
            .iter()
            .find(|t| t.id == source)
            .unwrap()
            .name
            .clone();
        assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(said.starts_with("Deleted "), "{said}");
        assert!(
            said.ends_with(&format!("; cut the cables from {name}")),
            "{said}"
        );
        assert!(!said.contains("Removing"), "{said}");
    }

    /// A Recording track with the tracks `from` cabled straight into it (no cable rules).
    fn recording_fed_by(app: &mut SlimphonicApp, from: &[usize]) -> usize {
        let rec = app.add_track(InstrumentKind::Recording);
        let rec_id = app.tracks[rec].id;
        for &idx in from {
            app.tracks[idx].route_targets.push(crate::RouteEdge {
                target: RouteTarget::Track(rec_id),
                gain: 100.0,
            });
        }
        rec
    }

    fn offered_ids(app: &SlimphonicApp, rec: usize) -> Vec<u64> {
        app.track_input_offers(rec)
            .roped
            .iter()
            .map(|(id, _)| *id)
            .collect()
    }

    #[test]
    fn a_send_track_is_not_offered_as_an_audio_input() {
        let (mut app, bus) = midi_output_app();
        let send = app.child_track_idx(bus).unwrap();
        let out = app.add_track(InstrumentKind::Bus);
        let out_id = app.tracks[out].id;
        app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
        let plain = app.add_track(InstrumentKind::Sample);
        let rec = recording_fed_by(&mut app, &[send, out, plain]);
        assert!(!app.tracks[send].carries_audio_for_routing());
        assert!(!app.tracks[out].carries_audio_for_routing());
        assert!(app.tracks[plain].carries_audio_for_routing());
        assert_eq!(offered_ids(&app, rec), vec![app.tracks[plain].id]);
    }

    #[test]
    fn an_input_bus_and_a_recording_track_carry_audio_for_routing() {
        let (mut app, bus) = app_with_bus();
        app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
        let idx = app.tracks.iter().position(|t| t.id == bus).unwrap();
        assert!(app.tracks[idx].carries_audio_for_routing());
        let rec = app.add_track(InstrumentKind::Recording);
        assert!(app.tracks[rec].carries_audio_for_routing());
    }

    #[test]
    fn a_source_the_track_already_records_stays_offered_even_from_an_output_bus() {
        let (mut app, _) = app_with_bus();
        let out = app.add_track(InstrumentKind::Bus);
        let out_id = app.tracks[out].id;
        app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
        let rec = recording_fed_by(&mut app, &[out]);
        assert!(offered_ids(&app, rec).is_empty());
        app.tracks[rec].audio_input = Some(AudioInputBinding {
            origin: InputOrigin::Track {
                source_track_id: out_id,
            },
            channels: InputChannels::Stereo(0, 1),
            display_name: String::new(),
            arm: ArmState::Off,
        });
        assert_eq!(offered_ids(&app, rec), vec![out_id]);
    }

    /// A loopback pair that was measured (set by hand: the measurement itself is tested above).
    fn measured_pair() -> Loopback {
        let mut rig = Loopback::new(None);
        let idx = rig
            .app
            .tracks
            .iter()
            .position(|t| t.id == rig.input)
            .unwrap();
        let out = rig.out;
        let input = &mut rig.app.tracks[idx];
        input.latency_base_frames = 480;
        input.latency_trim = 0.1;
        input.latency_measured_for = Some(out);
        rig
    }

    fn assert_measured(rig: &Loopback, measured: bool) {
        let input = rig.input_bus();
        assert_eq!(input.latency_measured_for.is_some(), measured);
        assert_eq!(input.latency_base_frames, if measured { 480 } else { 0 });
        assert_eq!(input.latency_trim, if measured { 0.1 } else { 0.0 });
        if let Some(row) = rig.app.bus_view(rig.out).unwrap().latency_rows.first() {
            assert_eq!(row.measured, measured);
        }
    }

    #[test]
    fn a_port_change_forgets_the_pairs_measurement() {
        for output_end in [true, false] {
            let mut rig = measured_pair();
            assert_measured(&rig, true);
            let (bus, port) = if output_end {
                (
                    rig.out,
                    PortPick::Audio {
                        device: "Card".into(),
                        ports: vec!["Card:playback_4".into()],
                    },
                )
            } else {
                (
                    rig.input,
                    PortPick::Audio {
                        device: "loop".into(),
                        ports: vec!["Input 2".into()],
                    },
                )
            };
            rig.app
                .apply_bus_action(bus, BusAction::SetPort(Some(port)));
            assert_measured(&rig, false);
        }
    }

    #[test]
    fn a_signal_change_forgets_it() {
        for output_end in [true, false] {
            let mut rig = measured_pair();
            let bus = if output_end { rig.out } else { rig.input };
            rig.app
                .apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
            assert_measured(&rig, false);
        }
    }

    #[test]
    fn a_rename_keeps_it() {
        let mut rig = measured_pair();
        let out_idx = rig.app.tracks.iter().position(|t| t.id == rig.out).unwrap();
        rig.app.rename_tracks(&[out_idx], "Renamed");
        rig.app.set_track_color(out_idx, Some(egui::Color32::RED));
        assert_measured(&rig, true);
    }

    #[test]
    fn undo_brings_the_measurement_back() {
        let mut rig = measured_pair();
        rig.app.apply_bus_action(
            rig.out,
            BusAction::SetPort(Some(PortPick::Audio {
                device: "Card".into(),
                ports: vec!["Card:playback_4".into()],
            })),
        );
        assert_measured(&rig, false);
        rig.app.undo();
        assert_measured(&rig, true);
    }

    #[test]
    fn roping_the_same_pair_again_after_a_change_reads_not_measured() {
        let mut rig = measured_pair();
        rig.app.apply_bus_action(
            rig.out,
            BusAction::SetPort(Some(PortPick::Audio {
                device: "Card".into(),
                ports: vec!["Card:playback_4".into()],
            })),
        );
        rig.app.disconnect_hardware_rope(rig.input);
        assert_eq!(rig.app.connect_hardware_rope(rig.out, rig.input), Ok(()));
        assert_measured(&rig, false);
        let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
        assert!(!row.measured);
    }
}
