//! What a press, drag and release on a track's lane does: clicks, the eraser, clip/fade/stretch drags, the hover cursor.

use super::actions::StampAction;
use super::fade_handles::{
    bend_tension, drag_status, dragged_fade_secs_on_map, gain_delta_db, hit_fade, hit_gain,
    hit_stretch, set_manual_secs, FadeDrag, FadeEdit, FadeEditKind, FadeGrab, FadeHandles,
    FadeSide, GainEdit, GainEditKind,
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
    /// The gain or stretch handle the press hit (`Option<InstanceHit>`), for the light line.
    handle_drag: egui::Id,
}

impl LaneIds {
    pub(super) fn new(lane_response: &egui::Response) -> Self {
        Self {
            resize: lane_response.id.with("instance_resize"),
            fade_drag: lane_response.id.with("clip_fade_drag"),
            gain_drag: lane_response.id.with("clip_gain_drag"),
            stretch_drag: lane_response.id.with("clip_stretch_drag"),
            handle_drag: lane_response.id.with("clip_handle_drag"),
        }
    }
}

/// The placement of `track`'s lane drawn at `pos` (the topmost, and on a sample lane the one
/// whose region holds `pos`: above a border's curve the clip below), as `(instance id, the
/// library clip it places)`. The one answer for a click, the menu, rename, the eraser, Listen
/// and a drop.
pub(super) fn lane_hit(
    track: &Track,
    row: &RowCtx<'_>,
    lane_rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<(u64, ClipRef)> {
    let kind = track.lane_clip_kind();
    if kind != ClipKind::Sample {
        return row
            .libs
            .hit(track, kind, row.view.x_to_beat(lane_rect, pos.x));
    }
    let inst = drawn_sample_clip(track, row, lane_rect, pos)?;
    Some((inst.id, ClipRef::Sample(inst.sample_id)))
}

/// The sample clip of `track` drawn at `pos`, if any.
fn drawn_sample_clip(
    track: &Track,
    row: &RowCtx<'_>,
    lane_rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<SampleClipInstance> {
    // On a row a clip's whole box is the hit, with no region.
    let regions = if row.lane_clips.on_row() {
        Vec::new()
    } else {
        resolved_clips(track, row)
    };
    clip_shape::sample_clip_at(
        &lane_sample_clips(track, row),
        row.libs.sample,
        &row.libs.map,
        &regions,
        row.view,
        lane_rect,
        pos,
    )
    .cloned()
}

/// Which of a track's sample clips a lane part shows and its gestures see.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum LaneClips {
    /// The clips that play: a silent one is neither drawn nor grabbed.
    Heard,
    /// None: the lane above an unfolded track's layer rows.
    Empty,
    /// Every clip on layer row `k`, silent ones too: drawn whole and worked on as a clip that
    /// overlaps nothing (hit by its box, every handle, no border sides).
    Layer(usize),
}

impl LaneClips {
    pub(super) fn on_row(self) -> bool {
        matches!(self, Self::Layer(_))
    }

    /// Whether clip `id` of `track` has its place here, a silent one in `Heard` too.
    pub(super) fn holds(self, track: &Track, id: u64) -> bool {
        match self {
            Self::Heard => true,
            Self::Empty => false,
            Self::Layer(k) => track.view.layer_rows.contains(&(id, k)),
        }
    }
}

/// The one reader of `track.sample_instances` for what the lane shows and grabs.
pub(super) fn lane_sample_clips(track: &Track, row: &RowCtx<'_>) -> Vec<SampleClipInstance> {
    let on_row = |id: u64, k: usize| track.view.layer_rows.contains(&(id, k));
    track
        .sample_instances
        .iter()
        .filter(|c| match row.lane_clips {
            LaneClips::Heard => c.plays,
            LaneClips::Empty => false,
            LaneClips::Layer(k) => on_row(c.id, k) && !in_flight(track, row, c.id),
        })
        .cloned()
        .collect()
}

/// Whether clip `id` of `track` is still on its way to its row (rule 16): not drawn or found there.
pub(super) fn in_flight(track: &Track, row: &RowCtx<'_>, id: u64) -> bool {
    row.in_flight
        .is_some_and(|f| f.track_id == track.id && f.ids.contains(&id))
}

/// The sample clips an edge or a press at `pos` may grab: only the one drawn there, or on the
/// empty lane all of them, so a free edge is still grabbed from just outside it.
fn sample_grab_candidates(
    track: &Track,
    row: &RowCtx<'_>,
    lane_rect: egui::Rect,
    pos: egui::Pos2,
) -> Vec<SampleClipInstance> {
    match drawn_sample_clip(track, row, lane_rect, pos) {
        Some(owner) => vec![owner],
        None => lane_sample_clips(track, row),
    }
}

/// What the lane's gestures resolve: the whole track, none above the layer rows.
pub(super) fn resolved_clips(
    track: &Track,
    row: &RowCtx<'_>,
) -> Vec<crate::clip_mix::ResolvedClip> {
    if row.lane_clips == LaneClips::Empty {
        return Vec::new();
    }
    crate::clip_mix::resolve_track(
        &track.sample_instances,
        row.libs.sample,
        &row.libs.map,
        row.mix_rate,
        row.declick_clip_edges,
    )
}

/// The resolved clips whose handles this lane part shows: all of the track's on the lane, a
/// row's own on a row (the resolve itself stays whole, for the handover fades), a silent one
/// resolved alone as if it played: on its row it overlaps nothing and has every handle.
pub(super) fn handled_clips(
    track: &Track,
    row: &RowCtx<'_>,
    mut resolved: Vec<crate::clip_mix::ResolvedClip>,
) -> Vec<crate::clip_mix::ResolvedClip> {
    if row.lane_clips.on_row() {
        let mine = lane_sample_clips(track, row);
        resolved.retain(|r| mine.iter().any(|c| c.id == r.id));
        for mut silent in mine.into_iter().filter(|c| !c.plays) {
            silent.plays = true;
            resolved.extend(crate::clip_mix::resolve_track(
                &[silent],
                row.libs.sample,
                &row.libs.map,
                row.mix_rate,
                row.declick_clip_edges,
            ));
        }
    }
    resolved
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
    let resolved = handled_clips(track, row, resolved_clips(track, row));
    let handles = FadeHandles::build(
        row.view,
        lane_rect,
        &resolved,
        &row.selected_on(track.id),
        pointer,
        crate::track_layout::shows_clip_content(lane_rect.height(), &row.layout_config)
            && !track.is_frozen(),
        !row.lane_clips.on_row(),
    );
    (handles, resolved)
}

/// The fade edit a right-click at `pos` makes, if it lands on a handle: the curve or
/// circle returns to the automatic curve, a triangle to the automatic length.
fn fade_click_edit(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<(u64, FadeEdit)> {
    let (handles, _) = track_fade_handles(track, lane_rect, row, Some(pos));
    let (instance_id, side, grab) = hit_fade(&handles.hit(pos)?)?;
    let kind = match grab {
        FadeGrab::Tension => FadeEditKind::ResetCurve,
        FadeGrab::Length => FadeEditKind::ResetToAuto,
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

/// On a layer row, the clip at `pos` when something of it is heard: the resolver kept it and
/// its region on the row is not empty. A silent or wholly covered clip has none.
fn heard_clip_on_row(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<u64> {
    if !row.lane_clips.on_row() {
        return None;
    }
    let (id, _) = lane_hit(track, row, lane_rect, pos)?;
    let inst = track.sample_instances.iter().find(|c| c.id == id)?;
    let resolved = resolved_clips(track, row);
    let rect = clip_shape::instance_box(inst, row.libs.sample, &row.libs.map, row.view, lane_rect);
    let region = clip_shape::region(&resolved, id, row.view, lane_rect, rect);
    let kept = resolved.iter().any(|r| r.id == id);
    (kept && region.is_none_or(|r| !r.is_empty())).then_some(id)
}

/// Right-click reset of the handle under `pos`, if any: a fade triangle returns to auto,
/// its curve or circle to the automatic curve, the straight line, the semicircle to 0 dB. The edit goes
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
        // On a layer row a press on a clip with a heard part darkens it.
        if let Some(id) = heard_clip_on_row(track, lane_rect, row, pos) {
            row.actions.clip_heard = Some((track.id, id, false));
            return true;
        }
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
        row.actions.fade_edit = fade_click_edit(track, lane_rect, row, pos);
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
) -> Option<(u64, bool)> {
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
    let edge = lane_response
        .hover_pos()
        .and_then(|pos| edge_under(track, lane_rect, row, pos));
    let near_edge = resizing_now || edge.is_some();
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
    // The edge a press would grab, for the light line: no handle over it, never under Cut.
    let grabbable = handle_hit.is_none() && row.tool != crate::ui::widgets::EditTool::Cut;
    match edge {
        Some(InstanceHit::LeftEdge(id)) if grabbable => Some((id, true)),
        Some(InstanceHit::RightEdge(id)) if grabbable => Some((id, false)),
        _ => None,
    }
}

/// The gain or stretch handle the primary drag on this lane holds, if any.
pub(super) fn dragged_handle(
    ui: &egui::Ui,
    ids: &LaneIds,
    lane_response: &egui::Response,
) -> Option<InstanceHit> {
    if !lane_response.dragged_by(egui::PointerButton::Primary) {
        return None;
    }
    ui.memory(|m| m.data.get_temp::<Option<InstanceHit>>(ids.handle_drag))
        .flatten()
}

/// The edge of a clip a press at `pos` would grab on this lane: the one hit test the press,
/// the resize cursor and the light line read. On an automation lane a point wins over it.
fn edge_under(
    track: &Track,
    lane_rect: egui::Rect,
    row: &RowCtx<'_>,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    let hit = if track.kind == crate::TrackKind::Automation {
        let on_point = automation_instance_at(
            row.view,
            lane_rect,
            &track.automation_instances,
            row.libs.automation,
            pos,
        )
        .is_some_and(|(_, clip, map)| point_grab(clip, &map, pos).is_some());
        if on_point {
            return None;
        }
        hit_test_edges(
            &track.automation_instances,
            |inst| inst.effective_length(row.libs.automation),
            row.view,
            lane_rect,
            pos,
        )
    } else if track.kind.supports_sample_clips() {
        hit_test_edges(
            &sample_grab_candidates(track, row, lane_rect, pos),
            |inst| inst.length_beats(row.libs.sample, &row.libs.map),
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
    hit.filter(|h| matches!(h, InstanceHit::LeftEdge(_) | InstanceHit::RightEdge(_)))
}

/// Lights the crop edge a press would grab (`hovered`, from `lane_hover_cursor`), or the one
/// being trimmed: of several clips dragged together, the grabbed one alone.
pub(super) fn paint_lit_edge(
    ui: &egui::Ui,
    track: &Track,
    lane_rect: egui::Rect,
    lane_response: &egui::Response,
    hovered: Option<(u64, bool)>,
    row: &RowCtx<'_>,
) {
    let lit = if lane_response.dragged_by(egui::PointerButton::Primary) {
        row.actions.clip_trim.as_ref().map(|trim| {
            let state = &trim.state;
            (
                state.instance_id,
                state.kind == InstanceDragKind::ResizeLeft,
            )
        })
    } else {
        hovered
    };
    let Some((id, left)) = lit else { return };
    let Some((start, len)) = row.libs.span(track, track.lane_clip_kind(), id) else {
        return;
    };
    let x = |beat| row.view.beat_to_x(lane_rect, beat);
    let clip = clip_box(lane_rect, x(start), x(start + len));
    crate::ui::widgets::paint_crop_edge(&ui.painter_at(lane_rect), clip, left);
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
    let clip = lane_hit(track, row, lane_rect, press)
        .filter(|(_, clip)| !matches!(clip, ClipRef::Automation(_)) && !track.is_frozen())
        .map(|(id, clip)| (i, clip.kind(), id));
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
                ("tracks_lane", lane_response.id),
                lane_response,
                row.view,
                lane_rect,
                row.grid_division,
                |pos| lane_hit(track, row, lane_rect, pos).map(|(id, _)| id),
            )
        })
    } else {
        ListClick::None
    };
    if click.is_double() {
        if let Some(pos) = lane_response.interact_pointer_pos() {
            let beat = row.view.x_to_beat(lane_rect, pos.x);
            let seen = |row: &RowCtx<'_>, id| {
                let rect = placement_screen_rect(row, track, lane_kind, id, lane_rect);
                (id, rect.map(|rect| rect.intersect(ui.clip_rect())))
            };
            match lane_kind {
                ClipKind::Sample => {
                    if let Some((id, _)) = lane_hit(track, row, lane_rect, pos) {
                        row.actions.open_sample_editor_for = Some(seen(row, id));
                        row.actions.focus_track_idx = Some(i);
                    }
                }
                // The shared automation gestures took it (`automation_lane`).
                ClipKind::Automation => {}
                ClipKind::Midi => match row.libs.hit(track, lane_kind, beat) {
                    Some((instance_id, clip)) => {
                        if let ClipRef::Midi(midi_id) = clip {
                            row.actions.open_piano_roll_for =
                                Some((midi_id, Some((track.id, seen(row, instance_id)))));
                        }
                        row.actions.focus_track_idx = Some(i);
                    }
                    None => start_new_clip_at(i, track, beat, row),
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
        let hit = lane_response
            .interact_pointer_pos()
            .and_then(|pos| lane_hit(track, row, lane_rect, pos));
        match hit {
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
                // On a layer row a plain click also lights the clip (never the scheme's rename
                // click). A double-click's first click lights too: accepted.
                let plain = ui.input(|inp| crate::controls::current().click_mods(&inp.modifiers))
                    == crate::track_selection::ClickMods::Plain
                    && !rename_shift_click(ui, lane_response);
                if row.lane_clips.on_row() && plain {
                    row.actions.clip_heard = Some((track.id, instance_id, true));
                }
            }
            None => {
                row.selected_instance.clear();
                if let Some(beat) = beat {
                    stamp_click(i, track, can_place_here, beat, row);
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
    if edits && rename_shift_click(ui, lane_response) {
        let hit = lane_response
            .interact_pointer_pos()
            .and_then(|pos| lane_hit(track, row, lane_rect, pos));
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
                && (track_fade_handles(track, lane_rect, row, Some(pos))
                    .0
                    .hit(pos)
                    .is_some()
                    || heard_clip_on_row(track, lane_rect, row, pos).is_some())
        });
        row.actions.clear_clip_selection = !on_handle;
    }
    // Right-click a placement where right-click means the menu: its menu
    // (`draw_clip_menu`). Where it means delete, the eraser took the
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
            match lane_hit(track, row, lane_rect, pos) {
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
            row.actions.clip_menu = Some(menu);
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
    for pos in crate::app_eraser::stroke_samples(a, b) {
        if !lane_rect.contains(pos) {
            continue;
        }
        if let Some((instance_id, _)) = lane_hit(track, row, lane_rect, pos) {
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

/// The loaded clip, when this lane takes it. A layer row's empty space takes none (R5): the
/// stamp goes on the empty lane above the rows.
fn stampable(lane_kind: ClipKind, can_place: bool, row: &RowCtx<'_>) -> Option<LoadedClip> {
    row.loaded_clip
        .clone()
        .filter(|l| l.clip.kind() == lane_kind && can_place && !row.lane_clips.on_row())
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
        // Accepted edge (Bram's rule): a lane under 18 px has no handles, its borders still crop.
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
            let inst = track.sample_instances.iter().find(|c| c.id == id)?;
            Some(FadeDrag {
                instance_id: id,
                side,
                grab,
                start_len_beats: match side {
                    FadeSide::In => r.fade_in_beats,
                    FadeSide::Out => r.fade_out_beats,
                },
                other_secs: {
                    let (from, to) = match side {
                        FadeSide::In => (r.end_beat - r.fade_out_beats, r.end_beat),
                        FadeSide::Out => (r.start_beat, r.start_beat + r.fade_in_beats),
                    };
                    row.libs.map.secs_between(from, to) as f32
                },
                other_stored: match side {
                    FadeSide::In => inst.fade_out.manual_secs,
                    FadeSide::Out => inst.fade_in.manual_secs,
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
        let held_handle = handle_hit
            .as_ref()
            .map(|(hit, _)| *hit)
            .filter(|_| gain_grab.is_some() || stretch_grab.is_some());
        ui.memory_mut(|m| {
            m.data.insert_temp(ids.handle_drag, held_handle);
            m.data.insert_temp(ids.fade_drag, fade_grab);
            m.data.insert_temp(ids.gain_drag, gain_grab);
            m.data.insert_temp(ids.stretch_drag, stretch_grab);
        });
        if fade_grab.is_some() || gain_grab.is_some() || stretch_grab.is_some() {
            row.actions.clip_resize_begun = true;
            ui.memory_mut(|m| m.data.insert_temp(resize_id, None::<InstanceDragState>));
            return;
        }
        // One classifier for every kind (`classify_press`): a body press starts a
        // cross-track drag (copy modifier: of a fresh copy), an edge press a resize.
        let action = match lane_kind {
            ClipKind::Sample => classify_press(
                &press_pos.map_or_else(
                    || lane_sample_clips(track, row),
                    |pos| sample_grab_candidates(track, row, lane_rect, pos),
                ),
                |inst| inst.length_beats(row.libs.sample, &row.libs.map),
                |_| None,
                row.view,
                lane_rect,
                press_pos,
            ),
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
                let copy = ui.input(|inp| crate::controls::current().copy_drag(&inp.modifiers));
                start_body_drag(i, track, lane_kind, id, grab_offset_beats, copy, row);
                None
            }
            Some(PressAction::Resize(mut state)) => {
                // `classify_press` knows the drawn length; a sample clip's drag runs on its local one.
                if let ClipKind::Sample = lane_kind {
                    let local = track
                        .sample_instances
                        .iter()
                        .find(|c| c.id == state.instance_id);
                    state.orig_length = local.map_or(state.orig_length, |c| {
                        c.local_length_beats(row.libs.sample, &row.libs.map)
                    });
                }
                Some(state)
            }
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
            LaneAction::OpenEditor { clip_id, rect, .. } => {
                row.actions.open_automation_editor_for = Some((clip_id, rect));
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
    let (fade, other) = match drag.side {
        FadeSide::In => (&mut inst.fade_in, &mut inst.fade_out),
        FadeSide::Out => (&mut inst.fade_out, &mut inst.fade_in),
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
            let map = &row.libs.map;
            let secs = dragged_fade_secs_on_map(
                map,
                drag.side,
                drag.clip_start_beat,
                drag.clip_end_beat,
                drag.start_len_beats,
                delta_beats,
            );
            let len = map.secs_between(drag.clip_start_beat, drag.clip_end_beat) as f32;
            set_manual_secs(fade, secs);
            // A manual fade whose stored length no longer fits beside it is pushed shorter,
            // never past its length at the press. An automatic one gives way by itself.
            other.manual_secs = drag.other_stored;
            if drag.other_stored.is_some_and(|stored| secs + stored > len) {
                set_manual_secs(other, drag.other_secs.min(len - secs));
            }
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
        inst.played_ratio(drag.sample_bpm, &row.libs.map),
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
