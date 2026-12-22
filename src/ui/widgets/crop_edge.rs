//! The light line on the crop edge a press would grab, shared by the Tracks lanes' clips and
//! the piano roll's notes.

use eframe::egui;

/// The corner radius of a clip or note box; the line starts below it.
const CORNER: f32 = 2.0;

/// Paints the crop line exactly over the `left` or right edge of the box `rect`'s own outline
/// (inside-stroked, `BORDER_WIDTH` wide), along its straight part between the rounded corners,
/// so only that edge's colour changes and it stays shorter than the Cut line. A box too low
/// for a straight part shows nothing.
pub(crate) fn paint_crop_edge(painter: &egui::Painter, rect: egui::Rect, left: bool) {
    let width = crate::theme::BORDER_WIDTH;
    let x = if left {
        rect.left() + width / 2.0
    } else {
        rect.right() - width / 2.0
    };
    let (top, bottom) = (rect.top() + CORNER, rect.bottom() - CORNER);
    if top < bottom {
        let stroke = egui::Stroke::new(width, crate::theme::palette().selection_stroke); // line, not a border: the crop edge's light
        painter.vline(x, top..=bottom, stroke);
    }
}
