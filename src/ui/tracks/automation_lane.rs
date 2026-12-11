//! The automation lane: point snapping, coordinate map, instance rects, double-click and point edits, and drawing placed automation instances.

use super::*;

/// How a placed automation clip's points snap, `None` while not snapping:
/// `grid` (the lane's own frame: song beats on the Tracks pane, clip
/// content beats in the piano roll) seen from where the clip's content
/// time 0 sits, so a point lands on the lane's grid and bars rather than
/// on lines counted from the clip's own start.
pub(crate) fn automation_point_snap(
    grid: crate::span_edit::SnapGrid,
    enabled: bool,
    inst: &crate::AutomationClipInstance,
) -> Option<crate::span_edit::SnapGrid> {
    enabled.then(|| grid.with_offset(inst.start_beat - inst.trim_start))
}

/// A placed automation instance's clip-local coordinate mapping: clip-
/// relative time from `trim_start` over the effective length across the
/// instance's own on-screen box, value 0..100 from the box's bottom to
/// top -- exactly what the lane's curve preview (`draw_lane`, below) has
/// always drawn with, now shared with hit-testing (`ui/automation_ui.rs`'s
/// `classify_automation_press`/`interior_point_near`/`curve_distance`/
/// `should_add_point_on_double_click`, all closure-mapped for this) so a
/// lane press lines up with exactly what's drawn (`plans/20260919.
/// WaveformLodAndInlineAutomation.md` Part B).
#[derive(Clone, Copy)]
/// Purely `egui::Rect`-driven -- every method reads only `clip_rect`
/// (plus `trim_start`/`window_length`), never a fixed row height, so
/// this maps just as correctly onto a tall rect (the
/// piano roll's own clip-bound automation lane, `piano_roll.rs`) as it
/// does onto a Tracks-pane row -- confirmed by `lane_map_scales_to_a_
/// much_taller_rect_than_a_tracks_pane_row` below rather than assumed.
pub(crate) struct AutomationLaneMap {
    clip_rect: egui::Rect,
    trim_start: f32,
    window_length: f32,
}

impl AutomationLaneMap {
    pub(crate) fn new(clip_rect: egui::Rect, trim_start: f32, window_length: f32) -> Self {
        Self {
            clip_rect,
            trim_start,
            window_length: window_length.max(0.0001),
        }
    }

    pub(crate) fn beat_to_x(&self, t: f32) -> f32 {
        self.clip_rect.left()
            + ((t - self.trim_start) / self.window_length) * self.clip_rect.width()
    }

    pub(crate) fn x_to_beat(&self, x: f32) -> f32 {
        self.trim_start
            + (x - self.clip_rect.left()) / self.clip_rect.width().max(1.0) * self.window_length
    }

    /// The vertical span the value axis (0..100 %) actually maps over,
    /// inset by the same 2px top/bottom margin `value_to_y`/`y_to_value`
    /// use -- shared so a segment-bend drag's sensitivity (`bend_segment`'s
    /// `height_px`) matches what the value axis itself visually spans,
    /// not the instance box's raw height.
    pub(crate) fn usable_height(&self) -> f32 {
        (self.clip_rect.height() - 4.0).max(1.0)
    }

    pub(crate) fn value_to_y(&self, v: f32) -> f32 {
        self.clip_rect.bottom() - 2.0 - (v / 100.0).clamp(0.0, 1.0) * self.usable_height()
    }

    pub(crate) fn y_to_value(&self, y: f32) -> f32 {
        ((self.clip_rect.bottom() - 2.0 - y) / self.usable_height() * 100.0).clamp(0.0, 100.0)
    }

    /// The placement's own clip-relative reach: a point outside it is
    /// unreachable from the lane by design (Part B's "Reach" review
    /// addition).
    pub(crate) fn window(&self) -> (f32, f32) {
        (self.trim_start, self.trim_start + self.window_length)
    }
}

/// A placed clip's box on a lane spanning `x0..x1`: inset from the lane's
/// top and bottom edges, except on a lane too short to spare them (a
/// Collapsed row, 3 px), where the box fills it.
pub(crate) fn clip_box(lane: egui::Rect, x0: f32, x1: f32) -> egui::Rect {
    let (top, bottom) = if lane.height() < CLIP_INSET_MIN_LANE_HEIGHT {
        (0.0, 0.0)
    } else {
        (2.0, 1.0)
    };
    egui::Rect::from_min_max(
        egui::pos2(x0, lane.top() + top),
        egui::pos2(x1, lane.bottom() - bottom),
    )
}

/// A sample clip's box on a lane where clips overlap: its top edge `STACK_STEP` lower per
/// overlapping clip below it, its bottom edge `STACK_STEP` higher per clip above it
/// (`clip_mix::stack_depths`), so a buried clip peeks out. A lane too short for the inset
/// has no steps.
pub(crate) fn stepped_clip_box(
    lane: egui::Rect,
    x0: f32,
    x1: f32,
    (below, above): (usize, usize),
) -> egui::Rect {
    let mut rect = clip_box(lane, x0, x1);
    if lane.height() >= CLIP_INSET_MIN_LANE_HEIGHT {
        rect.min.y += STACK_STEP * below as f32;
        rect.max.y -= STACK_STEP * above as f32;
    }
    rect
}

/// Below this lane height a clip box is not inset (see [`clip_box`]).
const CLIP_INSET_MIN_LANE_HEIGHT: f32 = 12.0;
/// How far an overlapping clip's edge steps per clip (see [`stepped_clip_box`]).
const STACK_STEP: f32 = 3.0;

/// A placed automation instance's on-screen box within `lane_rect`, or
/// `None` if it's scrolled entirely out of view -- shared by `draw_lane`'s
/// own drawing and every automation gesture below so all of them agree on
/// exactly the same rectangle a press/hover is tested against.
pub(crate) fn automation_instance_rect(
    view: TimelineView,
    lane_rect: egui::Rect,
    inst: &AutomationClipInstance,
    automation_library: &[automation::AutomationLibraryClip],
) -> Option<egui::Rect> {
    let x0 = view.beat_to_x(lane_rect, inst.start_beat);
    let x1 = view.beat_to_x(
        lane_rect,
        inst.start_beat + inst.effective_length(automation_library),
    );
    if x1 <= lane_rect.left() || x0 >= lane_rect.right() {
        return None;
    }
    Some(clip_box(lane_rect, x0, x1))
}

/// The height of the dotted "held value" line for `value` in `lane`: the clips' own
/// vertical mapping (their box inset and value margins), so the line leaves exactly
/// from a clip's last point.
pub(crate) fn held_value_y(lane: egui::Rect, value: f32) -> f32 {
    AutomationLaneMap::new(clip_box(lane, lane.left(), lane.right()), 0.0, 1.0).value_to_y(value)
}

/// The topmost automation instance (last-drawn-wins, like every other
/// lane hit test here) whose own box contains `pos`, with its library
/// clip and clip-local mapping already resolved -- the one shared lookup
/// every automation-specific gesture below (hover cursor, double-click,
/// right-click, drag-start point check) goes through instead of each
/// re-deriving its own per-instance geometry.
pub(crate) fn automation_instance_at<'a>(
    view: TimelineView,
    lane_rect: egui::Rect,
    instances: &'a [AutomationClipInstance],
    automation_library: &'a [automation::AutomationLibraryClip],
    pos: egui::Pos2,
) -> Option<(
    &'a AutomationClipInstance,
    &'a automation::AutomationLibraryClip,
    AutomationLaneMap,
)> {
    instances.iter().rev().find_map(|inst| {
        let clip = automation_library.iter().find(|c| c.id == inst.clip_id)?;
        let clip_rect = automation_instance_rect(view, lane_rect, inst, automation_library)?;
        if !clip_rect.contains(pos) {
            return None;
        }
        let map = AutomationLaneMap::new(
            clip_rect,
            inst.trim_start,
            inst.effective_length(automation_library),
        );
        Some((inst, clip, map))
    })
}

/// What a lane double-click on a placed automation instance should do.
pub(crate) enum AutomationDoubleClickOutcome {
    AddPoint { time_beats: f32, value: f32 },
    OpenEditor,
}

/// Priority for a lane double-click: add a point on the curve if the
/// press is near it and off every point (snapped to the DAW's own grid,
/// like every other lane edit); otherwise the double-click keeps its
/// existing meaning, opening the full editor -- including a double-click
/// that lands directly on a point, the deliberate escape hatch Part B
/// decided on rather than making the lane's tight hit-zones themselves
/// more forgiving.
pub(crate) fn classify_automation_double_click(
    clip: &automation::AutomationLibraryClip,
    map: &AutomationLaneMap,
    pos: egui::Pos2,
    snap: Option<crate::span_edit::SnapGrid>,
) -> AutomationDoubleClickOutcome {
    let beat_to_x = |t: f32| map.beat_to_x(t);
    let value_to_y = |v: f32| map.value_to_y(v);
    if super::super::automation_ui::should_add_point_on_double_click(
        clip.editable_points(),
        &beat_to_x,
        &value_to_y,
        pos,
    ) {
        let time_beats = super::super::automation_ui::snap_time(map.x_to_beat(pos.x), snap);
        let value = crate::ui::editor_profile::EditorProfile::of(clip.domain, clip.mode)
            .axis()
            .snap(map.y_to_value(pos.y), snap.is_some());
        AutomationDoubleClickOutcome::AddPoint { time_beats, value }
    } else {
        AutomationDoubleClickOutcome::OpenEditor
    }
}

/// One in-place edit to an automation library clip's own point list, returned by the lane
/// gestures and applied through `SlimphonicApp::apply_automation_point_edit` (a lane edit
/// means the same on a track or in a MIDI clip: each names a library `clip_id`). `first_frame`
/// marks a drag's first frame, the only one that pushes undo/history.
#[derive(Debug)]
pub(crate) enum AutomationPointEdit {
    Insert {
        clip_id: u64,
        time_beats: f32,
        value: f32,
    },
    Move {
        clip_id: u64,
        point_id: u64,
        time_beats: f32,
        value: f32,
        first_frame: bool,
    },
    /// The lane's grab on the clip's own first/last point: value only,
    /// never time -- `move_point`'s own last-point time-drag resizes the
    /// library clip's `length_beats`, a content-level change that would
    /// conflict with the lane's separate, placement-level edge-drag on
    /// the same pixels (`plans/20260919.WaveformLodAndInlineAutomation.md`
    /// Part C).
    MoveValueOnly {
        clip_id: u64,
        point_id: u64,
        value: f32,
        first_frame: bool,
    },
    /// "Set value…" in a point's menu: the typed value, one undo step.
    SetValue {
        clip_id: u64,
        point_id: u64,
        value: f32,
    },
    /// "Delete" in a point's menu.
    Delete { clip_id: u64, point_id: u64 },
    /// A segment-bend drag on the curve itself, priority 3 of 4 (`plans/
    /// 20260919.WaveformLodAndInlineAutomation.md` Part C). `first_frame`
    /// is the same "push undo/history once" marker as `Move`'s.
    Bend {
        clip_id: u64,
        left_point_id: u64,
        delta_y_px: f32,
        height_px: f32,
        first_frame: bool,
    },
}

/// What a placed clip's content (a MIDI clip's notes, an automation
/// clip's curve) is drawn in on a Tracks-pane lane: near-white, so it reads
/// on any clip colour.
pub(crate) fn clip_content_color() -> egui::Color32 {
    egui::Color32::from_white_alpha(190)
}

/// Draws every placed automation instance in `automation_instances` into
/// `rect`: the dashed "held value" carry-over line between clips (see
/// `automation::evaluate_track`), then each instance's own dimmed,
/// box in the clip colour, precise curve (`automation_ui::segment_screen_
/// points`, not an approximation) and hover-only point dots. Shared
/// verbatim between a Tracks-pane row's own lane (`draw_lane`, below)
/// and the piano roll's clip-bound automation lane (`piano_roll.rs`'s
/// `draw_panel`) -- both call this with their own `rect`/`view`, which is
/// all the geometry this needs (`AutomationLaneMap`'s own doc comment
/// explains why that's enough to make it height-agnostic). `curve_color`
/// draws the curve and its dots: [`clip_content_color`] on a Tracks-pane
/// lane, the accent in the piano roll's own lane. Without `show_curves`
/// (a row too short for content, `track_layout::shows_clip_content`) each
/// clip is its box alone.
/// The points `inst` plays: a generated clip's render at the song's tempo where it starts.
fn points_of(
    clip: &automation::AutomationLibraryClip,
    inst: &AutomationClipInstance,
    length: f32,
    map: Option<&crate::tempo_map::TempoMap>,
) -> std::sync::Arc<[automation::AutomationPoint]> {
    match map {
        Some(map) => clip.points_at(length, map.bpm_at(f64::from(inst.start_beat)) as f32),
        None => clip.points_for(length),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_automation_instances(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    pointer_pos: Option<egui::Pos2>,
    // Every placed clip's colour: its track's (a Linked track's parent's), the DAW accent on
    // the tempo row; a clip carries none of its own.
    clip_color: egui::Color32,
    curve_color: egui::Color32,
    show_curves: bool,
    // The song's map, for a generated clip's render at the tempo where each placement starts;
    // `None` (the piano roll's lane, whose clip has no song position) renders at the default.
    song_map: Option<&crate::tempo_map::TempoMap>,
) {
    // Between clips, and after the last one, an Automation track holds
    // the value the preceding clip ended on, and before the first clip the
    // value that clip starts on (see `automation::evaluate_lane`): shown as
    // a thin dotted line in that clip's color at the held value's height,
    // from the song's start to the first clip, and from each clip's end to
    // the next clip's start (or the lane's right edge). Clipped to the
    // lane, so it stays visible with the clip itself scrolled out of view.
    if show_curves {
        // (start, end, value at its start, value it ends on, colour, a knob clip). An Add or
        // Multiply clip holds nothing (it steps back to neutral at its end), and the tempo before the
        // first tempo clip is the start tempo, which the tempo row draws itself.
        let mut spans: Vec<(f32, f32, f32, f32, egui::Color32, bool)> = automation_instances
            .iter()
            .filter_map(|inst| {
                let clip = automation_library.iter().find(|c| c.id == inst.clip_id)?;
                if clip.mode != automation::ClipMode::Absolute {
                    return None;
                }
                let length = inst.effective_length(automation_library);
                let points = points_of(clip, inst, length, song_map);
                let first = automation::evaluate_curve(&points, inst.trim_start)?;
                let held = automation::evaluate_curve(&points, inst.trim_start + length)?;
                Some((
                    inst.start_beat,
                    inst.start_beat + length,
                    first,
                    held,
                    clip_color,
                    clip.domain == automation::ClipDomain::Knob,
                ))
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(&(start_beat, _, first, _, color, true)) = spans.first() {
            let x0 = view.beat_to_x(rect, 0.0).max(rect.left());
            let x1 = view.beat_to_x(rect, start_beat).min(rect.right());
            if x0 < x1 {
                let y = held_value_y(rect, first);
                painter.add(egui::Shape::dashed_line(
                    &[egui::pos2(x0, y), egui::pos2(x1, y)],
                    egui::Stroke::new(1.0_f32, color),
                    2.0,
                    3.0,
                ));
            }
        }
        for (i, &(_, end_beat, _, held, color, _)) in spans.iter().enumerate() {
            let x0 = view.beat_to_x(rect, end_beat).max(rect.left());
            let x1 = spans
                .get(i + 1)
                .map(|next| view.beat_to_x(rect, next.0))
                .unwrap_or(rect.right())
                .min(rect.right());
            if x0 >= x1 {
                continue;
            }
            let y = held_value_y(rect, held);
            painter.add(egui::Shape::dashed_line(
                &[egui::pos2(x0, y), egui::pos2(x1, y)],
                egui::Stroke::new(1.0_f32, color),
                2.0,
                3.0,
            ));
        }
    }

    // Placed automation clips: a dimmed, name-colored box (translucent
    // like a placed sample clip's own background, so the beat grid still
    // shows through) with a solid-color border, and a mini-preview of the
    // curve.
    for inst in automation_instances {
        let Some(clip) = automation_library.iter().find(|c| c.id == inst.clip_id) else {
            continue;
        };
        let Some(clip_rect) = automation_instance_rect(view, rect, inst, automation_library) else {
            continue;
        };
        let fill = clip_color;
        // Same treatment as a placed sample clip's own background
        // (`sample_instances` above): the *fill* dimmed/translucent, the
        // border stroke left at full strength for contrast.
        painter.rect_filled(clip_rect, 2.0, fill.gamma_multiply(0.35));
        painter.rect_stroke(
            clip_rect,
            2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, fill),
            egui::StrokeKind::Inside,
        );
        if show_curves && clip_rect.width() > 6.0 {
            // The exact curve, not an approximation: the placement's own
            // window (trimmed from `trim_start`, holding its last value
            // past the curve's end) mapped through `segment_screen_
            // points` -- the same segment math the automation editor
            // itself draws and hit-tests with -- instead of a fixed
            // sample count spread evenly across the box. That fixed-
            // count resampling is what made the preview's shape visibly
            // shift as a clip was stretched or trimmed: the same 16
            // samples landed at different points along the curve every
            // time the window length changed, rather than showing the
            // real points/segments cropped to whatever's visible.
            // Clipped to the box since, unlike the editor's own full
            // grid, a segment can run off either edge once trimmed.
            let length = inst.effective_length(automation_library);
            let map = AutomationLaneMap::new(clip_rect, inst.trim_start, length);
            let beat_to_x = |t: f32| map.beat_to_x(t);
            let value_to_y = |v: f32| map.value_to_y(v);
            let preview_color = curve_color;
            let clipped = painter.with_clip_rect(clip_rect);
            // A generated clip plays its render; its hand-editable points are
            // none, so it has no dots to grab or show.
            let shown = points_of(clip, inst, length, song_map);
            let editable = clip.editable_points();
            let in_view = clipped.clip_rect();
            let line = super::super::automation_ui::curve_polyline(
                &shown,
                (
                    map.x_to_beat(in_view.left()),
                    map.x_to_beat(in_view.right()),
                ),
                &beat_to_x,
                &value_to_y,
            );
            clipped.add(egui::Shape::line(
                line,
                egui::Stroke::new(1.0_f32, preview_color),
            ));
            // Interior dots only while the pointer is over this clip's own
            // box (Part B's hover affordance): at rest, a zoomed-out lane
            // full of tiny dots reads as noise, and the tight 3px hit
            // zones need this to be discoverable at all. The first/last
            // points stay visible always -- they're landmarks -- and, now
            // that they're grabbable too (Part C, value-only), enlarge on
            // hover exactly like an interior dot does. The hovered dot is
            // found with the exact same hit tests a press would use
            // (`interior_point_near`/`end_point_near`), so what lights up
            // is what a press would grab.
            let hover_pos = pointer_pos.filter(|p| clip_rect.contains(*p));
            let hovering = hover_pos.is_some();
            let hovered_point_id = hover_pos.and_then(|p| {
                super::super::automation_ui::interior_point_near(
                    editable,
                    &beat_to_x,
                    &value_to_y,
                    p,
                    super::super::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .or_else(|| {
                    super::super::automation_ui::end_point_near(
                        editable,
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(p),
                    )
                })
            });
            for (idx, point) in editable.iter().enumerate() {
                let is_interior = idx != 0 && idx + 1 != editable.len();
                if is_interior && !hovering {
                    continue;
                }
                let center = egui::pos2(beat_to_x(point.time_beats), value_to_y(point.value));
                crate::ui::widgets::paint_handle_dot(
                    &clipped,
                    center,
                    hovered_point_id == Some(point.id),
                    preview_color,
                );
            }
        }
        if clip_rect.width() > 24.0 && clip_rect.height() > 9.0 {
            let label = if clip.is_generated() {
                format!("{} {}", crate::ui::icons::GENERATED, clip.name)
            } else {
                clip.name.clone()
            };
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                &label,
                crate::fonts::small_font(),
                theme::palette().clip_text,
            );
        }
    }
}
