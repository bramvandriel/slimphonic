//! The shortcuts help window every editor shares (F1): groups of rows, the
//! keys column through `controls::shortcut_keys`, so a row in braces reads
//! the current scheme's binding. Closes on Esc, its own close button, or a
//! click outside once it has been open for a frame.

use eframe::egui;

/// One help table: groups of `(keys, what it does)` rows; `keys` may be a
/// brace token (`{select}`, `{copy}`, ...) for a scheme-dependent gesture.
pub(crate) type ShortcutGroups =
    &'static [(&'static str, &'static [(&'static str, &'static str)])];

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
    let response = egui::Window::new(title)
        .id(egui::Id::new((salt, "shortcuts_window")))
        .order(crate::ui::widgets::DIALOG_ORDER)
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_width(460.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (group, rows) in groups {
                    ui.label(egui::RichText::new(*group).strong());
                    egui::Grid::new((salt, "shortcut_group", *group))
                        .num_columns(2)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for (keys, desc) in rows.as_ref() {
                                ui.label(
                                    egui::RichText::new(crate::controls::shortcut_keys(
                                        keys.as_ref(),
                                    ))
                                    .monospace(),
                                );
                                ui.label(desc.as_ref());
                                ui.end_row();
                            }
                        });
                    ui.add_space(8.0);
                }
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
