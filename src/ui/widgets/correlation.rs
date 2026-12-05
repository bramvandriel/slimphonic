//! The bar that draws the stereo correlation reading.

use eframe::egui;

pub(crate) const CORRELATION_MARKER_SIZE: egui::Vec2 = egui::vec2(3.0, 10.0);
const TRACK_HEIGHT: f32 = 2.0;
const DIMMED: f32 = 0.4;

/// A thin track from -1 to +1 with ticks at the ends and the centre, a fill from the centre to
/// the marker, in `colour`, dimmed while a side is silent (`active` false).
pub(crate) fn correlation_bar(
    ui: &mut egui::Ui,
    strip: egui::Rect,
    value: f32,
    active: bool,
    colour: egui::Color32,
) {
    let fade = |color: egui::Color32| {
        if active {
            color
        } else {
            color.gamma_multiply(DIMMED)
        }
    };
    let painter = ui.painter_at(strip);
    let (left, right) = (
        strip.left() + CORRELATION_MARKER_SIZE.x,
        strip.right() - CORRELATION_MARKER_SIZE.x,
    );
    let middle = strip.center();
    let track = egui::Rect::from_x_y_ranges(
        left..=right,
        middle.y - TRACK_HEIGHT / 2.0..=middle.y + TRACK_HEIGHT / 2.0,
    );
    painter.rect_filled(track, 0.0, ui.visuals().extreme_bg_color);
    let tick = ui.visuals().weak_text_color().gamma_multiply(DIMMED);
    for x in [left, middle.x, right] {
        // line, not a border: a tick on the correlation track
        painter.vline(x, strip.y_range(), egui::Stroke::new(1.0_f32, tick));
    }
    let x = middle.x + value * (right - left) / 2.0;
    let fill = egui::Rect::from_x_y_ranges(x.min(middle.x)..=x.max(middle.x), track.y_range());
    painter.rect_filled(fill, 0.0, fade(colour.gamma_multiply(0.5)));
    let marker = egui::Rect::from_center_size(egui::pos2(x, middle.y), CORRELATION_MARKER_SIZE);
    painter.rect_filled(marker, 0.0, fade(colour));
}
