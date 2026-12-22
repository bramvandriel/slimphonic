//! The light on the crop edge a press would grab, shared by the Tracks lanes' clips and
//! the piano roll's notes.

use eframe::egui;

/// The corner radius of a clip or note box, as its outline is drawn.
const CORNER: f32 = 2.0;

/// Draws the box `rect`'s own outline again in the light colour, clipped to its `left` or right
/// edge and to the straight part between the rounded corners: the same pixels as the outline at
/// every display scale, so only that edge's colour changes and it stays shorter than the Cut
/// line. A box with no straight part shows nothing.
pub(crate) fn paint_crop_edge(painter: &egui::Painter, rect: egui::Rect, left: bool) {
    let (top, bottom) = (rect.top() + CORNER, rect.bottom() - CORNER);
    let (x0, x1) = if left {
        (rect.left() - 1.0, rect.left() + 2.0)
    } else {
        (rect.right() - 2.0, rect.right() + 1.0)
    };
    if top >= bottom {
        return;
    }
    let edge = egui::Rect::from_x_y_ranges(x0..=x1, top..=bottom).intersect(painter.clip_rect());
    let stroke = egui::Stroke::new(
        crate::theme::BORDER_WIDTH,
        crate::theme::palette().selection_stroke, // line, not a border: the crop edge's light
    );
    painter
        .with_clip_rect(edge)
        .rect_stroke(rect, CORNER, stroke, egui::StrokeKind::Inside);
}
