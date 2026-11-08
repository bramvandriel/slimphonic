//! The Bus window: a Bus given a hardware kind (Output or Input), a signal (Audio or MIDI)
//! and a port. A standalone window like the other editors, opened by a left-click on the
//! Bus name (`EditorWindow::Bus`). It reads a `BusView` and returns the one `BusAction` the
//! user made this frame; the session applies it (`apply_bus_action`).

use eframe::egui;

use super::widgets::{
    dropdown, flat_field, form_row, pill, pill_toggle, plain_bipolar_knob_ui, widget_state_scope,
    DropdownOpts, KnobFormat, KnobSize, WidgetState,
};
use super::window_placement::WindowPlacements;
use crate::app_bus_hardware::{
    names_a_position, port_suffix, port_text, stereo_pairs, BusHardware, HardwareKind, PortGroup,
    PortLists, PortPick, Signal,
};
use crate::editor_window::EditorWindow;
use crate::{ArmState, SlimphonicApp};

/// The CentralPanel's inner margin and the gap between a row's two columns (egui's defaults).
const PANEL_MARGIN: f32 = 8.0;
const COLUMN_GAP: f32 = 8.0;
const WINDOW_SIZE: egui::Vec2 = egui::vec2(
    LABEL_WIDTH + COLUMN_GAP + PORT_WIDTH + 2.0 * PANEL_MARGIN,
    280.0,
);
/// Every line's cell: as tall as its tallest element, elements centred in it (lesson 26).
const ROW_HEIGHT: f32 = 26.0;
const LABEL_WIDTH: f32 = 64.0;
/// The right column: the Port dropdown fills it, every other control sits at its right edge.
const PORT_WIDTH: f32 = 345.0;

/// What the window shows for one Bus.
pub(crate) struct BusView {
    pub track_id: u64,
    pub name: String,
    pub color: egui::Color32,
    pub hardware: Option<BusHardware>,
    pub lists: PortLists,
    /// The saved port is not among `lists`: it stays named, in grey.
    pub missing_port: bool,
    /// The pair's latency, one row per rope this Bus is an end of (see `LatencyRow`).
    pub latency_rows: Vec<LatencyRow>,
    /// The transport plays: a measurement needs it stopped.
    pub transport_playing: bool,
    /// An audio Input Bus with a port: how its take track records (`Some`), else no Arm row.
    pub arm: Option<ArmState>,
}

/// Which way a latency row's rope runs from the window's own Bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LatencyDirection {
    /// An Output Bus's row: its rope runs to an Input Bus.
    ToInput,
    /// An Input Bus's row: its rope comes from an Output Bus.
    FromOutput,
}

impl LatencyDirection {
    fn arrow(self) -> &'static str {
        match self {
            LatencyDirection::ToInput => "\u{2192}",
            LatencyDirection::FromOutput => "\u{2190}",
        }
    }
}

/// One rope's latency as the window shows it. Both ends of a rope show the same numbers: they
/// are the Input Bus's (`input_bus_id`), and every action names that Bus.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LatencyRow {
    pub other_bus_id: u64,
    pub other_bus_name: String,
    pub direction: LatencyDirection,
    pub input_bus_id: u64,
    pub frames_per_ms: f32,
    /// The latency the engine applies, base moved by the trim.
    pub applied_ms: f32,
    /// -1..=1 around the base.
    pub trim: f32,
    /// The pair has been measured: the Measure button is no longer lit.
    pub measured: bool,
    /// The Input Bus's take track plays takes, so no live return is waited for (D12).
    pub playing_takes: bool,
    /// The countdown of a running measurement.
    pub measuring: Option<u8>,
    /// Said above the row while the pair was never measured.
    pub hint: Option<String>,
}

/// What the user did in the window this frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BusAction {
    SetKind(Option<HardwareKind>),
    SetSignal(Signal),
    SetPort(Option<PortPick>),
    /// Arms (or disarms) the take track an audio Input Bus holds.
    SetArm(ArmState),
    /// A typed latency for the pair of this Input Bus, in frames: the new base, the trim reset.
    SetLatencyBase(u64, u32),
    /// The trim knob of the pair of this Input Bus, let go at this value.
    SetLatencyTrim(u64, f32),
    /// Measure the pair of this Input Bus.
    MeasureLatency(u64),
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

/// The pick starting at port `index` of `group`: one port, or for stereo the pair that
/// starts there; `None` when stereo has no such pair.
pub(crate) fn audio_pick(group: &PortGroup, index: usize, stereo: bool) -> Option<PortPick> {
    let ports = if stereo {
        let (left, right) = stereo_pairs(&group.ports)
            .into_iter()
            .find(|(left, _)| *left == index)?;
        vec![group.ports[left].clone(), group.ports[right].clone()]
    } else {
        vec![group.ports.get(index)?.clone()]
    };
    Some(PortPick::Audio {
        device: group.device.clone(),
        ports,
    })
}

/// The dropdown's lines: a weak device label, then the picks of its ports. A stereo pick is
/// one left/right pair of the device, labelled by its positions ("FL + FR").
pub(crate) fn port_rows_grouped_by_device(groups: &[PortGroup], stereo: bool) -> Vec<PortRow<'_>> {
    let mut rows = Vec::new();
    for group in groups {
        rows.push(PortRow::Device(&group.label));
        for index in 0..group.ports.len() {
            if let Some(PortPick::Audio { ports, .. }) = audio_pick(group, index, stereo) {
                let positioned = stereo && ports.iter().all(|p| names_a_position(port_suffix(p)));
                let names: Vec<&str> = if positioned {
                    ports.iter().map(|p| port_suffix(p)).collect()
                } else {
                    ports.iter().map(String::as_str).collect()
                };
                rows.push(PortRow::Port {
                    group,
                    index,
                    label: names.join(" + "),
                });
            }
        }
    }
    rows
}

/// A line of the window: its label left, `add` right-aligned in the right column.
fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    form_row(
        ui,
        LABEL_WIDTH,
        PORT_WIDTH,
        ROW_HEIGHT,
        |ui| {
            ui.label(label);
        },
        add,
    );
}

fn stereo_memory(track_id: u64) -> egui::Id {
    egui::Id::new(("bus_window_stereo", track_id))
}

/// Whether the Width pills read Stereo: the picked port's own width, else (no port yet) the
/// pill clicked last, remembered only until a port is picked.
fn shown_width_is_stereo(ctx: &egui::Context, track_id: u64, hw: &BusHardware) -> bool {
    let memory = stereo_memory(track_id);
    match &hw.port {
        Some(PortPick::Audio { ports, .. }) => {
            ctx.data_mut(|d| d.remove::<bool>(memory));
            ports.len() == 2
        }
        _ => ctx
            .data_mut(|d| d.get_temp::<bool>(memory))
            .unwrap_or(false),
    }
}

/// What the latency field and trim knob of the row for Input Bus `input` in Bus `track_id`'s
/// window keep between frames.
fn latency_memory_ids(track_id: u64, input: u64) -> (egui::Id, egui::Id) {
    let salt = ("bus_latency", track_id, input);
    (
        egui::Id::new(salt).with("buffer"),
        egui::Id::new((salt, "trim")),
    )
}

/// Forgets everything Bus `track_id`'s window kept in `ctx.data` (typed latency text, a held
/// trim, the Width pill), for the window closed by any path. `inputs` are the ids of every
/// track that can have been an Input Bus row.
pub(crate) fn clear_bus_window_memory(
    ctx: &egui::Context,
    track_id: u64,
    inputs: impl IntoIterator<Item = u64>,
) {
    ctx.data_mut(|d| {
        d.remove::<bool>(stereo_memory(track_id));
        for input in inputs {
            let (buffer, trim) = latency_memory_ids(track_id, input);
            d.remove::<String>(buffer);
            d.remove::<f32>(trim);
        }
    });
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
        for (text, kind) in kinds.into_iter().rev() {
            if pill_toggle(ui, text, hardware.map(|h| h.kind) == kind).clicked() {
                action = Some(BusAction::SetKind(kind));
            }
        }
    });
    let Some(hw) = hardware else {
        return action;
    };
    row(ui, "Signal", |ui| {
        // Right to left, so the pills read in the order written.
        for (text, signal) in [("MIDI", Signal::Midi), ("Audio", Signal::Audio)] {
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
            for (state, text) in choices.into_iter().rev() {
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
    for latency in &view.latency_rows {
        if let Some(hint) = &latency.hint {
            ui.weak(hint);
        }
        if let Some(own) = latency_row(ui, view, latency) {
            action = Some(own);
        }
    }
    if view.latency_rows.is_empty() && hw.kind == HardwareKind::Input {
        ui.weak(NO_ROPE_HINT);
    }
    action
}

/// Said in place of the latency row of an Input Bus nothing is roped into.
pub(crate) const NO_ROPE_HINT: &str =
    "Connect an Output Bus's OUT to this Bus's IN to measure its latency";
const MEASURE_HOVER: &str =
    "Sends 5 clicks (or notes) out and times how long they take to come back";
const VALUE_WIDTH: f32 = 90.0;
const PLAYING_TAKES: &str = "playing takes";

/// What the value field shows while not typed in: the applied latency to a tenth of a ms.
fn latency_text(ms: f32) -> String {
    format!("{ms:.1} ms")
}

/// A typed latency (`12`, `12.5`, `12.5 ms`) in ms; `None` when it is no number.
fn parse_latency_ms(text: &str) -> Option<f32> {
    let number = text.trim().trim_end_matches("ms").trim();
    number
        .parse::<f32>()
        .ok()
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
}

/// One line: `-> <other Bus>  [Measure latency]  <value>  <trim knob>`, on one vertical centre.
fn latency_row(ui: &mut egui::Ui, view: &BusView, latency: &LatencyRow) -> Option<BusAction> {
    let mut action = None;
    let input = latency.input_bus_id;
    let salt = ("bus_latency", view.track_id, input);
    let (_, trim_id) = latency_memory_ids(view.track_id, input);
    form_row(
        ui,
        LABEL_WIDTH,
        PORT_WIDTH,
        ROW_HEIGHT,
        |ui| {
            ui.add(
                egui::Label::new(format!(
                    "{} {}",
                    latency.direction.arrow(),
                    latency.other_bus_name
                ))
                .truncate(),
            );
        },
        |ui| {
            // Added right to left: the trim knob at the edge, then the value, then the pill.
            // Held in memory while dragged, so the whole drag is one undo step at release.
            let held = ui.data(|d| d.get_temp::<f32>(trim_id));
            let mut trim = held.unwrap_or(latency.trim);
            let response = plain_bipolar_knob_ui(
                ui,
                trim_id,
                &mut trim,
                -1.0,
                1.0,
                KnobSize::S,
                0.0,
                KnobFormat::Percent {
                    hundred_percent_at: 1.0,
                },
                view.color,
            );
            if response.dragged() {
                ui.data_mut(|d| d.insert_temp(trim_id, trim));
            } else {
                ui.data_mut(|d| d.remove::<f32>(trim_id));
                if response.drag_stopped() || response.changed() {
                    action = Some(BusAction::SetLatencyTrim(input, trim));
                }
            }
            if let Some(frames) = latency_value_field(ui, egui::Id::new(salt), latency) {
                action = Some(BusAction::SetLatencyBase(input, frames));
            }
            let (label, enabled) = match latency.measuring {
                Some(left) => (left.to_string(), false),
                None => ("Measure latency".to_string(), !view.transport_playing),
            };
            let blink = latency.measuring.is_some() && ui.input(|i| i.time).fract() < 0.5;
            let accent = if blink {
                view.color.gamma_multiply(0.5)
            } else {
                view.color
            };
            let lit = !latency.measured || latency.measuring.is_some();
            let button = pill(ui, &label, None, lit, accent, enabled).on_hover_text(MEASURE_HOVER);
            if latency.measuring.is_some() {
                ui.ctx().request_repaint();
            }
            if button.clicked() {
                action = Some(BusAction::MeasureLatency(input));
            }
        },
    );
    action
}

/// The value field of a latency row: the applied latency, edit-then-commit like the tempo
/// field (Enter or clicking away commits, Escape drops). The new base in frames, if one was
/// typed.
fn latency_value_field(ui: &mut egui::Ui, id: egui::Id, latency: &LatencyRow) -> Option<u32> {
    if latency.playing_takes {
        flat_field(ui, |ui| {
            ui.add_sized(
                [VALUE_WIDTH, ui.spacing().interact_size.y],
                egui::TextEdit::singleline(&mut PLAYING_TAKES.to_string()).interactive(false),
            )
        });
        return None;
    }
    let buffer_id = id.with("buffer");
    let shown = latency_text(latency.applied_ms);
    let mut buffer = ui
        .data(|d| d.get_temp::<String>(buffer_id))
        .unwrap_or_else(|| shown.clone());
    let response = flat_field(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut buffer)
                .id(id)
                .desired_width(VALUE_WIDTH),
        )
    });
    if response.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(buffer_id));
        let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if escaped || buffer == shown {
            return None;
        }
        let ms = parse_latency_ms(&buffer)?;
        return Some((ms * latency.frames_per_ms).round() as u32);
    }
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(buffer_id, buffer));
    }
    None
}

fn audio_port_rows(
    ui: &mut egui::Ui,
    view: &BusView,
    hw: &BusHardware,
    action: &mut Option<BusAction>,
) {
    let memory = stereo_memory(view.track_id);
    let stereo = shown_width_is_stereo(ui.ctx(), view.track_id, hw);
    row(ui, "Width", |ui| {
        for (text, wants_stereo) in [("Stereo", true), ("Mono", false)] {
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
}

/// The Bus window as its own OS window; returns the action of this frame, if any.
/// The Bus window's own viewport.
fn bus_viewport(track_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("bus_window", track_id))
}

pub(crate) fn draw_bus_window(
    ctx: &egui::Context,
    view: &BusView,
    placements: &mut WindowPlacements,
) -> Option<BusAction> {
    let viewport = bus_viewport(view.track_id);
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
        let open = self
            .tracks
            .iter()
            .find(|t| t.view.show_bus_window)
            .map(|t| t.id);
        // Whichever way a window closed (its X, Escape, another editor, a deleted Bus), what it
        // kept for in-progress edits goes with it.
        if let Some(closed) = self.hardware_buses.window_closed(open) {
            clear_bus_window_memory(ctx, closed, self.tracks.iter().map(|t| t.id));
        }
        let Some(id) = open else {
            return;
        };
        let Some(view) = self.bus_view(id) else {
            self.close_editor();
            return;
        };
        let action = draw_bus_window(ctx, &view, &mut self.window_placements);
        // Re-send Focus for a short while after a (re)open: the window may sit behind the
        // main window, and a single request on one frame isn't reliable.
        let now = ctx.input(|i| i.time);
        if let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) {
            match track.view.bus_window_focus_until {
                Some(deadline) if now < deadline => {
                    ctx.send_viewport_cmd_to(bus_viewport(id), egui::ViewportCommand::Focus);
                }
                Some(_) => track.view.bus_window_focus_until = None,
                None => {}
            }
        }
        match action {
            Some(BusAction::Close) => self.close_editor(),
            Some(action) => self.apply_bus_action(id, action),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SlimphonicApp;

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

    fn stereo_labels(g: PortGroup) -> Vec<String> {
        super::port_rows_grouped_by_device(&[g], true)
            .into_iter()
            .filter_map(|r| match r {
                PortRow::Port { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_m4_offers_fl_fr_and_rl_rr_only() {
        let m4 = "alsa_output.usb-MOTU_M4.analog-surround-40";
        let ports: Vec<String> = ["FL", "FR", "RL", "RR"]
            .iter()
            .map(|p| format!("{m4}:playback_{p}"))
            .collect();
        let g = PortGroup {
            device: m4.into(),
            label: m4.into(),
            ports,
        };
        assert_eq!(stereo_labels(g.clone()), ["FL + FR", "RL + RR"]);
        assert_eq!(super::audio_pick(&g, 1, true), None, "FR + RL is no pair");
        let Some(PortPick::Audio { ports, .. }) = super::audio_pick(&g, 2, true) else {
            panic!("RL + RR is a pair");
        };
        assert!(ports[0].ends_with("_RL") && ports[1].ends_with("_RR"));
    }

    #[test]
    fn unnamed_ports_pair_consecutively() {
        let g = group("A", &["a1", "a2", "a3"]);
        assert_eq!(stereo_labels(g), ["a1 + a2", "a2 + a3"]);
    }

    #[test]
    fn the_rows_read_kind_signal_width_port() {
        let ctx = crate::fonts::context();
        let mut hw = BusHardware::new(HardwareKind::Output);
        hw.port = None;
        let mut view = BusView {
            track_id: 7,
            name: "Out".into(),
            color: egui::Color32::LIGHT_BLUE,
            hardware: Some(hw),
            lists: PortLists::default(),
            missing_port: false,
            latency_rows: Vec::new(),
            transport_playing: false,
            arm: None,
        };
        let order = |view: &BusView, wanted: &[&str]| -> Vec<String> {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    bus_window_body(ui, view);
                });
            });
            let mut found: Vec<(f32, String)> = Vec::new();
            for clipped in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    let text = t.galley.text().to_string();
                    if wanted.contains(&text.as_str()) {
                        found.push((t.pos.y, text));
                    }
                }
            }
            found.sort_by(|a, b| a.0.total_cmp(&b.0));
            found.into_iter().map(|(_, t)| t).collect()
        };
        let labels = ["Kind", "Signal", "Width", "Channel", "Port"];
        assert_eq!(
            order(&view, &labels),
            ["Kind", "Signal", "Width", "Port"],
            "audio"
        );
        view.hardware.as_mut().unwrap().signal = Signal::Midi;
        assert_eq!(
            order(&view, &labels),
            ["Kind", "Signal", "Channel", "Port"],
            "MIDI Output"
        );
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
            latency_rows: Vec::new(),
            transport_playing: false,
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

    /// An Output Bus, an Input Bus (both Audio) and a take-less app around them, as ids.
    fn rope_app() -> (SlimphonicApp, u64, u64) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let out = app.add_track(crate::InstrumentKind::Bus);
        let input = app.add_track(crate::InstrumentKind::Bus);
        let (out, input) = (app.tracks[out].id, app.tracks[input].id);
        app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
        (app, out, input)
    }

    fn input_bus(app: &SlimphonicApp, id: u64) -> &crate::Track {
        app.tracks.iter().find(|t| t.id == id).unwrap()
    }

    #[test]
    fn both_rows_name_the_other_bus() {
        let (mut app, out, input) = rope_app();
        app.connect_hardware_rope(out, input).unwrap();
        let out_name = app.bus_view(out).unwrap().name;
        let in_name = app.bus_view(input).unwrap().name;
        let from_out = app.bus_view(out).unwrap().latency_rows;
        let from_in = app.bus_view(input).unwrap().latency_rows;
        assert_eq!(from_out.len(), 1);
        assert_eq!(from_out[0].other_bus_name, in_name);
        assert_eq!(from_out[0].direction, LatencyDirection::ToInput);
        assert_eq!(from_in.len(), 1);
        assert_eq!(from_in[0].other_bus_name, out_name);
        assert_eq!(from_in[0].direction, LatencyDirection::FromOutput);
        assert_eq!(from_out[0].input_bus_id, input);
        assert_eq!(from_in[0].input_bus_id, input);
        assert!(!from_in[0].measured, "lit until the pair has a measurement");
    }

    #[test]
    fn typing_a_latency_resets_the_trim() {
        let (mut app, out, input) = rope_app();
        app.connect_hardware_rope(out, input).unwrap();
        app.apply_bus_action(out, BusAction::SetLatencyBase(input, 480));
        app.apply_bus_action(out, BusAction::SetLatencyTrim(input, 0.5));
        assert_eq!(input_bus(&app, input).applied_latency_frames(), 720);
        let row = &app.bus_view(input).unwrap().latency_rows[0];
        assert!((row.applied_ms - 720.0 / row.frames_per_ms).abs() < 0.01);
        app.app_undo_stack.clear();
        app.apply_bus_action(input, BusAction::SetLatencyBase(input, 240));
        assert_eq!(input_bus(&app, input).latency_base_frames, 240);
        assert_eq!(input_bus(&app, input).latency_trim, 0.0);
        assert_eq!(app.app_undo_stack.len(), 1, "one undo step");
        app.undo();
        assert_eq!(input_bus(&app, input).latency_base_frames, 480);
        assert_eq!(input_bus(&app, input).latency_trim, 0.5);
        assert_eq!(parse_latency_ms(" 12.5 ms "), Some(12.5));
        assert_eq!(parse_latency_ms("-3"), None);
        assert_eq!(parse_latency_ms("fast"), None);
    }

    #[test]
    fn the_trim_is_not_an_automation_target() {
        let (mut app, out, input) = rope_app();
        let names = |app: &SlimphonicApp| -> Vec<String> {
            crate::parameters::list_parameters(&app.tracks, None)
                .into_iter()
                .filter(|p| p.element == input_bus(app, input).name)
                .map(|p| p.name)
                .collect()
        };
        let before = names(&app);
        app.connect_hardware_rope(out, input).unwrap();
        app.apply_bus_action(input, BusAction::SetLatencyTrim(input, 0.2));
        assert_eq!(names(&app), before, "the rope and the trim add no target");
        assert!(before.iter().all(|n| !n.to_lowercase().contains("trim")));
    }

    /// Every piece of text the window body paints for `view`, joined.
    fn body_text(view: &BusView) -> String {
        fn collect(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                egui::Shape::Text(t) => {
                    out.push_str(t.galley.text());
                    out.push('\n');
                }
                _ => {}
            }
        }
        let ctx = crate::fonts::context();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = bus_window_body(ui, view);
            });
        });
        let mut text = String::new();
        output
            .shapes
            .iter()
            .for_each(|s| collect(&s.shape, &mut text));
        text
    }

    #[test]
    fn without_a_rope_the_input_window_shows_the_hint() {
        let (mut app, out, input) = rope_app();
        assert!(body_text(&app.bus_view(input).unwrap()).contains(NO_ROPE_HINT));
        assert!(!body_text(&app.bus_view(out).unwrap()).contains(NO_ROPE_HINT));
        app.connect_hardware_rope(out, input).unwrap();
        let text = body_text(&app.bus_view(input).unwrap());
        assert!(!text.contains(NO_ROPE_HINT));
        assert!(text.contains("Measure latency"), "{text}");
    }

    #[test]
    fn an_unmuted_take_track_reads_playing_takes() {
        let (mut app, out, input) = rope_app();
        app.connect_hardware_rope(out, input).unwrap();
        let take = app.ensure_child_track(input).expect("an Input Bus has one");
        assert!(!app.bus_view(input).unwrap().latency_rows[0].playing_takes);
        let take = app.tracks.iter().position(|t| t.id == take).unwrap();
        app.tracks[take].muted = false;
        assert!(app.bus_view(input).unwrap().latency_rows[0].playing_takes);
        assert!(app.bus_view(out).unwrap().latency_rows[0].playing_takes);
        assert!(body_text(&app.bus_view(input).unwrap()).contains(PLAYING_TAKES));
    }

    #[test]
    fn a_latency_row_shows_the_applied_value_in_ms() {
        let (mut app, out, input) = rope_app();
        app.connect_hardware_rope(out, input).unwrap();
        let rate = app.bus_view(out).unwrap().latency_rows[0].frames_per_ms;
        app.apply_bus_action(out, BusAction::SetLatencyBase(input, (12.5 * rate) as u32));
        let text = body_text(&app.bus_view(input).unwrap());
        assert!(text.contains("12.5 ms"), "{text}");
    }

    #[test]
    fn closing_the_window_by_any_path_forgets_its_in_progress_values() {
        let (mut app, out, input) = rope_app();
        let ctx = egui::Context::default();
        let (buffer, trim) = latency_memory_ids(out, input);
        ctx.data_mut(|d| {
            d.insert_temp(buffer, "12".to_string());
            d.insert_temp(trim, 0.4_f32);
            d.insert_temp(stereo_memory(out), true);
        });
        // Open this frame and the one before: nothing to clear.
        assert_eq!(app.hardware_buses.window_closed(Some(out)), None);
        assert_eq!(app.hardware_buses.window_closed(Some(out)), None);
        // Another editor took its place (no Close action involved).
        let closed = app.hardware_buses.window_closed(None).expect("it closed");
        clear_bus_window_memory(&ctx, closed, app.tracks.iter().map(|t| t.id));
        assert_eq!(ctx.data(|d| d.get_temp::<String>(buffer)), None);
        assert_eq!(ctx.data(|d| d.get_temp::<f32>(trim)), None);
        assert_eq!(ctx.data(|d| d.get_temp::<bool>(stereo_memory(out))), None);
        assert_eq!(app.hardware_buses.window_closed(None), None, "once");
    }

    #[test]
    fn a_picked_port_decides_the_width_pills_and_clears_the_memory() {
        let ctx = egui::Context::default();
        let mut hw = BusHardware::new(HardwareKind::Output);
        // No port yet: the pill clicked last is remembered.
        assert!(!shown_width_is_stereo(&ctx, 7, &hw));
        ctx.data_mut(|d| d.insert_temp(stereo_memory(7), true));
        assert!(shown_width_is_stereo(&ctx, 7, &hw));
        // A mono port is picked: the port is the truth, whatever the memory says.
        hw.port = Some(PortPick::Audio {
            device: "Card".into(),
            ports: vec!["Card:playback_1".into()],
        });
        assert!(!shown_width_is_stereo(&ctx, 7, &hw));
        assert_eq!(ctx.data(|d| d.get_temp::<bool>(stereo_memory(7))), None);
        // Cleared by an undo that removes the port: the stale Stereo does not come back.
        hw.port = None;
        assert!(!shown_width_is_stereo(&ctx, 7, &hw));
    }
}
