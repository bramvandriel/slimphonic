//! The automation clip editor window, one native OS window per open
//! library clip (mirroring `draw_piano_roll_windows`): a beat ruler and
//! grid with the shared zoom/scroll machinery, a fixed `0..100%` grid in
//! place of piano keys. Double-click the curve itself to add a point
//! there; drag a point to move it (clamped between its neighbors; the
//! first/last point only move in value); right-click an interior point
//! to delete it; drag on the curve (not on a point) to bend that
//! segment's tension. The row UI lives in `ui/tracks.rs` like every
//! other track kind.

use eframe::egui;

use crate::automation::{self, AutomationLibraryClip, AutomationPoint};
use crate::ui::widgets::{drag_point_2d, undo_redo_controls};
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_beat_grid, draw_horizontal_scrollbar,
    grid_snap_controls, TimelineView, OVERSCROLL_BARS,
};
use crate::{snap_beat, theme, SlimphonicApp};

/// Pixel radius within which a press grabs an existing point.
const POINT_HIT_RADIUS: f32 = 9.0;
/// Vertical pixel distance within which a press bends the curve rather
/// than adding a point.
const LINE_HIT_DISTANCE: f32 = 10.0;
/// Samples per segment for drawing and hit-testing.
const CURVE_SAMPLES_PER_SEGMENT: usize = 24;
/// The value axis's grid, in steps over 0..100 %: the vertical snap
/// grid, the horizontal one being the beat grid.
const VALUE_GRID_STEPS: u32 = 10;

impl SlimphonicApp {
    /// Draws every currently-open automation clip editor as its own
    /// native OS window — mirrors `draw_piano_roll_windows`.
    pub(crate) fn draw_automation_editor_windows(&mut self, ctx: &egui::Context) {
        let mut closed_ids: Vec<u64> = Vec::new();
        let daw_grid = self.grid_division;
        // The main timeline's Snap toggle, shared with the editor's own
        // button; copied out around the clip borrow, written back after.
        let mut snap_enabled = self.snap_enabled;
        let now = ctx.input(|i| i.time);
        // Sent after the loop, once each viewport exists this frame; see
        // `AutomationLibraryClip::focus_until`.
        let mut focus_retries: Vec<egui::ViewportId> = Vec::new();
        for clip in &mut self.automation_library {
            if !clip.show_editor {
                continue;
            }
            clip.seed_grid_on_first_open(daw_grid);
            if let Some(deadline) = clip.focus_until {
                if now < deadline {
                    focus_retries.push(egui::ViewportId::from_hash_of((
                        "automation_editor",
                        clip.id,
                    )));
                } else {
                    clip.focus_until = None;
                }
            }
            let viewport_id = egui::ViewportId::from_hash_of(("automation_editor", clip.id));
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("Automation — {}", clip.name))
                .with_inner_size([700.0, 320.0])
                .with_active(true);
            let mut close_requested = false;
            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                ctx.request_repaint();
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_automation_clip_editor(ui, clip, &mut snap_enabled);
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
            });
            if close_requested {
                closed_ids.push(clip.id);
            }
        }
        self.snap_enabled = snap_enabled;
        for id in closed_ids {
            self.close_automation_editor(id);
        }
        for id in focus_retries {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }
    }
}

/// One clip's editor panel: the piano roll's toolbar (name, Grid/Snap,
/// undo/redo), the beat grid, the curve and point/tension editing.
fn draw_automation_clip_editor(
    ui: &mut egui::Ui,
    clip: &mut AutomationLibraryClip,
    snap_enabled: &mut bool,
) {
    ui.horizontal(|ui| {
        ui.label("Name");
        ui.add(egui::TextEdit::singleline(&mut clip.name).desired_width(160.0));
        ui.separator();
        grid_snap_controls(
            ui,
            "automation_editor_grid",
            &mut clip.grid_division,
            snap_enabled,
        );
        if let Some(points) = undo_redo_controls(ui, &mut clip.history, || clip.points.clone()) {
            clip.points = points;
        }
    });
    ui.separator();
    // Alt bypasses snapping for one drag, as in the piano roll.
    let snap_step =
        (*snap_enabled && !ui.input(|i| i.modifiers.alt)).then(|| clip.grid_division.max(1));

    let total_bars = (clip.length_beats / 4.0).max(1.0) + OVERSCROLL_BARS;
    let beats_per_bar = 4.0; // an automation clip has no time signature of its own to snap to
    let area = ui.available_rect_before_wrap();
    apply_timeline_zoom(
        ui.ctx(),
        area,
        total_bars,
        beats_per_bar,
        0.5,
        &mut clip.visible_bars,
        &mut clip.scroll_beats,
    );
    apply_timeline_pan(
        ui.ctx(),
        area,
        total_bars,
        beats_per_bar,
        clip.visible_bars,
        &mut clip.scroll_beats,
    );
    if clip.needs_scroll_reset {
        clip.scroll_beats = 0.0;
        clip.needs_scroll_reset = false;
    }

    const SCROLLBAR_HEIGHT: f32 = 12.0;
    egui::TopBottomPanel::bottom("automation_editor_scrollbar")
        .exact_height(SCROLLBAR_HEIGHT + 4.0)
        .frame(egui::Frame::none())
        .show_separator_line(false)
        .show_inside(ui, |ui| {
            ui.add_space(2.0);
            let (scrollbar_rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), SCROLLBAR_HEIGHT),
                egui::Sense::hover(),
            );
            draw_horizontal_scrollbar(
                ui,
                scrollbar_rect,
                total_bars,
                beats_per_bar,
                clip.visible_bars,
                &mut clip.scroll_beats,
            );
        });

    const VALUE_AXIS_WIDTH: f32 = 36.0;
    egui::SidePanel::left("automation_value_axis")
        .exact_width(VALUE_AXIS_WIDTH)
        .resizable(false)
        .frame(egui::Frame::none())
        .show_inside(ui, |ui| {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
            let painter = ui.painter();
            for pct in [0, 20, 40, 60, 80, 100] {
                let y = rect.bottom() - (pct as f32 / 100.0) * rect.height();
                painter.text(
                    egui::pos2(rect.right() - 4.0, y),
                    egui::Align2::RIGHT_CENTER,
                    format!("{pct}"),
                    egui::FontId::monospace(10.0),
                    ui.visuals().weak_text_color(),
                );
            }
        });

    egui::CentralPanel::default().show_inside(ui, |ui| {
        let view = TimelineView::new(clip.visible_bars, clip.scroll_beats, beats_per_bar);
        let (grid_rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(grid_rect, 0.0, ui.visuals().extreme_bg_color);
        // The value grid: `VALUE_GRID_STEPS` lines, the midline brightest
        // and the edges next, so the eye finds 50 % first. With Snap on,
        // values snap to these lines too (`snap_value`).
        for step in 0..=VALUE_GRID_STEPS {
            let frac = step as f32 / VALUE_GRID_STEPS as f32;
            let y = grid_rect.bottom() - frac * grid_rect.height();
            let stroke = if step * 2 == VALUE_GRID_STEPS {
                ui.visuals().text_color()
            } else if step == 0 || step == VALUE_GRID_STEPS {
                ui.visuals().weak_text_color()
            } else {
                ui.visuals().weak_text_color().gamma_multiply(0.35)
            };
            painter.hline(grid_rect.x_range(), y, egui::Stroke::new(1.0_f32, stroke));
        }
        // The same subdivision/beat/bar grid the piano roll draws, so the
        // snap grid is visible.
        let total_lines = total_bars.ceil() as u32 * beats_per_bar as u32;
        draw_beat_grid(
            &painter.with_clip_rect(grid_rect),
            grid_rect,
            &view,
            total_lines,
            beats_per_bar as u32,
            clip.grid_division,
            ui.visuals(),
        );
        // The clip's own end, past which there's nothing to edit.
        let end_x = view.beat_to_x(grid_rect, clip.length_beats);
        if end_x < grid_rect.right() {
            painter.rect_filled(
                egui::Rect::from_x_y_ranges(end_x..=grid_rect.right(), grid_rect.y_range()),
                0.0,
                egui::Color32::from_black_alpha(90),
            );
        }

        let value_to_y =
            |v: f32| grid_rect.bottom() - (v / 100.0).clamp(0.0, 1.0) * grid_rect.height();
        let y_to_value = |y: f32| {
            ((grid_rect.bottom() - y) / grid_rect.height().max(1.0) * 100.0).clamp(0.0, 100.0)
        };
        let color = theme::palette().waveform_selected;

        // The curve, sampled densely enough per segment to read as
        // smooth at any tension.
        let beat_to_x = |t: f32| view.beat_to_x(grid_rect, t);
        for w in clip.points.windows(2) {
            let pts = segment_screen_points(&w[0], &w[1], &beat_to_x, &value_to_y);
            painter.add(egui::Shape::line(pts, egui::Stroke::new(2.0_f32, color)));
        }
        for point in &clip.points {
            let center = egui::pos2(
                view.beat_to_x(grid_rect, point.time_beats),
                value_to_y(point.value),
            );
            painter.circle_filled(center, 4.0, color);
            painter.circle_stroke(
                center,
                4.0,
                egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
            );
        }

        handle_point_and_curve_interaction(
            ui, grid_rect, &view, clip, snap_step, value_to_y, y_to_value,
        );
    });
}

/// All click/drag handling for the grid: moving, deleting, bending a
/// segment, adding a point.
/// `snap_step` is the grid division to snap a point's time to, `None`
/// with snapping off (or Alt held). Every edit snapshots the point list
/// onto `clip.history` first: a click or double-click before it acts, a
/// drag on its first frame.
fn handle_point_and_curve_interaction(
    ui: &mut egui::Ui,
    grid_rect: egui::Rect,
    view: &TimelineView,
    clip: &mut AutomationLibraryClip,
    snap_step: Option<u32>,
    value_to_y: impl Fn(f32) -> f32,
    y_to_value: impl Fn(f32) -> f32,
) {
    let id = ui.id().with("automation_grid");
    let response = ui.interact(grid_rect, id, egui::Sense::click_and_drag());
    if response.drag_started() {
        clip.history.push(clip.points.clone());
    }

    // Which point this press grabbed, resolved once and remembered by
    // `drag_point_2d`.
    let grabbed_point = drag_point_2d(
        ui,
        id,
        grid_rect,
        POINT_HIT_RADIUS,
        clip.points.iter().map(|p| {
            (
                p.id,
                egui::pos2(view.beat_to_x(grid_rect, p.time_beats), value_to_y(p.value)),
            )
        }),
    );

    let Some(press_pos) = ui
        .input(|i| i.pointer.press_origin())
        .filter(|p| grid_rect.contains(*p))
    else {
        // No button down: nothing is grabbed (this covers the release frame
        // too; `press_origin()` is already `None` there). Only the segment
        // memory is this function's own to clear.
        ui.memory_mut(|m| m.data.remove::<u64>(id.with("grabbed_segment")));
        // Double-click *on the line itself* adds a point there; a
        // double-click on an existing point, or anywhere else empty, does
        // nothing (no ambiguity with adding a point on top of one that's
        // already there).
        if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let near_point = clip.points.iter().any(|p| {
                    egui::pos2(view.beat_to_x(grid_rect, p.time_beats), value_to_y(p.value))
                        .distance(pos)
                        <= POINT_HIT_RADIUS
                });
                let near_line =
                    curve_distance(clip, view, grid_rect, &value_to_y, pos) <= LINE_HIT_DISTANCE;
                if near_line && !near_point {
                    clip.history.push(clip.points.clone());
                    let time = snap_time(view.x_to_beat(grid_rect, pos.x), snap_step);
                    let value = snap_value(y_to_value(pos.y), snap_step.is_some());
                    insert_point(clip, time, value);
                }
            }
        } else if response.secondary_clicked() {
            // Right-click on a point removes it; removing it from
            // `clip.points` is the whole fix -- the curve is drawn fresh
            // from consecutive pairs every frame (`segment_screen_points`),
            // so the line to its former neighbors reconnects for free,
            // nothing to patch up separately.
            if let Some(pos) = response.interact_pointer_pos() {
                let before = clip.points.clone();
                if delete_point_near(clip, view, grid_rect, &value_to_y, pos) {
                    clip.history.push(before);
                }
            }
        }
        return;
    };

    if let Some(point_id) = grabbed_point {
        if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let time = snap_time(view.x_to_beat(grid_rect, pos.x), snap_step);
                let value = snap_value(y_to_value(pos.y), snap_step.is_some());
                move_point(clip, point_id, time, value);
            }
        }
        return;
    }

    // Not a point: bending a segment's tension. Needs its own
    // "resolve once, remember" memory so a diagonal drag can't wander
    // into a neighboring segment.
    let segment_key = id.with("grabbed_segment");
    let left_id: u64 = ui
        .memory(|m| m.data.get_temp(segment_key))
        .unwrap_or_else(|| {
            let seg = clip.points.windows(2).find(|w| {
                let x0 = view.beat_to_x(grid_rect, w[0].time_beats);
                let x1 = view.beat_to_x(grid_rect, w[1].time_beats);
                press_pos.x >= x0 && press_pos.x <= x1
            });
            let resolved = seg.map(|w| w[0].id).unwrap_or(clip.points[0].id);
            ui.memory_mut(|m| m.data.insert_temp(segment_key, resolved));
            resolved
        });

    if response.dragged() {
        if let Some(left) = clip.points.iter_mut().find(|p| p.id == left_id) {
            // Dragging up bows the curve up early (negative tension), down
            // bows it late; see `interpolate`.
            let delta_y = ui.input(|i| i.pointer.delta().y);
            left.tension =
                (left.tension + delta_y / grid_rect.height().max(1.0) * 3.0).clamp(-1.0, 1.0);
        }
    }
}

/// Distance (screen pixels) from `pos` to the curve itself, sampling
/// each segment the same way it's drawn (`segment_screen_points`).
fn curve_distance(
    clip: &AutomationLibraryClip,
    view: &TimelineView,
    grid_rect: egui::Rect,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) -> f32 {
    let mut best = f32::INFINITY;
    let beat_to_x = |t: f32| view.beat_to_x(grid_rect, t);
    for w in clip.points.windows(2) {
        let pts = segment_screen_points(&w[0], &w[1], &beat_to_x, value_to_y);
        for pair in pts.windows(2) {
            best = best.min(distance_point_to_segment(pos, pair[0], pair[1]));
        }
    }
    best
}

/// One curve segment's on-screen polyline: normally `CURVE_SAMPLES_PER_
/// SEGMENT + 1` points densely sampling the tension curve, smooth enough
/// to read as a curve at any tension and shared verbatim between drawing
/// and hit-testing (`curve_distance`) *and* the Tracks-pane lane's own
/// clip preview (`ui/tracks.rs`'s `draw_automation_clip_preview`) so all
/// three read the identical shape rather than three separate
/// approximations that can drift apart -- `beat_to_x` is a plain
/// closure rather than a `TimelineView`/`grid_rect` pair specifically so
/// the lane preview (which maps clip-relative time into a small on-lane
/// rect, not the editor's own zoomed/scrolled timeline) can reuse this
/// unchanged.
///
/// A genuine vertical jump -- two points at the same `time_beats` (an
/// instant value change, e.g. two clicks landing on the same snapped
/// time) -- is a special case, not just a very steep curve:
/// `evaluate_curve`'s own segment lookup treats `time <= first.time` and
/// `time >= last.time` as "past the segment, clamp to that end", and
/// with `a.time_beats == b.time_beats` *every* sampled `t` satisfies
/// both simultaneously, so every sample collapsed onto `a`'s own value
/// -- a degenerate, all-identical-point path that drew (and hit-tested)
/// as nothing at all. Drawn directly as a two-point vertical line
/// instead.
pub(crate) fn segment_screen_points(
    a: &AutomationPoint,
    b: &AutomationPoint,
    beat_to_x: &impl Fn(f32) -> f32,
    value_to_y: &impl Fn(f32) -> f32,
) -> Vec<egui::Pos2> {
    if (b.time_beats - a.time_beats).abs() < 1e-4 {
        let x = beat_to_x(a.time_beats);
        return vec![
            egui::pos2(x, value_to_y(a.value)),
            egui::pos2(x, value_to_y(b.value)),
        ];
    }
    (0..=CURVE_SAMPLES_PER_SEGMENT)
        .map(|i| {
            let t = a.time_beats
                + (b.time_beats - a.time_beats) * (i as f32 / CURVE_SAMPLES_PER_SEGMENT as f32);
            let v = automation::evaluate_curve(&[*a, *b], t).unwrap_or(a.value);
            egui::pos2(beat_to_x(t), value_to_y(v))
        })
        .collect()
}

fn distance_point_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Inserts a new point at `(time_beats, value)`, clamped inside the
/// clip's own span, sorted into place by time.
fn insert_point(clip: &mut AutomationLibraryClip, time_beats: f32, value: f32) {
    let time_beats = time_beats.clamp(0.0, clip.length_beats);
    let id = clip.next_point_id;
    clip.next_point_id += 1;
    clip.points.push(AutomationPoint {
        id,
        time_beats,
        value,
        tension: 0.0,
    });
    clip.points
        .sort_by(|a, b| a.time_beats.total_cmp(&b.time_beats));
}

/// A point's value on the value grid while snapping (the same Snap
/// toggle, and Alt bypass, as the time grid).
fn snap_value(value: f32, snapping: bool) -> f32 {
    if !snapping {
        return value;
    }
    let step = 100.0 / VALUE_GRID_STEPS as f32;
    ((value / step).round() * step).clamp(0.0, 100.0)
}

/// A point's time on the snap grid, if there is one.
fn snap_time(time_beats: f32, snap_step: Option<u32>) -> f32 {
    match snap_step {
        Some(division) => snap_beat(time_beats, division, true),
        None => time_beats,
    }
}

/// Moves point `point_id` to `(time_beats, value)`, clamped so it can't
/// cross its neighbors. The first point only moves in value (it pins
/// beat 0); the last point is the clip's end: dragging it in time
/// lengthens or shortens the clip itself.
fn move_point(clip: &mut AutomationLibraryClip, point_id: u64, time_beats: f32, value: f32) {
    let Some(index) = clip.points.iter().position(|p| p.id == point_id) else {
        return;
    };
    let is_first = index == 0;
    let is_last = index == clip.points.len() - 1;
    let prev_time = if index > 0 {
        clip.points[index - 1].time_beats
    } else {
        0.0
    };
    let next_time = if index + 1 < clip.points.len() {
        clip.points[index + 1].time_beats
    } else {
        f32::INFINITY
    };
    let point = &mut clip.points[index];
    point.value = value;
    if !is_first {
        // An epsilon gap so it never lands exactly on a neighbor's time.
        let min_time = prev_time + 0.01;
        let max_time = next_time - 0.01;
        if max_time > min_time {
            point.time_beats = time_beats.clamp(min_time, max_time);
        }
    }
    if is_last {
        clip.length_beats = clip.points[index].time_beats.max(0.01);
    }
}

/// Deletes the interior point within `POINT_HIT_RADIUS` of `pos`, if
/// any; the first and last stay. Whether one was deleted.
fn delete_point_near(
    clip: &mut AutomationLibraryClip,
    view: &TimelineView,
    grid_rect: egui::Rect,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) -> bool {
    if clip.points.len() <= 2 {
        return false;
    }
    let hit = clip
        .points
        .iter()
        .enumerate()
        .skip(1)
        .take(clip.points.len().saturating_sub(2))
        .find(|(_, p)| {
            egui::pos2(view.beat_to_x(grid_rect, p.time_beats), value_to_y(p.value)).distance(pos)
                <= POINT_HIT_RADIUS
        })
        .map(|(i, _)| i);
    if let Some(index) = hit {
        clip.points.remove(index);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(id: u64, time_beats: f32, value: f32) -> AutomationPoint {
        AutomationPoint {
            id,
            time_beats,
            value,
            tension: 0.0,
        }
    }

    fn grid() -> (TimelineView, egui::Rect) {
        (
            TimelineView::new(4.0, 0.0, 4.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0)),
        )
    }

    /// The actual bug: two points at the same time drew (and hit-tested)
    /// as nothing, because `evaluate_curve`'s clamped-at-both-ends lookup
    /// degenerates when a segment has zero time width. Must come out as
    /// a real two-point vertical line instead.
    #[test]
    fn coincident_times_draw_a_vertical_line_not_a_degenerate_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let a = point(1, 2.0, 20.0);
        let b = point(2, 2.0, 80.0);
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let pts = segment_screen_points(&a, &b, &beat_to_x, &value_to_y);
        assert_eq!(
            pts.len(),
            2,
            "a coincident-time segment should be a plain two-point line"
        );
        assert_eq!(
            pts[0].x, pts[1].x,
            "both ends must be at the same x (same time)"
        );
        assert!(
            (pts[0].y - value_to_y(20.0)).abs() < 0.01
                && (pts[1].y - value_to_y(80.0)).abs() < 0.01,
            "the line must actually span both points' values, got {:?}",
            pts
        );
    }

    #[test]
    fn coincident_times_are_hit_testable_along_the_vertical_line() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 2.0, 20.0), point(2, 2.0, 80.0)];
        // A point on the vertical line, halfway between the two values.
        let x = view.beat_to_x(rect, 2.0);
        let pos = egui::pos2(x, value_to_y(50.0));
        let dist = curve_distance(&clip, &view, rect, &value_to_y, pos);
        assert!(
            dist < 1.0,
            "expected a near-zero distance on the line itself, got {dist}"
        );
    }

    #[test]
    fn ordinary_segment_still_starts_and_ends_at_its_own_points() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let a = point(1, 0.0, 0.0);
        let b = point(2, 4.0, 100.0);
        let beat_to_x = |t: f32| view.beat_to_x(rect, t);
        let pts = segment_screen_points(&a, &b, &beat_to_x, &value_to_y);
        assert_eq!(pts.len(), CURVE_SAMPLES_PER_SEGMENT + 1);
        assert!((pts.first().unwrap().x - view.beat_to_x(rect, 0.0)).abs() < 0.01);
        assert!((pts.last().unwrap().x - view.beat_to_x(rect, 4.0)).abs() < 0.01);
    }

    #[test]
    fn insert_point_keeps_the_list_sorted_by_time() {
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        insert_point(&mut clip, 3.0, 40.0);
        insert_point(&mut clip, 1.0, 10.0);
        let times: Vec<f32> = clip.points.iter().map(|p| p.time_beats).collect();
        let mut sorted = times.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        assert_eq!(times, sorted);
        assert_eq!(
            clip.points.len(),
            4,
            "the original two endpoints plus the two new ones"
        );
    }

    /// Right-click's whole delete story: removing a middle point must
    /// leave its former neighbors as an ordinary adjacent pair -- since
    /// the curve is drawn fresh from consecutive pairs every frame, nothing
    /// else needs to happen for the line to "reconnect".
    #[test]
    fn delete_point_near_removes_only_the_targeted_middle_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![
            point(1, 0.0, 0.0),
            point(2, 3.0, 60.0),
            point(3, 8.0, 100.0),
        ];
        let middle_pos = egui::pos2(view.beat_to_x(rect, 3.0), value_to_y(60.0));
        assert!(delete_point_near(
            &mut clip,
            &view,
            rect,
            &value_to_y,
            middle_pos
        ));
        assert_eq!(
            clip.points.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![1, 3],
            "only the middle point should be gone; the endpoints are untouched"
        );
    }

    /// `delete_point_near`'s own stated rule: the first and last points
    /// never come out, even if the press happens to land right on them.
    #[test]
    fn delete_point_near_never_removes_the_first_or_last_point() {
        let (view, rect) = grid();
        let value_to_y = |v: f32| rect.bottom() - (v / 100.0) * rect.height();
        let mut clip = AutomationLibraryClip::new(1, "Test", 8.0);
        clip.points = vec![point(1, 0.0, 0.0), point(2, 8.0, 100.0)];
        let first_pos = egui::pos2(view.beat_to_x(rect, 0.0), value_to_y(0.0));
        assert!(!delete_point_near(
            &mut clip,
            &view,
            rect,
            &value_to_y,
            first_pos
        ));
        assert_eq!(clip.points.len(), 2);
    }
}
