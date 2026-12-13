//! What a press, drag and release on a track's lane does: clicks, the eraser, clip/fade/stretch drags, the hover cursor.

use super::actions::StampAction;
use super::fade_handles::{
    bend_tension, clip_at, drag_status, dragged_fade_secs_on_map, gain_delta_db, hit_fade,
    hit_gain, hit_stretch, selected_last, set_manual_secs, FadeDrag, FadeEdit, FadeEditKind,
    FadeGrab, FadeHandles, FadeSide, GainEdit, GainEditKind,
};
use super::row::{selection_click, RowCtx};
use super::stretch_grips::{self, StretchDrag};
use super::*;
use crate::app_clips::{ClipTrim, LoadedClip, TrimPointer};
use crate::edit_history::GestureEdge;
use crate::lane_owner::LaneOwner;

/// The `ui.memory()` keys a lane's gestures remember a press under, so a
/// drag keeps acting on what the press grabbed.
pub(super) struct LaneIds {
    /// An edge press: the instance being trimmed/extended.
    resize: egui::Id,
    /// A fade handle press: the `FadeDrag` in progress.
    fade_drag: egui::Id,
    /// A gain semicircle press: the clip whose gain is being dragged.
    pub(super) gain_drag: egui::Id,
    /// A stretch grip press: the `StretchDrag` in progress.
    stretch_drag: egui::Id,
    /// A take row's range drag: `(instance id, snapped press beat)`.
    take_range: egui::Id,
}

impl LaneIds {
    pub(super) fn new(lane_response: &egui::Response) -> Self {
        Self {
            resize: lane_response.id.with("instance_resize"),
            fade_drag: lane_response.id.with("clip_fade_drag"),
            gain_drag: lane_response.id.with("clip_gain_drag"),
            stretch_drag: lane_response.id.with("clip_stretch_drag"),
            take_range: lane_response.id.with("take_range_drag"),
        }
    }
}

/// The placements selected on `track`.
fn selected_on(track: &Track, row: &RowCtx<'_>) -> Vec<(ClipKind, u64)> {
    row.selected_instance
        .iter()
        .filter(|sel| sel.track_id() == Some(track.id))
        .map(|sel| (sel.kind, sel.instance_id))
        .collect()
}

/// `track`'s sample clips as `clip_mix` resolves them; in a take row only that row's, as the
/// row draws them (`draw_take_rows`).
fn resolved_clips(track: &Track, row: &RowCtx<'_>) -> Vec<crate::clip_mix::ResolvedClip> {
    let all = crate::clip_mix::resolve_track(
        &track.sample_instances,
        row.libs.sample,
        &row.libs.map,
        row.mix_rate,
        row.declick_clip_edges,
    );
    match &row.take_row {
        Some(ids) => all
            .iter()
            .filter(|r| ids.contains(&r.id))
            .map(|r| r.uncovered())
            .collect(),
        None => all,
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
    let resolved = resolved_clips(track, row);
    let selected = selected_on(track, row);
    let handles = FadeHandles::build(
        row.view,
        lane_rect,
        &resolved,
        &selected,
        pointer,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen(),
    );
    // A take row takes no stretch.
    let handles = if row.take_row.is_some() {
        handles.without_grips()
    } else {
        handles
    };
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

/// The sample clip whose drawn (stepped) box holds `pos`: a buried clip's peek belongs to it,
/// where the beat-only body test names the clip above.
fn clip_under(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<u64> {
    if track.lane_clip_kind() != ClipKind::Sample {
        return None;
    }
    let resolved = resolved_clips(track, row);
    clip_at(
        row.view,
        lane_rect,
        &resolved,
        &selected_on(track, row),
        pos,
    )
}

/// The placement under `pos`: the one drawn there (`clip_under`), else the beat-only hit. Every
/// gesture that acts on a clip under the pointer asks this, so they agree with the painter.
fn placement_under(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<(u64, ClipRef)> {
    let drawn = clip_under(track, lane_rect, row, pos).and_then(|id| {
        let inst = track.sample_instances.iter().find(|c| c.id == id)?;
        Some((id, ClipRef::Sample(inst.sample_id)))
    });
    // A take row has only the clips drawn in it: no beat-only hit across the whole lane.
    drawn.or_else(|| {
        let beat = row.view.x_to_beat(lane_rect, pos.x);
        row.take_row
            .is_none()
            .then(|| row.libs.hit(track, track.lane_clip_kind(), beat))
            .flatten()
    })
}

/// What a press at `press_pos` on a sample lane starts: `classify_press` over the clips in
/// drawing order, but a press in a buried clip's peek moves that clip, not the one above.
/// The hover cursor asks this too, so it shows what the press does.
fn sample_press(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    press_pos: Option<egui::Pos2>,
) -> Option<PressAction> {
    // The clips the press sees: the lane's, or a take row's own.
    let in_scope =
        |c: &&SampleClipInstance| row.take_row.as_ref().is_none_or(|ids| ids.contains(&c.id));
    let scoped: Vec<_> = track.sample_instances.iter().filter(in_scope).collect();
    let order = selected_last(scoped.iter().map(|c| c.id), &selected_on(track, row));
    let ordered: Vec<_> = order.into_iter().map(|i| scoped[i].clone()).collect();
    let action = classify_press(
        &ordered,
        |inst| inst.length_beats(row.libs.sample, &row.libs.map),
        |_| None,
        row.view,
        lane_rect,
        press_pos,
    );
    let pos = press_pos?;
    match clip_under(track, lane_rect, row, pos) {
        Some(id) if action.as_ref().is_some_and(|a| a.id() != id) => {
            let inst = track.sample_instances.iter().find(|c| c.id == id)?;
            Some(PressAction::Body {
                id,
                grab_offset_beats: row.view.x_to_beat(lane_rect, pos.x)
                    - inst.placement().start_beat,
            })
        }
        _ => action,
    }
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
    // Resize cursor near an instance's edge, hovering or mid-resize (an automation trim
    // is the shared gestures', not tracked here).
    let is_sample_track = track.kind.supports_sample_clips();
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
                let is_edge = |hit| {
                    matches!(
                        hit,
                        Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_))
                    )
                };
                if is_automation_track {
                    is_edge(hit_test_edges(
                        &track.automation_instances,
                        |inst| inst.effective_length(row.libs.automation),
                        row.view,
                        lane_rect,
                        pos,
                    ))
                } else if is_sample_track {
                    matches!(
                        sample_press(track, lane_rect, row, Some(pos)),
                        Some(PressAction::Resize(_))
                    )
                } else {
                    is_edge(hit_test_edges(
                        &track.midi_instances,
                        |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                        row.view,
                        lane_rect,
                        pos,
                    ))
                }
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
            .on_hover_text(crate::texts::text("tracks.stretch_grip"));
    }

    // Automation-only: a pointing hand over a point or the curve, tested as a press would
    // (a point wins over the edge cursor, the curve does not).
    if is_automation_track {
        if let Some(pos) = lane_response.hover_pos() {
            if let Some((_, clip, map)) = automation_instance_at(
                row.view,
                lane_rect,
                &track.automation_instances,
                row.libs.automation,
                pos,
            ) {
                let near_point = point_grab(clip, &map, pos).is_some();
                if near_point || (on_curve(clip, &map, pos) && !near_edge) {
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

/// Whether a new clip of the lane's kind can be placed on `track`'s lane. A MIDI clip on a
/// track with no instrument could never sound, so nothing is placed there. A Group's lane only
/// exists while it holds an instrument (`midi_lanes`), and its own slot is always empty. A send
/// track's notes go to its Bus's port.
pub(super) fn can_place_new_clip(track: &Track, row: &RowCtx<'_>) -> bool {
    track.lane_clip_kind() != ClipKind::Midi
        || row.midi_lanes.contains(&track.id) && track.kind.is_bus_like()
        || !matches!(track.slot, InstrumentSlot::Empty)
        || track.kind.takes_midi_clips_without_instrument()
}

/// What a double-click on empty lane space at `beat` starts, and what the lane's "+" button
/// starts: a new clip of the lane's kind (placed on its bar and opened by the app), where the
/// kind has one to start.
pub(super) fn start_new_clip_at(i: usize, track: &Track, beat: f32, row: &mut RowCtx<'_>) {
    match track.lane_clip_kind() {
        ClipKind::Sample => {}
        ClipKind::Automation => {
            row.actions.place_new_automation_at = Some((i, beat));
            row.actions.focus_track_idx = Some(i);
        }
        ClipKind::Midi if can_place_new_clip(track, row) => {
            row.actions.place_new_midi_at = Some((i, beat));
            row.actions.focus_track_idx = Some(i);
        }
        ClipKind::Midi => {}
    }
}

/// The "+" button's rect on `track`'s lane: its left edge one item spacing after the first bar
/// line at or after the end of the lane's last clip (the lane's start when empty). `None` when
/// the lane is too short for the glyph or the button lies wholly outside the lane; a button
/// half out of view keeps its full rect (the caller clips it). Also where its click lands, as a
/// beat.
pub(super) fn lane_add_button_rect(
    ui: &egui::Ui,
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
) -> Option<(egui::Rect, f32)> {
    let kind = track.lane_clip_kind();
    let bar = row.beats_per_bar;
    let end = row.libs.lane_end(track, kind);
    // The tolerance keeps a clip ending exactly on a bar line from pushing the button a bar on.
    let beat = ((end / bar) - 1e-4).ceil().max(0.0) * bar;
    let x = row.view.beat_to_x(lane_rect, beat);
    // The square grows with the glyph, never squeezes it.
    let glyph = ui
        .painter()
        .layout_no_wrap(
            "+".into(),
            crate::ui::widgets::pill_font(),
            egui::Color32::WHITE,
        )
        .size();
    let side = crate::ui::widgets::PILL_HEIGHT.max(glyph.x.max(glyph.y) + 4.0);
    if side > lane_rect.height() - 4.0 {
        return None;
    }
    let rect = egui::Rect::from_min_size(
        egui::pos2(
            x + ui.spacing().item_spacing.x,
            lane_rect.center().y - side / 2.0,
        ),
        egui::vec2(side, side),
    );
    lane_rect.intersects(rect).then_some((rect, beat))
}

/// The lane's "+" button, drawn after the clips so it sits on top: a small square of the
/// effect pane's "+" box (black, grey outline) after the last clip. A click does what a
/// double-click on empty lane at its bar does (`start_new_clip_at`). Drawn where a double-click
/// would place a clip: on Automation lanes and MIDI lanes that take clips, only on a selected
/// track; never while a drag-and-drop is under way, so no preview is covered.
pub(super) fn lane_add_button(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    row: &mut RowCtx<'_>,
) {
    let kind = track.lane_clip_kind();
    let places = match kind {
        ClipKind::Sample => false,
        ClipKind::Automation => true,
        ClipKind::Midi => can_place_new_clip(track, row),
    };
    let dragging =
        row.dragging.is_some() || row.dragging_clip_len.is_some() || row.set_drag.is_some();
    if !places || dragging || !row.selection.contains(track.id) {
        return;
    }
    let Some((rect, beat)) = lane_add_button_rect(ui, track, lane_rect, row) else {
        return;
    };
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(lane_add_probe_id(track.id), rect));
    // Clipped like the clips: the part outside the lane is neither drawn nor clickable.
    let visible = rect.intersect(lane_rect).intersect(ui.clip_rect());
    if !visible.is_positive() {
        return;
    }
    let response = ui
        .interact(
            visible,
            ui.id().with(("lane_add_button", track.id)),
            egui::Sense::click(),
        )
        .on_hover_text(crate::texts::text("tracks.lane_add"));
    crate::ui::widgets::plus_square(
        &ui.painter().with_clip_rect(visible),
        ui.visuals(),
        rect,
        response.hovered(),
    );
    if response.clicked() {
        start_new_clip_at(i, track, beat, row);
    }
}

/// Where a test finds track `id`'s "+" button.
#[cfg(test)]
pub(super) fn lane_add_probe_id(track_id: u64) -> egui::Id {
    egui::Id::new(("lane_add_probe", track_id))
}

/// The Listen tool's press on a lane: while the primary button is down on it, reports the
/// grid line at or left of where it went down and the sample or MIDI clip under it
/// (`TracksPaneActions::listen_press`), and draws the shared cut line.
pub(super) fn lane_listen(
    ui: &egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    row: &mut RowCtx<'_>,
) {
    if row.tool.edits() {
        return;
    }
    let (down, press) = ui.input(|i| (i.pointer.primary_down(), i.pointer.press_origin()));
    let Some(press) = press.filter(|_| down && lane_response.is_pointer_button_down_on()) else {
        return;
    };
    let pointer_beat = row.view.x_to_beat(lane_rect, press.x).max(0.0);
    let beat = crate::span_edit::snap_floor(pointer_beat, row.snap_grid(), row.effective_snap);
    // A frozen track's clips are locked: it plays the song, as the empty lane does.
    // A take row hears only its own clips: no beat-only hit across the lane, no MIDI clip.
    let in_row = row.take_row.is_some();
    let sample = clip_under(track, lane_rect, row, press)
        .or_else(|| {
            (!in_row)
                .then(|| {
                    hit_test_body(&track.sample_instances, pointer_beat, |inst| {
                        inst.length_beats(row.libs.sample, &row.libs.map)
                    })
                })
                .flatten()
        })
        .map(|id| (i, ClipKind::Sample, id));
    let midi = hit_test_body(&track.midi_instances, pointer_beat, |inst| {
        inst.effective_length(row.libs.midi, row.beats_per_bar)
    })
    .filter(|_| !in_row)
    .map(|id| (i, ClipKind::Midi, id));
    let clip = sample.or(midi).filter(|_| !track.is_frozen());
    row.actions.listen_press = Some(crate::app_listen::ListenPress { beat, clip });
    let x = row.view.beat_to_x(lane_rect, beat);
    crate::ui::CutLine::paint(
        &ui.painter_at(lane_rect),
        x,
        lane_rect.top(),
        lane_rect.bottom(),
    );
}

/// Double-click, click, the rename click and right-click on the lane.
pub(super) fn lane_clicks(
    ui: &mut egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    automation_click: Option<ListClick>,
    row: &mut RowCtx<'_>,
) {
    // Double-click is kind-specific: open the clip's own
    // editor (Sampler, automation editor or piano roll),
    // or on empty space start a new clip where the kind
    // has one to start. Single click and right-click
    // below are the same for every kind.
    let lane_kind = track.lane_clip_kind();
    let can_place_here = can_place_new_clip(track, row);
    let edits = row.tool.edits();
    let click = if edits {
        automation_click.unwrap_or_else(|| {
            lane_click(
                ui,
                ("tracks_lane", track.id),
                lane_response,
                row.view,
                lane_rect,
                row.grid_division,
                |beat| row.libs.hit(track, lane_kind, beat).map(|(id, _)| id),
            )
        })
    } else {
        ListClick::None
    };
    if click.is_double() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            match lane_kind {
                // A sample clip has no editor to open; on its fade curve the
                // double-click toggles S-curve / single.
                ClipKind::Sample => {
                    row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos, true);
                }
                // The shared automation gestures took it (`automation_lane`).
                ClipKind::Automation => {}
                ClipKind::Midi => match row.libs.hit(track, lane_kind, beat) {
                    Some((instance_id, clip)) => {
                        if let ClipRef::Midi(midi_id) = clip {
                            row.actions.open_piano_roll_for =
                                Some((midi_id, Some((track.id, instance_id))));
                        }
                        row.actions.focus_track_idx = Some(i);
                    }
                    None => start_new_clip_at(i, track, beat, row),
                },
            }
        }
    } else if click.is_single() {
        row.actions.take_range = Some(None);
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
        let under = lane_response
            .interact_pointer_pos()
            .and_then(|pos| placement_under(track, lane_rect, row, pos));
        match under {
            Some((instance_id, clip)) => {
                *row.loaded_clip = Some(LoadedClip::from_placement(
                    clip,
                    track.clip_instance_copy(lane_kind, instance_id),
                ));
                row.actions.clip_click = Some(clip_click(
                    ui,
                    SelectionOwner::Track(track.id),
                    lane_kind,
                    instance_id,
                ));
                row.actions.focus_track_idx = Some(i);
            }
            None => {
                row.selected_instance.clear();
                if let Some(beat) = beat.filter(|_| row.take_row.is_none()) {
                    stamp_click(i, track, can_place_here, beat, row);
                }
                if row.take_row.is_none() && ui.input(|inp| inp.modifiers.is_none()) {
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
    if edits && rename_shift_click(ui, lane_response) {
        let hit = lane_response
            .interact_pointer_pos()
            .and_then(|pos| placement_under(track, lane_rect, row, pos));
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
    // A press on a handle resets it and leaves the selection alone.
    if erasing_press(ui) && lane_response.hovered() {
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
    let menu = menu_click(
        ui,
        lane_response,
        row.actions.point_menu_opened,
        LaneOwner::Track(i),
        lane_kind,
        |pos| {
            if handle_reset(track, lane_rect, row, pos) {
                return MenuHit::Handled;
            }
            match placement_under(track, lane_rect, row, pos) {
                Some((instance_id, clip)) => MenuHit::Clip {
                    instance_id,
                    clip,
                    rect: placement_screen_rect(row, track, lane_kind, instance_id, lane_rect),
                },
                None => MenuHit::Empty,
            }
        },
    );
    match menu {
        Some(LaneMenuClick::Clip(menu)) => {
            let on_take_row = row.take_row.is_some();
            row.actions.clip_menu = Some(crate::ui::tracks::ClipMenu {
                on_take_row,
                ..menu
            });
        }
        // Empty space on an Automation lane: the menu that starts a new LFO-macher.
        Some(LaneMenuClick::Empty(pos)) if lane_kind == ClipKind::Automation => {
            row.actions.lane_menu = Some(crate::ui::tracks::LaneMenu {
                track_idx: i,
                beat: row.view.x_to_beat(lane_rect, pos.x).max(0.0),
                pos,
            });
        }
        _ => {}
    }
}

/// The eraser stroke over this lane: every placement it crosses goes.
pub(super) fn lane_eraser(i: usize, track: &Track, lane_rect: egui::Rect, row: &mut RowCtx<'_>) {
    let Some((a, b)) = row.eraser_stroke else {
        return;
    };
    let lane_kind = track.lane_clip_kind();
    // The shared automation gestures sweep an Automation lane (`automation_lane`).
    if lane_kind == ClipKind::Automation {
        return;
    }
    // A press that starts on a handle resets it and erases nothing, this sweep through.
    if row.eraser_first_frame && lane_rect.contains(b) && handle_reset(track, lane_rect, row, b) {
        row.actions.eraser_suppressed = true;
        return;
    }
    // A take row's clips are not erased from it.
    if row.take_row.is_some() {
        return;
    }
    for pos in crate::app_eraser::stroke_samples(a, b) {
        if !lane_rect.contains(pos) {
            continue;
        }
        if let Some((instance_id, _)) = placement_under(track, lane_rect, row, pos) {
            row.actions.eraser_hits.push(EraserHit::Instance {
                owner: LaneOwner::Track(i),
                kind: lane_kind,
                instance_id,
            });
        }
    }
}

/// The Status bar's word when Paint has nothing picked up.
const PICK_UP_HINT: &str = "Click a clip first to pick it up";

/// The loaded clip, when this lane takes it.
fn stampable(lane_kind: ClipKind, can_place: bool, row: &RowCtx<'_>) -> Option<LoadedClip> {
    row.loaded_clip
        .clone()
        .filter(|l| l.clip.kind() == lane_kind && can_place)
}

/// Every placement's `(start, length)` on the lane: what a Paint slot may not overlap.
fn lane_spans(track: &Track, row: &RowCtx<'_>) -> Vec<(f32, f32)> {
    let kind = track.lane_clip_kind();
    track
        .clip_ids(kind)
        .into_iter()
        .filter_map(|id| row.libs.span(track, kind, id))
        .collect()
}

/// A Paint run for `loaded` whose first copy starts under the pointer at `beat`, with the copy's
/// offset from the grid kept and the step fixed now (`clip_placement::stamp_step`).
fn paint_run_at(loaded: &LoadedClip, beat: f32, row: &RowCtx<'_>) -> crate::span_edit::PaintRun {
    let (grid, snap) = (row.snap_grid(), row.effective_snap);
    let first = crate::clip_placement::stamped_start(beat, loaded.copy.start_beat(), grid, snap);
    let length = loaded.copy.drawn_length(row.libs);
    let on_grid = crate::clip_placement::snapped_place(beat, grid, snap);
    crate::span_edit::PaintRun::new(
        first,
        crate::clip_placement::stamp_step(on_grid, length, grid, snap),
    )
}

/// The starts of the slots a Paint drag newly reaches with the pointer at `beat`, those that
/// overlap a placement of `spans` left out (visited all the same).
fn stamp_slots(run: &mut crate::span_edit::PaintRun, beat: f32, spans: &[(f32, f32)]) -> Vec<f32> {
    run.reach(beat, (0.0, f32::MAX), spans)
        .into_iter()
        .filter(|s| s.paint)
        .map(|s| s.start)
        .collect()
}

/// A click on empty lane space: the loaded clip is stamped there at the offset the picked-up
/// clip had from the grid (`stamped_start`). Edit stamps where it aimed, overlap or not; Paint
/// is one slot of its run, so it skips an overlap, and with nothing picked up says how to.
fn stamp_click(i: usize, track: &Track, can_place: bool, beat: f32, row: &mut RowCtx<'_>) {
    let paint = row.tool == crate::ui::widgets::EditTool::Paint;
    let Some(loaded) = stampable(track.lane_clip_kind(), can_place, row) else {
        if paint && row.loaded_clip.is_none() {
            row.actions.fade_status = Some(PICK_UP_HINT.to_string());
        }
        return;
    };
    let mut run = paint_run_at(&loaded, beat, row);
    let first = run.first;
    let starts = if paint {
        stamp_slots(&mut run, first, &lane_spans(track, row))
    } else {
        vec![first]
    };
    row.actions.stamp = Some(StampAction {
        track_idx: i,
        loaded,
        starts,
        edge: GestureEdge::Instant,
    });
}

/// Where a Paint drag's slots are remembered between frames, per lane.
fn paint_run_id(ui: &egui::Ui, i: usize) -> egui::Id {
    ui.id().with(("tracks_paint_run", i))
}

/// A drag that starts on empty lane space: Edit and Cut arm the rubber band; Paint, with a
/// clip loaded that this lane takes, stamps it at the press and keeps stamping on this lane
/// (`paint_drag_continue`). A press that stamps nothing still opens (and so ends the gesture
/// before it) so the drag's later frames never fold into an older undo step.
fn empty_press(
    ui: &egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    pos: egui::Pos2,
    row: &mut RowCtx<'_>,
) {
    // A take row has no empty space to press: no box, no stamp.
    if row.take_row.is_some() {
        return;
    }
    let run_id = paint_run_id(ui, i);
    // A run a missed release left behind must not stamp later.
    ui.memory_mut(|m| m.data.remove::<crate::span_edit::PaintRun>(run_id));
    if row.tool != crate::ui::widgets::EditTool::Paint {
        // The rubber band selects song rows; the strip's lanes start none.
        if !track.kind.is_outside_mix() {
            row.select_box.press(ui.ctx(), pos);
        }
        return;
    }
    let Some(loaded) = stampable(track.lane_clip_kind(), can_place_new_clip(track, row), row)
    else {
        if row.loaded_clip.is_none() {
            row.actions.fade_status = Some(PICK_UP_HINT.to_string());
        }
        return;
    };
    let mut run = paint_run_at(&loaded, row.view.x_to_beat(lane_rect, pos.x), row);
    let first = run.first;
    let starts = stamp_slots(&mut run, first, &lane_spans(track, row));
    ui.memory_mut(|m| m.data.insert_temp(run_id, run));
    row.actions.stamp = Some(StampAction {
        track_idx: i,
        loaded,
        starts,
        edge: GestureEdge::Begin,
    });
}

/// A primary-button drag starting on a Sample or MIDI lane: classify the press once (fade
/// handle, edge resize, then body drag or copy-drag; an empty lane arms the box selection)
/// and remember it for `lane_drag_continue`.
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
    let lane_kind = track.lane_clip_kind();
    // The shared automation gestures own an Automation lane (`automation_lane`).
    if lane_kind == ClipKind::Automation {
        return;
    }
    // Drag off an instance's body: cross-track move via
    // `row.dragging`. Drag off an edge: trim in place, tracked
    // in `ui.memory()` and applied live.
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
            Some(StretchDrag::begin(inst, lib, &row.libs.map, side))
        });
        ui.memory_mut(|m| {
            m.data.insert_temp(ids.fade_drag, fade_grab);
            m.data.insert_temp(ids.gain_drag, gain_grab);
            m.data.insert_temp(ids.stretch_drag, stretch_grab);
            m.data.insert_temp(ids.take_range, None::<(u64, f32)>);
        });
        if fade_grab.is_some() || gain_grab.is_some() || stretch_grab.is_some() {
            row.actions.clip_resize_begun = true;
            ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            return;
        }
        // One classifier for every kind (`classify_press`): a body press starts a
        // cross-track drag (copy modifier: of a fresh copy), an edge press a resize.
        let action = match lane_kind {
            ClipKind::Sample => sample_press(track, lane_rect, row, press_pos),
            _ => classify_press(
                &track.midi_instances,
                |inst| inst.effective_length(row.libs.midi, row.beats_per_bar),
                |_| None,
                row.view,
                lane_rect,
                press_pos,
            ),
        };
        let resize_state = match action {
            Some(PressAction::Body {
                id,
                grab_offset_beats,
            }) => {
                // A row press never reaches the lane's move.
                if row.take_row.is_some() {
                    let pressed = track.sample_instances.iter().find(|c| c.id == id);
                    if let (Some(inst), Some(press)) = (pressed, press_pos) {
                        start_take_drag(ui, i, inst, lane_rect, ids, press, row);
                    }
                } else {
                    let copy = ui.input(|inp| crate::controls::current().copy_drag(&inp.modifiers));
                    start_body_drag(i, track, lane_kind, id, grab_offset_beats, copy, row);
                }
                None
            }
            Some(PressAction::Resize(state)) => Some(state),
            // Empty lane: the box selection starts here. The track
            // reorder grab lives on the header side only.
            None => {
                if let Some(press) = press_pos {
                    empty_press(ui, i, track, lane_rect, press, row);
                }
                None
            }
        };
        // Always written, `None` included, so a body drag
        // can't inherit stale resize state.
        ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
    }
}

/// A body press on a take row's clip, decided once at the first dragged frame by which way
/// the pointer has travelled since the press: more sideways is a range drag (the beats
/// `take_range_continue` follows), more vertical a copy drag, carried to a lane as a
/// `DragPayload::TakeSpan` of the range the press was inside, else of the whole clip.
fn start_take_drag(
    ui: &egui::Ui,
    i: usize,
    inst: &SampleClipInstance,
    lane_rect: egui::Rect,
    ids: &LaneIds,
    press: egui::Pos2,
    row: &mut RowCtx<'_>,
) {
    let id = inst.id;
    let (start, end) = (
        inst.start_beat,
        inst.start_beat + inst.length_beats(row.libs.sample, &row.libs.map),
    );
    let travel = ui
        .input(|inp| inp.pointer.interact_pos())
        .map_or(egui::Vec2::ZERO, |cur| cur - press);
    let beat = row.view.x_to_beat(lane_rect, press.x);
    if travel.x.abs() >= travel.y.abs() {
        let from = crate::span_edit::snap(beat, row.snap_grid(), row.effective_snap);
        ui.memory_mut(|m| {
            m.data
                .insert_temp(ids.take_range, Some((id, from.clamp(start, end))))
        });
        return;
    }
    let (lo, hi) = match row.take_range {
        Some((range_id, lo, hi)) if range_id == id && (lo..=hi).contains(&beat) => (lo, hi),
        _ => (start, end),
    };
    *row.dragging = Some(DragPayload::TakeSpan {
        from_track: i,
        instance_id: id,
        lo,
        hi,
    });
}

/// One frame of a take row's range drag: from the snapped press beat to the pointer's,
/// within the clip, either way round; an empty range clears it.
fn take_range_continue(
    ui: &egui::Ui,
    track: &Track,
    lane_rect: egui::Rect,
    (id, from): (u64, f32),
    row: &mut RowCtx<'_>,
) {
    let (Some(inst), Some(cur)) = (
        track.sample_instances.iter().find(|c| c.id == id),
        ui.input(|inp| inp.pointer.interact_pos()),
    ) else {
        return;
    };
    let end = inst.start_beat + inst.length_beats(row.libs.sample, &row.libs.map);
    let to = crate::span_edit::snap(
        row.view.x_to_beat(lane_rect, cur.x),
        row.snap_grid(),
        row.effective_snap,
    )
    .clamp(inst.start_beat, end);
    let (lo, hi) = (from.min(to), from.max(to));
    row.actions.take_range = Some((hi > lo).then_some((id, lo, hi)));
}

/// A body press on a clip: the cross-track drag starts (with the copy modifier, of a fresh
/// copy whose id is drawn here, once, at the press; a selected set copies every member).
pub(super) fn start_body_drag(
    i: usize,
    track: &Track,
    lane_kind: ClipKind,
    id: u64,
    grab_offset_beats: f32,
    copy: bool,
    row: &mut RowCtx<'_>,
) {
    let mut instance_id = id;
    if copy {
        let pressed = crate::app_clips::SelectedClipInstance::on_track(track.id, lane_kind, id);
        if row.selected_instance.len() >= 2 && row.selected_instance.contains(&pressed) {
            // Every selected clip is copied once the actions apply, and the drag then
            // carries the pressed clip's copy.
            row.actions.duplicate_set_to_create = Some(pressed);
        } else if let Some(copy) = track.clip_instance_copy(lane_kind, id) {
            instance_id = crate::app_state::new_id();
            row.actions.duplicate_to_create = Some((i, instance_id, copy));
        }
    }
    *row.dragging = Some(DragPayload::Instance {
        kind: lane_kind,
        source: LaneOwner::Track(i),
        instance_id,
        grab_offset_beats,
    });
}

/// An Automation track's lane: the shared gestures (`automation_lane_gestures`), their
/// actions mapped onto this pane's deferred ones. Returns the click for `lane_clicks`.
pub(super) fn automation_lane(
    ui: &egui::Ui,
    i: usize,
    track: &mut Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    row: &mut RowCtx<'_>,
) -> ListClick {
    let geo = LaneGeometry {
        view: row.view,
        rect: lane_rect,
        library: row.libs.automation,
        grid: row.snap_grid(),
        snap: row.effective_snap,
    };
    let eraser = row.eraser_stroke.map(|stroke| EraserStroke {
        stroke,
        click: row.eraser_click,
    });
    let actions = automation_lane_gestures(
        ui,
        lane_response,
        &LaneOwner::Track(i),
        &track.automation_instances,
        &geo,
        eraser,
    );
    let mut click = ListClick::None;
    for action in actions {
        // Under Listen only the secondary button's actions stand, the point menu's picks too.
        if !action.stands(row.tool.edits()) {
            continue;
        }
        match action {
            LaneAction::Click { click: c, .. } => click = c,
            LaneAction::OpenEditor { clip_id } => {
                row.actions.open_automation_editor_for = Some(clip_id);
                row.actions.focus_track_idx = Some(i);
            }
            LaneAction::PlaceNew { beat, .. } => start_new_clip_at(i, track, beat, row),
            LaneAction::Point(edit) => {
                if matches!(edit, AutomationPointEdit::Insert { .. }) {
                    row.actions.focus_track_idx = Some(i);
                }
                row.actions.automation_point_edit = Some(edit);
            }
            LaneAction::Erase(hit) => row.actions.eraser_hits.push(hit),
            LaneAction::PointMenuOpened => row.actions.point_menu_opened = true,
            LaneAction::EmptyPress { pos } => empty_press(ui, i, track, lane_rect, pos, row),
            // The drop applies the move; only the press starts the drag.
            LaneAction::Body {
                instance_id,
                grab_offset_beats,
                first_frame: true,
                copy,
                ..
            } => start_body_drag(
                i,
                track,
                ClipKind::Automation,
                instance_id,
                grab_offset_beats,
                copy,
                row,
            ),
            LaneAction::Body { .. } => {}
            // The checkpoint is taken before the first change; the delta is measured from the
            // press, so skipping the first frame loses none.
            LaneAction::Trim {
                owner,
                state,
                delta_beats,
                grid,
                snap,
                first_frame,
            } => {
                row.actions.clip_trim = Some(ClipTrim {
                    owner,
                    kind: ClipKind::Automation,
                    state,
                    pointer: (!first_frame).then_some(TrimPointer {
                        delta_beats,
                        grid,
                        snap,
                    }),
                })
            }
        }
    }
    click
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
            let secs = dragged_fade_secs_on_map(
                &row.libs.map,
                drag.side,
                drag.clip_start_beat,
                drag.clip_end_beat,
                drag.start_len_beats,
                delta_beats,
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
    let result =
        stretch_grips::stretched_on_map(&row.libs.map, &drag, delta_beats, row.snap_grid(), snap);
    stretch_grips::apply(inst, &drag, &result);
    let text = stretch_grips::readout(
        result.ratio,
        drag.sample_bpm,
        result.length,
        row.libs.map.bpm_at(f64::from(drag.start_beat)) as f32,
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

/// A Paint drag's later frames, the release frame included (its last move still counts): the
/// slots the pointer newly reached are stamped, on this lane only. The press frame stamped
/// the first slot (`empty_press`).
fn paint_drag_continue(
    ui: &egui::Ui,
    i: usize,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    row: &mut RowCtx<'_>,
) {
    let primary = egui::PointerButton::Primary;
    let stopped = lane_response.drag_stopped_by(primary);
    if row.tool != crate::ui::widgets::EditTool::Paint
        || !(lane_response.dragged_by(primary) || stopped)
        || lane_response.drag_started_by(primary)
    {
        return;
    }
    let run_id = paint_run_id(ui, i);
    let Some(mut run) = ui.memory(|m| m.data.get_temp::<crate::span_edit::PaintRun>(run_id)) else {
        return;
    };
    let reached = row
        .loaded_clip
        .clone()
        .zip(lane_response.interact_pointer_pos())
        .map(|(loaded, pos)| {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            (loaded, stamp_slots(&mut run, beat, &lane_spans(track, row)))
        });
    ui.memory_mut(|m| {
        if stopped {
            m.data.remove::<crate::span_edit::PaintRun>(run_id);
        } else {
            m.data.insert_temp(run_id, run);
        }
    });
    if let Some((loaded, starts)) = reached.filter(|(_, starts)| !starts.is_empty()) {
        row.actions.stamp = Some(StampAction {
            track_idx: i,
            loaded,
            starts,
            edge: GestureEdge::Continue,
        });
    }
}

/// A primary-button drag in progress on a Sample or MIDI lane: a handle drag or an edge
/// resize, per what the press grabbed (a body drag is carried by `row.dragging` instead).
pub(super) fn lane_drag_continue(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    ids: &LaneIds,
    row: &mut RowCtx<'_>,
) {
    let resize_id = ids.resize;
    paint_drag_continue(ui, i, track, lane_rect, lane_response, row);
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
        } else if let Some(Some(range)) =
            ui.memory(|m| m.data.get_temp::<Option<(u64, f32)>>(ids.take_range))
        {
            take_range_continue(ui, track, lane_rect, range, row);
        } else if let Some(state) = ui
            .memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id))
            .flatten()
        {
            // The checkpoint is taken before the first change; the delta is measured from the
            // press, so the press frame changes nothing.
            let pointer = if lane_response.drag_started_by(egui::PointerButton::Primary) {
                None
            } else {
                let (Some(press), Some(cur)) = (
                    ui.input(|inp| inp.pointer.press_origin()),
                    ui.input(|inp| inp.pointer.interact_pos()),
                ) else {
                    return;
                };
                Some(TrimPointer {
                    delta_beats: (cur.x - press.x) / lane_rect.width() * row.view.visible_beats(),
                    grid: row.snap_grid(),
                    snap: row.effective_snap,
                })
            };
            row.actions.clip_trim = Some(ClipTrim {
                owner: LaneOwner::Track(i),
                kind: track.lane_clip_kind(),
                state,
                pointer,
            });
        }
    }
}

/// The Cut tool on one take row: the cut line at the snapped beat while hovered, and a click
/// (left, or right to drop the shorter part) over one of the row's clips cuts that clip only.
fn take_row_cut(
    ui: &egui::Ui,
    track: &Track,
    rect: egui::Rect,
    response: &egui::Response,
    row: &mut RowCtx<'_>,
) {
    let Some(pos) = response.hover_pos() else {
        return;
    };
    let mods = ui.input(|i| i.modifiers);
    let beat = super::hit_test::cut_beat_at(
        row.view,
        rect,
        pos.x,
        row.effective_snap,
        row.snap_grid(),
        &mods,
    );
    if response.hovered() {
        let x = row.view.beat_to_x(rect, beat);
        let painter = super::hit_test::cut_line_painter(ui.ctx(), rect.intersect(ui.clip_rect()));
        crate::ui::CutLine::paint(&painter, x, rect.top(), rect.bottom());
    }
    let drop_shorter = response.secondary_clicked();
    if !(response.clicked() || drop_shorter) {
        return;
    }
    if let Some(id) = clip_under(track, rect, row, pos) {
        row.actions.cut = Some(super::actions::CutAction {
            track_ids: vec![track.id],
            beat,
            drop_shorter,
            repeat: crate::controls::current().cut_repeats(&mods),
            click: false,
            only: Some(crate::app_clips::SelectedClipInstance::on_track(
                track.id,
                ClipKind::Sample,
                id,
            )),
        });
    }
}

/// The edge lines of a take row's in-use spans (`picks`, instance ids): within the edge grab
/// of one the cursor is the resize one, and a primary drag from it moves that join
/// (`take_join` frames, the press opening the undo step). True while such a drag owns the
/// row, so no other gesture runs.
fn take_join_gesture(
    ui: &egui::Ui,
    i: usize,
    track: &Track,
    rect: egui::Rect,
    response: &egui::Response,
    picks: &[u64],
    row: &mut RowCtx<'_>,
) -> bool {
    let edge_at = |pos: egui::Pos2| {
        picks
            .iter()
            .filter_map(|&id| track.sample_instances.iter().find(|c| c.id == id))
            .flat_map(|c| {
                let end = c.start_beat + c.length_beats(row.libs.sample, &row.libs.map);
                [(c.id, false, c.start_beat), (c.id, true, end)]
            })
            .map(|(id, right, beat)| (id, right, (row.view.beat_to_x(rect, beat) - pos.x).abs()))
            .filter(|e| e.2 <= super::hit_test::EDGE_GRAB_MAX_PX)
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(id, right, _)| (id, right))
    };
    let key = response.id.with("take_join");
    let primary = egui::PointerButton::Primary;
    if response.drag_started_by(primary) {
        let grab = ui.input(|inp| inp.pointer.press_origin()).and_then(edge_at);
        ui.memory_mut(|m| m.data.insert_temp(key, grab));
        row.actions.clip_resize_begun |= grab.is_some();
        return grab.is_some();
    }
    if response.dragged_by(primary) {
        let grab = ui.memory(|m| m.data.get_temp::<Option<(u64, bool)>>(key));
        let Some(Some((id, right))) = grab else {
            return false;
        };
        if let Some(cur) = ui.input(|inp| inp.pointer.interact_pos()) {
            let beat = row.view.x_to_beat(rect, cur.x);
            let beat = crate::span_edit::snap(beat, row.snap_grid(), row.effective_snap);
            row.actions.take_join = Some((i, id, right, beat));
        }
        return true;
    }
    if response.hover_pos().and_then(edge_at).is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    false
}

/// The lane's own gestures on each of the first `shown` take rows under it: a click selects
/// the clip drawn in that row, an edge drag trims it, the fade and gain handles work. The row
/// is one more `lane_rect` with its own response (so its own `LaneIds`) and `row.take_row`
/// naming its clips; `RowCtx::take_row` is where the refusals a row makes sit. Under Edit and
/// Listen as on a lane, under Cut `take_row_cut` (the lane overlay does not reach a row);
/// Paint leaves a row alone. Returns whether a
/// row is being dragged and the clip whose gain a row's drag is changing.
pub(super) fn take_row_gestures(
    ui: &mut egui::Ui,
    i: usize,
    track: &mut Track,
    lane_rect: egui::Rect,
    shown: usize,
    row: &mut RowCtx<'_>,
) -> (bool, Option<u64>) {
    let mut dragged = false;
    let mut gain_active = None;
    use crate::ui::widgets::EditTool;
    // Paint leaves a row alone; Listen only auditions the clip pressed; Cut splits the clip
    // clicked (a drag does nothing).
    if shown == 0 || !matches!(row.tool, EditTool::Edit | EditTool::Listen | EditTool::Cut) {
        return (dragged, gain_active);
    }
    let samples: Vec<u64> = track.sample_instances.iter().map(|c| c.sample_id).collect();
    let takes = crate::clip_mix::take_rows(&resolved_clips(track, row), &samples);
    let standard = row.layout_config.standard_height;
    let first = egui::Rect::from_min_size(
        lane_rect.left_bottom(),
        egui::vec2(lane_rect.width(), standard),
    );
    // Every shown row keeps its response, even one whose stack a trim has just dissolved (no
    // clips then): a drag that began on it must not end under the pointer.
    for k in 0..shown {
        let members = takes.rows.get(k).map_or(&[][..], Vec::as_slice);
        let rect = first.translate(egui::vec2(0.0, k as f32 * standard));
        let response = ui.interact(
            rect,
            ui.id().with(("take_row", i, k)),
            egui::Sense::click_and_drag(),
        );
        // An in-use span (a pick over its take) is never the clip a row gesture edits.
        let in_use = takes.in_use.get(k).map_or(&[][..], Vec::as_slice);
        let (picks, clips): (Vec<_>, Vec<_>) = members
            .iter()
            .zip(in_use)
            .filter_map(|(&(at, _), &pick)| Some((track.sample_instances.get(at)?.id, pick)))
            .partition(|&(_, pick)| pick);
        let ids_of = |v: Vec<(u64, bool)>| v.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let picks = ids_of(picks);
        row.take_row = Some(ids_of(clips));
        if row.tool == EditTool::Listen {
            lane_listen(ui, i, track, rect, &response, row);
            continue;
        }
        if row.tool == EditTool::Cut {
            take_row_cut(ui, track, rect, &response, row);
            continue;
        }
        let ids = LaneIds::new(&response);
        lane_hover_cursor(ui, track, rect, &response, &ids, row);
        if take_join_gesture(ui, i, track, rect, &response, &picks, row) {
            dragged = true;
            continue;
        }
        lane_clicks(ui, i, track, rect, &response, None, row);
        lane_eraser(i, track, rect, row);
        lane_drag_start(ui, i, track, rect, &response, &ids, row);
        lane_drag_continue(ui, i, track, rect, &response, &ids, row);
        let primary = response.dragged_by(egui::PointerButton::Primary);
        dragged |= response.dragged();
        gain_active = gain_active.or(ui
            .memory(|m| m.data.get_temp::<Option<u64>>(ids.gain_drag))
            .flatten()
            .filter(|_| primary));
    }
    row.take_row = None;
    (dragged, gain_active)
}
