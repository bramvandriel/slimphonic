//! The shortcuts help window every editor shares (F1): groups of rows, the
//! keys column through `controls::shortcut_keys`, so a row in braces reads
//! the current scheme's binding. Closes on Esc, its own close button, or a
//! click outside once it has been open for a frame.

use crate::platform::os::Os;
use eframe::egui;

/// One help table: groups of `(keys, what it does)` rows; `keys` may be a
/// brace token (`{select}`, `{copy}`, ...) for a scheme-dependent gesture.
pub(crate) type ShortcutGroups =
    &'static [(&'static str, &'static [(&'static str, &'static str)])];

/// The window's width: at most 70 % of the app and 1400 px (Bram, 2026-12-13).
const MAX_WIDTH: f32 = 1400.0;
/// What the window frame, its margins and the scroll bar take off the text's width.
const FRAME_AND_SCROLLBAR: f32 = 40.0;
/// The title bar's height, off the window's 80 % of the app's height.
const TITLE_BAR: f32 = 40.0;
const COLUMN_GAP: f32 = 16.0;

/// Draws the help window `title` for `groups` while `open` (a `ShortcutGroups`, or rows built
/// at run time); `salt` keeps one window's state apart from another's.
pub(crate) fn shortcuts_window<R, K, D>(
    ctx: &egui::Context,
    salt: &str,
    title: &str,
    open: &mut bool,
    groups: &[(&str, R)],
) where
    R: AsRef<[(K, D)]>,
    K: AsRef<str>,
    D: AsRef<str>,
{
    // Whether the window was already open last frame; gates the
    // click-outside check so the click that just opened it doesn't also
    // close it.
    let state_id = egui::Id::new((salt, "shortcuts_open_last_frame"));
    let was_open_last_frame: bool = ctx.data(|d| d.get_temp(state_id)).unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(state_id, *open));

    if !*open {
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return;
    }
    let screen = ctx.content_rect();
    let max_width = (0.7 * screen.width()).min(MAX_WIDTH) - FRAME_AND_SCROLLBAR;
    let max_height = 0.8 * screen.height() - TITLE_BAR;
    let response = egui::Window::new(title)
        .id(egui::Id::new((salt, "shortcuts_window")))
        .order(crate::ui::widgets::DIALOG_ORDER)
        .open(open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            // Room for the whole limit: a window that cannot be resized would stay at egui's
            // default width. It still shrinks to its text.
            ui.set_max_width(max_width);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .show(ui, |ui| {
                    egui::Grid::new((salt, "shortcuts"))
                        .num_columns(2)
                        // Each column gets at most half of the limit, so both always fit.
                        .max_col_width((max_width - COLUMN_GAP) / 2.0)
                        .spacing([COLUMN_GAP, 4.0])
                        .show(ui, |ui| {
                            for (i, (group, rows)) in groups.iter().enumerate() {
                                if i > 0 {
                                    ui.end_row();
                                }
                                ui.label(egui::RichText::new(*group).strong());
                                ui.end_row();
                                for (keys, desc) in rows.as_ref() {
                                    ui.label(
                                        egui::RichText::new(crate::controls::shortcut_keys(
                                            keys.as_ref(),
                                        ))
                                        .monospace(),
                                    );
                                    ui.label(Os::CURRENT.key_names(desc.as_ref()));
                                    ui.end_row();
                                }
                            }
                        });
                });
        });
    // Dismiss on a click outside, once open for at least one frame.
    if was_open_last_frame {
        if let Some(response) = response {
            let clicked_outside = ctx.input(|i| i.pointer.any_click())
                && ctx
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|pos| !response.response.rect.contains(pos));
            if clicked_outside {
                *open = false;
            }
        }
    }
}
