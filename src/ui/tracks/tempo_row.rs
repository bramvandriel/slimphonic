//! The tempo row in the Tracks pane: header ("Tempo"; a click selects the row, which then shows the
//! standard height buttons) and a lane drawn
//! like an automation track's. A read-only view goes in, the app's actions come out
//! (`SlimphonicApp::apply_tempo_row_output`): the lane's gestures are the shared
//! `automation_lane_gestures` with `LaneOwner::TempoRow`.

use super::*;
use crate::automation::tempo::{bpm_of_percent, percent_of_bpm};
use crate::lane_owner::LaneOwner;
use crate::tempo_map::TempoMap;
use crate::time::TEMPO_RANGE;
use crate::track_selection::ClickMods;
use crate::ui::editor_profile::EditorProfile;

/// What the row needs to draw and read input this frame.
pub(crate) struct TempoRowView<'a> {
    /// The whole row, header and lane, as the Tracks pane laid it out.
    pub rect: egui::Rect,
    /// The lanes' left edge: the header ends here.
    pub split_x: f32,
    pub view: TimelineView,
    /// Collapsed or Standard (`SlimphonicApp::tempo_row_state`).
    pub state: HeightState,
    /// The row is the Tracks pane's selection (`Selection::TempoRow`).
    pub row_selected: bool,
    pub layout: &'a crate::settings::TrackLayoutConfig,
    pub instances: &'a [AutomationClipInstance],
    pub library: &'a [automation::AutomationLibraryClip],
    /// The clips placements wait for (`ClipLibraries::waiting`).
    pub waiting: &'a [(crate::ClipKind, u64, String)],
    /// The tempo the song plays, drawn as one line.
    pub map: &'a TempoMap,
    pub start_bpm: f32,
    pub meter: TimeSignature,
    pub total_bars: u32,
    pub grid_division: u32,
    pub grid: crate::span_edit::SnapGrid,
    pub snap: bool,
    pub overlays: Overlays<'a>,
    pub playhead_beats: f32,
    pub playing: bool,
    pub pointer_pos: Option<egui::Pos2>,
    pub pointer_released: bool,
    /// What is being dragged out of the Browser, if anything.
    pub dragging: Option<&'a DragPayload>,
    /// The row's placements the clip selection holds (instance ids).
    pub selected: Vec<u64>,
    /// The Tracks pane's box selection, which a press on empty lane starts.
    pub select_box: crate::ui::SelectBox,
    pub eraser: Option<EraserStroke>,
    /// A set of selected placements is being dragged (from any lane): the plan and the beats
    /// it moves by with the pointer where it is. The row hides its members and draws shadows.
    pub set_drag: Option<(&'a crate::app_clips::SetDragPlan, f32)>,
    /// The tempo comes from outside (`SlimphonicApp::tempo_from_outside`): the row is drawn
    /// inactive and takes no edits; it still selects and steps its height.
    pub disabled: bool,
}

/// What the row asks for this frame.
#[derive(Default)]
pub(crate) struct TempoRowOutput {
    /// A press on a height button (selected row only): steps the row, never a track.
    pub height_step: Option<HeightStep>,
    /// The header, or the collapsed line, was clicked: the row becomes the selection.
    pub select: bool,
    /// A plain click on the collapsed line while selected: back to Standard.
    pub expand: bool,
    pub lane: Vec<LaneAction>,
    /// A Browser clip let go over the row: the beat under the pointer.
    pub drop_at: Option<f32>,
    /// The start-tempo triangle: where it is dragged to this frame, if it is.
    pub start_tempo: Option<StartTempoDrag>,
    /// A click on a placement, with the selection modifiers.
    pub clip_click: Option<(crate::app_clips::SelectedClipInstance, ClickMods)>,
    /// A click on empty lane, or the eraser's press: the clip selection ends.
    pub clear_selection: bool,
    /// A right-click (where it means the menu) on a placement.
    pub clip_menu: Option<ClipMenu>,
}

/// A drag of the start-tempo triangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StartTempoDrag {
    /// The tempo under the pointer, snapped as a tempo clip's points are.
    pub bpm: f32,
    /// The pointer was let go this frame.
    pub released: bool,
}

/// The collapsed line's click band: the whole row's width, taller than the line.
fn lane_band(v: &TempoRowView<'_>) -> egui::Rect {
    let extra = (v.layout.collapsed_click_height - v.rect.height()).max(0.0) / 2.0;
    v.rect.expand2(egui::vec2(0.0, extra))
}

/// The lane's drop zone: the lane, and for a collapsed row the click band around its line.
fn drop_zone(lane: egui::Rect, layout: &crate::settings::TrackLayoutConfig) -> egui::Rect {
    let extra = (layout.collapsed_click_height - lane.height()).max(0.0) / 2.0;
    lane.expand2(egui::vec2(0.0, extra))
}

/// Draws the tempo row and reads its input.
pub(crate) fn draw_tempo_row(ui: &mut egui::Ui, v: &TempoRowView<'_>) -> TempoRowOutput {
    let mut out = TempoRowOutput::default();
    let visuals = ui.visuals().clone();
    let collapsed = v.state == HeightState::Collapsed;
    let lane = egui::Rect::from_x_y_ranges(v.split_x..=v.rect.right(), v.rect.y_range());
    let painter = ui.painter().clone();

    let fill = if v.row_selected {
        blend_color(visuals.panel_fill, header::NEUTRAL_TRACK_COLOR, 0.15)
    } else {
        visuals.faint_bg_color
    };
    painter.rect_filled(v.rect, 0.0, fill);
    if !collapsed {
        // Registered before the label, so a press anywhere on the header selects the row.
        let header_rect = egui::Rect::from_x_y_ranges(v.rect.left()..=v.split_x, v.rect.y_range());
        let header = ui.interact(
            header_rect,
            egui::Id::new("tempo_row_header"),
            egui::Sense::click(),
        );
        out.select |= header.clicked();
        header::draw_tempo_label(
            ui,
            v.rect,
            v.row_selected,
            v.disabled.then(|| crate::texts::text("tempo_row.external")),
        );
    }

    let lane_painter = painter.with_clip_rect(lane);
    lane_painter.rect_filled(lane, 2.0, visuals.extreme_bg_color);
    draw_beat_grid(
        &lane_painter,
        lane,
        &v.view,
        v.total_bars,
        v.meter,
        v.grid_division,
        &visuals,
    );
    draw_timeline_overlays(&lane_painter, lane, v.view, v.overlays);
    let show_content = crate::track_layout::shows_clip_content(lane.height(), v.layout);
    let row_members: Vec<u64> = v.set_drag.map_or_else(Vec::new, |(plan, _)| {
        plan.members
            .iter()
            .filter(|(_, sel, _)| sel.owner == SelectionOwner::TempoRow)
            .map(|(_, sel, _)| sel.instance_id)
            .collect()
    });
    let shown: std::borrow::Cow<[AutomationClipInstance]> = if row_members.is_empty() {
        std::borrow::Cow::Borrowed(v.instances)
    } else {
        std::borrow::Cow::Owned(
            v.instances
                .iter()
                .filter(|i| !row_members.contains(&i.id))
                .cloned()
                .collect(),
        )
    };
    draw_waiting_automation(&lane_painter, v.view, lane, &shown, v.library, v.waiting);
    draw_automation_instances(
        &lane_painter,
        v.view,
        lane,
        &shown,
        v.library,
        v.pointer_pos,
        crate::theme::palette().daw_accent,
        clip_content_color(),
        show_content,
        None,
    );
    if show_content {
        draw_played_tempo(&lane_painter, v, lane);
    }
    draw_selection_outlines(&lane_painter, v, lane);
    if v.disabled {
        // The pane's own fill over the content, the way a frozen track's clips grey.
        let pane = crate::ui::widgets::inactive_look(&visuals).pill;
        lane_painter.rect_filled(lane, 2.0, pane.gamma_multiply(0.6));
    }
    if let Some((_, delta)) = v.set_drag {
        let moved: Vec<_> = (v.instances.iter())
            .filter(|i| row_members.contains(&i.id))
            .map(|i| {
                let mut moved = i.clone();
                moved.start_beat += delta;
                moved
            })
            .collect();
        draw_automation_instances(
            &lane_painter,
            v.view,
            lane,
            &moved,
            v.library,
            None,
            crate::theme::palette().daw_accent,
            clip_content_color(),
            show_content,
            None,
        );
    }
    draw_section_lines(&lane_painter, lane, v.view, v.overlays.sections);
    draw_playhead(&lane_painter, lane, v.playhead_beats, v.view, v.playing);
    if collapsed {
        let band = lane_band(v);
        match row::collapsed_row_clicks(ui, header::RowId::TempoRow, "Tempo", band, v.row_selected)
        {
            Some(row::CollapsedClick::Expand) => out.expand = true,
            Some(row::CollapsedClick::Select(_)) => out.select = true,
            None => {}
        }
    }

    if !v.disabled {
        drop_target(ui, v, lane, &mut out);
    }
    if !collapsed {
        if !v.disabled {
            let response = ui.interact(
                lane,
                egui::Id::new("tempo_row_lane"),
                egui::Sense::click_and_drag(),
            );
            let geo = LaneGeometry {
                view: v.view,
                rect: lane,
                library: v.library,
                grid: v.grid,
                snap: v.snap,
            };
            let actions = automation_lane_gestures(
                ui,
                &response,
                &LaneOwner::TempoRow,
                v.instances,
                &geo,
                v.eraser,
            );
            let point_menu_opened = actions
                .iter()
                .any(|a| matches!(a, LaneAction::PointMenuOpened));
            // The clip selection's gestures are a track lane's (`lane_selection.rs`); the rest of
            // the actions go on to `apply_lane_actions`.
            for action in actions {
                match action {
                    LaneAction::Click {
                        click, instance_id, ..
                    } if click.is_single() => match instance_id {
                        Some(id) => {
                            out.clip_click = Some(clip_click(
                                ui,
                                SelectionOwner::TempoRow,
                                ClipKind::Automation,
                                id,
                            ))
                        }
                        None => out.clear_selection = true,
                    },
                    LaneAction::EmptyPress { pos } => v.select_box.press(ui.ctx(), pos),
                    other => out.lane.push(other),
                }
            }
            if erasing_press(ui) && ui.rect_contains_pointer(v.rect) {
                out.clear_selection = true;
            }
            let menu = menu_click(
                ui,
                &response,
                point_menu_opened,
                LaneOwner::TempoRow,
                ClipKind::Automation,
                |pos| {
                    let beat = v.view.x_to_beat(lane, pos.x);
                    let hit = hit_test_body(v.instances, beat, |i| i.effective_length(v.library));
                    match v.instances.iter().find(|i| Some(i.id) == hit) {
                        Some(inst) => MenuHit::Clip {
                            instance_id: inst.id,
                            clip: ClipRef::Automation(inst.clip_id),
                            rect: automation_instance_rect(v.view, lane, inst, v.library),
                        },
                        None => MenuHit::Empty,
                    }
                },
            );
            if let Some(LaneMenuClick::Clip(menu)) = menu {
                out.clip_menu = Some(menu);
            }
            // Over the lane, so a press on the triangle is its drag, not a clip gesture.
            if show_content {
                out.start_tempo = start_tempo_drag(ui, v, lane);
            }
        }
        if v.row_selected {
            // Last, over the lane and its gestures, so a press on a button is never theirs.
            out.height_step = header::draw_height_buttons(
                ui,
                header::RowId::TempoRow,
                v.rect,
                HeightState::Standard,
                v.layout.standard_height,
                false,
            );
        }
    }
    out
}

/// The selected placements outlined in the selection colour, on top of their curves.
fn draw_selection_outlines(painter: &egui::Painter, v: &TempoRowView<'_>, lane: egui::Rect) {
    for inst in v.instances.iter().filter(|i| v.selected.contains(&i.id)) {
        let len = inst.effective_length(v.library);
        let rect = clip_box(
            lane,
            v.view.beat_to_x(lane, inst.start_beat),
            v.view.beat_to_x(lane, inst.start_beat + len),
        );
        painter.rect_stroke(
            rect,
            2.0,
            egui::Stroke::new(1.0_f32, theme::palette().selection_stroke),
            egui::StrokeKind::Inside,
        );
    }
}

/// The height of `bpm` on the row's axis, clamped to its edges: a tempo outside 40..300 sits
/// on the top or bottom edge. The same mapping the clips' curves are drawn with.
fn bpm_y(lane: egui::Rect, bpm: f64) -> f32 {
    let clamped = bpm.clamp(*TEMPO_RANGE.start() as f64, *TEMPO_RANGE.end() as f64) as f32;
    held_value_y(lane, percent_of_bpm(clamped))
}

/// The playhead colour's lines over the clips: the tempo the song plays as one line, and the
/// start tempo as a triangle at beat 0 with a dotted hold line to the first tempo clip.
fn draw_played_tempo(painter: &egui::Painter, v: &TempoRowView<'_>, lane: egui::Rect) {
    let color = theme::palette().playhead;
    let stroke = egui::Stroke::new(1.0_f32, color);
    let step = 2.0;
    let mut line = Vec::new();
    let mut x = lane.left();
    while x <= lane.right() {
        let beat = f64::from(v.view.x_to_beat(lane, x).max(0.0));
        line.push(egui::pos2(x, bpm_y(lane, v.map.bpm_at(beat))));
        x += step;
    }
    painter.add(egui::Shape::line(line, stroke));

    let y = bpm_y(lane, f64::from(v.start_bpm));
    let x0 = v.view.beat_to_x(lane, 0.0);
    let first_tempo_clip = v
        .instances
        .iter()
        .filter(|i| {
            v.library
                .iter()
                .any(|c| c.id == i.clip_id && c.is_tempo() && !c.is_adjustment())
        })
        .map(|i| i.start_beat)
        .fold(f32::INFINITY, f32::min);
    let hold_to = if first_tempo_clip.is_finite() {
        v.view.beat_to_x(lane, first_tempo_clip)
    } else {
        lane.right()
    };
    let (from, to) = (x0.max(lane.left()), hold_to.min(lane.right()));
    if from < to {
        painter.add(egui::Shape::dashed_line(
            &[egui::pos2(from, y), egui::pos2(to, y)],
            stroke,
            2.0,
            3.0,
        ));
    }
    if (lane.left()..=lane.right()).contains(&x0) {
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(x0, y - 4.0),
                egui::pos2(x0 + 6.0, y),
                egui::pos2(x0, y + 4.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
    }
}

/// The start-tempo triangle's hit area, and its vertical drag: the tempo under the pointer
/// snapped to whole BPM (a tenth with snapping bypassed), as `EditorProfile` snaps a tempo clip.
fn start_tempo_drag(
    ui: &mut egui::Ui,
    v: &TempoRowView<'_>,
    lane: egui::Rect,
) -> Option<StartTempoDrag> {
    let x0 = v.view.beat_to_x(lane, 0.0);
    if !(lane.left()..=lane.right()).contains(&x0) {
        return None;
    }
    let y = bpm_y(lane, f64::from(v.start_bpm));
    let area = egui::Rect::from_center_size(egui::pos2(x0 + 3.0, y), egui::vec2(14.0, 12.0));
    let response = ui
        .interact(area, egui::Id::new("tempo_row_start"), egui::Sense::drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(crate::texts::text("tempo_row.start_tempo"));
    let released = response.drag_stopped();
    if !response.dragged() && !released {
        return None;
    }
    let pointer_y = response.interact_pointer_pos().map_or(y, |p| p.y);
    let percent = AutomationLaneMap::new(clip_box(lane, lane.left(), lane.right()), 0.0, 1.0)
        .y_to_value(pointer_y);
    let axis = EditorProfile::of(
        automation::ClipDomain::Tempo,
        automation::ClipMode::Absolute,
    )
    .axis();
    Some(StartTempoDrag {
        bpm: bpm_of_percent(axis.snap(percent, v.snap)),
        released,
    })
}

/// A Browser clip carried over the row: a tempo or adjustment clip lights the lane and lands at
/// the pointer's beat; an LFO-macher lights it too and is made locked to Multiply; a lone track clip is let through to be refused with a Status line.
fn drop_target(
    ui: &mut egui::Ui,
    v: &TempoRowView<'_>,
    lane: egui::Rect,
    out: &mut TempoRowOutput,
) {
    let Some(pos) = v
        .pointer_pos
        .filter(|p| drop_zone(lane, v.layout).contains(*p))
    else {
        return;
    };
    let beat = v.view.x_to_beat(lane, pos.x);
    // A set moves in time only, so the row takes it as any lane does.
    if v.set_drag.is_some() {
        ui.painter().rect_stroke(
            lane,
            2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
            egui::StrokeKind::Inside,
        );
        if v.pointer_released {
            out.drop_at = Some(beat);
        }
        return;
    }
    let tempo_clip = match v.dragging {
        Some(DragPayload::AutomationFromLibrary(id)) => {
            v.library.iter().find(|c| c.id == *id && c.is_tempo())
        }
        _ => None,
    };
    if tempo_clip.is_none() && matches!(v.dragging, Some(DragPayload::NewLfoMacher)) {
        ui.painter().rect_stroke(
            lane,
            2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(clip) = tempo_clip {
        ui.painter().rect_stroke(
            lane,
            2.0,
            egui::Stroke::new(theme::BORDER_WIDTH, theme::palette().drag_drop_highlight),
            egui::StrokeKind::Inside,
        );
        let snapped = crate::clip_placement::snapped_place(beat, v.grid, v.snap);
        row::draw_landing_preview(ui, v.view, lane, snapped, clip.length_beats);
    }
    let offered = tempo_clip.is_some()
        || matches!(
            v.dragging,
            Some(
                DragPayload::AutomationFromLibrary(_)
                    | DragPayload::NewLfoMacher
                    | DragPayload::Instance { .. }
            )
        );
    if offered && v.pointer_released {
        out.drop_at = Some(beat);
    }
}
