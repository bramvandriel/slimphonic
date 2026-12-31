//! The look and the dialogs of a missing plugin (`missing_plugin.rs`): the
//! warning slot body, the actions as menu items and as pills in a wrapper
//! window, the Locate file picker and the Replace dialog; and the same
//! warning, with Restart, for a sandboxed plugin whose process died. What the
//! actions do is `app_missing.rs`.

use std::path::PathBuf;

use eframe::egui;

use super::icons;
use super::widgets::pill_button;
use crate::app_missing::{MissingAction, MissingTarget};
use crate::missing_plugin::MissingPlugin;
use crate::plugin_format::PluginFormat;
use crate::plugin_gui::PluginFailure;
use crate::texts;
use crate::SlimphonicApp;

/// ⚠ and `text` in the warning colour: the line a plugin that is not running shows.
fn warning_line(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let warn = ui.visuals().warn_fg_color;
    ui.label(egui::RichText::new(format!("{} {text}", icons::WARNING)).color(warn))
}

/// What fills a missing effect slot's box under its header: ⚠ and "Missing" in the
/// warning colour; the hover gives the reason.
pub(super) fn missing_slot_body(ui: &mut egui::Ui, missing: &MissingPlugin) {
    warning_line(ui, "Missing").on_hover_text(missing.reason.describe());
}

/// A plugin whose own process died, in its effect slot's box and its wrapper bar (an
/// instrument's too): "⚠ <plugin> crashed —" and Restart; Restart when pressed.
pub(super) fn failed_notice(
    ui: &mut egui::Ui,
    name: &str,
    failure: PluginFailure,
) -> Option<MissingAction> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        warning_line(ui, &format!("{name} {} —", failure.describe()));
        if pill_button(ui, RESTART)
            .on_hover_text(texts::text("plugin.missing_restart"))
            .clicked()
        {
            picked = Some(MissingAction::Restart);
        }
    });
    picked
}

/// A plugin in a process of its own whose main thread left a request unanswered, in its
/// wrapper bar: "⚠ <plugin> not responding" until it answers again. It plays on meanwhile;
/// Reload plugin restarts it.
pub(super) fn not_responding_notice(ui: &mut egui::Ui, name: &str) {
    warning_line(ui, &format!("{name} not responding"))
        .on_hover_text(texts::text("plugin.not_responding"));
}

/// Whether Locate can look for `missing` in another file: it needs the plugin's id,
/// which a LADSPA source (an index) does not have.
fn can_locate(missing: &MissingPlugin) -> bool {
    missing.source.key().is_some()
}

/// The actions as a slot menu's items (Remove is the menu's own); the one picked.
/// `install`: a Web catalogue entry lists the plugin. `machine_only`: on a Sound another
/// installation holds, only the actions that concern this machine.
pub(super) fn missing_menu_items(
    ui: &mut egui::Ui,
    missing: &MissingPlugin,
    install: bool,
    machine_only: bool,
) -> Option<MissingAction> {
    let entries = [
        (
            MissingAction::Retry,
            texts::text("plugin.rescan_and_reload"),
            true,
        ),
        (MissingAction::Locate, "Locate…", can_locate(missing)),
        (MissingAction::Install, "Install", install),
        (MissingAction::Replace, "Replace…", true),
    ];
    let mut picked = None;
    for (action, label, offered) in entries {
        // not a pill: menu entry
        if offered && (!machine_only || action.machine_local()) && ui.button(label).clicked() {
            picked = Some(action);
        }
    }
    picked
}

/// The Restart pill's text, also the held slot's menu entry.
const RESTART: &str = "Restart";

/// A failed slot's menu while its Sound is held: the Restart entry, its pill being greyed.
pub(super) fn restart_menu_item(ui: &mut egui::Ui) -> Option<MissingAction> {
    // not a pill: menu entry
    ui.button(RESTART)
        .clicked()
        .then_some(MissingAction::Restart)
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
        if pill_button(ui, texts::text("plugin.rescan_and_reload"))
            .on_hover_text(texts::text("plugin.missing_retry"))
            .clicked()
        {
            picked = Some(MissingAction::Retry);
        }
        if can_locate(missing)
            && pill_button(ui, "Locate…")
                .on_hover_text(texts::text("plugin.missing_locate"))
                .clicked()
        {
            picked = Some(MissingAction::Locate);
        }
        if install
            && pill_button(ui, "Install")
                .on_hover_text(texts::text("plugin.missing_install"))
                .clicked()
        {
            picked = Some(MissingAction::Install);
        }
        if pill_button(ui, "Replace…")
            .on_hover_text(texts::text("plugin.missing_replace"))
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

/// The folder browser of the Locate picker: folders and the files of one plugin format, or
/// SoundFonts.
fn draw_plugin_file_list(
    ui: &mut egui::Ui,
    dir: &mut PathBuf,
    extensions: &[&str],
) -> Option<PathBuf> {
    super::file_browser::draw_file_picker(
        ui,
        dir,
        "locate_missing_plugin_list",
        &[],
        |p| crate::file_kind::has_extension(p, extensions),
        icons::PaintedIcon::Plug,
        match extensions.contains(&"sfz") {
            true => "No SoundFonts here.",
            false => "No plugin files here.",
        },
    )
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
        // A missing plugin, else the SoundFont the player on that track lacks.
        let gone = self.gone_sound_font(target);
        let (name, extensions, prompt) = match (self.missing_at(target), gone) {
            (Some(missing), _) => {
                let extension = plugin_extension(missing.source.format());
                let prompt = format!("Pick the .{extension} file that holds it.");
                (missing.display_name.clone(), vec![extension], prompt)
            }
            (None, Some(name)) => {
                let prompt = crate::texts::text("soundfont.locate_prompt").to_string();
                (name, vec!["sfz", "sf2"], prompt)
            }
            (None, None) => {
                self.missing_dialogs.locate = None;
                return;
            }
        };
        let dir = picker.dir.clone();
        let refused = picker.refused.clone();
        // The list takes the arrows, so the Tracks selection must not move on them too.
        crate::ui::window_placement::note_modal_dialog(ctx);
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut pick: Option<LocatePick> = escape.then_some(LocatePick::Cancel);
        egui::Window::new(format!("Locate {name}"))
            .id(egui::Id::new("locate_missing_plugin"))
            .order(crate::ui::widgets::DIALOG_ORDER)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(&prompt);
                let mut shown = dir.clone();
                ui.allocate_ui(egui::vec2(420.0, 240.0), |ui| {
                    if let Some(file) = draw_plugin_file_list(ui, &mut shown, &extensions) {
                        pick = Some(LocatePick::File(file));
                    }
                });
                if shown != dir {
                    pick = Some(LocatePick::Into(shown));
                }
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
            Some(LocatePick::File(file)) => {
                let located = match (self.gone_sound_font(target), target) {
                    (Some(_), MissingTarget::Instrument(track)) => {
                        self.locate_gone_sound_font(track, &file)
                    }
                    _ => self.locate_missing(target, &file),
                };
                match located {
                    Ok(()) => self.missing_dialogs.locate = None,
                    Err(why) => {
                        if let Some(picker) = &mut self.missing_dialogs.locate {
                            picker.refused = Some(why);
                        }
                    }
                }
            }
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
                // A missing effect slot sits in an audio chain: only audio effects replace it.
                let wanted = match target {
                    MissingTarget::Instrument(_) => crate::HostedKind::Instrument,
                    _ => crate::HostedKind::Effect,
                };
                let prefs = &self.web_catalog.prefs;
                let plugins: Vec<_> = prefs
                    .visible_plugins(&self.available_plugins)
                    .into_iter()
                    .filter(|p| prefs.kind_of(p) == wanted)
                    .collect();
                egui::Window::new(format!("Replace {} with…", missing.display_name))
                    .id(egui::Id::new("replace_missing_plugin_pick"))
                    .order(crate::ui::widgets::DIALOG_ORDER)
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
                                    if ui.selectable_label(false, plugin.display_name()).clicked() {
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
                crate::ui::widgets::modal_window(
                    ctx,
                    egui::Id::new("replace_missing_plugin_confirm"),
                    format!(
                        "Replace {} with {}?",
                        missing.display_name,
                        plugin.display_name()
                    ),
                )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> String {
        fn walk(shape: &egui::epaint::Shape, out: &mut String) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push_str(&format!("{}\n", t.galley.text())),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = String::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn the_locate_picker_lists_only_plugin_files() {
        let root = Dir(std::env::temp_dir().join(format!("locate_picker_{}", std::process::id())));
        std::fs::create_dir_all(root.0.join("folder_here")).unwrap();
        std::fs::write(root.0.join("synth.clap"), b"x").unwrap();
        std::fs::write(root.0.join("notes.txt"), b"x").unwrap();
        let ctx = egui::Context::default();
        let mut dir = root.0.clone();
        let full = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_plugin_file_list(ui, &mut dir, &["clap"]);
            });
        });
        let shown = texts(&full.shapes);
        assert!(shown.contains("synth.clap"), "{shown}");
        assert!(shown.contains("folder_here"), "{shown}");
        assert!(!shown.contains("notes.txt"), "{shown}");
    }
}
