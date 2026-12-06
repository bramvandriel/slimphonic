//! The filter / search field: a `flat_field` text box with a small X at its right edge that
//! empties it.

use eframe::egui;

use super::flat_field;

/// What [`filter_field`] reports.
pub(crate) struct FilterFieldResponse {
    /// The text edit's response; `changed()` is also set when the X or Escape emptied it.
    pub(crate) response: egui::Response,
    /// The X or Escape emptied the text this frame.
    pub(crate) cleared: bool,
}

/// A `hint`ed single-line field `width` wide. One `flat_field` face: the X is painted over the
/// text edit's own right margin, so the field's rect and its hover square are the same with or
/// without it, and the X shows only while there is text. Escape in the focused field empties it
/// and is consumed; in an empty field it is left to whoever else wants it.
pub(crate) fn filter_field(
    ui: &mut egui::Ui,
    text: &mut String,
    hint: &str,
    width: f32,
) -> FilterFieldResponse {
    let side = ui.spacing().interact_size.y;
    let mut cleared = false;
    let mut margin = egui::Margin::symmetric(4, 2);
    margin.right += side as i8;
    let response = flat_field(ui, |ui| {
        let id = ui.next_auto_id();
        // egui drops the keyboard from a field at the frame's start when Escape is down, so
        // the last frame's focus says whether the Escape was this field's.
        let had_focus_key = id.with("had_focus");
        let had_focus = ui
            .data(|d| d.get_temp::<bool>(had_focus_key))
            .unwrap_or(false);
        let escape = had_focus
            && !text.is_empty()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut response = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .margin(margin)
                .desired_width(width),
        );
        let x_rect = egui::Rect::from_min_size(
            egui::pos2(response.rect.right() - side, response.rect.top()),
            egui::vec2(side, response.rect.height()),
        );
        let x = if text.is_empty() {
            None
        } else {
            Some(ui.interact(x_rect, id.with("clear"), egui::Sense::click()))
        };
        if let Some(x) = &x {
            let visuals = ui.visuals();
            let color = if x.hovered() {
                visuals.text_color()
            } else {
                visuals.weak_text_color()
            };
            let arm = side * 0.14;
            let stroke = egui::Stroke::new(crate::theme::BORDER_WIDTH, color);
            let c = x_rect.center();
            for sign in [-1.0, 1.0] {
                ui.painter().line_segment(
                    [
                        c + egui::vec2(-arm, -arm * sign),
                        c + egui::vec2(arm, arm * sign),
                    ],
                    stroke,
                );
            }
        }
        if escape || x.is_some_and(|x| x.clicked()) {
            text.clear();
            response.mark_changed();
            response.request_focus();
            cleared = true;
        }
        let focused = response.has_focus() || cleared;
        ui.data_mut(|d| d.insert_temp(had_focus_key, focused));
        response
    });
    FilterFieldResponse { response, cleared }
}
