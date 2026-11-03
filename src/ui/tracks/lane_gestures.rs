//! What a press, drag and release on a track's lane does: clicks, the eraser, clip/fade/stretch drags, the hover cursor.

use super::fade_handles::{
    bend_tension, covered_strip_at, drag_status, dragged_fade_secs, gain_delta_db, hit_fade,
    hit_gain, hit_stretch, set_manual_secs, FadeDrag, FadeEdit, FadeEditKind, FadeGrab,
    FadeHandles, FadeSide, GainEdit, GainEditKind,
};
use super::row::{selection_click, RowCtx};
use super::stretch_grips::{self, StretchDrag};
use super::*;
use crate::lane_owner::LaneOwner;

/// The `ui.memory()` keys a lane's gestures remember a press under, so a
/// drag keeps acting on what the press grabbed.
pub(super) struct LaneIds {
    /// An edge press: the instance being trimmed/extended.
    resize: egui::Id,
    /// An automation point press: `(instance_id, point_id, value_only)`.
    point_drag: egui::Id,
    /// An automation curve press: `(instance_id, left_point_id)`.
    segment_drag: egui::Id,
    /// A fade handle press: the `FadeDrag` in progress.
    fade_drag: egui::Id,
    /// A gain semicircle press: the clip whose gain is being dragged.
    pub(super) gain_drag: egui::Id,
    /// A stretch grip press: the `StretchDrag` in progress.
    stretch_drag: egui::Id,
}

impl LaneIds {
    pub(super) fn new(lane_response: &egui::Response) -> Self {
        Self {
            resize: lane_response.id.with("instance_resize"),
            point_drag: lane_response.id.with("automation_point_drag"),
            segment_drag: lane_response.id.with("automation_segment_drag"),
            fade_drag: lane_response.id.with("clip_fade_drag"),
            gain_drag: lane_response.id.with("clip_gain_drag"),
            stretch_drag: lane_response.id.with("clip_stretch_drag"),
        }
    }
}

/// The fade handles of `track`'s sample clips that show with the pointer at `pointer`.
/// One builder for the press, the clicks, the cursor and the painting, so they agree.
fn track_fade_handles(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pointer: Option<egui::Pos2>,
) -> (FadeHandles, Vec<crate::clip_mix::ResolvedClip>) {
    if track.lane_clip_kind() != ClipKind::Sample {
        return (FadeHandles::default(), Vec::new());
    }
    let resolved = crate::clip_mix::resolve_track(
        &track.sample_instances,
        row.libs.sample,
        row.libs.tempo_bpm,
        row.mix_rate,
        row.declick_clip_edges,
    );
    let selected: Vec<(ClipKind, u64)> = row
        .selected_instance
        .iter()
        .filter(|sel| sel.track_id == track.id)
        .map(|sel| (sel.kind, sel.instance_id))
        .collect();
    let handles = FadeHandles::build(
        row.view,
        lane_rect,
        &resolved,
        &selected,
        pointer,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen(),
    );
    (handles, resolved)
}

/// The fade edit a right-click at `pos` makes, if it lands on a handle: the curve or
/// circle returns to the automatic curve, a triangle to the automatic length; a
/// double-click (`toggle`) makes none (one curve covers every shape).
fn fade_click_edit(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
    toggle: bool,
) -> Option<(u64, FadeEdit)> {
    let (handles, _) = track_fade_handles(track, lane_rect, row, Some(pos));
    let (instance_id, side, grab) = hit_fade(&handles.hit(pos)?)?;
    let kind = match (grab, toggle) {
        (_, true) => return None,
        (FadeGrab::Tension, false) => FadeEditKind::ResetCurve,
        (FadeGrab::Length, false) => FadeEditKind::ResetToAuto,
    };
    Some((
        track.id,
        FadeEdit {
            instance_id,
            side,
            kind,
        },
    ))
}

/// The covered clip whose strip lies under `pos`, as a hit the click and the press take
/// before the beat-only body test (the clip above it owns every other pixel).
fn covered_strip_hit(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<u64> {
    if track.lane_clip_kind() != ClipKind::Sample
        || track.is_frozen()
        || !crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
    {
        return None;
    }
    let (_, resolved) = track_fade_handles(track, lane_rect, row, Some(pos));
    covered_strip_at(row.view, lane_rect, &resolved, pos)
}

/// Right-click reset of the handle under `pos`, if any: a fade triangle returns to auto,
/// its curve or circle to S-curve and no tension, the semicircle to 0 dB. The edit goes
/// to the actions; `true` when `pos` lies on a handle, whatever the edit would change.
fn handle_reset(
    track: &Track,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
    pos: egui::Pos2,
) -> bool {
    if track.lane_clip_kind() != ClipKind::Sample {
        return false;
    }
    let (handles, _) = track_fade_handles(track, lane_rect, row, Some(pos));
    let Some(hit) = handles.hit(pos) else {
        return false;
    };
    if let Some(id) = hit_gain(&hit) {
        row.actions.gain_edit = Some((
            track.id,
            GainEdit {
                instance_id: id,
                kind: GainEditKind::Reset,
            },
        ));
    } else {
        row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos, false);
    }
    true
}

/// Hover cursors: resize near an instance's edge (or mid-resize), a
/// pointing hand over an automation point or curve.
pub(super) fn lane_hover_cursor(
    ui: &mut egui::Ui,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    // Resize cursor near an instance's edge, hovering or
    // mid-resize. True for a Sample or Recording
    // track alike -- both place and interact with
    // sample clips on their lane identically.
    let is_sample_track = track.kind.supports_sample_clips();
    // An Automation instance has no edge-resize gesture yet:
    // body-drag only.
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    let resizing_now = !is_automation_track
        && lane_response.dragged_by(egui::PointerButton::Primary)
        && ui
            .memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id))
            .flatten()
            .is_some();
    let near_edge = resizing_now
        || (lane_response
            .hover_pos()
            .map(|pos| {
                let hit = if is_automation_track {
                    hit_test_edges(
                        &track.automation_instances,
                        |inst| inst.effective_length(row.libs.automation),
                        row.view,
                        lane_rect,
                        pos,
                    )
                } else if is_sample_track {
                    hit_test_edges(
                        &track.sample_instances,
                        |inst| inst.length_beats(row.libs.sample, row.libs.tempo_bpm),
                        row.view,
                        lane_rect,
                        pos,
                    )
                } else {
                    hit_test_edges(
                        &track.midi_instances,
                        |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                        row.view,
                        lane_rect,
                        pos,
                    )
                };
                matches!(
                    hit,
                    Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_))
                )
            })
            .unwrap_or(false));
    // On a sample lane the handles decide: a fade-length handle keeps the normal pointer
    // even on the clip's edge, so the resize cursor means trim and nothing else.
    let handle_hit = if is_sample_track {
        lane_response.hover_pos().and_then(|pos| {
            track_fade_handles(track, lane_rect, row, Some(pos))
                .0
                .hit(pos)
        })
    } else {
        None
    };
    if let Some(icon) = super::fade_handles::lane_cursor(near_edge, handle_hit.as_ref()) {
        ui.ctx().set_cursor_icon(icon);
    }
    let stretching = ui
        .memory(|m| m.data.get_temp::<Option<StretchDrag>>(ids.stretch_drag))
        .flatten()
        .is_some()
        && lane_response.dragged_by(egui::PointerButton::Primary);
    if stretching {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
    } else if handle_hit.as_ref().and_then(hit_stretch).is_some() {
        lane_response
            .clone()
            .on_hover_text(stretch_grips::HOVER_TEXT);
    }

    // Automation-only hover cursor, same priority as the
    // press/click gestures below: an interior or end
    // point wins (overriding the edge cursor just set
    // above, exactly like an interior point already
    // does -- an end point coincides with the edge in
    // the common untrimmed case, so it must win the
    // same way to be grabbable at all), the curve
    // itself hints the double-click-to-add gesture
    // otherwise. Same hit tests a press would use, so
    // what lights up is what a click would grab.
    if is_automation_track {
        if let Some(pos) = lane_response.hover_pos() {
            if let Some((_, clip, map)) = automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            ) {
                let beat_to_x = |t: f32| map.beat_to_x(t);
                let value_to_y = |v: f32| map.value_to_y(v);
                let near_point = crate::ui::automation_ui::interior_point_near(
                    clip.editable_points(),
                    &beat_to_x,
                    &value_to_y,
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .is_some()
                    || crate::ui::automation_ui::end_point_near(
                        clip.editable_points(),
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(pos),
                    )
                    .is_some();
                let near_curve = !near_point
                    && crate::ui::automation_ui::curve_distance(
                        clip.editable_points(),
                        &beat_to_x,
                        &value_to_y,
                        pos,
                    ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                if near_point || (near_curve && !near_edge) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        }
    }
}

/// Where placement `instance_id` is drawn on screen: its span on the
/// lane, cut to the lane's visible part.
pub(super) fn placement_screen_rect(
    row: &RowCtx<'_>,
    track: &Track,
    kind: ClipKind,
    instance_id: u64,
    lane_rect: egui::Rect,
) -> Option<egui::Rect> {
    let (start, len) = row.libs.span(track, kind, instance_id)?;
    let x0 = row.view.beat_to_x(lane_rect, start).max(lane_rect.left());
    let x1 = row
        .view
        .beat_to_x(lane_rect, start + len)
        .min(lane_rect.right());
    (x1 > x0).then(|| egui::Rect::from_x_y_ranges(x0..=x1, lane_rect.top()..=lane_rect.bottom()))
}

/// Double-click, click, the rename click and right-click on the lane.
pub(super) fn lane_clicks(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    row: &mut RowCtx<'_>,
) {
    // Double-click is kind-specific: open the clip's own
    // editor (Sampler, automation editor or piano roll),
    // or on empty space start a new clip where the kind
    // has one to start. Single click and right-click
    // below are the same for every kind.
    let lane_kind = track.lane_clip_kind();
    // A MIDI clip on a track with no instrument could never sound, so
    // nothing is placed there. A Group's lane only exists while it holds
    // an instrument (`midi_lanes`), and its own slot is always empty.
    let can_place_here = lane_kind != ClipKind::Midi
        || row.midi_lanes.contains(&track.id) && track.kind.is_bus_like()
        || !matches!(track.slot, InstrumentSlot::Empty);
    let click = lane_click(
        ui,
        ("tracks_lane", track.id),
        lane_response,
        row.view,
        lane_rect,
        row.grid_division,
        |beat| row.libs.hit(track, lane_kind, beat).map(|(id, _)| id),
    );
    if click.is_double() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            match lane_kind {
                // A sample clip has no editor to open; on its fade curve the
                // double-click toggles S-curve / single.
                ClipKind::Sample => {
                    row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos, true);
                }
                // Near the curve and off every point adds a
                // point; anywhere else on a clip (a point
                // included) opens the editor.
                ClipKind::Automation => {
                    if let Some((inst, clip, map)) = automation_instance_at(
                        row.view,
                        lane_rect,
                        &track.automation_instances,
                        row.libs.automation,
                        pos,
                    ) {
                        let snap = automation_point_snap(row.snap_grid(), row.effective_snap, inst);
                        match classify_automation_double_click(clip, &map, pos, snap) {
                            AutomationDoubleClickOutcome::AddPoint { time_beats, value } => {
                                row.actions.automation_point_edit =
                                    Some(AutomationPointEdit::Insert {
                                        clip_id: inst.clip_id,
                                        time_beats,
                                        value,
                                    });
                            }
                            AutomationDoubleClickOutcome::OpenEditor => {
                                row.actions.open_automation_editor_for = Some(inst.clip_id);
                            }
                        }
                    } else {
                        row.actions.place_new_automation_at = Some((i, beat.max(0.0)));
                    }
                    row.actions.focus_track_idx = Some(i);
                }
                ClipKind::Midi => match row.libs.hit(track, lane_kind, beat) {
                    Some((instance_id, clip)) => {
                        if let ClipRef::Midi(midi_id) = clip {
                            row.actions.open_piano_roll_for =
                                Some((midi_id, Some((track.id, instance_id))));
                        }
                        row.actions.focus_track_idx = Some(i);
                    }
                    None if can_place_here => {
                        row.actions.place_new_midi_at = Some((i, beat));
                        row.actions.focus_track_idx = Some(i);
                    }
                    None => {}
                },
            }
        }
    } else if click.is_single() {
        // Click one: select and load it onto the cursor (the selection
        // modifiers extend or toggle the set; the rename click selects it
        // and renames, below). A press never changed the selection, so a
        // drag of a selected clip can carry the set. Click empty space: select, and stamp the loaded
        // clip there if it's this lane's kind -- the one deliberate
        // exception to "a single click never creates content" (a new
        // clip is double-click's job).
        let beat = lane_response
            .interact_pointer_pos()
            .map(|pos| row.view.x_to_beat(lane_rect, pos.x));
        // A covered clip's strip is clickable though a clip above owns its beats.
        let strip = lane_response
            .interact_pointer_pos()
            .and_then(|pos| covered_strip_hit(track, lane_rect, row, pos))
            .and_then(|id| {
                let inst = track.sample_instances.iter().find(|c| c.id == id)?;
                Some((id, ClipRef::Sample(inst.sample_id)))
            });
        match strip.or_else(|| beat.and_then(|beat| row.libs.hit(track, lane_kind, beat))) {
            Some((instance_id, clip)) => {
                *row.loaded_clip = Some(crate::app_clips::LoadedClip {
                    clip,
                    copy: track.clip_instance_copy(lane_kind, instance_id),
                });
                let mods = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers));
                row.actions.clip_click = Some((
                    crate::app_clips::SelectedClipInstance {
                        track_id: track.id,
                        kind: lane_kind,
                        instance_id,
                    },
                    mods,
                ));
                row.actions.focus_track_idx = Some(i);
            }
            None => {
                row.selected_instance.clear();
                if let (Some(loaded), Some(beat)) = (row.loaded_clip.clone(), beat) {
                    if loaded.clip.kind() == lane_kind && can_place_here {
                        row.actions.place_loaded_at = Some((i, beat, loaded));
                    }
                }
                if ui.input(|inp| inp.modifiers.is_none()) {
                    row.actions.browser_tab = Some(crate::ui::LeftTab::Clips);
                }
                selection_click(ui, i, row);
            }
        }
    }
    // The rename click on a placement renames its library clip, the popup
    // just above this placement. A double-click opens the editor, so only
    // the Shift+click form applies here (F2, Ctrl+R and the menu always
    // rename).
    if rename_shift_click(ui, lane_response) {
        let hit = lane_response.interact_pointer_pos().and_then(|pos| {
            row.libs
                .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
        });
        if let Some((instance_id, clip)) = hit {
            if let Some(rect) = placement_screen_rect(row, track, lane_kind, instance_id, lane_rect)
            {
                row.actions.start_rename_clip =
                    Some((clip, row.libs.name(clip).unwrap_or_default(), rect));
            }
        }
    }
    // A right-button press where right-click erases clears the clip selection, whether
    // or not it hits a clip (the piano roll does the same for notes).
    let erasing_press = ui.input(|inp| {
        inp.pointer.button_pressed(egui::PointerButton::Secondary)
            && crate::controls::current().eraser(true, &inp.modifiers)
    });
    // A press on a handle resets it and leaves the selection alone.
    if erasing_press && lane_response.hovered() {
        let on_handle = lane_response.hover_pos().is_some_and(|pos| {
            lane_kind == ClipKind::Sample
                && track_fade_handles(track, lane_rect, row, Some(pos))
                    .0
                    .hit(pos)
                    .is_some()
        });
        row.actions.clear_clip_selection = !on_handle;
    }
    // Right-click a placement where right-click means the menu: its menu
    // (Open, Rename, Remove). Where it means delete, the eraser took the
    // press (`lane_eraser`): a click is a stroke of length zero.
    if lane_response.secondary_clicked() {
        let menu = ui.input(|inp| {
            crate::controls::current().rmb_on_item(&inp.modifiers)
                == crate::controls::RmbAction::Menu
        });
        if let Some(pos) = lane_response.interact_pointer_pos().filter(|_| menu) {
            if handle_reset(track, lane_rect, row, pos) {
                // The handle took the click.
            } else if let Some((instance_id, clip)) =
                row.libs
                    .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
            {
                let rect = placement_screen_rect(row, track, lane_kind, instance_id, lane_rect)
                    .unwrap_or(egui::Rect::from_center_size(pos, egui::Vec2::ZERO));
                row.actions.clip_menu = Some(ClipMenu {
                    track_idx: i,
                    kind: lane_kind,
                    instance_id,
                    clip,
                    pos,
                    rect,
                });
            } else if lane_kind == ClipKind::Automation {
                // Empty space on an Automation lane: the menu that starts a new LFO-macher.
                row.actions.lane_menu = Some(crate::ui::tracks::LaneMenu {
                    track_idx: i,
                    beat: row.view.x_to_beat(lane_rect, pos.x).max(0.0),
                    pos,
                });
            }
        }
    }
}

/// The eraser stroke over this lane: every placement it crosses goes. On
/// an automation lane an interior point under the stroke goes instead,
/// and the placement itself only on a click that hits no point, so a
/// sweep through a curve thins it without taking the clip.
pub(super) fn lane_eraser(i: usize, track: &Track, lane_rect: egui::Rect, row: &mut RowCtx<'_>) {
    let Some((a, b)) = row.eraser_stroke else {
        return;
    };
    let lane_kind = track.lane_clip_kind();
    // A press that starts on a handle resets it and erases nothing, this sweep through.
    if row.eraser_first_frame && lane_rect.contains(b) && handle_reset(track, lane_rect, row, b) {
        row.actions.eraser_suppressed = true;
        return;
    }
    for pos in crate::app_eraser::stroke_samples(a, b) {
        if !lane_rect.contains(pos) {
            continue;
        }
        if lane_kind == ClipKind::Automation {
            let point_hit = automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            )
            .and_then(|(inst, clip, map)| {
                let beat_to_x = |t: f32| map.beat_to_x(t);
                let value_to_y = |v: f32| map.value_to_y(v);
                crate::ui::automation_ui::interior_point_near(
                    clip.editable_points(),
                    &beat_to_x,
                    &value_to_y,
                    pos,
                    crate::ui::automation_ui::LANE_POINT_HIT_RADIUS,
                )
                .map(|point_id| (inst.clip_id, point_id))
            });
            if let Some((clip_id, point_id)) = point_hit {
                row.actions
                    .eraser_hits
                    .push(EraserHit::Point { clip_id, point_id });
                continue;
            }
            if !row.eraser_click {
                continue;
            }
        }
        if let Some((instance_id, _)) =
            row.libs
                .hit(track, lane_kind, row.view.x_to_beat(lane_rect, pos.x))
        {
            row.actions.eraser_hits.push(EraserHit::Instance {
                track_idx: i,
                kind: lane_kind,
                instance_id,
            });
        }
    }
}

/// A primary-button drag starting on the lane: classify the press once
/// (automation point, then edge resize, then curve bend, then body drag
/// or Ctrl+drag duplicate; an empty lane starts nothing) and remember
/// it for `lane_drag_continue`.
pub(super) fn lane_drag_start(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    let lane_kind = track.lane_clip_kind();
    // Drag off an instance's body: cross-track move via
    // `row.dragging`. Drag off an edge: trim in place, tracked
    // in `ui.memory()` and applied live. On an Automation
    // lane, an interior point under the press wins first
    // (gesture priority 1 of 3, `plans/20260919.
    // WaveformLodAndInlineAutomation.md` Part B), tracked
    // the same way as the resize state below.
    let point_drag_id = ids.point_drag;
    let segment_drag_id = ids.segment_drag;
    // Middle-mouse over a clip/lane must pan the view
    // (`apply_timeline_pan`, above), never pick up or
    // resize anything underneath the cursor --
    // `Response::dragged`/`drag_started` are button-
    // agnostic by default (reported live; same class
    // of bug already fixed in `effects_ui.rs`'s own
    // reorder-drag), so every site below is scoped
    // to `PointerButton::Primary` explicitly.
    if lane_response.drag_started_by(egui::PointerButton::Primary) {
        // Classify the drag from the press point, not
        // `interact_pointer_pos()`: by the time `drag_started`
        // fires the pointer has moved past the drag threshold,
        // enough to push an edge grab outside its zone.
        let press_pos = ui
            .input(|inp| inp.pointer.press_origin())
            .or_else(|| lane_response.interact_pointer_pos());
        // A fade handle wins over everything under it: remember the gesture, one undo
        // step opened here, and leave the trim and move machinery untouched.
        let handle_hit = press_pos
            .filter(|_| lane_kind == ClipKind::Sample)
            .and_then(|pos| {
                let (handles, resolved) = track_fade_handles(track, lane_rect, row, Some(pos));
                Some((handles.hit(pos)?, resolved))
            });
        let gain_grab = handle_hit.as_ref().and_then(|(hit, _)| hit_gain(hit));
        let fade_grab = handle_hit.as_ref().and_then(|(hit, resolved)| {
            let (id, side, grab) = hit_fade(hit)?;
            let r = resolved.iter().find(|r| r.id == id)?;
            Some(FadeDrag {
                instance_id: id,
                side,
                grab,
                start_len_beats: match side {
                    FadeSide::In => r.fade_in_beats,
                    FadeSide::Out => r.fade_out_beats,
                },
                clip_start_beat: r.start_beat,
                clip_end_beat: r.end_beat,
                start_tension: match side {
                    FadeSide::In => r.fade_in_tension,
                    FadeSide::Out => r.fade_out_tension,
                },
            })
        });
        let stretch_grab = handle_hit.as_ref().and_then(|(hit, _)| {
            let (id, side) = hit_stretch(hit)?;
            let inst = track.sample_instances.iter().find(|c| c.id == id)?;
            let lib = row.libs.sample.iter().find(|c| c.id == inst.sample_id)?;
            Some(StretchDrag::begin(inst, lib, row.libs.tempo_bpm, side))
        });
        ui.memory_mut(|m| {
            m.data.insert_temp(ids.fade_drag, fade_grab);
            m.data.insert_temp(ids.gain_drag, gain_grab);
            m.data.insert_temp(ids.stretch_drag, stretch_grab);
        });
        if fade_grab.is_some() || gain_grab.is_some() || stretch_grab.is_some() {
            row.actions.clip_resize_begun = true;
            ui.memory_mut(|m| {
                m.data.insert_temp(resize_id, None::<InstanceDragState>);
                m.data.insert_temp(point_drag_id, None::<(u64, u64, bool)>);
                m.data.insert_temp(segment_drag_id, None::<(u64, u64)>);
            });
            return;
        }
        // Resolved once, shared by the point check below and
        // the curve/segment check further down, so both agree
        // on exactly the same instance/clip/mapping a press
        // landed on.
        let automation_press_hit = press_pos.filter(|_| is_automation_track).and_then(|pos| {
            automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            )
            .map(|(inst, clip, map)| (pos, inst, clip, map))
        });
        // `(instance_id, point_id, value_only)`: an interior
        // grab moves both time and value; a first/last grab
        // (`end_point_near`) is value-only, `move_point`'s own
        // last-point time-drag being a library-wide
        // `length_beats` resize that would collide with the
        // lane's separate, placement-level edge-drag on the
        // same pixels (`plans/20260919.
        // WaveformLodAndInlineAutomation.md` Part C).
        let point_press: Option<(u64, u64, bool)> =
            automation_press_hit
                .as_ref()
                .and_then(|(pos, inst, clip, map)| {
                    let beat_to_x = |t: f32| map.beat_to_x(t);
                    let value_to_y = |v: f32| map.value_to_y(v);
                    if let Some(hit) = crate::ui::automation_ui::classify_automation_press(
                        clip.editable_points(),
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(*pos),
                    ) {
                        return Some((inst.id, hit.point_id, false));
                    }
                    crate::ui::automation_ui::end_point_near(
                        clip.editable_points(),
                        map.window(),
                        &beat_to_x,
                        &value_to_y,
                        Some(*pos),
                    )
                    .map(|point_id| (inst.id, point_id, true))
                });
        // Always written, `None` included, so a later body/
        // resize drag on the same response id can't inherit
        // a stale point grab.
        ui.memory_mut(|m| m.data.insert_temp(point_drag_id, point_press));
        if point_press.is_none() {
            // One classifier for every kind (`classify_press`):
            // a body press starts a cross-track drag (Ctrl:
            // of a fresh copy), an edge press a resize. Only
            // reached when priority 1 (a point grab) above
            // didn't already win this press.
            let action = match lane_kind {
                ClipKind::Automation => {
                    let action = classify_press(
                        &track.automation_instances,
                        |inst| inst.effective_length(row.libs.automation),
                        |inst| inst.minimal_length(row.libs.automation, row.beats_per_bar),
                        row.view,
                        lane_rect,
                        press_pos,
                    );
                    // A generated clip has nothing behind its edges: the left
                    // one moves the placement, it never trims.
                    match action {
                        Some(PressAction::Resize(state))
                            if track
                                .automation_instances
                                .iter()
                                .find(|i| i.id == state.instance_id)
                                .is_some_and(|i| i.is_generated(row.libs.automation)) =>
                        {
                            Some(PressAction::Resize(state.without_content_bounds()))
                        }
                        other => other,
                    }
                }
                ClipKind::Sample => press_pos
                    .and_then(|pos| {
                        // A covered clip's strip moves that clip, not the one above.
                        let id = covered_strip_hit(track, lane_rect, row, pos)?;
                        let inst = track.sample_instances.iter().find(|c| c.id == id)?;
                        Some(PressAction::Body {
                            id,
                            grab_offset_beats: row.view.x_to_beat(lane_rect, pos.x)
                                - inst.placement().start_beat,
                        })
                    })
                    .or_else(|| {
                        classify_press(
                            &track.sample_instances,
                            |inst| inst.length_beats(row.libs.sample, row.libs.tempo_bpm),
                            |_| None,
                            row.view,
                            lane_rect,
                            press_pos,
                        )
                    }),
                ClipKind::Midi => classify_press(
                    &track.midi_instances,
                    |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                    |_| None,
                    row.view,
                    lane_rect,
                    press_pos,
                ),
            };
            // Priority 3: a `Body` classification the generic
            // classifier returned might actually land on the
            // curve itself. This always loses to an edge --
            // `classify_press` already tests edges before body
            // containment (`hit_test_edges`) -- so it only ever
            // overrides a `Body` outcome, never a `Resize`.
            let segment_press: Option<(u64, u64)> = match &action {
                Some(PressAction::Body { .. }) => {
                    automation_press_hit
                        .as_ref()
                        .and_then(|(pos, inst, clip, map)| {
                            let beat_to_x = |t: f32| map.beat_to_x(t);
                            let value_to_y = |v: f32| map.value_to_y(v);
                            let near_curve = crate::ui::automation_ui::curve_distance(
                                clip.editable_points(),
                                &beat_to_x,
                                &value_to_y,
                                *pos,
                            ) <= crate::ui::automation_ui::LANE_LINE_HIT_DISTANCE;
                            near_curve
                                .then(|| {
                                    crate::ui::automation_ui::segment_at(
                                        clip.editable_points(),
                                        map.window(),
                                        map.x_to_beat(pos.x),
                                    )
                                })
                                .flatten()
                                .map(|left_point_id| (inst.id, left_point_id))
                        })
                }
                _ => None,
            };
            // Always written, `None` included, same reasoning
            // as `point_drag_id` above.
            ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, segment_press));
            if segment_press.is_some() {
                // Priority 3 already won this press: no edge/
                // body gesture to remember for it.
                ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            } else {
                let resize_state = match action {
                    Some(PressAction::Body {
                        id,
                        grab_offset_beats,
                    }) => {
                        let mut instance_id = id;
                        if ui.input(|inp| crate::controls::current().copy_drag(&inp.modifiers)) {
                            // The copy modifier: leave the original and drag a
                            // fresh copy whose id is predicted here
                            // (a direct field read; the loop's borrow
                            // of `self.tracks` rules out a method on the app).
                            let pressed = crate::app_clips::SelectedClipInstance {
                                track_id: track.id,
                                kind: lane_kind,
                                instance_id: id,
                            };
                            let predicted = match lane_kind {
                                ClipKind::Midi => row.next_midi_instance_id,
                                ClipKind::Sample => row.next_sample_instance_id,
                                ClipKind::Automation => row.next_automation_instance_id,
                            };
                            if row.selected_instance.len() >= 2
                                && row.selected_instance.contains(&pressed)
                            {
                                // Every selected clip is copied once the
                                // actions apply; the pressed clip's copy
                                // gets the first id.
                                instance_id = predicted;
                                row.actions.duplicate_set_to_create = Some(pressed);
                            } else if let Some(copy) = track.clip_instance_copy(lane_kind, id) {
                                instance_id = predicted;
                                row.actions.duplicate_to_create = Some((i, instance_id, copy));
                            }
                        }
                        *row.dragging = Some(DragPayload::Instance {
                            kind: lane_kind,
                            source: LaneOwner::Track(i),
                            instance_id,
                            grab_offset_beats,
                        });
                        None
                    }
                    Some(PressAction::Resize(state)) => Some(state),
                    // Empty lane: the box selection starts here. The track
                    // reorder grab lives on the header side only.
                    None => {
                        if let Some(press) = press_pos {
                            row.select_box.press(ui.ctx(), press);
                        }
                        None
                    }
                };
                // Always written, `None` included, so a body drag
                // can't inherit stale resize state.
                ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
            }
        } else {
            // Priority 1 already won this press: no edge/body/
            // segment gesture to remember for it.
            ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            ui.memory_mut(|m| m.data.insert_temp(segment_drag_id, None::<(u64, u64)>));
        }
    }
}

/// One frame of a fade handle drag: the length follows the pointer's sideways travel
/// since the press, the tension its vertical travel since the last frame.
fn fade_drag_continue(
    ui: &egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    drag: FadeDrag,
    row: &mut RowCtx<'_>,
) {
    let Some(inst) = track
        .sample_instances
        .iter_mut()
        .find(|c| c.id == drag.instance_id)
    else {
        return;
    };
    let fade = match drag.side {
        FadeSide::In => &mut inst.fade_in,
        FadeSide::Out => &mut inst.fade_out,
    };
    match drag.grab {
        FadeGrab::Length => {
            let (Some(press), Some(cur)) = (
                ui.input(|inp| inp.pointer.press_origin()),
                ui.input(|inp| inp.pointer.interact_pos()),
            ) else {
                return;
            };
            let delta_beats =
                f64::from((cur.x - press.x) / lane_rect.width() * row.view.visible_beats());
            let secs = dragged_fade_secs(
                drag.side,
                drag.clip_start_beat,
                drag.clip_end_beat,
                drag.start_len_beats,
                delta_beats,
                row.libs.tempo_bpm,
                row.snap_grid(),
                row.effective_snap,
            );
            set_manual_secs(fade, secs);
            row.actions.fade_status = Some(drag_status(
                drag.side,
                drag.grab,
                fade,
                drag.start_tension,
                secs,
            ));
        }
        FadeGrab::Tension => {
            bend_tension(
                fade,
                drag.start_tension,
                ui.input(|inp| inp.pointer.delta().y),
            );
            row.actions.fade_status = Some(drag_status(
                drag.side,
                drag.grab,
                fade,
                drag.start_tension,
                0.0,
            ));
        }
    }
}

/// One frame of a stretch drag: the grabbed corner follows the pointer's sideways travel
/// since the press, the clip is rewritten from the press state, and the readout rides
/// beside the pointer.
fn stretch_drag_continue(
    ui: &egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    drag: StretchDrag,
    row: &mut RowCtx<'_>,
) {
    let (Some(press), Some(cur)) = (
        ui.input(|inp| inp.pointer.press_origin()),
        ui.input(|inp| inp.pointer.interact_pos()),
    ) else {
        return;
    };
    let Some(inst) = track
        .sample_instances
        .iter_mut()
        .find(|c| c.id == drag.instance_id)
    else {
        return;
    };
    let delta_beats = (cur.x - press.x) / lane_rect.width() * row.view.visible_beats();
    let snap = row.effective_snap;
    let result = stretch_grips::stretched(&drag, delta_beats, row.snap_grid(), snap);
    stretch_grips::apply(inst, &drag, &result);
    let text = stretch_grips::readout(
        result.ratio,
        drag.sample_bpm,
        result.length,
        row.libs.tempo_bpm,
        row.beats_per_bar,
    );
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("stretch_readout"),
    ));
    let galley =
        painter.layout_no_wrap(text, egui::FontId::proportional(11.0), egui::Color32::WHITE);
    let at = cur + egui::vec2(14.0, -galley.size().y - 8.0);
    painter.rect_filled(
        egui::Rect::from_min_size(at, galley.size()).expand(3.0),
        2.0,
        egui::Color32::from_black_alpha(200),
    );
    painter.galley(at, galley, egui::Color32::WHITE);
}

/// A primary-button drag in progress on the lane: move an automation
/// point, bend a segment, or apply an edge resize, per what the press
/// grabbed (a body drag is carried by `row.dragging` instead).
pub(super) fn lane_drag_continue(
    ui: &mut egui::Ui,
    track: &mut Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    let point_drag_id = ids.point_drag;
    let segment_drag_id = ids.segment_drag;
    let is_sample_track = track.kind.supports_sample_clips();
    let is_automation_track = track.kind == crate::TrackKind::Automation;
    if lane_response.dragged_by(egui::PointerButton::Primary) {
        if let Some(Some(instance_id)) =
            ui.memory(|m| m.data.get_temp::<Option<u64>>(ids.gain_drag))
        {
            // The press opened the undo step; each later frame shifts the gain.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                let dy = ui.input(|inp| inp.pointer.delta().y);
                let fine = ui.input(|inp| crate::controls::current().fine(&inp.modifiers));
                row.actions.gain_edit = Some((
                    track.id,
                    GainEdit {
                        instance_id,
                        kind: GainEditKind::Shift(gain_delta_db(dy, fine)),
                    },
                ));
            }
        } else if let Some(Some(drag)) =
            ui.memory(|m| m.data.get_temp::<Option<StretchDrag>>(ids.stretch_drag))
        {
            // The press opened the undo step; each frame restretches from the press.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                stretch_drag_continue(ui, track, lane_rect, drag, row);
            }
        } else if let Some(Some(drag)) =
            ui.memory(|m| m.data.get_temp::<Option<FadeDrag>>(ids.fade_drag))
        {
            // The press chose the gesture and opened its undo step; this frame's change.
            if !lane_response.drag_started_by(egui::PointerButton::Primary) {
                fade_drag_continue(ui, track, lane_rect, drag, row);
            }
        } else if let Some(Some((instance_id, point_id, value_only))) =
            ui.memory(|m| m.data.get_temp::<Option<(u64, u64, bool)>>(point_drag_id))
        {
            // Priority 1: an interior or end point drag in
            // progress. Recomputed fresh each frame from the
            // grabbed instance's *current* geometry rather
            // than memoized at press time -- stable
            // throughout the drag, since a lane point-drag
            // never touches the placement itself (an interior
            // point moves in time and value but never changes
            // the clip's own length; an end point moves in
            // value only, `value_only`, and never in time at
            // all).
            if let Some(pos) = ui.input(|inp| inp.pointer.interact_pos()) {
                if let Some(inst) = track
                    .automation_instances
                    .iter()
                    .find(|c| c.id == instance_id)
                {
                    if let Some(clip_rect) =
                        automation_instance_rect(row.view, lane_rect, inst, row.libs.automation)
                    {
                        let map = AutomationLaneMap::new(
                            clip_rect,
                            inst.trim_start,
                            inst.effective_length(row.libs.automation),
                        );
                        let snap = automation_point_snap(row.snap_grid(), row.effective_snap, inst);
                        let value = crate::ui::automation_ui::snap_value(
                            map.y_to_value(pos.y),
                            snap.is_some(),
                        );
                        row.actions.automation_point_edit = Some(if value_only {
                            AutomationPointEdit::MoveValueOnly {
                                clip_id: inst.clip_id,
                                point_id,
                                value,
                                first_frame: lane_response
                                    .drag_started_by(egui::PointerButton::Primary),
                            }
                        } else {
                            let time_beats =
                                crate::ui::automation_ui::snap_time(map.x_to_beat(pos.x), snap);
                            AutomationPointEdit::Move {
                                clip_id: inst.clip_id,
                                point_id,
                                time_beats,
                                value,
                                first_frame: lane_response
                                    .drag_started_by(egui::PointerButton::Primary),
                            }
                        });
                    }
                }
            }
        } else if let Some(Some((instance_id, left_point_id))) =
            ui.memory(|m| m.data.get_temp::<Option<(u64, u64)>>(segment_drag_id))
        {
            // Priority 3: bending a segment's tension by
            // dragging the curve itself -- reuses the
            // editor's own `bend_segment` (`ui/automation_
            // ui.rs`) so the mouse-follows-slope direction
            // rule holds here too, by construction.
            if let Some(inst) = track
                .automation_instances
                .iter()
                .find(|c| c.id == instance_id)
            {
                if let Some(clip_rect) =
                    automation_instance_rect(row.view, lane_rect, inst, row.libs.automation)
                {
                    let map = AutomationLaneMap::new(
                        clip_rect,
                        inst.trim_start,
                        inst.effective_length(row.libs.automation),
                    );
                    let delta_y_px = ui.input(|inp| inp.pointer.delta().y);
                    row.actions.automation_point_edit = Some(AutomationPointEdit::Bend {
                        clip_id: inst.clip_id,
                        left_point_id,
                        delta_y_px,
                        height_px: map.usable_height(),
                        first_frame: lane_response.drag_started_by(egui::PointerButton::Primary),
                    });
                }
            }
        } else if let Some(state) = ui
            .memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id))
            .flatten()
        {
            if lane_response.drag_started_by(egui::PointerButton::Primary) {
                // The checkpoint is taken before the first change; the delta
                // is measured from the press, so skipping this frame loses none.
                row.actions.clip_resize_begun = true;
            } else if let (Some(press), Some(cur)) = (
                ui.input(|inp| inp.pointer.press_origin()),
                ui.input(|inp| inp.pointer.interact_pos()),
            ) {
                let delta_beats = (cur.x - press.x) / lane_rect.width() * row.view.visible_beats();
                // The same trim/extend for every kind; both pin
                // the length, and either may stretch past the
                // content (silence / the last value follows).
                if is_automation_track {
                    apply_resize(
                        &mut track.automation_instances,
                        &state,
                        delta_beats,
                        row.snap_grid(),
                        row.effective_snap,
                    );
                } else if is_sample_track {
                    apply_resize(
                        &mut track.sample_instances,
                        &state,
                        delta_beats,
                        row.snap_grid(),
                        row.effective_snap,
                    );
                } else {
                    apply_resize(
                        &mut track.midi_instances,
                        &state,
                        delta_beats,
                        row.snap_grid(),
                        row.effective_snap,
                    );
                }
            }
        }
    }
}
