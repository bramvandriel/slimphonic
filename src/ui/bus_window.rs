//! The Bus window: a Bus given a hardware kind (Output or Input), a signal (Audio or MIDI)
//! and a port. A standalone window like the other editors, opened by a left-click on the
//! Bus name (`EditorWindow::Bus`). It reads a `BusView` and returns the one `BusAction` the
//! user made this frame; the session applies it (`apply_bus_action`).

use eframe::egui;

use super::widgets::{dropdown, pill_toggle, widget_state_scope, DropdownOpts, WidgetState};
use super::window_placement::WindowPlacements;
use crate::app_bus_hardware::{
    port_text, BusHardware, HardwareKind, PortGroup, PortLists, PortPick, Signal,
};
use crate::editor_window::EditorWindow;
use crate::{ArmState, SlimphonicApp};

const WINDOW_SIZE: egui::Vec2 = egui::vec2(440.0, 280.0);
/// Every line's cell: as tall as its tallest element, elements centred in it (lesson 26).
const ROW_HEIGHT: f32 = 26.0;
const LABEL_WIDTH: f32 = 64.0;
const PORT_WIDTH: f32 = 230.0;

/// What the window shows for one Bus.
pub(crate) struct BusView {
    pub track_id: u64,
    pub name: String,
    pub color: egui::Color32,
    pub hardware: Option<BusHardware>,
    pub lists: PortLists,
    /// The saved port is not among `lists`: it stays named, in grey.
    pub missing_port: bool,
    /// An audio Input Bus with a port: how its take track records (`Some`), else no Arm row.
    pub arm: Option<ArmState>,
}

/// What the user did in the window this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BusAction {
    SetKind(Option<HardwareKind>),
    SetSignal(Signal),
    SetPort(Option<PortPick>),
    /// Arms (or disarms) the take track an audio Input Bus holds.
    SetArm(ArmState),
    /// The window was closed with its own close button.
    Close,
}

/// One line of the port dropdown.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PortRow<'a> {
    /// A device's name, a weak label over its ports.
    Device(&'a str),
    /// The port starting at `index` of `group`, as a pick the width allows.
    Port {
        group: &'a PortGroup,
        index: usize,
        label: String,
    },
}

/// The pick starting at port `index` of `group`: one port, or that and the next for stereo;
/// `None` when stereo has no next port.
pub(crate) fn audio_pick(group: &PortGroup, index: usize, stereo: bool) -> Option<PortPick> {
    let width = if stereo { 2 } else { 1 };
    let ports = group.ports.get(index..index + width)?;
    Some(PortPick::Audio {
        device: group.device.clone(),
        ports: ports.to_vec(),
    })
}

/// The dropdown's lines: a weak device label, then the picks of its ports. A stereo pick is
/// two consecutive ports, so a device's last port offers none.
pub(crate) fn port_rows_grouped_by_device(groups: &[PortGroup], stereo: bool) -> Vec<PortRow<'_>> {
    let mut rows = Vec::new();
    for group in groups {
        rows.push(PortRow::Device(&group.label));
        for index in 0..group.ports.len() {
            if let Some(PortPick::Audio { ports, .. }) = audio_pick(group, index, stereo) {
                rows.push(PortRow::Port {
                    group,
                    index,
                    label: ports.join(" + "),
                });
            }
        }
    }
    rows
}

/// A line of the window: its label, then `add` in a cell as tall as the line.
fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(width, ROW_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(LABEL_WIDTH, ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(label);
                },
            );
            add(ui);
        },
    );
}

fn stereo_memory(track_id: u64) -> egui::Id {
    egui::Id::new(("bus_window_stereo", track_id))
}

/// The window's content: the Bus's hardware, top to bottom Kind, Signal, Port.
fn bus_window_body(ui: &mut egui::Ui, view: &BusView) -> Option<BusAction> {
    let mut action = None;
    ui.label(egui::RichText::new(&view.name).strong().color(view.color));
    ui.separator();
    let hardware = view.hardware.as_ref();
    row(ui, "Kind", |ui| {
        let kinds = [
            ("None", None),
            ("Output", Some(HardwareKind::Output)),
            ("Input", Some(HardwareKind::Input)),
        ];
        for (text, kind) in kinds {
            if pill_toggle(ui, text, hardware.map(|h| h.kind) == kind).clicked() {
                action = Some(BusAction::SetKind(kind));
            }
        }
    });
    let Some(hw) = hardware else {
        return action;
    };
    row(ui, "Signal", |ui| {
        for (text, signal) in [("Audio", Signal::Audio), ("MIDI", Signal::Midi)] {
            if pill_toggle(ui, text, hw.signal == signal).clicked() {
                action = Some(BusAction::SetSignal(signal));
            }
        }
    });
    match hw.signal {
        Signal::Audio => audio_port_rows(ui, view, hw, &mut action),
        Signal::Midi => midi_port_rows(ui, view, hw, &mut action),
    }
    if let Some(arm) = view.arm {
        row(ui, "Arm", |ui| {
            let choices = [
                (ArmState::Off, "Off"),
                (ArmState::WithDaw, "With DAW"),
                (ArmState::ArmedForPlay, "On play"),
            ];
            for (state, text) in choices {
                if pill_toggle(ui, text, arm == state).clicked() {
                    action = Some(BusAction::SetArm(state));
                }
            }
        });
    }
    if view.missing_port {
        if let Some(port) = &hw.port {
            row(ui, "", |ui| {
                ui.weak(format!("{} is not connected", port_text(port)));
            });
        }
    }
    ui.add_space(8.0);
    // The latency rows (U6b) go here: "Measure latency" and the measured numbers.
    ui.weak("Connect an Output Bus's OUT to this Bus's IN to measure its latency");
    action
}

fn audio_port_rows(
    ui: &mut egui::Ui,
    view: &BusView,
    hw: &BusHardware,
    action: &mut Option<BusAction>,
) {
    let memory = stereo_memory(view.track_id);
    let picked_stereo = matches!(&hw.port, Some(PortPick::Audio { ports, .. }) if ports.len() == 2);
    let stereo = ui
        .ctx()
        .data_mut(|d| d.get_temp::<bool>(memory))
        .unwrap_or(picked_stereo);
    row(ui, "Port", |ui| {
        let shown = match &hw.port {
            Some(port) => port_text(port),
            None => "Choose a port".to_string(),
        };
        dropdown(
            ui,
            ("bus_port", view.track_id),
            DropdownOpts::new(shown).width(PORT_WIDTH).truncate(),
            |ui| {
                if view.lists.audio.is_empty() {
                    ui.weak("No ports found");
                }
                for line in port_rows_grouped_by_device(&view.lists.audio, stereo) {
                    match line {
                        PortRow::Device(label) => {
                            ui.weak(label);
                        }
                        PortRow::Port {
                            group,
                            index,
                            label,
                        } => {
                            let pick = audio_pick(group, index, stereo);
                            if ui.selectable_label(hw.port == pick, label).clicked() {
                                *action = Some(BusAction::SetPort(pick));
                            }
                        }
                    }
                }
            },
        );
    });
    row(ui, "Width", |ui| {
        for (text, wants_stereo) in [("Mono", false), ("Stereo", true)] {
            if pill_toggle(ui, text, stereo == wants_stereo).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(memory, wants_stereo));
                // The same first port at the new width, or none if the device has no room.
                if let Some(PortPick::Audio { device, ports }) = &hw.port {
                    let pick = view
                        .lists
                        .audio
                        .iter()
                        .find(|g| g.device == *device)
                        .and_then(|g| {
                            let first = g.ports.iter().position(|p| Some(p) == ports.first())?;
                            audio_pick(g, first, wants_stereo)
                        });
                    *action = Some(BusAction::SetPort(pick));
                }
            }
        }
    });
}

fn midi_port_rows(
    ui: &mut egui::Ui,
    view: &BusView,
    hw: &BusHardware,
    action: &mut Option<BusAction>,
) {
    let (current, channel) = match &hw.port {
        Some(PortPick::Midi { id, channel }) => (Some(id), *channel),
        _ => (None, 1),
    };
    row(ui, "Port", |ui| {
        let shown = match &hw.port {
            Some(port) => port_text(port),
            None => "Choose a port".to_string(),
        };
        dropdown(
            ui,
            ("bus_port", view.track_id),
            DropdownOpts::new(shown).width(PORT_WIDTH).truncate(),
            |ui| {
                if view.lists.midi.is_empty() {
                    ui.weak("No MIDI ports found");
                }
                for (id, name) in &view.lists.midi {
                    if ui.selectable_label(current == Some(id), name).clicked() {
                        *action = Some(BusAction::SetPort(Some(PortPick::Midi {
                            id: id.clone(),
                            channel,
                        })));
                    }
                }
            },
        );
    });
    if hw.kind == HardwareKind::Output {
        let state = if current.is_some() {
            WidgetState::Active
        } else {
            WidgetState::Inactive
        };
        row(ui, "Channel", |ui| {
            widget_state_scope(ui, state, |ui| {
                dropdown(
                    ui,
                    ("bus_channel", view.track_id),
                    DropdownOpts::new(channel.to_string()).width(60.0),
                    |ui| {
                        for ch in 1..=16u8 {
                            if ui.selectable_label(ch == channel, ch.to_string()).clicked() {
                                if let Some(id) = current {
                                    *action = Some(BusAction::SetPort(Some(PortPick::Midi {
                                        id: id.clone(),
                                        channel: ch,
                                    })));
                                }
                            }
                        }
                    },
                );
            });
        });
    }
}

/// The Bus window as its own OS window; returns the action of this frame, if any.
pub(crate) fn draw_bus_window(
    ctx: &egui::Context,
    view: &BusView,
    placements: &mut WindowPlacements,
) -> Option<BusAction> {
    let viewport = egui::ViewportId::from_hash_of(("bus_window", view.track_id));
    let key = EditorWindow::Bus(view.track_id);
    let builder = egui::ViewportBuilder::default()
        .with_title(format!("Bus — {}", view.name))
        .with_inner_size(WINDOW_SIZE)
        .with_active(true);
    let builder = placements.place(builder, key, viewport, WINDOW_SIZE);
    let mut action = None;
    ctx.show_viewport_immediate(viewport, builder, |ctx, _class| {
        placements.observe(key, ctx.input(|i| i.viewport().outer_rect).map(|r| r.min));
        egui::CentralPanel::default().show(ctx, |ui| {
            action = bus_window_body(ui, view);
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            action = Some(BusAction::Close);
        }
        // Last, so a widget that wants Escape took it first.
        crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    });
    action
}

impl SlimphonicApp {
    /// The open Bus window, if any (the one-editor policy keeps it at one).
    pub(crate) fn draw_bus_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self
            .tracks
            .iter()
            .find(|t| t.view.show_bus_window)
            .map(|t| t.id)
        else {
            return;
        };
        let Some(view) = self.bus_view(id) else {
            self.close_editor();
            return;
        };
        match draw_bus_window(ctx, &view, &mut self.window_placements) {
            Some(BusAction::Close) => self.close_editor(),
            Some(action) => self.apply_bus_action(id, action),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(device: &str, ports: &[&str]) -> PortGroup {
        PortGroup {
            device: device.into(),
            label: device.into(),
            ports: ports.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn port_rows_grouped_by_device() {
        let groups = [group("A", &["a1", "a2"]), group("B", &["b1"])];
        let rows = super::port_rows_grouped_by_device(&groups, false);
        let shape: Vec<String> = rows
            .iter()
            .map(|r| match r {
                PortRow::Device(d) => format!("[{d}]"),
                PortRow::Port { label, .. } => label.clone(),
            })
            .collect();
        assert_eq!(shape, ["[A]", "a1", "a2", "[B]", "b1"]);
    }

    #[test]
    fn stereo_needs_two_consecutive_ports() {
        let g = group("A", &["a1", "a2", "a3"]);
        assert_eq!(super::audio_pick(&g, 2, true), None);
        assert_eq!(
            super::audio_pick(&g, 1, true),
            Some(PortPick::Audio {
                device: "A".into(),
                ports: vec!["a2".into(), "a3".into()]
            })
        );
        let labels: Vec<String> = super::port_rows_grouped_by_device(&[g], true)
            .into_iter()
            .filter_map(|r| match r {
                PortRow::Port { label, .. } => Some(label),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["a1 + a2", "a2 + a3"]);
    }

    #[test]
    fn a_bus_view_row_set_draws_headless_with_every_line_centred() {
        let ctx = crate::fonts::context();
        let view = BusView {
            track_id: 7,
            name: "Out".into(),
            color: egui::Color32::LIGHT_BLUE,
            hardware: Some(BusHardware::new(HardwareKind::Output)),
            lists: PortLists {
                audio: vec![group("A", &["a1", "a2"])],
                ..Default::default()
            },
            missing_port: false,
            arm: None,
        };
        let mut rows = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert_eq!(bus_window_body(ui, &view), None);
                rows.push(ui.min_rect());
            });
        });
        assert!(
            rows[0].height() > 3.0 * ROW_HEIGHT,
            "Kind, Signal, Port, Width"
        );
    }
}
