//! The automation clip editor window — phase 4 of `plans/D.Automation.md`.
//! The *row* UI (the track's own "connect" picker, its lane, placed clip
//! instances) is no longer here: `TrackKind::Automation` is a real track
//! kind now, drawn by `ui/tracks.rs`'s own shared per-row loop alongside
//! Instrument/Bus/Sample, so it inherits the same reorder handle, lane
//! grid/bar lines, and drag/Ctrl+drag-duplicate machinery every other
//! kind already has instead of a separate, parallel implementation. This
//! file only owns what's genuinely automation-specific: `draw_automation_
//! editor_windows` opens one native OS window per currently-open library
//! clip (`AutomationLibraryClip::show_editor`), mirroring `ui/tracks.rs`'s
//! own `draw_piano_roll_windows` — a horizontal beat ruler/grid (shared
//! zoom/scroll machinery, same as the piano roll) and a fixed (never
//! vertically scrolled) `0..100%` grid in place of piano keys. Click
//! empty grid space to add a point; drag a point to move it (clamped
//! between its neighbors — points can never pass each other — the
//! first/last point stay pinned to the clip's own start/end in time,
//! only their value moves); double-click an interior point to delete it;
//! click-and-drag *on the curve itself*, away from any point, to bend
//! that segment's tension.

use eframe::egui;

use crate::automation::{self, AutomationLibraryClip, AutomationPoint};
use crate::ui::widgets::drag_point_2d;
use crate::ui::{
    apply_timeline_pan, apply_timeline_zoom, draw_horizontal_scrollbar, TimelineView,
    OVERSCROLL_BARS,
};
use crate::{theme, SlimphonyApp};

/// How close (screen pixels) a click/drag start has to be to an existing
/// point to grab it rather than falling through to line/empty-space
/// handling.
const POINT_HIT_RADIUS: f32 = 9.0;
/// How close (screen pixels, vertically at the click's own x) a click/
/// drag start has to be to the curve itself to bend its tension rather
/// than being read as "empty space" (add a point).
const LINE_HIT_DISTANCE: f32 = 10.0;
/// How many samples a segment's curve is drawn/hit-tested with — enough
/// to read as smooth at any reasonable zoom without resampling every
/// pixel.
const CURVE_SAMPLES_PER_SEGMENT: usize = 24;

impl SlimphonyApp {
    /// Draws every currently-open automation clip editor as its own
    /// native OS window — mirrors `draw_piano_roll_windows`.
    pub(crate) fn draw_automation_editor_windows(&mut self, ctx: &egui::Context) {
        let mut closed_ids: Vec<u64> = Vec::new();
        for clip in &mut self.automation_library {
            if !clip.show_editor {
                continue;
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
                    draw_automation_clip_editor(ui, clip);
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
            });
            if close_requested {
                closed_ids.push(clip.id);
            }
        }
        for id in closed_ids {
            self.close_automation_editor(id);
        }
    }
}

/// One automation clip's own editor panel — the horizontal beat ruler/
/// zoom/scroll (shared machinery with the piano roll), a fixed `0..100%`
/// grid, the curve itself, and all of its point/tension editing.
fn draw_automation_clip_editor(ui: &mut egui::Ui, clip: &mut AutomationLibraryClip) {
    ui.horizontal(|ui| {
        ui.label("Name:");
        ui.text_edit_singleline(&mut clip.name);
    });
    ui.separator();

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
            for pct in [0, 25, 50, 75, 100] {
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
        for pct in [0, 25, 50, 75, 100] {
            let y = grid_rect.bottom() - (pct as f32 / 100.0) * grid_rect.height();
            let stroke = if pct == 0 || pct == 100 {
                ui.visuals().weak_text_color()
            } else {
                ui.visuals().weak_text_color().gamma_multiply(0.4)
            };
            painter.hline(grid_rect.x_range(), y, egui::Stroke::new(1.0_f32, stroke));
        }
        // Bar lines, same idea as the timeline/piano-roll grid.
        let first_bar = (clip.scroll_beats / beats_per_bar).floor() as i64;
        let last_bar = ((clip.scroll_beats + view.visible_beats()) / beats_per_bar).ceil() as i64;
        for bar in first_bar..=last_bar {
            let x = view.beat_to_x(grid_rect, bar as f32 * beats_per_bar);
            if x >= grid_rect.left() && x <= grid_rect.right() {
                painter.vline(
                    x,
                    grid_rect.y_range(),
                    egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color().gamma_multiply(0.3)),
                );
            }
        }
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
        for w in clip.points.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            let pts: Vec<egui::Pos2> = (0..=CURVE_SAMPLES_PER_SEGMENT)
                .map(|i| {
                    let t = a.time_beats
                        + (b.time_beats - a.time_beats)
                            * (i as f32 / CURVE_SAMPLES_PER_SEGMENT as f32);
                    let v = automation::evaluate_curve(&[*a, *b], t).unwrap_or(a.value);
                    egui::pos2(view.beat_to_x(grid_rect, t), value_to_y(v))
                })
                .collect();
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

        handle_point_and_curve_interaction(ui, grid_rect, &view, clip, value_to_y, y_to_value);
    });
}

/// All click/drag handling for the grid: moving a point, deleting one,
/// bending a segment's tension, and adding a new point on empty space —
/// see this module's own doc comment for exactly which gesture does
/// which. Kept as its own function since `draw_automation_clip_editor`
/// was already dense enough just laying the panel out.
fn handle_point_and_curve_interaction(
    ui: &mut egui::Ui,
    grid_rect: egui::Rect,
    view: &TimelineView,
    clip: &mut AutomationLibraryClip,
    value_to_y: impl Fn(f32) -> f32,
    y_to_value: impl Fn(f32) -> f32,
) {
    let id = ui.id().with("automation_grid");
    let response = ui.interact(grid_rect, id, egui::Sense::click_and_drag());

    // Which point (if any) this press grabbed — resolved once and
    // remembered for the whole press by the shared `drag_point_2d`
    // primitive (`ui/widgets.rs`), the same "resolve once, remember it"
    // idiom this function used to hand-roll itself.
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
        // No button is currently down at all -- nothing should still
        // count as "grabbed" (this also covers the release frame itself:
        // `press_origin()` already reports `None` by the time a release
        // is visible here, one frame ahead of where a `drag_stopped()`
        // check inside the branch below would ever fire). `drag_point_2d`
        // already cleared its own memory for this case; only the
        // segment memory below is this function's own to clear.
        ui.memory_mut(|m| m.data.remove::<u64>(id.with("grabbed_segment")));
        // Still handle a plain click (no drag at all) for "add a point"
        // below, via `response.clicked()`'s own interact_pointer_pos.
        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let near_point = clip.points.iter().any(|p| {
                    egui::pos2(view.beat_to_x(grid_rect, p.time_beats), value_to_y(p.value))
                        .distance(pos)
                        <= POINT_HIT_RADIUS
                });
                let near_line =
                    curve_distance(clip, view, grid_rect, &value_to_y, pos) <= LINE_HIT_DISTANCE;
                if !near_point && !near_line {
                    insert_point(clip, view.x_to_beat(grid_rect, pos.x), y_to_value(pos.y));
                }
            }
        }
        if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                delete_point_near(clip, view, grid_rect, &value_to_y, pos);
            }
        }
        return;
    };

    if let Some(point_id) = grabbed_point {
        if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                move_point(clip, view, grid_rect, point_id, pos.x, y_to_value(pos.y));
            }
        }
        return;
    }

    // Not a point — bending a segment's own tension instead. Still
    // needs its own "resolve once, remember it" memory (separate from
    // `drag_point_2d`'s own): a diagonal drag could otherwise wander
    // into a neighboring segment's x range partway through, same
    // "drift" reasoning as points, just re-derived locally since
    // segments (unlike points) aren't currently a case the shared
    // primitive covers.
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
            // Vertical drag bends the curve: dragging up (screen-y)
            // should bow it up early (negative tension per
            // `interpolate`'s own convention), down bows it up late
            // (positive) -- see `interpolate`'s own doc comment for the
            // sign convention.
            let delta_y = ui.input(|i| i.pointer.delta().y);
            left.tension =
                (left.tension + delta_y / grid_rect.height().max(1.0) * 3.0).clamp(-1.0, 1.0);
        }
    }
}

/// Distance (screen pixels) from `pos` to the curve itself, sampling
/// each segment the same way it's drawn.
fn curve_distance(
    clip: &AutomationLibraryClip,
    view: &TimelineView,
    grid_rect: egui::Rect,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) -> f32 {
    let mut best = f32::INFINITY;
    for w in clip.points.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let mut prev: Option<egui::Pos2> = None;
        for i in 0..=CURVE_SAMPLES_PER_SEGMENT {
            let t = a.time_beats
                + (b.time_beats - a.time_beats) * (i as f32 / CURVE_SAMPLES_PER_SEGMENT as f32);
            let v = automation::evaluate_curve(&[*a, *b], t).unwrap_or(a.value);
            let p = egui::pos2(view.beat_to_x(grid_rect, t), value_to_y(v));
            if let Some(prev) = prev {
                best = best.min(distance_point_to_segment(pos, prev, p));
            }
            prev = Some(p);
        }
    }
    best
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

/// Moves the point with id `point_id` to `(x, value)` — clamped so it
/// can never cross its own neighbors in time (points can't pass each
/// other), and the clip's first/last point never move in time at all,
/// only in value (they anchor the clip's own start/end).
fn move_point(
    clip: &mut AutomationLibraryClip,
    view: &TimelineView,
    grid_rect: egui::Rect,
    point_id: u64,
    x: f32,
    value: f32,
) {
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
        clip.length_beats
    };
    let point = &mut clip.points[index];
    point.value = value;
    if !is_first && !is_last {
        // A small epsilon gap keeps this point from ever landing exactly
        // on a neighbor's own time (which would make `evaluate_curve`'s
        // segment lookup ambiguous).
        let min_time = prev_time + 0.01;
        let max_time = next_time - 0.01;
        if max_time > min_time {
            point.time_beats = view.x_to_beat(grid_rect, x).clamp(min_time, max_time);
        }
    }
}

/// Deletes whichever *interior* point (never the first or last — they
/// anchor the clip's own start/end and always stay) is within
/// `POINT_HIT_RADIUS` of `pos`, if any.
fn delete_point_near(
    clip: &mut AutomationLibraryClip,
    view: &TimelineView,
    grid_rect: egui::Rect,
    value_to_y: &impl Fn(f32) -> f32,
    pos: egui::Pos2,
) {
    if clip.points.len() <= 2 {
        return;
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
    }
}
