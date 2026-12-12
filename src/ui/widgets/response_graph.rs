//! A log-frequency response graph with one two-axis handle; the caller owns the curve and what a
//! drag changes (the Flanger's and the Phaser's panels).

use eframe::egui;

use super::HANDLE_GRAB;
use super::{drag_axis_value, drag_point_2d, fine_scale, mark_right_click_taken, paint_handle};
use crate::theme;
use crate::ui::parametric_eq_ui::{draw_freq_grid, x_to_freq};

/// What the graph asks its caller to change.
pub(crate) enum GraphEdit {
    /// New frequency (Hz) and height (fraction of the half height, 0 at the middle), each only
    /// when that axis moved, so a vertical drag never rewrites x through a round trip.
    Drag {
        hz: Option<f32>,
        height: Option<f32>,
    },
    /// A secondary click.
    Reset,
}

/// `handle` and `curve` map the graph's rect to the handle's position and the curve's points.
pub(crate) fn response_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    hover: &str,
    handle: impl Fn(egui::Rect) -> egui::Pos2,
    curve: impl FnOnce(egui::Rect) -> Vec<egui::Pos2>,
    mut edit: impl FnMut(GraphEdit),
) {
    // Per view: the box and an open editor window each keep their own grabbed handle.
    let id = id.with(ui.id());
    let response = ui
        .allocate_response(size, egui::Sense::click_and_drag())
        .on_hover_text(hover);
    let rect = response.rect;
    let at = handle(rect);
    let grabbed = drag_point_2d(ui, id, rect, HANDLE_GRAB, std::iter::once(((), at)));
    if grabbed.is_some() && response.dragged_by(egui::PointerButton::Primary) {
        let delta = response.drag_delta() * fine_scale(ui);
        let hz = (delta.x != 0.0).then(|| {
            drag_axis_value(at.x, delta.x, rect.left()..=rect.right(), |sx| {
                x_to_freq(sx, rect)
            })
        });
        let height = (delta.y != 0.0).then(|| {
            let y = drag_axis_value(at.y, delta.y, rect.top()..=rect.bottom(), |sy| sy);
            (rect.center().y - y) / (rect.height() / 2.0)
        });
        edit(GraphEdit::Drag { hz, height });
    }
    if response.secondary_clicked() {
        mark_right_click_taken(ui.ctx());
        edit(GraphEdit::Reset);
    }

    let visuals = ui.visuals().clone();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    draw_freq_grid(&painter, rect, &visuals, false);
    painter.add(egui::Shape::line(
        curve(rect),
        egui::Stroke::new(2.0_f32, theme::palette().clip_fill), // line, not a border: the response curve
    ));
    paint_handle(
        &painter,
        handle(rect),
        theme::palette().clip_fill,
        visuals.strong_text_color(),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(
            theme::BORDER_WIDTH,
            visuals.weak_text_color().gamma_multiply(0.5),
        ),
        egui::StrokeKind::Inside,
    );
}
