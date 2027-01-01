//! A scrollbar bound to one plugin param: a pill in a dark gutter, no
//! border, horizontal or vertical. Stepped (one pill position per entry,
//! a click or drag snaps to an entry, the wheel steps one entry per
//! notch) or continuous (the pill runs over the whole range, 0 at the
//! left or bottom). Either way a double-click resets to the default, like
//! a knob.
//!
//! Every edit goes the way a knob's does (`param_widget`): a drag
//! marks the control user-controlled on both edges, each change goes
//! through `parameters::apply_user_edit`, so automation is latched and the
//! editor window's param undo sees one gesture from press to release.
//! Not `timeline::draw_span_scrollbar`, which pans a view by its own
//! state rather than setting a param.

use eframe::egui;

use super::{claim_wheel, drawn, param_widget, value_scroll};
use crate::effects::EffectControl;

/// The gutter's thickness: the pill's too.
pub(crate) const SCROLLBAR_THICKNESS: f32 = 8.0;
/// The shortest a pill gets, so a long list still leaves something to
/// grab.
const MIN_PILL_LENGTH: f32 = 2.0 * SCROLLBAR_THICKNESS;
/// How much a continuous bar moves per point of wheel delta, as a share
/// of its range: the knob's rate (`knob_at_rect`).
const WHEEL_SHARE_PER_POINT: f32 = 0.1 / 100.0;
/// The gutter's fill: the scope screen's and the knob face's black, so
/// the display and its two bars read as one instrument.
pub(crate) const GUTTER_FILL: egui::Color32 = egui::Color32::BLACK;
/// How far apart a double-click's two presses may land to reset.
const DOUBLE_CLICK_SLOP: f32 = 4.0;
/// The pill at rest, as a share of the accent's brightness.
const PILL_REST_DIM: f32 = 0.55;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollAxis {
    Horizontal,
    Vertical,
}

/// What the bar sets: one of `labels` (the param's whole steps from its
/// minimum), or any value in the range.
#[derive(Clone, Copy)]
pub(crate) enum ScrollSteps<'a> {
    Stepped(&'a [&'a str]),
    Continuous,
}

/// The pill's place in a gutter, along the bar's axis (0 = the left or
/// bottom end, in points from that end).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PillGeometry {
    pub(crate) length: f32,
    pub(crate) start: f32,
}

/// Where the pill sits for `t` (0..1) in a gutter `track` long holding
/// `entries` steps (`None`: continuous).
pub(crate) fn pill_geometry(track: f32, entries: Option<usize>, t: f32) -> PillGeometry {
    let length = match entries {
        Some(n) if n > 0 => track / n as f32,
        _ => 0.0,
    }
    .max(MIN_PILL_LENGTH)
    .min(track);
    PillGeometry {
        length,
        start: t.clamp(0.0, 1.0) * (track - length),
    }
}

/// The `t` (0..1) that puts the pill's start at `pill_start` (from the
/// gutter's left or bottom end).
fn t_at(track: f32, length: f32, pill_start: f32) -> f32 {
    let travel = track - length;
    if travel <= 0.0 {
        0.0
    } else {
        (pill_start / travel).clamp(0.0, 1.0)
    }
}

/// `ctrl` at value `v` as a pill position, 0..1.
fn t_of(ctrl: &EffectControl, entries: Option<usize>, v: f32) -> f32 {
    let (min, max) = (ctrl.min(), ctrl.max());
    match entries {
        Some(n) if n > 1 => ((v - min).round() / (n - 1) as f32).clamp(0.0, 1.0),
        Some(_) => 0.0,
        None if max > min => ((v - min) / (max - min)).clamp(0.0, 1.0),
        None => 0.0,
    }
}

/// The value at pill position `t`: a whole step for a stepped bar.
fn value_at(ctrl: &EffectControl, entries: Option<usize>, t: f32) -> f32 {
    let (min, max) = (ctrl.min(), ctrl.max());
    match entries {
        Some(n) if n > 1 => (min + (t * (n - 1) as f32).round()).min(max),
        Some(_) => min,
        None => min + t * (max - min),
    }
}

/// A position's distance along the bar from its left or bottom end.
fn along(axis: ScrollAxis, rect: egui::Rect, pos: egui::Pos2) -> f32 {
    match axis {
        ScrollAxis::Horizontal => pos.x - rect.left(),
        ScrollAxis::Vertical => rect.bottom() - pos.y,
    }
}

fn track_length(axis: ScrollAxis, rect: egui::Rect) -> f32 {
    match axis {
        ScrollAxis::Horizontal => rect.width(),
        ScrollAxis::Vertical => rect.height(),
    }
}

/// The pill's rect in `rect`.
fn pill_rect(axis: ScrollAxis, rect: egui::Rect, pill: PillGeometry) -> egui::Rect {
    match axis {
        ScrollAxis::Horizontal => egui::Rect::from_min_size(
            egui::pos2(rect.left() + pill.start, rect.top()),
            egui::vec2(pill.length, rect.height()),
        ),
        ScrollAxis::Vertical => egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.bottom() - pill.start - pill.length),
            egui::vec2(rect.width(), pill.length),
        ),
    }
}

/// Draws the bar over `rect` (allocated by the caller) and lands its
/// edits on `ctrl`. `describe` names a continuous value for the hover
/// text; a stepped bar shows its current entry's label.
pub(crate) fn control_pill_scrollbar(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    ctrl: &EffectControl,
    axis: ScrollAxis,
    steps: ScrollSteps<'_>,
    describe: impl Fn(f32) -> String,
) -> egui::Response {
    let entries = match steps {
        ScrollSteps::Stepped(labels) => Some(labels.len()),
        ScrollSteps::Continuous => None,
    };
    param_widget(ui, ctrl, |ui, set, moved| {
        let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());
        let track = track_length(axis, rect);
        let before = *set;
        let mut after = before;
        let pill = pill_geometry(track, entries, t_of(ctrl, entries, before));
        // Where the pill is drawn: it is what a press grabs, while the drag moves the set value.
        let seen = pill_geometry(track, entries, t_of(ctrl, entries, moved));
        let grab_id = id.with("grab");

        let pointer = response.interact_pointer_pos();
        let pressed_here = response.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed())
            && pointer.is_some_and(|p| rect.contains(p));
        let presses_id = id.with("presses");
        if let (true, Some(pos)) = (pressed_here, pointer) {
            // A stepped bar picks the entry under the pointer (what its hover
            // text names), wherever the press lands. A continuous one drags
            // its pill from where it was grabbed, or jumps there, centred,
            // from a press in the gutter.
            let at = along(axis, rect, pos);
            let on_pill = entries.is_none() && at >= seen.start && at <= seen.start + seen.length;
            let grab = if on_pill {
                at - pill.start
            } else {
                pill.length / 2.0
            };
            let last: Option<egui::Pos2> =
                ui.memory(|m| m.data.get_temp::<[egui::Pos2; 2]>(presses_id).map(|p| p[1]));
            ui.memory_mut(|m| {
                m.data.insert_temp(grab_id, grab);
                m.data.insert_temp(presses_id, [last.unwrap_or(pos), pos]);
            });
            if !on_pill {
                after = value_at(ctrl, entries, t_at(track, pill.length, at - grab));
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            if let Some(pos) = pointer {
                let grab: f32 = ui
                    .memory(|m| m.data.get_temp(grab_id))
                    .unwrap_or(pill.length / 2.0);
                let at = along(axis, rect, pos);
                after = value_at(ctrl, entries, t_at(track, pill.length, at - grab));
            }
        }
        if response.hovered() {
            let scroll = ui.input(|i| {
                let d = value_scroll(i);
                d.y + d.x
            });
            if scroll != 0.0 {
                after = match entries {
                    // One entry per wheel event, like the note selector.
                    Some(n) => {
                        let index = (after - ctrl.min()).round() + scroll.signum();
                        ctrl.min() + index.clamp(0.0, n.saturating_sub(1) as f32)
                    }
                    None => (after + scroll * WHEEL_SHARE_PER_POINT * (ctrl.max() - ctrl.min()))
                        .clamp(ctrl.min(), ctrl.max()),
                };
            }
            claim_wheel(ui);
        }
        // A double-click on one spot resets, like a knob's (a stepped bar's
        // first click picks the entry under it, the second puts the default
        // back); two quick clicks at different places are two jumps.
        if response.double_clicked() {
            let presses: Option<[egui::Pos2; 2]> = ui.memory(|m| m.data.get_temp(presses_id));
            if presses.is_some_and(|[a, b]| a.distance(b) <= DOUBLE_CLICK_SLOP) {
                after = ctrl.default();
            }
        }
        if after != before {
            response.mark_changed();
        }
        *set = after;

        let accent = ui.visuals().selection.bg_fill;
        let lit = response.hovered() || response.dragged() || response.is_pointer_button_down_on();
        let pill_color = if lit {
            accent
        } else {
            accent.gamma_multiply(PILL_REST_DIM)
        };
        let shown = pill_geometry(
            track,
            entries,
            t_of(ctrl, entries, drawn(&response, after, moved)),
        );
        let rounding = SCROLLBAR_THICKNESS / 2.0;
        let painter = ui.painter();
        painter.rect_filled(rect, rounding, GUTTER_FILL);
        painter.rect_filled(pill_rect(axis, rect, shown), rounding, pill_color);

        if response.hovered() || response.dragged() {
            // A stepped bar names its current entry, a continuous one its value.
            let text = match steps {
                ScrollSteps::Stepped(labels) => {
                    let index = (after - ctrl.min()).round().max(0.0) as usize;
                    labels.get(index).copied().unwrap_or("?").to_string()
                }
                ScrollSteps::Continuous => describe(after),
            };
            response = response.on_hover_text(text);
        }
        response
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_value::AtomicF32;
    use std::sync::Arc;

    #[test]
    fn a_stepped_pill_is_one_entry_long_and_lands_at_both_ends() {
        let pill = pill_geometry(100.0, Some(5), 0.0);
        assert_eq!(pill.length, 20.0);
        assert_eq!(pill.start, 0.0);
        assert_eq!(pill_geometry(100.0, Some(5), 1.0).start, 80.0);
        // Thirteen entries would make a 7.7 pt sliver: kept grabbable.
        assert_eq!(pill_geometry(100.0, Some(13), 0.5).length, MIN_PILL_LENGTH);
    }

    #[test]
    fn a_stepped_bars_hover_names_the_current_entry_not_the_one_under_the_pointer() {
        let ctx = egui::Context::default();
        let ctrl = EffectControl::new("T".into(), Arc::new(AtomicF32::new(1.0)), 0.0, 4.0, 1.0);
        let labels = ["a", "bee", "cee", "dee", "eee"];
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 8.0));
        // Entry 4's end of the bar, while the control holds entry 1.
        let pointer = egui::pos2(108.0, 14.0);
        let mut texts = Vec::new();
        for frame in 0..6 {
            let input = egui::RawInput {
                // Only the first frame moves the pointer: a move every frame never lets it rest.
                events: vec![egui::Event::PointerMoved(pointer)]
                    .into_iter()
                    .filter(|_| frame == 0)
                    .collect(),
                time: Some(frame as f64 * 0.5),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 200.0),
                )),
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    control_pill_scrollbar(
                        ui,
                        egui::Id::new("bar"),
                        rect,
                        &ctrl,
                        ScrollAxis::Horizontal,
                        ScrollSteps::Stepped(&labels),
                        |v| v.to_string(),
                    );
                });
            });
            let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
            while let Some(shape) = walk.pop() {
                match shape {
                    egui::Shape::Vec(v) => walk.extend(v),
                    egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                    _ => {}
                }
            }
        }
        assert!(texts.iter().any(|t| t == "bee"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "eee"), "{texts:?}");
    }

    #[test]
    fn a_moved_bar_is_grabbed_where_it_is_drawn_and_drags_the_set_value() {
        let ctrl = EffectControl::new("T".into(), Arc::new(AtomicF32::new(0.0)), 0.0, 1.0, 0.0);
        ctrl.cell().stamp_motion(10, 0.5);
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 8.0));
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            crate::atomic_value::with_shown_block(10, || {
                crate::headless_frame::run_frame(&ctx, input, |ui| {
                    let (id, axis) = (egui::Id::new("bar"), ScrollAxis::Horizontal);
                    let steps = ScrollSteps::Continuous;
                    control_pill_scrollbar(ui, id, rect, &ctrl, axis, steps, |v| v.to_string());
                })
            })
        };
        // The pill is the last rect painted in the gutter.
        let pill = frame(Vec::new())
            .shapes
            .iter()
            .rev()
            .find_map(|c| match &c.shape {
                egui::Shape::Rect(r) if rect.contains_rect(r.rect) => Some(r.rect.left()),
                _ => None,
            });
        let half = (rect.width() - MIN_PILL_LENGTH) / 2.0;
        assert_eq!(pill, Some(rect.left() + half));
        let from = egui::pos2(rect.center().x, rect.center().y);
        let press = egui::Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(from)]);
        frame(vec![press]);
        assert_eq!(ctrl.value.get(), 0.0, "the press changes nothing");
        frame(vec![egui::Event::PointerMoved(
            from + egui::vec2(half, 0.0),
        )]);
        assert!((ctrl.value.get() - 0.5).abs() < 1e-5);
    }
}
