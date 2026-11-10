//! The controller-link UI: the Status bar's pending-pair readout, the Links
//! dialog and the Ctrl+L shortcut. The model is `app_midi_links.rs`; this file
//! only formats, draws and returns deferred `LinkAction`s.

use eframe::egui;

use super::icons;
use super::widgets::{dialog_popup_with, popup_title};
use crate::midi_links::{ControllerLink, LinkMode, RelativeEncoding};
use crate::parameters::{ParameterId, ParameterOwner};
use crate::SlimphonicApp;

/// What the Links dialog asked for; applied after the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkAction {
    /// Link the pending pair with this mode.
    Add(LinkMode),
    /// The user picked a mode: it stops following the detection.
    SetMode(usize, LinkMode),
    /// Back to detecting the mode from the next wiggle of the knob.
    Redetect(usize),
    Remove(usize),
}

/// The pending pair, as the dialog and the readout show it.
pub(crate) struct PendingView {
    pub readout: LinkReadout,
    pub mode: LinkMode,
}

pub(crate) struct LinkRowView {
    pub target: String,
    pub device: String,
    pub device_present: bool,
    pub active: bool,
    pub mode: LinkMode,
    pub overridden: bool,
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

/// The two halves of the pair, hardware knob first.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LinkReadout {
    pub cc: Option<String>,
    pub param: Option<String>,
}

impl LinkReadout {
    /// The texts left to right, each with whether it is greyed. Before any
    /// knob was turned only the last tweaked parameter shows, no hint.
    pub(crate) fn items(&self) -> Vec<(String, bool)> {
        match (&self.cc, &self.param) {
            (Some(c), Some(p)) => vec![(c.clone(), false), (p.clone(), false)],
            (Some(c), None) => vec![(c.clone(), false), ("move a parameter".to_string(), true)],
            (None, Some(p)) => vec![(format!("Last tweaked: {p}"), true)],
            (None, None) => Vec::new(),
        }
    }
}

pub(crate) fn link_readout(cc: Option<&str>, param: Option<&str>) -> LinkReadout {
    LinkReadout {
        cc: cc.map(str::to_string),
        param: param.map(str::to_string),
    }
}

/// Draws the items with a vertical separator between; `reversed` for a
/// right-to-left layout, which adds the right-most first.
pub(crate) fn draw_link_readout(ui: &mut egui::Ui, readout: &LinkReadout, reversed: bool) {
    let mut items = readout.items();
    if reversed {
        items.reverse();
    }
    for (i, (text, weak)) in items.into_iter().enumerate() {
        if i > 0 {
            ui.separator();
        }
        if weak {
            ui.weak(text);
        } else {
            ui.label(text);
        }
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
            // The track's name is the instrument's: no plugin name beside it.
            ParameterOwner::Instrument(_) => None,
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

    /// The two halves of the pair as text: the parameter and the CC.
    pub(crate) fn pending_texts(&self) -> (Option<String>, Option<String>) {
        let touched = self
            .last_touched_parameter
            .as_ref()
            .filter(|t| t.id.is_some())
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
            let touched = self
                .last_touched_parameter
                .as_ref()
                .is_some_and(|t| t.id.is_some());
            self.status.warn(
                if touched && self.midi.last_moved_cc().is_none() {
                    "Nothing to link: move a hardware knob first, then pick Link again"
                } else {
                    "Nothing to link: move a parameter and a hardware knob first"
                }
                .to_string(),
            );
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
            mode_overridden: false,
            redetect_after_ns: None,
            active: true,
        });
        self.status
            .info(format!("Linked {text} to {label} ({})", mode_label(mode)));
    }

    /// Ctrl/Cmd+L links the pending pair at once; main window only, never
    /// while a text field has keyboard focus (the piano roll keeps its own).
    pub(crate) fn handle_link_shortcut(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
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
                readout: link_readout(Some(&m), Some(&t)),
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
                overridden: l.mode_overridden,
            })
            .collect();
        LinksView { pending, rows }
    }

    pub(crate) fn apply_link_action(&mut self, action: LinkAction) {
        match action {
            LinkAction::Add(mode) => self.link_pending_pair(Some(mode)),
            LinkAction::SetMode(i, mode) => self.set_link_mode(i, mode),
            LinkAction::Redetect(i) => self.redetect_link_mode(i),
            LinkAction::Remove(i) => self.remove_link(i),
        }
    }
}

/// A link row's mode as text: "(detected)" until the user picks one.
pub(crate) fn mode_text(mode: LinkMode, overridden: bool) -> String {
    if overridden {
        mode_label(mode).to_string()
    } else {
        format!("{} (detected)", mode_label(mode))
    }
}

/// The Links dialog below `anchor` while `open`; returns at most one action.
pub(crate) fn draw_links_dialog(
    ui: &egui::Ui,
    anchor: &egui::Response,
    open: &mut bool,
    view: &LinksView,
) -> Option<LinkAction> {
    let id = egui::Id::new("links_dialog");
    dialog_popup_with(ui, id, open, anchor, 420.0, |ui| {
        let mut action = None;
        *ui.style_mut() = (*ui.ctx().global_style()).clone();
        popup_title(ui, "Controller links");
        let menu_key = id.with("row_menu");
        if view.rows.is_empty() {
            ui.weak("No links yet");
        }
        for (i, row) in view.rows.iter().enumerate() {
            let line = ui.horizontal(|ui| {
                ui.label(&row.device);
                ui.separator();
                ui.label(&row.target);
                if !row.device_present {
                    ui.weak("(not connected)");
                }
                if !row.active {
                    ui.weak("(inactive: plugin changed)");
                }
            });
            let second = ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.label(mode_text(row.mode, row.overridden));
                if super::widgets::pill_button(ui, "Remove").clicked() {
                    action = Some(LinkAction::Remove(i));
                }
            });
            // A right-click on the row opens the mode menu; the scheme
            // decides which click that is, and it never removes a link.
            let rect = line.response.rect.union(second.response.rect);
            let right_clicked = ui.input(|inp| {
                inp.pointer.button_clicked(egui::PointerButton::Secondary)
                    && inp.pointer.interact_pos().is_some_and(|p| rect.contains(p))
                    && crate::controls::current().rmb_on_item(&inp.modifiers)
                        == crate::controls::RmbAction::Menu
            });
            if right_clicked {
                ui.data_mut(|d| d.insert_temp(menu_key, i));
            }
            let menu_open = ui.data(|d| d.get_temp::<usize>(menu_key)) == Some(i);
            if menu_open {
                let mut close = false;
                let frame = egui::Frame::menu(ui.style()).show(ui, |ui| {
                    super::widgets::apply_menu_style(ui.style_mut());
                    for candidate in LinkMode::ALL {
                        let ticked = candidate == row.mode;
                        let prefix = if ticked { icons::DONE } else { "\u{2003}" };
                        // not a pill: menu entry
                        let entry = ui.button(format!("{prefix} {}", mode_label(candidate)));
                        if entry.clicked() {
                            action = Some(LinkAction::SetMode(i, candidate));
                            close = true;
                        }
                    }
                    // not a pill: menu entry
                    if ui.button("Detect again").clicked() {
                        action = Some(LinkAction::Redetect(i));
                        close = true;
                    }
                });
                let (pressed_outside, escape) = ui.input(|inp| {
                    let outside = inp
                        .pointer
                        .interact_pos()
                        .is_some_and(|p| !frame.response.rect.contains(p));
                    (
                        inp.pointer.any_pressed() && outside,
                        inp.key_pressed(egui::Key::Escape),
                    )
                });
                if close || escape || pressed_outside {
                    ui.data_mut(|d| d.remove::<usize>(menu_key));
                }
            }
        }
        ui.separator();
        match &view.pending {
            Some(pending) => {
                ui.horizontal(|ui| draw_link_readout(ui, &pending.readout, false));
                if super::widgets::pill_button(ui, "Add new link").clicked() {
                    action = Some(LinkAction::Add(pending.mode));
                }
            }
            None => {
                ui.weak("Move a parameter and a hardware knob to add a link");
            }
        }
        action
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_readout_names_the_knob_before_the_parameter() {
        let r = link_readout(Some("KeyStep CC 74"), Some("Cutoff (Keys · Vital)"));
        assert_eq!(
            r.items(),
            vec![
                ("KeyStep CC 74".to_string(), false),
                ("Cutoff (Keys · Vital)".to_string(), false)
            ]
        );
        assert_eq!(cc_label("KeyStep", 1, 74), "KeyStep CC 74 ch 2");
    }

    #[test]
    fn link_readout_greys_the_missing_parameter_and_hints_nothing_before_a_knob_moved() {
        let r = link_readout(Some("KeyStep CC 74"), None);
        assert_eq!(r.items()[1], ("move a parameter".to_string(), true));
        let r = link_readout(None, Some("Cutoff (Keys · Vital)"));
        assert_eq!(
            r.items(),
            vec![("Last tweaked: Cutoff (Keys · Vital)".to_string(), true)]
        );
        assert!(link_readout(None, None).items().is_empty());
    }

    #[test]
    fn owner_label_for_instrument_effect_and_strip() {
        assert_eq!(owner_label(Some("Keys"), Some("Vital")), "Keys · Vital");
        assert_eq!(owner_label(Some("Keys"), Some("Reverb")), "Keys · Reverb");
        assert_eq!(owner_label(Some("Keys"), None), "Keys");
        assert_eq!(mode_text(LinkMode::Absolute, true), "Absolute");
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
        let pad = app
            .midi
            .devices()
            .index_of(&DeviceId::new("Pad:Pad MIDI 1"))
            .expect("the pad is plugged");
        app.midi.receive_from_for_test(pad, &[0xB0, 74, 10]);
        app.midi.receive_from_for_test(pad, &[0xB0, 74, 20]);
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
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            if with_text_focus {
                egui::CentralPanel::default().show_inside(ui, |ui| {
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
        assert!(app.status.text().is_some_and(|m| m.starts_with("Linked ")));
    }

    /// Asks for a link in one pass and draws the Top menu in the next, the
    /// way a knob menu's Link entry and the frame loop do.
    fn knob_menu_asks_for_a_link(app: &mut SlimphonicApp) {
        let ctx = egui::Context::default();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let ctx = &ui.ctx().clone();
            crate::ui::widgets::request_knob_link(ctx)
        });
        let _ =
            crate::headless_frame::run_frame(&ctx, Default::default(), |ui| app.draw_top_bar(ui));
    }

    #[test]
    fn a_knob_menu_link_request_links_the_touched_knob_to_the_last_moved_cc() {
        let (mut app, target) = app_with_pair();
        knob_menu_asks_for_a_link(&mut app);
        assert_eq!(app.links.len(), 1);
        assert_eq!((app.links[0].target, app.links[0].cc), (target, 74));
        assert!(!app.dialogs.links_popup_open, "no dialog opens");
        assert!(app.status.text().is_some_and(|m| m.starts_with("Linked ")));
    }

    #[test]
    fn a_knob_menu_link_request_before_any_cc_moved_says_so_and_adds_nothing() {
        let (mut app, _) = app_with_pair();
        let mut fresh = SlimphonicApp::new(egui::Context::default(), None, None);
        fresh.last_touched_parameter = app.last_touched_parameter.take();
        knob_menu_asks_for_a_link(&mut fresh);
        assert!(fresh.links.is_empty());
        assert_eq!(
            fresh.status.text(),
            Some("Nothing to link: move a hardware knob first, then pick Link again")
        );
        let mut bare = SlimphonicApp::new(egui::Context::default(), None, None);
        knob_menu_asks_for_a_link(&mut bare);
        assert!(bare.links.is_empty());
        assert!(bare
            .status
            .text()
            .is_some_and(|m| m.starts_with("Nothing to link: move a parameter")));
    }

    #[test]
    fn ctrl_l_without_a_pair_says_why() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        press_ctrl_l(&mut app, false);
        assert!(app.links.is_empty());
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.starts_with("Nothing to link")));
    }

    #[test]
    fn ctrl_l_ignored_in_text_field() {
        let (mut app, _) = app_with_pair();
        // The field takes focus in a frame before the key arrives.
        let ctx = egui::Context::default();
        let mut text = String::new();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Links");
                    draw_links_dialog(ui, &anchor, &mut open, &view);
                });
            });
            shapes = out.shapes;
        }
        for text in ["Remove", "Add new link", "Controller links"] {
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
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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

    #[test]
    fn an_instrument_parameter_shows_the_track_alone_and_an_effect_one_the_effect() {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_empty_instrument_track();
        let id = app.tracks[idx].id;
        let name = app.tracks[idx].name.clone();
        let instrument = ParameterId::PluginParam(ParameterOwner::Instrument(id), 0);
        assert_eq!(
            app.target_text(instrument, Some("X")),
            format!("X ({name})")
        );
        assert_eq!(app.plugin_name_of(ParameterOwner::Instrument(id)), None);
        assert_eq!(owner_label(Some("Keys"), Some("Reverb")), "Keys · Reverb");
    }

    #[test]
    fn the_pending_pair_survives_two_minutes_and_loses_its_parameter_with_its_track() {
        let (mut app, target) = app_with_pair();
        app.ui_time += 120.0;
        assert!(app.pending_link_pair().is_some());
        let (touched, moved) = app.pending_texts();
        assert!(touched.is_some() && moved.is_some());
        let ParameterId::PluginParam(owner, _) = target;
        app.drop_targets_matching(|o, _| o == owner);
        assert!(app.pending_link_pair().is_none());
        assert!(app.pending_texts().0.is_none());
        assert!(app.pending_texts().1.is_some(), "the knob half stays");
    }

    fn dialog_shapes(app: &SlimphonicApp) -> Vec<egui::epaint::ClippedShape> {
        let view = app.links_view();
        let ctx = crate::fonts::context();
        let mut open = true;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Links");
                    draw_links_dialog(ui, &anchor, &mut open, &view);
                });
            });
            shapes = out.shapes;
        }
        shapes
    }

    #[test]
    fn the_dialog_lists_links_in_creation_order_then_the_pending_pair_then_add() {
        let (mut app, target) = app_with_pair();
        for cc in [73, 75] {
            app.add_link(ControllerLink {
                device: DeviceId::new("Pad:Pad MIDI 1"),
                channel: 0,
                cc,
                target,
                mode: LinkMode::Absolute,
                mode_overridden: false,
                redetect_after_ns: None,
                active: true,
            });
        }
        let shapes = dialog_shapes(&app);
        let y = |text: &str| {
            crate::ui::panel_probe::find_text(&shapes, text)
                .unwrap_or_else(|| panic!("{text} is drawn"))
                .center()
                .y
        };
        // The pending pair is CC 74, listed below both links.
        assert!(y("Pad MIDI 1 CC 73") < y("Pad MIDI 1 CC 75"));
        assert!(y("Pad MIDI 1 CC 75") < y("Pad MIDI 1 CC 74"));
        assert!(y("Pad MIDI 1 CC 74") < y("Add new link"));
        assert!(crate::ui::panel_probe::find_text(&shapes, "Relink").is_none());
    }

    #[test]
    fn a_rows_mode_reads_detected_until_overridden_and_a_right_click_pick_overrides_it() {
        let (mut app, _) = app_with_pair();
        press_ctrl_l(&mut app, false);
        app.links[0].mode = LinkMode::Relative(RelativeEncoding::BinaryOffset);
        let shapes = dialog_shapes(&app);
        assert!(
            crate::ui::panel_probe::find_text(&shapes, "Relative (offset) (detected)").is_some()
        );

        let ctx = crate::fonts::context();
        let mut open = true;
        let mut got = None;
        let mut frame = |app: &SlimphonicApp,
                         events: Vec<egui::Event>,
                         modifiers: egui::Modifiers,
                         got: &mut Option<LinkAction>| {
            let view = app.links_view();
            let input = egui::RawInput {
                events,
                modifiers,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Links");
                    if let Some(a) = draw_links_dialog(ui, &anchor, &mut open, &view) {
                        *got = Some(a);
                    }
                });
            })
        };
        let none = egui::Modifiers::NONE;
        frame(&app, vec![], none, &mut got);
        let mut out = frame(&app, vec![], none, &mut got);
        let rect =
            crate::ui::panel_probe::find_text(&out.shapes, "Relative (offset) (detected)").unwrap();
        let click = |pressed, modifiers| egui::Event::PointerButton {
            pos: rect.center(),
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers,
        };
        // Whether a plain right-click opens the menu is the scheme's call;
        // Shift+right-click is the other one.
        let mods =
            if crate::controls::current().rmb_on_item(&none) == crate::controls::RmbAction::Menu {
                none
            } else {
                egui::Modifiers::SHIFT
            };
        frame(
            &app,
            vec![egui::Event::PointerMoved(rect.center())],
            mods,
            &mut got,
        );
        frame(&app, vec![click(true, mods)], mods, &mut got);
        out = frame(&app, vec![click(false, mods)], mods, &mut got);
        let sign = crate::ui::panel_probe::find_text(&out.shapes, "\u{2003} Relative (sign bit)")
            .expect("the menu lists the modes");
        assert!(crate::ui::panel_probe::find_text(&out.shapes, "Detect again").is_some());
        frame(
            &app,
            vec![egui::Event::PointerMoved(sign.center())],
            none,
            &mut got,
        );
        let sign_click = |pressed| egui::Event::PointerButton {
            pos: sign.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: none,
        };
        frame(&app, vec![sign_click(true)], none, &mut got);
        frame(&app, vec![sign_click(false)], none, &mut got);
        let picked = LinkMode::Relative(RelativeEncoding::SignBit);
        assert_eq!(got, Some(LinkAction::SetMode(0, picked)));
        app.apply_link_action(got.unwrap());
        assert_eq!(app.links[0].mode, picked);
        assert!(app.links[0].mode_overridden);
        let shapes = dialog_shapes(&app);
        assert!(crate::ui::panel_probe::find_text(&shapes, "Relative (sign bit)").is_some());
        assert!(
            crate::ui::panel_probe::find_text(&shapes, "Relative (sign bit) (detected)").is_none()
        );
    }
}
