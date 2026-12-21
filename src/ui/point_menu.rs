//! The menu on a free-drawn curve point (where the control scheme's right-click means the
//! menu): "Set value…" types the point's value in its axis's unit, "Delete" removes an
//! interior point. One widget for every curve: `edit_curve_points` (the automation editor,
//! the Wummsgeber's and LFO-macher's curves) and the lane gestures on placed automation
//! clips both open it and apply its outcome.

use super::widgets::{apply_menu_style, flat_field, menu_dismissed};
use eframe::egui;
use std::rc::Rc;

/// Text to a value, `None` when it is not one.
type ParseValue = dyn Fn(&str) -> Option<f32>;

/// What a curve's values are called when typed: its range and the text mapping both ways.
/// Also where a dragged value lands while snapping; `EditorProfile` builds the tempo and
/// adjustment axes (BPM, a factor), every other curve types percent.
#[derive(Clone)]
pub(crate) struct ValueAxis {
    pub(crate) min: f32,
    pub(crate) max: f32,
    to_text: Rc<dyn Fn(f32) -> String>,
    from_text: Rc<ParseValue>,
    /// A value, and whether the Snap toggle is acting, to the value it lands on.
    snap: Rc<dyn Fn(f32, bool) -> f32>,
}

impl ValueAxis {
    pub(crate) fn new(
        min: f32,
        max: f32,
        to_text: impl Fn(f32) -> String + 'static,
        from_text: impl Fn(&str) -> Option<f32> + 'static,
    ) -> Self {
        Self {
            min,
            max,
            to_text: Rc::new(to_text),
            from_text: Rc::new(from_text),
            snap: Rc::new(super::automation_ui::snap_value),
        }
    }

    /// This axis with its own snap in place of the ten-step grid over 0..100.
    pub(crate) fn with_snap(mut self, snap: impl Fn(f32, bool) -> f32 + 'static) -> Self {
        self.snap = Rc::new(snap);
        self
    }

    pub(crate) fn snap(&self, value: f32, snapping: bool) -> f32 {
        (self.snap)(value, snapping)
    }

    /// Values `min..=max` typed as percent of `full_scale` (a 0..1 curve: `percent(0, 1, 1)`;
    /// a bipolar -1..1 one: `percent(-1, 1, 1)`, so -1 reads -100).
    pub(crate) fn percent(min: f32, max: f32, full_scale: f32) -> Self {
        Self::new(
            min,
            max,
            move |v| {
                let text = format!("{:.2}", v / full_scale * 100.0);
                text.trim_end_matches('0').trim_end_matches('.').to_string()
            },
            move |text| {
                let number = text
                    .trim()
                    .trim_end_matches('%')
                    .trim()
                    .parse::<f32>()
                    .ok()?;
                number.is_finite().then_some(number / 100.0 * full_scale)
            },
        )
    }

    pub(crate) fn text(&self, value: f32) -> String {
        (self.to_text)(value)
    }

    /// The value `text` names, clamped to the axis; `None` if it is not a number.
    pub(crate) fn parse(&self, text: &str) -> Option<f32> {
        (self.from_text)(text).map(|v| v.clamp(self.min, self.max))
    }
}

/// An open point menu: where, on which point, and the type-in text once "Set value…" was
/// picked. `clip_id` names the library clip when a lane opened it.
#[derive(Clone, Debug)]
pub(crate) struct PointMenu {
    pub(crate) pos: egui::Pos2,
    pub(crate) point_id: u64,
    pub(crate) clip_id: Option<u64>,
    /// First and last points cannot be deleted.
    pub(crate) interior: bool,
    pub(crate) typing: Option<String>,
    /// The type-in box takes focus on its first frame.
    focus_pending: bool,
}

impl PointMenu {
    pub(crate) fn new(
        pos: egui::Pos2,
        point_id: u64,
        clip_id: Option<u64>,
        interior: bool,
    ) -> Self {
        Self {
            pos,
            point_id,
            clip_id,
            interior,
            typing: None,
            focus_pending: false,
        }
    }

    /// Goes straight to the type-in box holding `text` (what "Set value…" does).
    pub(crate) fn start_typing(&mut self, text: String) {
        self.typing = Some(text);
        self.focus_pending = true;
    }
}

/// What the menu did this frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum PointMenuOutcome {
    /// Still open (or typing).
    Open,
    /// Dismissed, or a bad entry: nothing changes.
    Closed,
    SetValue(f32),
    Delete,
}

/// Draws the menu (or, after "Set value…", the type-in box) for a point whose value is
/// `current`. Enter applies the text, Escape or a press elsewhere closes.
pub(crate) fn draw_point_menu(
    ctx: &egui::Context,
    id: egui::Id,
    menu: &mut PointMenu,
    current: f32,
    axis: &ValueAxis,
) -> PointMenuOutcome {
    if let Some(buf) = menu.typing.as_mut() {
        return draw_type_in(ctx, id, menu.pos, buf, &mut menu.focus_pending, axis);
    }
    let mut outcome = PointMenuOutcome::Open;
    let mut start_typing = false;
    let area = egui::Area::new(id.with("menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(menu.pos)
        .show(ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                apply_menu_style(ui.style_mut());
                ui.set_min_width(90.0);
                // not a pill: menu entry
                if ui.button("Set value\u{2026}").clicked() {
                    start_typing = true;
                }
                // not a pill: menu entry
                if menu.interior && ui.button("Delete").clicked() {
                    outcome = PointMenuOutcome::Delete;
                }
            });
        });
    if start_typing {
        menu.start_typing(axis.text(current));
    } else if outcome == PointMenuOutcome::Open && menu_dismissed(ctx, area.response.rect) {
        outcome = PointMenuOutcome::Closed;
    }
    outcome
}

fn draw_type_in(
    ctx: &egui::Context,
    id: egui::Id,
    pos: egui::Pos2,
    buf: &mut String,
    focus_pending: &mut bool,
    axis: &ValueAxis,
) -> PointMenuOutcome {
    let mut outcome = PointMenuOutcome::Open;
    egui::Area::new(id.with("type_in"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let field = flat_field(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(buf).desired_width(56.0))
                });
                if std::mem::take(focus_pending) {
                    field.request_focus();
                    return;
                }
                let (enter, escape) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::Enter),
                        i.key_pressed(egui::Key::Escape),
                    )
                });
                if escape {
                    outcome = PointMenuOutcome::Closed;
                } else if field.lost_focus() {
                    outcome = match axis.parse(buf).filter(|_| enter) {
                        Some(value) => PointMenuOutcome::SetValue(value),
                        None => PointMenuOutcome::Closed,
                    };
                }
            });
        });
    outcome
}

#[cfg(test)]
mod tests;
