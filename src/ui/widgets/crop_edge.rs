//! The light line on the crop edge a press would grab, shared by the Tracks lanes' clips and
//! the piano roll's notes.

use eframe::egui;

/// The corner radius of a clip or note box; the line keeps clear of it.
const CORNER: f32 = 2.0;

/// Paints the crop line just inside the `left` or right edge of the box `rect`: 2 px wide,
/// centred, at least `CORNER` + 1 px and 15 % of the height from each end, so it touches no
/// rounded corner and is not mistaken for the Cut tool's full-height line; a box too low for
/// that keeps a centred line of 40 % of its height.
pub(crate) fn paint_crop_edge(painter: &egui::Painter, rect: egui::Rect, left: bool) {
    let height = rect.height();
    let inset = (CORNER + 1.0).max(height * 0.15);
    let half = (height - 2.0 * inset).max(height * 0.4) / 2.0;
    let x = if left {
        rect.left() + 1.0
    } else {
        rect.right() - 1.0
    };
    let middle = rect.center().y;
    let stroke = egui::Stroke::new(2.0_f32, crate::theme::palette().selection_stroke); // line, not a border: the crop edge's light
    painter.vline(x, (middle - half)..=(middle + half), stroke);
}
