//! A vertical level bar: a track from `range.0` at the bottom to `range.1` at the top, filled up
//! to the value, with an optional tick line (the Loudness pane's two bars: short-term loudness
//! filled, integrated loudness the tick).

use eframe::egui;

const TICK_WIDTH: f32 = 2.0;

/// `size` is the whole bar; a `None` value leaves the track empty. Values past the range clamp.
pub(crate) fn level_bar(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    range: (f32, f32),
    value: Option<f32>,
    tick: Option<f32>,
    colour: egui::Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    let y_of = |v: f32| {
        let fraction = ((v - range.0) / (range.1 - range.0)).clamp(0.0, 1.0);
        rect.bottom() - fraction * rect.height()
    };
    if let Some(v) = value {
        let fill = egui::Rect::from_x_y_ranges(rect.x_range(), y_of(v)..=rect.bottom());
        painter.rect_filled(fill, 0.0, colour.gamma_multiply(0.7));
    }
    if let Some(t) = tick {
        // line, not a border: the integrated value's mark across the bar
        painter.hline(
            rect.x_range(),
            y_of(t),
            egui::Stroke::new(TICK_WIDTH, ui.visuals().strong_text_color()),
        );
    }
    response
}
