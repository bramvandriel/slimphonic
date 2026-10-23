//! The controller-link UI: the Status bar's pending-pair readout, the Links
//! dialog and the Ctrl+L shortcut. The model is `app_midi_links.rs`; this file
//! only formats, draws and returns deferred `LinkAction`s.

use eframe::egui;

use super::widgets::{dialog_popup_with, popup_title};
use crate::midi_links::{ControllerLink, LinkMode, RelativeEncoding};
use crate::parameters::{ParameterId, ParameterOwner};
use crate::{InstrumentSlot, SlimphonicApp};

/// What the Links dialog asked for; applied after the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkAction {
    /// Link the pending pair with this mode.
    Add(LinkMode),
    SetMode(usize, LinkMode),
    /// Point link `index` at the pending CC.
    Relink(usize),
    Remove(usize),
}

/// The pending pair, as the dialog and the readout show it.
pub(crate) struct PendingView {
    pub text: String,
    pub mode: LinkMode,
}

pub(crate) struct LinkRowView {
    pub target: String,
    pub device: String,
    pub device_present: bool,
    pub active: bool,
    pub mode: LinkMode,
}

pub(crate) struct LinksView {
    pub pending: Option<PendingView>,
    pub rows: Vec<LinkRowView>,
}

pub(crate) fn mode_label(mode: LinkMode) -> &'static str {
    match mode {
        LinkMode::Absolute => "Absolute",
        LinkMode::Relative(RelativeEncoding::TwosComplement) => "Relative (two's complement)",
        LinkMode::Relative(RelativeEncoding::BinaryOffset) => "Relative (offset)",
        LinkMode::Relative(RelativeEncoding::SignBit) => "Relative (sign bit)",
    }
}

/// "<track> · <plugin>"; Master has no track, a track strip no plugin.
pub(crate) fn owner_label(track: Option<&str>, plugin: Option<&str>) -> String {
    match (track, plugin) {
        (Some(t), Some(p)) => format!("{t} · {p}"),
        (Some(t), None) => t.to_string(),
        (None, Some(p)) => format!("Master · {p}"),
        (None, None) => "Master".to_string(),
    }
}

/// The parameter's own name: the last part of "Track — Plugin — Name".
fn param_name(display_name: &str) -> &str {
    display_name.rsplit(" — ").next().unwrap_or(display_name)
}

/// "KeyStep CC 74", with "ch 2" appended off channel 1 (`channel` is the wire one).
pub(crate) fn cc_label(device: &str, channel: u8, cc: u8) -> String {
    if channel == 0 {
        format!("{device} CC {cc}")
    } else {
        format!("{device} CC {cc} ch {}", channel + 1)
    }
}

/// The readout of the two halves and whether both are present (a Link is possible).
pub(crate) fn link_readout(param: Option<&str>, cc: Option<&str>) -> (String, bool) {
    match (param, cc) {
        (Some(p), Some(c)) => (format!("{p} ← {c}"), true),
        (Some(p), None) => (format!("{p} ← turn a knob"), false),
        (None, Some(c)) => (format!("move a parameter ← {c}"), false),
        (None, None) => (
            "Link: move a parameter and a hardware knob".to_string(),
            false,
        ),
    }
}

/// The 4 px accent dot's rectangle at a knob's top-right, inside the knob.
pub(crate) fn link_dot_rect(knob: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(
        egui::pos2(knob.right() - 2.0, knob.top() + 2.0),
        egui::vec2(4.0, 4.0),
    )
}

impl SlimphonicApp {
    fn plugin_name_of(&self, owner: ParameterOwner) -> Option<String> {
        let slot_name = |slots: &[std::sync::Arc<crate::effects::EffectSlot>], id: u64| {
            slots
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.display_name.clone())
        };
        match owner {
            ParameterOwner::TrackStrip(_) => None,
            ParameterOwner::Instrument(id) => {
                let track = self.tracks.iter().find(|t| t.id == id)?;
                match &track.slot {
                    InstrumentSlot::Plugin(handle) => Some(handle.display_name.clone()),
                    InstrumentSlot::Empty => None,
                }
            }
            ParameterOwner::TrackEffect(id, slot) => {
                let track = self.tracks.iter().find(|t| t.id == id)?;
                slot_name(&track.track.effects.snapshot(), slot)
            }
            ParameterOwner::MasterEffect(slot) => {
                let master = self.audio.as_ref()?.master_effects.snapshot();
                slot_name(&master, slot)
            }
        }
    }

    /// "Cutoff (Keys · Vital)" for a target.
    pub(crate) fn target_text(&self, target: ParameterId, display_name: Option<&str>) -> String {
        let ParameterId::PluginParam(owner, index) = target;
        let track = owner
            .track_id()
            .and_then(|id| self.tracks.iter().find(|t| t.id == id))
            .map(|t| t.name.as_str());
        let name = match display_name {
            Some(n) => param_name(n).to_string(),
            None => {
                let master = self.audio.as_ref().map(|a| &*a.master_effects);
                crate::parameters::list_parameters(&self.tracks, master)
                    .into_iter()
                    .find(|p| p.id == target)
                    .map_or_else(
                        || format!("Parameter {}", index + 1),
                        |p| param_name(&p.display_name).to_string(),
                    )
            }
        };
        let plugin = self.plugin_name_of(owner);
        format!("{name} ({})", owner_label(track, plugin.as_deref()))
    }

    fn device_short_label(&self, registry_index: u16) -> String {
        self.midi
            .devices()
            .entry(registry_index)
            .map_or_else(|| "?".to_string(), |e| e.id.short_label().to_string())
    }

    /// The two halves of the pair as text, each present while still fresh.
    pub(crate) fn pending_texts(&self) -> (Option<String>, Option<String>) {
        let touched = self
            .last_touched_parameter
            .as_ref()
            .filter(|t| {
                t.id.is_some() && self.ui_time - t.at <= crate::app_midi_links::PENDING_SECS
            })
            .and_then(|t| Some(self.target_text(t.id?, Some(&t.display_name))));
        let moved = self
            .midi
            .last_moved_cc()
            .map(|m| cc_label(&self.device_short_label(m.device), m.channel, m.cc));
        (touched, moved)
    }

    /// Links the pending pair; the status line says what happened.
    pub(crate) fn link_pending_pair(&mut self, mode: Option<LinkMode>) {
        let Some((touched, moved)) = self.pending_link_pair() else {
            self.status_message =
                Some("Nothing to link: move a parameter and a hardware knob first".to_string());
            return;
        };
        let (Some(target), Some(device)) = (
            touched.id,
            self.midi
                .devices()
                .entry(moved.device)
                .map(|e| e.id.clone()),
        ) else {
            return;
        };
        let mode = mode.unwrap_or(moved.mode);
        let text = self.target_text(target, Some(&touched.display_name));
        let label = cc_label(
            &self.device_short_label(moved.device),
            moved.channel,
            moved.cc,
        );
        self.add_link(ControllerLink {
            device,
            channel: moved.channel,
            cc: moved.cc,
            target,
            mode,
            active: true,
        });
        self.status_message = Some(format!("Linked {text} to {label} ({})", mode_label(mode)));
    }

    /// Ctrl/Cmd+L links the pending pair at once; main window only, never
    /// while a text field has keyboard focus (the piano roll keeps its own).
    pub(crate) fn handle_link_shortcut(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let pressed = ctx.input(|i| {
            let m = i.modifiers;
            m.command && !m.alt && !m.shift && i.key_pressed(egui::Key::L)
        });
        if pressed {
            self.link_pending_pair(None);
        }
    }

    /// What the dialog shows this frame.
    pub(crate) fn links_view(&self) -> LinksView {
        let (touched, moved) = self.pending_texts();
        let pending = match (touched, moved, self.pending_link_pair()) {
            (Some(t), Some(m), Some((_, cc))) => Some(PendingView {
                text: link_readout(Some(&t), Some(&m)).0,
                mode: cc.mode,
            }),
            _ => None,
        };
        let devices = self.midi.devices();
        let rows = self
            .links
            .iter()
            .map(|l| LinkRowView {
                target: self.target_text(l.target, None),
                device: cc_label(l.device.short_label(), l.channel, l.cc),
                device_present: devices.present_index_of(&l.device).is_some(),
                active: l.active,
                mode: l.mode,
            })
            .collect();
        LinksView { pending, rows }
    }

    pub(crate) fn apply_link_action(&mut self, action: LinkAction) {
        match action {
            LinkAction::Add(mode) => self.link_pending_pair(Some(mode)),
            LinkAction::SetMode(i, mode) => self.set_link_mode(i, mode),
            LinkAction::Remove(i) => self.remove_link(i),
            LinkAction::Relink(i) => {
                if let Some(m) = self.midi.last_moved_cc() {
                    if let Some(device) = self.midi.devices().entry(m.device).map(|e| e.id.clone())
                    {
                        self.relink(i, device, m.channel, m.cc);
                    }
                }
            }
        }
    }
}

fn mode_combo(ui: &mut egui::Ui, salt: impl std::hash::Hash, mode: LinkMode) -> Option<LinkMode> {
    let mut picked = None;
    egui::ComboBox::from_id_salt(salt)
        .width(170.0)
        .selected_text(mode_label(mode))
        .show_ui(ui, |ui| {
            for candidate in LinkMode::ALL {
                if ui
                    .selectable_label(candidate == mode, mode_label(candidate))
                    .clicked()
                {
                    picked = Some(candidate);
                }
            }
        });
    picked.filter(|m| *m != mode)
}

/// The Links dialog below `anchor` while `open`; returns at most one action.
pub(crate) fn draw_links_dialog(
    ui: &egui::Ui,
    anchor: &egui::Response,
    open: &mut bool,
    view: &LinksView,
    relink_available: bool,
) -> Option<LinkAction> {
    let id = egui::Id::new("links_dialog");
    dialog_popup_with(ui, id, open, anchor, 420.0, |ui| {
        let mut action = None;
        *ui.style_mut() = (*ui.ctx().style()).clone();
        popup_title(ui, "Controller links");
        // The pending combo's mode lives in memory until Link is pressed.
        let pending_key = id.with("pending_mode");
        match &view.pending {
            Some(pending) => {
                ui.horizontal(|ui| {
                    ui.label(&pending.text);
                });
                ui.horizontal(|ui| {
                    let chosen = ui
                        .data(|d| d.get_temp::<LinkMode>(pending_key))
                        .unwrap_or(pending.mode);
                    if let Some(m) = mode_combo(ui, id.with("pending_combo"), chosen) {
                        ui.data_mut(|d| d.insert_temp(pending_key, m));
                    }
                    let chosen = ui
                        .data(|d| d.get_temp::<LinkMode>(pending_key))
                        .unwrap_or(pending.mode);
                    if ui.button("Add new link").clicked() {
                        action = Some(LinkAction::Add(chosen));
                        ui.data_mut(|d| d.remove::<LinkMode>(pending_key));
                    }
                });
            }
            None => {
                ui.weak(link_readout(None, None).0);
            }
        }
        ui.separator();
        if view.rows.is_empty() {
            ui.weak("No links yet");
        }
        for (i, row) in view.rows.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(&row.target);
                ui.label("←");
                ui.label(&row.device);
                if !row.device_present {
                    ui.weak("(not connected)");
                }
                if !row.active {
                    ui.weak("(inactive: plugin changed)");
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                if let Some(m) = mode_combo(ui, id.with(("row_combo", i)), row.mode) {
                    action = Some(LinkAction::SetMode(i, m));
                }
                if ui
                    .add_enabled(relink_available, egui::Button::new("Relink"))
                    .on_hover_text("Use the hardware knob you moved last")
                    .clicked()
                {
                    action = Some(LinkAction::Relink(i));
                }
                if ui.button("Remove").clicked() {
                    action = Some(LinkAction::Remove(i));
                }
            });
        }
        action
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_readout_names_both_halves() {
        let (text, full) = link_readout(Some("Cutoff (Keys · Vital)"), Some("KeyStep CC 74"));
        assert_eq!(text, "Cutoff (Keys · Vital) ← KeyStep CC 74");
        assert!(full);
        assert_eq!(cc_label("KeyStep", 1, 74), "KeyStep CC 74 ch 2");
    }

    #[test]
    fn link_readout_greys_the_missing_half() {
        let (text, full) = link_readout(Some("Cutoff (Keys · Vital)"), None);
        assert_eq!(text, "Cutoff (Keys · Vital) ← turn a knob");
        assert!(!full);
        let (text, full) = link_readout(None, Some("KeyStep CC 74"));
        assert_eq!(text, "move a parameter ← KeyStep CC 74");
        assert!(!full);
        let (text, full) = link_readout(None, None);
        assert!(text.starts_with("Link:") && !full);
    }

    #[test]
    fn owner_label_for_instrument_effect_and_strip() {
        assert_eq!(owner_label(Some("Keys"), Some("Vital")), "Keys · Vital");
        assert_eq!(owner_label(Some("Keys"), Some("Reverb")), "Keys · Reverb");
        assert_eq!(owner_label(Some("Keys"), None), "Keys");
        assert_eq!(owner_label(None, Some("Limiter")), "Master · Limiter");
        assert_eq!(param_name("Keys — Vital — Cutoff"), "Cutoff");
        assert_eq!(param_name("Keys — Volume"), "Volume");
    }

    #[test]
    fn the_link_dot_sits_inside_the_knob_top_right() {
        let knob = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(40.0, 40.0));
        let dot = link_dot_rect(knob);
        assert!(knob.contains_rect(dot));
        assert_eq!(dot.size(), egui::vec2(4.0, 4.0));
        assert!(dot.center().x > knob.center().x && dot.center().y < knob.center().y);
    }

    use crate::midi::DeviceId;
    use crate::parameters::{self, strip};

    const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
    const PAD: u16 = 2;

    fn app_with_pair() -> (SlimphonicApp, ParameterId) {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.midi.plug_for_test(&[PAD_PORT]);
        let idx = app.add_empty_instrument_track();
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackStrip(app.tracks[idx].id),
            strip::VOLUME,
        );
        let _ = parameters::take_pending_touch();
        parameters::record_resolved_touch(target, "Track — Volume".to_string());
        if let Some(parameters::PendingTouch::Resolved(id, display_name)) =
            parameters::take_pending_touch()
        {
            app.last_touched_parameter = Some(parameters::LastTouchedParameter {
                id: Some(id),
                display_name,
                at: app.ui_time,
            });
        }
        app.midi.receive_from_for_test(PAD, &[0xB0, 74, 10]);
        app.midi.receive_from_for_test(PAD, &[0xB0, 74, 20]);
        (app, target)
    }

    fn press_ctrl_l(app: &mut SlimphonicApp, with_text_focus: bool) {
        let ctx = egui::Context::default();
        let modifiers = egui::Modifiers::COMMAND;
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::L,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
            ..Default::default()
        };
        let mut text = String::new();
        let _ = ctx.run(input, |ctx| {
            if with_text_focus {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.text_edit_singleline(&mut text).request_focus();
                });
            }
            app.handle_link_shortcut(ctx);
        });
    }

    #[test]
    fn ctrl_l_links_the_pending_pair() {
        let (mut app, target) = app_with_pair();
        press_ctrl_l(&mut app, false);
        assert_eq!(app.links.len(), 1);
        let link = &app.links[0];
        assert_eq!((link.target, link.cc, link.channel), (target, 74, 0));
        assert_eq!(link.device, DeviceId::new("Pad:Pad MIDI 1"));
        assert!(link.active);
        assert!(app
            .status_message
            .as_deref()
            .is_some_and(|m| m.starts_with("Linked ")));
    }

    #[test]
    fn ctrl_l_without_a_pair_says_why() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        press_ctrl_l(&mut app, false);
        assert!(app.links.is_empty());
        assert!(app
            .status_message
            .as_deref()
            .is_some_and(|m| m.starts_with("Nothing to link")));
    }

    #[test]
    fn ctrl_l_ignored_in_text_field() {
        let (mut app, _) = app_with_pair();
        // The field takes focus in a frame before the key arrives.
        let ctx = egui::Context::default();
        let mut text = String::new();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
        });
        let modifiers = egui::Modifiers::COMMAND;
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::L,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut text);
            });
            app.handle_link_shortcut(ctx);
        });
        assert!(app.links.is_empty());
    }

    #[test]
    fn dialog_lists_links_and_pending() {
        let (mut app, _) = app_with_pair();
        press_ctrl_l(&mut app, false);
        let view = app.links_view();
        assert!(view.pending.is_some(), "the pair stays pending");
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.rows[0].device, "Pad MIDI 1 CC 74");
        assert!(view.rows[0].device_present);
        let ctx = crate::fonts::context();
        let mut open = true;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let anchor = ui.button("Links");
                    draw_links_dialog(ui, &anchor, &mut open, &view, true);
                });
            });
            shapes = out.shapes;
        }
        for text in ["Remove", "Relink", "Add new link", "Controller links"] {
            assert!(
                crate::ui::panel_probe::find_text(&shapes, text).is_some(),
                "{text} is drawn"
            );
        }
    }

    fn knob_shapes(linked: bool) -> (Vec<egui::Shape>, egui::Rect, egui::Rect) {
        let controls = crate::ui::panel_probe::probe_controls_from([("Cut", 0.0, 100.0, 50.0)]);
        controls[0].set_linked(linked);
        let ctx = crate::fonts::context();
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let knob = crate::ui::widgets::knob_control_ui(
                    ui,
                    egui::Id::new("k"),
                    &controls[0],
                    crate::ui::widgets::KnobSize::S,
                    crate::ui::widgets::KnobFormat::Raw {
                        decimals: 0,
                        suffix: "",
                    },
                );
                let next = ui.label("next");
                rects = (knob.rect, next.rect);
            });
        });
        let shapes = out.shapes.into_iter().map(|c| c.shape).collect();
        (shapes, rects.0, rects.1)
    }

    fn accent_dots(shapes: &[egui::Shape]) -> usize {
        let mut n = 0;
        for shape in shapes {
            crate::ui::panel_probe::walk(shape, &mut |s| {
                if let egui::Shape::Circle(c) = s {
                    if (c.radius - 2.0).abs() < 0.01 {
                        n += 1;
                    }
                }
            });
        }
        n
    }

    #[test]
    fn linked_knob_shows_marker() {
        let (plain, _, _) = knob_shapes(false);
        let (linked, _, _) = knob_shapes(true);
        assert_eq!(accent_dots(&linked), accent_dots(&plain) + 1);
    }

    #[test]
    fn panel_layout_unchanged_by_the_dot() {
        let (_, knob_a, next_a) = knob_shapes(false);
        let (_, knob_b, next_b) = knob_shapes(true);
        assert_eq!((knob_a, next_a), (knob_b, next_b));
    }
}
