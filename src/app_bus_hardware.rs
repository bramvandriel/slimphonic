//! A Bus that stands for hardware: its kind (Output or Input), signal (Audio or MIDI)
//! and port, chosen in the Bus window (`ui/bus_window.rs`). This file is the session
//! side: the types, the port lists the window offers, applying a pick as one undo step.
//! It also publishes the Buses to the engine (`sync_hardware_buses`): an Audio Output Bus gets
//! extra-output slots, a MIDI Output Bus a note sender, an Input Bus an input binding.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::app_state::MidiOutRun;
use crate::audio::{HardwareOut, MidiOutTarget};
use crate::audio_backend::{ExtraOutput, OutputDevice};
use crate::audio_input::{InputChannels, InputPick};
use crate::midi::note_sender::{NoteOutQueue, NoteSender};
use crate::midi::DeviceId;
use crate::ui::bus_window::{BusAction, BusView};
use crate::{SlimphonicApp, Track, TrackKind};

/// Said in the Filters & Effects pane and when an effect is dropped on an Output Bus.
pub(crate) const OUTPUT_BUS_TAKES_NO_EFFECTS: &str = "An Output Bus sends straight to its port";

/// How long the MIDI output port list is reused, in seconds of `ui_time`.
const MIDI_PORT_LIST_LIFETIME: f64 = 2.0;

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

impl Track {
    /// Whether this track's live input can be bound to a sound-card source: a Recording
    /// track, or a Bus standing for an audio Input.
    pub(crate) fn accepts_audio_input(&self) -> bool {
        self.kind == TrackKind::Recording
            || (self.kind == TrackKind::Bus
                && self
                    .hardware()
                    .is_some_and(|hw| hw.kind == HardwareKind::Input && hw.signal == Signal::Audio))
    }

    /// An Output Bus (either signal): its sum never reaches Master or another track.
    pub(crate) fn sends_to_hardware(&self) -> bool {
        self.hardware()
            .is_some_and(|hw| hw.kind == HardwareKind::Output)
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

    /// Only a Bus stands for hardware (a Group, which shares the Bus's behaviour, does not).
    pub(crate) fn set_hardware(&mut self, hardware: Option<BusHardware>) {
        debug_assert!(
            hardware.is_none() || self.kind == TrackKind::Bus,
            "only a Bus can be hardware"
        );
        self.hardware = hardware;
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
                audio: self
                    .audio
                    .as_ref()
                    .map(|a| a.outputs())
                    .unwrap_or_default()
                    .into_iter()
                    .map(PortGroup::from)
                    .collect(),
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
        let stale = cache.ports.is_none() || self.ui_time - cache.at >= MIDI_PORT_LIST_LIFETIME;
        if stale {
            cache.at = self.ui_time;
            cache.ports = Some(crate::midi::output_ports());
        }
        cache.ports.clone().unwrap_or_default()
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
        let missing_port = hardware.as_ref().is_some_and(|hw| lists.lacks(hw));
        Some(BusView {
            track_id: id,
            name: track.name.clone(),
            color: crate::ui::tracks::track_color(track),
            hardware,
            lists,
            missing_port,
        })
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
        // The engine plays an Output Bus's sum straight to its port: no chain to run.
        let becomes_output = matches!(action, BusAction::SetKind(Some(HardwareKind::Output)))
            && !before
                .as_ref()
                .is_some_and(|hw| hw.kind == HardwareKind::Output);
        if becomes_output && !self.tracks[idx].track.effects.snapshot().is_empty() {
            self.status_message = Some("Remove this Bus's effects first".to_string());
            return;
        }
        let after = match action {
            BusAction::Close => return,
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
        self.push_app_undo();
        self.tracks[idx].set_hardware(after);
        self.on_hardware_changed(id);
    }

    /// Where a change of a Bus's hardware reaches what depends on it: its input binding and
    /// what the engine plays. (U5 unlinks the take tracks of an Input Bus, U6a removes the
    /// hardware rope.)
    fn on_hardware_changed(&mut self, bus_id: u64) {
        self.sync_input_bus(bus_id);
        self.hardware_buses.midi_ports = Default::default();
        self.sync_hardware_buses();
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

    /// Once per frame: publishes the Buses' hardware again when any of it changed (an edit,
    /// an undo, a load, a deleted Bus).
    pub(crate) fn sync_hardware_buses(&mut self) {
        let now: Vec<(u64, BusHardware)> = self
            .tracks
            .iter()
            .filter_map(|t| t.hardware().map(|hw| (t.id, hw.clone())))
            .collect();
        if now != self.hardware_buses.published {
            self.publish_hardware();
        }
    }

    /// Gives the engine what the Buses stand for now: the extra outputs of the Audio Output
    /// Buses (slots stay with their Bus), a running note sender per MIDI Output Bus.
    pub(crate) fn publish_hardware(&mut self) {
        self.hardware_buses.published = self
            .tracks
            .iter()
            .filter_map(|t| t.hardware().map(|hw| (t.id, hw.clone())))
            .collect();
        self.publish_audio_outputs();
        self.publish_midi_outputs();
    }

    fn publish_audio_outputs(&mut self) {
        let known = PortLists {
            audio: self
                .audio
                .as_ref()
                .map(|a| a.outputs())
                .unwrap_or_default()
                .into_iter()
                .map(PortGroup::from)
                .collect(),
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
        for track in &self.tracks {
            track.track.set_hardware_out(live.get(&track.id).copied());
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
            self.status_message = Some(if e == "needs JACK" {
                "An Audio Output Bus needs JACK on this system".to_string()
            } else {
                format!("Audio Output Bus: {e}")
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
                            _sender: sender,
                        },
                    );
                }
                Err(e) => self.status_message = Some(format!("Bus \"{name}\": {e}")),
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

#[cfg(test)]
mod tests {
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
        let depth = app.app_undo_stack.len();
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        assert_eq!(app.app_undo_stack.len(), depth);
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
        assert_eq!(
            app.status_message.as_deref(),
            Some("Remove this Bus's effects first")
        );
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
        assert_eq!(
            app.status_message.as_deref(),
            Some(OUTPUT_BUS_TAKES_NO_EFFECTS)
        );
    }

    #[test]
    fn picking_an_input_bus_port_binds_its_input_without_renaming_or_arming() {
        let (mut app, _driver) = fake_app();
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        let name = app.tracks[idx].name.clone();
        app.input_sources.push(crate::audio_input::InputSource {
            id: "card".to_string(),
            display_name: "Card".to_string(),
            product_name: None,
            mic_port: None,
            channels: 4,
            kind: crate::audio_input::InputSourceKind::Interface,
            monitors_default_output: false,
        });
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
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
            app.status_message
                .as_deref()
                .is_some_and(|m| m.contains("not found")),
            "a port that cannot open says so: {:?}",
            app.status_message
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
}
