//! The Versions dialog (File > Versions…): a selectable list, kept versions first, with Revert
//! and Cancel under it. It only draws and returns a `VersionsAction`; `app_versions.rs` reads
//! the list from disk into the rows and applies the action.

use super::file_browser::selectable_row;
use super::list_click::{list_click, rename_click};
use super::widgets::{
    flat_field, modal_window, pill_button, pill_button_enabled, rename_shortcut_pressed,
    MenuUntilClosedExt,
};
use crate::app_versions::{Version, NAME_MAX_CHARS};
use crate::texts;
use eframe::egui;
use std::path::Path;

const LIST_WIDTH: f32 = 420.0;
const LIST_HEIGHT: f32 = 260.0;

/// One row, read from disk when the dialog opened or the list last changed.
pub(crate) struct VersionRow {
    pub(crate) version: Version,
    /// The kept name, else the kind's word.
    pub(crate) label: String,
    pub(crate) date: String,
    pub(crate) kept: bool,
}

/// What the dialog asked for; the index is into `VersionsDialog::rows`.
pub(crate) enum VersionsAction {
    Revert(usize),
    Rename(usize, String),
    Delete(usize),
    Close,
}

/// The rows (kept first, newest first, then the automatic ones) and what the user did to them.
pub(crate) struct VersionsDialog {
    pub(crate) rows: Vec<VersionRow>,
    selected: Option<usize>,
    /// The row being named and the text typed so far.
    rename: Option<(usize, String)>,
}

impl VersionsDialog {
    pub(crate) fn new(rows: Vec<VersionRow>) -> Self {
        Self {
            rows,
            selected: None,
            rename: None,
        }
    }

    /// New rows after a rename or delete: the selection goes to the folder `select`, if any.
    pub(crate) fn reload(&mut self, rows: Vec<VersionRow>, select: Option<&Path>) {
        self.rows = rows;
        self.rename = None;
        self.selected =
            select.and_then(|path| self.rows.iter().position(|r| r.version.path == path));
    }

    /// Up / Down from the current row; from nothing, Down takes the first and Up the last.
    fn step(&mut self, down: bool) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = Some(match (self.selected, down) {
            (Some(i), true) => (i + 1).min(last),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        });
    }
}

/// `Today 14:30`, `Yesterday 21:05`, else `2026-12-08 21:05`, from a version's stamp
/// (`yyyymmdd-hhmmss`) and the two days (`yyyymmdd`).
pub(crate) fn date_text(stamp: &str, today: &str, yesterday: &str) -> String {
    let (day, time) = stamp.split_once('-').unwrap_or_default();
    let clock = format!("{}:{}", &time[0..2], &time[2..4]);
    if day == today {
        format!("Today {clock}")
    } else if day == yesterday {
        format!("Yesterday {clock}")
    } else {
        format!("{}-{}-{} {clock}", &day[0..4], &day[4..6], &day[6..8])
    }
}

/// Draws the dialog and returns what it asks for this frame. While a name is being typed the
/// list reads no keys and Escape ends only the typing.
pub(crate) fn draw_versions_dialog(
    ctx: &egui::Context,
    dialog: &mut VersionsDialog,
) -> Option<VersionsAction> {
    let renaming = dialog.rename.is_some();
    let (up, down, enter, delete, escape) = ctx.input(|i| {
        let pressed = |key| i.key_pressed(key);
        (
            pressed(egui::Key::ArrowUp),
            pressed(egui::Key::ArrowDown),
            pressed(egui::Key::Enter),
            pressed(egui::Key::Delete),
            pressed(egui::Key::Escape),
        )
    });
    let rename_key = !renaming && rename_shortcut_pressed(ctx);
    let mut action = None;
    let mut begin_rename = None;
    let mut scroll_to_selected = false;
    if escape {
        if !renaming {
            return Some(VersionsAction::Close);
        }
        dialog.rename = None;
    } else if !renaming {
        if (up || down) && !dialog.rows.is_empty() {
            dialog.step(down);
            scroll_to_selected = true;
        }
        match dialog.selected {
            Some(i) if enter => action = Some(VersionsAction::Revert(i)),
            Some(i) if delete => action = Some(VersionsAction::Delete(i)),
            Some(i) if rename_key => begin_rename = Some(i),
            _ => {}
        }
    }
    let mut rename = dialog.rename.take();
    let mut select = None;
    let selected = dialog.selected;
    let rows = &dialog.rows;
    modal_window(ctx, egui::Id::new("versions"), "Versions").show(ctx, |ui| {
        ui.set_width(LIST_WIDTH);
        egui::ScrollArea::vertical()
            .max_height(LIST_HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if rows.is_empty() {
                    ui.weak(texts::text("top_menu.revert_none"));
                }
                for (i, row) in rows.iter().enumerate() {
                    if i > 0 && !row.kept && rows[i - 1].kept {
                        ui.separator();
                    }
                    if let Some((_, text)) = rename.as_mut().filter(|(at, _)| *at == i) {
                        let id = egui::Id::new(("version_name", i));
                        // Asked for before the field exists, so its first frame takes the typing.
                        ui.memory_mut(|m| m.request_focus(id));
                        let field = flat_field(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(text)
                                    .id(id)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(NAME_MAX_CHARS),
                            )
                        });
                        let entered =
                            field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if entered && !text.trim().is_empty() {
                            action = Some(VersionsAction::Rename(i, text.trim().to_string()));
                        }
                        continue;
                    }
                    let response =
                        selectable_row(ui, selected == Some(i), true, |ui| draw_row(ui, row));
                    if scroll_to_selected && selected == Some(i) {
                        response.scroll_to_me(None);
                    }
                    let click = list_click(ui, egui::Id::new(("versions_row", i)), &response);
                    if rename_click(ui, click, &response) {
                        begin_rename = Some(i);
                    } else if response.clicked() {
                        select = Some(i);
                    }
                    response.context_menu_until_closed(|ui| {
                        let rename_entry = if row.kept {
                            "Rename"
                        } else {
                            "Rename and keep"
                        };
                        // not a pill: menu entry
                        if ui.button(rename_entry).clicked() {
                            begin_rename = Some(i);
                            ui.close();
                        }
                        // not a pill: menu entry
                        if ui.button("Delete").clicked() {
                            action = Some(VersionsAction::Delete(i));
                            ui.close();
                        }
                    });
                }
            });
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pill_button(ui, "Cancel").clicked() {
                action = Some(VersionsAction::Close);
            }
            if pill_button_enabled(ui, "Revert", selected.is_some()).clicked() {
                action = selected.map(VersionsAction::Revert);
            }
        });
    });
    if let Some(i) = begin_rename {
        let row = &dialog.rows[i];
        let text = if row.kept {
            row.label.clone()
        } else {
            String::new()
        };
        rename = Some((i, text));
        select = Some(i);
    }
    if matches!(action, Some(VersionsAction::Rename(..))) {
        rename = None;
    }
    dialog.rename = rename;
    dialog.selected = select.or(dialog.selected);
    action
}

/// The row's label at the left and its date at the right; the whole width answers a click.
fn draw_row(ui: &mut egui::Ui, row: &VersionRow) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let height = ui.fonts_mut(|f| f.row_height(&font)) + 4.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let color = ui.visuals().text_color();
    let inset = egui::vec2(4.0, 0.0);
    let ends = [
        (
            rect.left_center() + inset,
            egui::Align2::LEFT_CENTER,
            &row.label,
        ),
        (
            rect.right_center() - inset,
            egui::Align2::RIGHT_CENTER,
            &row.date,
        ),
    ];
    for (at, align, text) in ends {
        ui.painter().text(at, align, text, font.clone(), color);
    }
    response
}
