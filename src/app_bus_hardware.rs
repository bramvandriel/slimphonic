//! A Bus that stands for hardware: its kind (Output or Input), signal (Audio or MIDI)
//! and port, chosen in the Bus window (`ui/bus_window.rs`). This file is the session
//! side: the types, the port lists the window offers, applying a pick as one undo step.
//! Nothing sounds from it yet; the engine side reads `Track::hardware` later.

use crate::audio_backend::OutputDevice;
use crate::midi::DeviceId;
use crate::ui::bus_window::{BusAction, BusView};
use crate::{SlimphonicApp, Track, TrackKind};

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

impl Track {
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
                midi: crate::midi::output_ports(),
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

    /// Where a change of a Bus's hardware reaches what depends on it: U5 unlinks the take
    /// tracks of an Input Bus, U6a removes the hardware rope. Nothing depends on it yet.
    fn on_hardware_changed(&mut self, _bus_id: u64) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InstrumentKind;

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
