//! The Stereo pane: per band (Low, Mid, High) a width bar for the song and one for the
//! reference, 0 (mono) to 1 (all side) over the newest 3 s, then a correlation bar each.

use eframe::egui;

use super::MeterBridgeView;
use crate::ui::widgets::correlation_bar;

const ROW_HEIGHT: f32 = 16.0;
/// Under the lowest Corr bar.
const BOTTOM_AIR: f32 = 6.0;
const LABEL_WIDTH: f32 = 34.0;
const NUMBER_WIDTH: f32 = 34.0;
const BAND_NAMES: [&str; 3] = ["Low", "Mid", "High"];
const WIDTH_HELP: &str = "Width: side energy over mid plus side energy, 0 is mono";
const CORRELATION_HELP: &str = "Correlation: +1 is mono, 0 is wide, below 0 cancels in mono";

pub(super) fn draw(ui: &mut egui::Ui, view: &MeterBridgeView) {
    for (band, name) in BAND_NAMES.iter().enumerate() {
        for (i, (colour, readings)) in view.sides().enumerate() {
            let width = readings.width[band];
            let (rect, response) = row(ui);
            if i == 0 {
                label(ui, rect, egui::Align2::LEFT_CENTER, name);
            }
            let track = bar_rect(rect);
            let painter = ui.painter_at(rect);
            painter.rect_filled(track, 0.0, ui.visuals().extreme_bg_color);
            if let Some(w) = width {
                let fill = track.with_max_x(track.left() + w * track.width());
                painter.rect_filled(fill, 0.0, colour.gamma_multiply(0.7));
            }
            let shown = width.map_or("–".to_string(), |w| format!("{w:.2}"));
            label(ui, rect, egui::Align2::RIGHT_CENTER, &shown);
            response.on_hover_text(WIDTH_HELP);
        }
    }
    for (i, (colour, readings)) in view.sides().enumerate() {
        let (rect, response) = row(ui);
        if i == 0 {
            label(ui, rect, egui::Align2::LEFT_CENTER, "Corr.");
        }
        let strip = bar_rect(rect).expand2(egui::vec2(0.0, 2.0));
        let value = readings.correlation;
        correlation_bar(ui, strip, value.unwrap_or(0.0), value.is_some(), colour);
        response.on_hover_text(CORRELATION_HELP);
    }
    ui.add_space(BOTTOM_AIR);
}

/// Small weak text at the `align` edge of `rect`.
fn label(ui: &egui::Ui, rect: egui::Rect, align: egui::Align2, text: &str) {
    ui.painter_at(rect).text(
        align.pos_in_rect(&rect),
        align,
        text,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    );
}

fn row(ui: &mut egui::Ui) -> (egui::Rect, egui::Response) {
    ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT),
        egui::Sense::hover(),
    )
}

/// The bar between the label and the number.
fn bar_rect(row: egui::Rect) -> egui::Rect {
    let bar = egui::Rect::from_x_y_ranges(
        row.left() + LABEL_WIDTH..=row.right() - NUMBER_WIDTH,
        row.y_range(),
    );
    bar.shrink2(egui::vec2(0.0, 1.0))
}
