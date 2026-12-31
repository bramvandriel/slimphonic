//! Tutorial mode's webcam picture over the Master pane: paint only, never a widget or a layer,
//! so every click, drag and key reaches the Master under it. It fades while the pointer is near.

use crate::app_state::Tutorial;
use crate::ui::pace;
use eframe::egui;
use std::time::Duration;

/// How near the pointer comes before the picture goes, in points.
const REACH: f32 = 40.0;

/// Whether the pointer is near the picture, and whether a drag keeps it away: one that began
/// near it, or a carried cable. A pointer outside the window is away.
pub(super) fn near_and_held(
    picture: egui::Rect,
    window: egui::Rect,
    pointer: Option<egui::Pos2>,
    press_origin: Option<egui::Pos2>,
    carried_cable: bool,
) -> (bool, bool) {
    let close = |p: egui::Pos2| picture.distance_to_pos(p) <= REACH;
    let near = pointer.is_some_and(|p| window.contains(p) && close(p));
    (near, carried_cable || press_origin.is_some_and(close))
}

/// The part of a picture of `size` that fills `rect` without stretching, as texture
/// coordinates.
fn cover_uv(rect: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let have = size.x / size.y;
    let want = rect.width() / rect.height();
    let part = if have > want {
        egui::vec2(want / have, 1.0)
    } else {
        egui::vec2(1.0, have / want)
    };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), part)
}

/// Paints the picture at the top of the Master `pane`, after everything in it. Returns its top
/// edge while it shows, which the cables stop at.
pub(super) fn draw(
    ui: &egui::Ui,
    tutorial: &mut Tutorial,
    pane: egui::Rect,
    carried_cable: bool,
) -> Option<f32> {
    if !tutorial.has_picture() {
        return None;
    }
    let ctx = ui.ctx();
    let height = pane.height().min(pane.width() * 0.75);
    let rect = egui::Rect::from_min_size(pane.min, egui::vec2(pane.width(), height));
    let (now, pointer, press_origin) =
        ctx.input(|i| (i.time, i.pointer.latest_pos(), i.pointer.press_origin()));
    let (near, held) = near_and_held(
        rect,
        ctx.content_rect(),
        pointer,
        press_origin,
        carried_cable,
    );
    let alpha = tutorial.fade.step(now, near, held);
    match tutorial.fade.next_frame_in(now) {
        Some(wait) if wait <= 0.0 => pace::keep_moving(ctx, pace::Pace::Motion),
        Some(wait) => {
            let predicted_dt = ctx.input(|i| i.predicted_dt);
            let wait = Duration::from_secs_f64(wait);
            ctx.request_repaint_after(pace::repaint_delay_for(wait, predicted_dt));
        }
        None => {}
    }
    if alpha <= 0.0 {
        return None;
    }
    let texture = tutorial.texture(ctx, now)?;
    let rounding = egui::CornerRadius::same(crate::ui::widgets::PANE_ROUNDING as u8);
    let tint = egui::Color32::WHITE.gamma_multiply(alpha);
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, rounding, tint)
            .with_texture(texture.id(), cover_uv(rect, texture.size_vec2())),
    );
    Some(rect.top())
}
