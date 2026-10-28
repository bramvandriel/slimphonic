//! The look and the dialogs of a missing plugin (`missing_plugin.rs`): the
//! warning slot body, the actions as menu items and as pills in a wrapper
//! window, the Locate file picker and the Replace dialog. What the actions do
//! is `app_missing.rs`.

use std::path::PathBuf;

use eframe::egui;

use super::icons;
use super::widgets::pill_button;
use crate::app_missing::{MissingAction, MissingTarget};
use crate::missing_plugin::MissingPlugin;
use crate::plugin_format::PluginFormat;
use crate::SlimphonicApp;

/// What fills a missing effect slot's box under its header: ⚠ and "Missing" in the
/// warning colour; the hover gives the reason.
pub(super) fn missing_slot_body(ui: &mut egui::Ui, missing: &MissingPlugin) {
    let warn = ui.visuals().warn_fg_color;
    ui.label(egui::RichText::new(format!("{} Missing", icons::WARNING)).color(warn))
        .on_hover_text(missing.reason.describe());
}

/// Whether Locate can look for `missing` in another file: it needs the plugin's id,
/// which a LADSPA source (an index) does not have.
fn can_locate(missing: &MissingPlugin) -> bool {
    missing.source.key().is_some()
}

/// The actions as a slot menu's items (Remove is the menu's own); the one picked.
/// `install`: a Web catalogue entry lists the plugin.
pub(super) fn missing_menu_items(
    ui: &mut egui::Ui,
    missing: &MissingPlugin,
    install: bool,
) -> Option<MissingAction> {
    let mut picked = None;
    // not a pill: menu entry
    if ui.button("Retry").clicked() {
        picked = Some(MissingAction::Retry);
    }
    // not a pill: menu entry
    if can_locate(missing) && ui.button("Locate…").clicked() {
        picked = Some(MissingAction::Locate);
    }
    // not a pill: menu entry
    if install && ui.button("Install").clicked() {
        picked = Some(MissingAction::Install);
    }
    // not a pill: menu entry
    if ui.button("Replace…").clicked() {
        picked = Some(MissingAction::Replace);
    }
    picked
}

/// A wrapper window's content for a missing plugin, instead of a panel: the reason
/// and the action buttons; the one pressed.
pub(super) fn missing_panel(
    ui: &mut egui::Ui,
    missing: &MissingPlugin,
    install: bool,
) -> Option<MissingAction> {
    let warn = ui.visuals().warn_fg_color;
    ui.label(
        egui::RichText::new(format!(
            "{} {} is missing",
            icons::WARNING,
            missing.display_name
        ))
        .color(warn)
        .strong(),
    );
    ui.label(missing.reason.describe());
    ui.weak("Its settings and connections are kept and saved with the project.");
    ui.add_space(6.0);
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        if pill_button(ui, "Retry")
            .on_hover_text("Load it again from where the project says")
            .clicked()
        {
            picked = Some(MissingAction::Retry);
        }
        if can_locate(missing)
            && pill_button(ui, "Locate…")
                .on_hover_text("Pick the file the plugin moved to")
                .clicked()
        {
            picked = Some(MissingAction::Locate);
        }
        if install
            && pill_button(ui, "Install")
                .on_hover_text("Show it in the Web tab")
                .clicked()
        {
            picked = Some(MissingAction::Install);
        }
        if pill_button(ui, "Replace…")
            .on_hover_text("Use another plugin here; the saved settings are lost")
            .clicked()
        {
            picked = Some(MissingAction::Replace);
        }
        if pill_button(ui, "Remove").clicked() {
            picked = Some(MissingAction::Remove);
        }
    });
    picked
}

/// The extension a plugin file of `format` carries.
fn plugin_extension(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Clap => "clap",
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Ladspa => "so",
    }
}

enum LocatePick {
    Into(PathBuf),
    File(PathBuf),
    Cancel,
}

impl SlimphonicApp {
    /// Once a frame: the Locate picker and the Replace dialog, whichever is open.
    pub(crate) fn draw_missing_plugin_dialogs(&mut self, ctx: &egui::Context) {
        self.draw_locate_picker(ctx);
        self.draw_replace_dialog(ctx);
    }

    fn draw_locate_picker(&mut self, ctx: &egui::Context) {
        let Some(picker) = &self.missing_dialogs.locate else {
            return;
        };
        let target = picker.target;
        let Some(missing) = self.missing_at(target) else {
            self.missing_dialogs.locate = None;
            return;
        };
        let extension = plugin_extension(missing.source.format());
        let dir = picker.dir.clone();
        let refused = picker.refused.clone();
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut pick: Option<LocatePick> = escape.then_some(LocatePick::Cancel);
        egui::Window::new(format!("Locate {}", missing.display_name))
            .id(egui::Id::new("locate_missing_plugin"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(format!("Pick the .{extension} file that holds it."));
                ui.horizontal(|ui| {
                    if pill_button(ui, icons::UP_DIR)
                        .on_hover_text("Up one directory")
                        .clicked()
                    {
                        if let Some(parent) = dir.parent() {
                            pick = Some(LocatePick::Into(parent.to_path_buf()));
                        }
                    }
                    ui.add(egui::Label::new(dir.display().to_string()).truncate());
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("locate_missing_plugin_list")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.path())
                            .collect();
                        entries.sort();
                        let is_plugin = |p: &PathBuf| {
                            p.extension()
                                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
                        };
                        let (plugins, others): (Vec<_>, Vec<_>) =
                            entries.into_iter().partition(is_plugin);
                        for path in others.iter().filter(|p| p.is_dir()) {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            if ui.selectable_label(false, format!("📁 {name}")).clicked() {
                                pick = Some(LocatePick::Into(path.clone()));
                            }
                        }
                        for path in &plugins {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            if ui.selectable_label(false, format!("🔌 {name}")).clicked() {
                                pick = Some(LocatePick::File(path.clone()));
                            }
                        }
                    });
                ui.separator();
                if let Some(why) = &refused {
                    ui.colored_label(ui.visuals().warn_fg_color, why);
                }
                if pill_button(ui, "Cancel").clicked() {
                    pick = Some(LocatePick::Cancel);
                }
            });
        match pick {
            None => {}
            Some(LocatePick::Cancel) => self.missing_dialogs.locate = None,
            Some(LocatePick::Into(dir)) => {
                if let Some(picker) = &mut self.missing_dialogs.locate {
                    picker.dir = dir;
                    picker.refused = None;
                }
            }
            Some(LocatePick::File(file)) => match self.locate_missing(target, &file) {
                Ok(()) => self.missing_dialogs.locate = None,
                Err(why) => {
                    if let Some(picker) = &mut self.missing_dialogs.locate {
                        picker.refused = Some(why);
                    }
                }
            },
        }
    }

    fn draw_replace_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.missing_dialogs.replace else {
            return;
        };
        let target = dialog.target;
        let chosen = dialog.chosen.clone();
        let Some(missing) = self.missing_at(target) else {
            self.missing_dialogs.replace = None;
            return;
        };
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let (mut cancel, mut go) = (escape, false);
        let mut picked = None;
        match &chosen {
            None => {
                let instrument = matches!(target, MissingTarget::Instrument(_));
                let plugins: Vec<_> = self
                    .web_catalog
                    .prefs
                    .visible_plugins(&self.available_plugins)
                    .into_iter()
                    .filter(|p| p.is_instrument() == instrument)
                    .collect();
                egui::Window::new(format!("Replace {} with…", missing.display_name))
                    .id(egui::Id::new("replace_missing_plugin_pick"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .show(ctx, |ui| {
                        ui.set_width(320.0);
                        egui::ScrollArea::vertical()
                            .id_salt("replace_missing_plugin_list")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                if plugins.is_empty() {
                                    ui.weak("No plugins found.");
                                }
                                for plugin in &plugins {
                                    if ui.selectable_label(false, plugin.name()).clicked() {
                                        picked = Some(plugin.clone());
                                    }
                                }
                            });
                        ui.separator();
                        cancel |= pill_button(ui, "Cancel").clicked();
                    });
            }
            Some(plugin) => {
                let lines: Vec<String> = self
                    .replace_casualties(target)
                    .iter()
                    .map(|c| c.line(self))
                    .collect();
                crate::ui::window_placement::note_modal_dialog(ctx);
                let screen = ctx.screen_rect();
                egui::Area::new(egui::Id::new("replace_missing_backdrop"))
                    .order(egui::Order::Middle)
                    .fixed_pos(screen.min)
                    .show(ctx, |ui| {
                        let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                        ui.painter()
                            .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(140));
                    });
                egui::Window::new(format!(
                    "Replace {} with {}?",
                    missing.display_name,
                    plugin.name()
                ))
                .id(egui::Id::new("replace_missing_plugin_confirm"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("Its saved settings cannot carry over to another plugin.");
                    if lines.is_empty() {
                        ui.label("Nothing is automated or linked to it.");
                    } else {
                        ui.label("Replacing cuts these connections:");
                        for line in &lines {
                            ui.label(format!("\u{2022} {line}"));
                        }
                    }
                    ui.weak("One undo brings everything back.");
                    ui.horizontal(|ui| {
                        go = pill_button(ui, "Continue").clicked();
                        cancel |= pill_button(ui, "Cancel").clicked();
                    });
                });
            }
        }
        if cancel {
            self.missing_dialogs.replace = None;
        } else if go {
            self.missing_dialogs.replace = None;
            if let Some(plugin) = chosen {
                self.replace_missing(target, &plugin);
            }
        } else if let Some(plugin) = picked {
            if let Some(dialog) = &mut self.missing_dialogs.replace {
                dialog.chosen = Some(plugin);
            }
        }
    }
}
