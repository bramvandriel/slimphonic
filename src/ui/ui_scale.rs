//! Settings > UI scale: the steps the screen holds and the main window's size. A command sent
//! in the frame that asks for a zoom is read at the old one: sizes here are in today's points.

use super::window_placement::{clamp_on_screen, monitor_rect};

pub(crate) const STEPS: [u16; 7] = [90, 100, 110, 125, 150, 175, 200];
/// The main window's size in points as it first opens.
pub(crate) const MAIN_SIZE: egui::Vec2 = egui::vec2(1100.0, 750.0);
/// The smallest window, in points, the app is laid out for.
const MIN_SIZE: egui::Vec2 = egui::vec2(1024.0, 600.0);

pub(crate) fn factor(step: u16) -> f32 {
    f32::from(step) / 100.0
}

/// Whether `step` is offered on a monitor of `monitor` points at the zoom `zoom`: 90 and 100
/// always, a larger one only while it leaves `MIN_SIZE` points. An unknown monitor offers all.
fn offered(step: u16, monitor: Option<egui::Vec2>, zoom: f32) -> bool {
    step <= 100
        || monitor.is_none_or(|m| {
            let at = m * zoom / factor(step);
            at.x + 0.5 >= MIN_SIZE.x && at.y + 0.5 >= MIN_SIZE.y
        })
}

/// The Settings menu's "UI scale" submenu; the step picked this frame.
pub(crate) fn menu(ui: &mut egui::Ui) -> Option<u16> {
    let zoom = ui.ctx().zoom_factor();
    let monitor = ui.ctx().input(|i| i.viewport().monitor_size);
    let current = (zoom * 100.0).round() as u16;
    let mut picked = None;
    crate::ui::widgets::submenu(ui, "UI scale", |ui| {
        for step in STEPS {
            // not a pill: menu entry
            let entry = egui::RadioButton::new(step == current, format!("{step} %"));
            let response = ui
                .add_enabled(offered(step, monitor, zoom), entry)
                .on_disabled_hover_text(crate::texts::text("top_menu.ui_scale_too_large"));
            if response.clicked() {
                picked = Some(step);
            }
        }
    });
    picked
}

/// Zooms to `step`. The main window keeps its pixels; if that leaves less than `MIN_SIZE`
/// points it grows to it, title bar included, on its monitor, unless maximised.
pub(crate) fn pick(ctx: &egui::Context, step: u16) {
    let min = MIN_SIZE * (factor(step) / ctx.zoom_factor());
    let grown = ctx.input(|i| {
        let info = i.viewport();
        let inner = info.inner_rect?;
        let outer = info.outer_rect.unwrap_or(inner);
        let fits = outer.width() >= min.x && outer.height() >= min.y;
        if fits || info.maximized == Some(true) {
            return None;
        }
        let monitor = info.monitor_size.map(|m| monitor_rect(m, outer));
        let size = outer.size().max(min);
        let size = monitor.map_or(size, |m| size.min(m.size()));
        let pos = monitor.map_or(outer.min, |m| clamp_on_screen(outer.min, size, m));
        Some((size - (outer.size() - inner.size()), pos))
    });
    if let Some((size, pos)) = grown {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
    }
    ctx.set_zoom_factor(factor(step));
}

/// Holds the saved step until the monitor is known and says whether it holds it.
const UNJUDGED: &str = "ui_scale_unjudged";

/// Applies the saved step at start.
pub(crate) fn install(ctx: &egui::Context, saved: u16) {
    ctx.set_zoom_factor(factor(saved));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(UNJUDGED), saved));
}

/// Call each main-window frame: once the monitor is known, falls back to the largest step it
/// holds, and sends the first size again if that changes it (the screen caps it).
pub(crate) fn judge_saved(ctx: &egui::Context) {
    let id = egui::Id::new(UNJUDGED);
    let Some(saved) = ctx.data(|d| d.get_temp::<u16>(id)) else {
        return;
    };
    // The first pass's monitor is still in the points from before the saved zoom.
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    let Some(monitor) = monitor.filter(|_| ctx.cumulative_pass_nr() > 0) else {
        return;
    };
    ctx.data_mut(|d| d.remove::<u16>(id));
    let zoom = ctx.zoom_factor();
    let fits = |&s: &u16| s <= saved && offered(s, Some(monitor), zoom);
    let step = STEPS.into_iter().rev().find(fits).unwrap_or(100);
    let asked = MAIN_SIZE * (factor(step) / zoom);
    let size = asked.min(monitor);
    if step != saved || size != asked {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.set_zoom_factor(factor(step));
    }
}

#[cfg(test)]
mod tests;
