//! A row of text led by an icon: a font glyph, or a drawn one laid out beside the text.

use super::*;
use crate::ui::file_browser::{row_text_color, truncating_label};
use crate::ui::icons::{self, RowIcon};

/// `icon`, then `text` truncated to the row, as one response with `sense`. A drawn icon is a
/// square as tall as the text line, in the text's colour.
pub(crate) fn icon_label(
    ui: &mut egui::Ui,
    icon: impl Into<RowIcon>,
    text: &str,
    sense: egui::Sense,
) -> egui::Response {
    icon_label_after(ui, "", icon, text, sense)
}

/// [`icon_label`] with `lead` (a fold arrow and its space) before the icon.
pub(crate) fn icon_label_after(
    ui: &mut egui::Ui,
    lead: &str,
    icon: impl Into<RowIcon>,
    text: &str,
    sense: egui::Sense,
) -> egui::Response {
    let icon = match icon.into() {
        RowIcon::Glyph(glyph) => {
            return truncating_label(ui, format!("{lead}{glyph} {text}"), sense)
        }
        RowIcon::Painted(icon) => icon,
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let side = ui.fonts_mut(|f| f.row_height(&font));
    let format = egui::TextFormat::simple(font.clone(), egui::Color32::PLACEHOLDER);
    let lead_width = ui.fonts_mut(|f| {
        f.layout_no_wrap(lead.to_string(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    });
    let mut job = egui::text::LayoutJob::default();
    job.append(lead, 0.0, format.clone());
    job.append(text, side * 1.3, format);
    let response = truncating_label(ui, job, sense);
    if ui.is_rect_visible(response.rect) {
        let at = egui::pos2(response.rect.left() + lead_width, response.rect.center().y);
        let rect =
            egui::Rect::from_center_size(at + egui::vec2(side / 2.0, 0.0), egui::Vec2::splat(side));
        icons::paint_icon(
            ui.painter(),
            rect,
            icon,
            row_text_color(ui, &response, sense),
        );
    }
    response
}
