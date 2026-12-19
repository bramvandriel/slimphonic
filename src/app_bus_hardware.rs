//! A Bus that stands for hardware: its kind (Output or Input), signal (Audio or MIDI)
//! and port, chosen in the Bus window (`ui/bus_window.rs`). This file is the session
//! side: the types, the port lists the window offers, applying a pick as one undo step.
//! It also publishes the Buses to the engine (`sync_hardware_buses`): an Audio Output Bus gets
//! extra-output slots, a MIDI Output Bus a note sender, an Input Bus an input binding.

use crate::app_state::new_id;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::app_state::{Listening, Measurement, MidiOutRun};
use crate::audio::{HardwareOut, MidiOutTarget};
use crate::audio_backend::{ExtraOutput, ExtraOutputsError, OutputDevice};
use crate::audio_input::{InputChannels, InputPick};
use crate::collab::resolve::Reference;
use crate::hardware_latency::{self, Outcome, PingPlan};
use crate::midi::note_sender::{NoteOutQueue, NoteSender};
use crate::midi::DeviceId;
use crate::one_shot::{JobPoll, OneShot};
use crate::project::pieces::PieceName;
use crate::routing_graph::would_create_cycle;
use crate::ui::bus_window::{BusAction, BusView, InputAudioView, LatencyDirection, LatencyRow};
use crate::{
    ArmState, AudioInputBinding, InputOrigin, RouteTarget, SlimphonicApp, Track, TrackKind,
};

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

    /// The cable a Reference track has: to Master at gain 0 (a sidechain-only cable, so it
    /// takes part in latency compensation and in a Master slot's sidechain pick but adds
    /// nothing to the mix). Computed, never stored in `route_targets`, so no route edit can
    /// touch it; the Mixer draws it without eraser or gain.
    pub(crate) fn reference_edge(&self) -> Option<crate::RouteEdge> {
        self.kind.is_outside_mix().then_some(crate::RouteEdge {
            target: crate::RouteTarget::Master,
            gain: 0.0,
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
        let ropes = self.hardware_rope_edges();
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
                .filter(|t| ropes.contains(&(track.id, t.id)))
                .filter_map(|input| row(input, input.id, LatencyDirection::ToInput))
                .collect(),
            Some(HardwareKind::Input) => ropes
                .iter()
                .find(|&&(_, to)| to == track.id)
                .and_then(|&(from, _)| row(track, from, LatencyDirection::FromOutput))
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
        let new_role = role_of(after.as_ref()) != role_of(before.as_ref());
        // Kind and Signal are part of the Bus's Sound and the new name its Lane's; an Input Bus
        // also cuts the plain routes into it, which live in the feeders' Sounds. Port, latency,
        // arm and gain are per machine.
        if new_role {
            let feeders = (self.tracks.iter())
                .filter(|t| becomes_input && t.linked_to != Some(id))
                .filter(|t| (t.route_targets.iter()).any(|e| e.target == RouteTarget::Track(id)))
                .map(|t| PieceName::Sound(t.id));
            let pieces: Vec<_> = [PieceName::Sound(id), PieceName::Lane(id)]
                .into_iter()
                .chain(feeders)
                .collect();
            // A new role deletes the Bus's take or send track with its subtree (`settle_child`).
            let doomed = (self.tracks.iter())
                .find(|t| t.linked_to == Some(id) && t.kind.is_hardware_child_kind())
                .map(|child| crate::track_hierarchy::subtree(&self.tracks, child.id))
                .unwrap_or_default();
            if pieces.into_iter().any(|piece| self.refuse_if_held(piece))
                || self.refuse_removal(&doomed)
            {
                return;
            }
        }
        let renamed = new_role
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
        let output_id = (self.hardware_rope_edges().iter())
            .find(|&&(_, to)| to == input_id)
            .map(|&(from, _)| from)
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
                    let Ok(job) = OneShot::spawn("latency-measure", move || worker.run()) else {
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
        // A new port or signal makes the round trip another one. A kind change takes the rope
        // out of effect (the resolver) and keeps the numbers for the same pair roped again (D15).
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
        let id = new_id();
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

    /// Every hardware rope in effect as `(Output Bus, Input Bus)`: part of `connection_edges`,
    /// so a loop back into the Output Bus is refused (D14). The resolver decides
    /// (`Reference::HardwareRope`): a stored rope whose Output Bus is missing, no longer one,
    /// already returns to a lower Input Bus or closes a loop of ropes and take feeds alone stays stored but is not there
    /// for the engine, the hardware or the loop check (the Mixer shows why).
    pub(crate) fn hardware_rope_edges(&self) -> Vec<(u64, u64)> {
        let view = self.routing_view();
        let resolved = view.resolved();
        self.tracks
            .iter()
            .filter(|t| t.is_input_bus())
            .filter_map(|t| {
                let from = t.returns_from?;
                let out = resolved.unresolved.iter().any(|u| {
                    u.what == Reference::HardwareRope && u.owner == RouteTarget::Track(t.id)
                });
                (!out).then_some((from, t.id))
            })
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
        // `returns_from` is part of the Input Bus's Sound.
        if let Some(why) = self.edit_refusal(PieceName::Sound(to)) {
            return refuse(self, &why);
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
        if self.refuse_if_held(PieceName::Sound(input_bus)) {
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

    /// After a load: each Input Bus's saved rope and measured-for ids become this session's. A
    /// rope stays stored and the resolver decides whether it is in effect: a Bus that is missing
    /// waits, a second rope from one Output Bus (v1 is one to one) and one that would close a
    /// loop are out of effect with their reason in the Mixer.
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
                measured_for.map(|id| track_ids.get(&id).copied().unwrap_or(id));
            let Some(saved_from) = returns_from else {
                continue;
            };
            // A missing Bus keeps its saved id: it may arrive, and it reads "waiting".
            let from = track_ids.get(&saved_from).copied().unwrap_or(saved_from);
            self.tracks[idx].returns_from = Some(from);
        }
    }

    /// What the engine needs of each Input Bus's rope, to see when to publish again: the Bus,
    /// where it returns from, the latency it adds and whether its take track plays takes.
    fn returns_picture(&self) -> Vec<(u64, u64, u32, bool)> {
        self.returns_picture_of(&self.hardware_rope_edges())
    }

    /// `returns_picture` for ropes the caller already read (each read gathers the whole song).
    fn returns_picture_of(&self, ropes: &[(u64, u64)]) -> Vec<(u64, u64, u32, bool)> {
        self.tracks
            .iter()
            .filter_map(|t| {
                let &(from, _) = ropes.iter().find(|&&(_, to)| to == t.id)?;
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
        let edges = self.hardware_rope_edges();
        let picture = self.returns_picture_of(&edges);
        for track in &self.tracks {
            let roped = edges.iter().any(|&(_, to)| to == track.id);
            let frames = if roped && !self.plays_takes(track.id) {
                track.applied_latency_frames()
            } else {
                0
            };
            track.track.set_return_latency(frames);
        }
        // The Output Bus is aligned to the Input Bus it returns to, not to Master (a latency-only
        // edge the engine reads with the next graph).
        let ropes: Vec<(u64, u64)> = picture
            .iter()
            .copied()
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
        self.hardware_buses.returns = picture;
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
            || self.returns_picture_of(&self.hardware_rope_edges()) != self.hardware_buses.returns
        {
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
mod tests;
