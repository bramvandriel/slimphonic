//! Which instance, edge or empty lane a pointer press lands on: lane clicks, edge grabs, press classification and the box-select finish.

use super::*;
use crate::lane_owner::LaneOwner;

/// Which instance (if any) on this lane `beat` falls within, for any
/// placed-clip kind; `natural_length` is an instance's library clip's
/// own length (what an unpinned placement follows).
pub(crate) fn hit_test_body<T: PlacedClip>(
    instances: &[T],
    beat: f32,
    natural_length: impl Fn(&T) -> f32,
) -> Option<u64> {
    // Last match wins: instances are drawn in list order, so on an
    // overlap the one drawn on top is the one the pointer sees.
    instances
        .iter()
        .rev()
        .find(|c| c.placement().contains(beat, natural_length(c)))
        .map(|c| c.id())
}

/// What a lane click landed on, for `lane_click`'s same-target check.
#[derive(Hash)]
enum LaneClickTarget {
    /// A placed clip, by instance id.
    Clip(u64),
    /// Empty lane space, by grid cell.
    EmptyCell(i64),
}

/// Classifies `response`'s primary click on a clip lane. Like
/// [`list_click`], a double-click counts only when both clicks hit the
/// same target: the same placed clip (`hit` names the instance under a
/// beat), or the same grid cell of empty space. egui's own
/// `double_clicked` is pointer-global, so a click on one clip then a
/// quick click elsewhere opened an editor or created a clip there. `lane`
/// names the lane, unique across lanes.
pub(crate) fn lane_click(
    ui: &egui::Ui,
    lane: impl std::hash::Hash,
    response: &egui::Response,
    view: TimelineView,
    lane_rect: egui::Rect,
    grid_division: u32,
    hit: impl Fn(f32) -> Option<u64>,
) -> ListClick {
    let Some(pos) = response
        .interact_pointer_pos()
        .filter(|_| response.clicked())
    else {
        return ListClick::None;
    };
    let beat = view.x_to_beat(lane_rect, pos.x);
    let target = match hit(beat) {
        Some(instance_id) => LaneClickTarget::Clip(instance_id),
        None => LaneClickTarget::EmptyCell((beat * grid_division.max(1) as f32).floor() as i64),
    };
    list_click(ui, egui::Id::new((lane, target)), response)
}

#[cfg(test)]
pub(crate) fn track_accepts_clip_for_test(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
) -> Option<bool> {
    track_accepts_clip(track_kind, accepts_midi, payload)
}

/// Whether a track of `track_kind` accepts a lane-drop of clip `payload`:
/// Sample clips on Sample or Recording tracks, MIDI clips where
/// `accepts_midi` (`track_hierarchy::accepts_midi_clips`), Automation clips
/// on Automation tracks. `None` for a payload that isn't a clip.
pub(super) fn track_accepts_clip(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    payload: &DragPayload,
) -> Option<bool> {
    Some(match payload {
        DragPayload::Instance {
            kind: ClipKind::Midi,
            ..
        }
        | DragPayload::MidiFromLibrary(_)
        | DragPayload::MidiFile(_)
        | DragPayload::NewGenerator(_) => accepts_midi,
        DragPayload::Instance {
            kind: ClipKind::Sample,
            ..
        }
        | DragPayload::TakeSpan { .. } => track_kind.supports_sample_clips(),
        DragPayload::Instance {
            kind: ClipKind::Automation,
            ..
        }
        | DragPayload::AutomationFromLibrary(_)
        | DragPayload::NewLfoMacher => track_kind == crate::TrackKind::Automation,
        _ => return None,
    })
}

/// Whether a track of `track_kind` can hold a placement of `kind`: the
/// drop rule, reused by the clip paste.
pub(crate) fn track_holds_clip_kind(
    track_kind: crate::TrackKind,
    accepts_midi: bool,
    kind: ClipKind,
) -> bool {
    let payload = DragPayload::Instance {
        kind,
        source: LaneOwner::Track(0),
        instance_id: 0,
        grab_offset_beats: 0.0,
    };
    track_accepts_clip(track_kind, accepts_midi, &payload).unwrap_or(false)
}

/// Paints the pane's box while it is being dragged (clipped to the lanes)
/// and, on the primary release, queues the tracks and beats it spans. The
/// box never touches the track selection.
pub(super) fn finish_box_select(
    ctx: &egui::Context,
    select_box: crate::ui::SelectBox,
    lanes_area: egui::Rect,
    rows: &[(u64, egui::Rect)],
    tempo_row: Option<egui::Rect>,
    view: TimelineView,
    actions: &mut TracksPaneActions,
) {
    if select_box.anchor(ctx).is_none() {
        return;
    }
    let Some(cur) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    if ctx.input(|i| i.pointer.primary_released()) {
        let adds = ctx.input(|i| crate::controls::current().box_adds(&i.modifiers));
        if let Some(rect) = select_box.release(ctx, cur) {
            let rect = rect.intersect(lanes_area);
            let lane_x = egui::Rect::from_x_y_ranges(lanes_area.x_range(), 0.0..=1.0);
            let ids = rows
                .iter()
                .filter(|(_, r)| r.top() < rect.bottom() && r.bottom() > rect.top())
                .map(|(id, _)| *id)
                .collect();
            let with_row =
                tempo_row.is_some_and(|r| r.top() < rect.bottom() && r.bottom() > rect.top());
            actions.box_select = Some(super::actions::BoxSelection {
                track_ids: ids,
                with_row,
                beats: (
                    view.x_to_beat(lane_x, rect.left()),
                    view.x_to_beat(lane_x, rect.right()),
                ),
                adds,
            });
        }
    } else if ctx.input(|i| !i.pointer.primary_down()) {
        select_box.cancel(ctx);
    } else if let Some(rect) = select_box.drag_rect(ctx, cur) {
        let painter = ctx
            .layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("tracks_select_box_layer"),
            ))
            .with_clip_rect(lanes_area);
        crate::ui::SelectBox::paint(&painter, rect);
    }
}

/// What the Cut tool needs from the pane: the lanes' visible area, the rows drawn and the
/// timeline mapping.
pub(super) struct CutOverlay<'a> {
    pub cutting: bool,
    pub lanes_area: egui::Rect,
    pub rows: &'a [(u64, egui::Rect)],
    pub view: TimelineView,
    pub snap: bool,
    pub grid: crate::span_edit::SnapGrid,
}

/// Where a cut at screen `x` falls: the pointer's beat, snapped as the control scheme's cut
/// snap says (the lane overlay's and a take row's cut share it).
pub(super) fn cut_beat_at(
    view: TimelineView,
    lane: egui::Rect,
    x: f32,
    snap: bool,
    grid: crate::span_edit::SnapGrid,
    mods: &egui::Modifiers,
) -> f32 {
    let snap = crate::controls::current().cut_snap(snap, mods);
    crate::ui::CutLine::cut_beat(view, lane, x, snap, grid)
}

/// The Cut tool over the lanes: one overlay per visible lane rect (a take band between lanes is
/// not under it), registered inside the scroll area after the rows (so it takes every press on
/// a lane and the floating scrollbar still wins),
/// the line at the pointer's cut beat, and on release one `CutAction`: the rows between the
/// press and the release (a click is a one-row drag). Only rows on screen are reached, 3 px
/// ones included; a scroll or pan mid-press, or Escape, drops the line.
pub(super) fn finish_cut(ui: &egui::Ui, o: CutOverlay, actions: &mut TracksPaneActions) {
    let ctx = ui.ctx();
    let line = crate::ui::CutLine::new(ui.id().with("tracks_cut_line"));
    let rows: Vec<(u64, egui::Rect)> = o
        .rows
        .iter()
        .filter(|(_, r)| r.intersects(o.lanes_area))
        .copied()
        .collect();
    if !o.cutting || rows.is_empty() {
        line.cancel(ctx);
        return;
    }
    let span = |rows: &[(u64, egui::Rect)]| {
        rows.iter()
            .fold(egui::Rect::NOTHING, |all, (_, r)| all.union(*r))
    };
    let area = egui::Rect::from_x_y_ranges(o.lanes_area.x_range(), span(&rows).y_range())
        .intersect(o.lanes_area);
    // One interact per lane, reaching over the gap to the next lane: a take band between
    // two lanes is not under the overlay.
    let id = ui.id().with("tracks_cut_overlay");
    let hovered = rows.iter().enumerate().fold(false, |h, (k, (_, r))| {
        let r = match rows.get(k + 1) {
            Some((_, n)) if n.top() - r.bottom() <= 2.0 => r.with_max_y(n.top()),
            _ => *r,
        };
        let sense = egui::Sense::click_and_drag();
        h | ui.interact(r.intersect(area), id.with(k), sense).hovered()
    });
    let (pos, mods) = ctx.input(|i| (i.pointer.interact_pos(), i.modifiers));
    let lane_x = egui::Rect::from_x_y_ranges(o.lanes_area.x_range(), 0.0..=1.0);
    let beat_at = |x: f32| cut_beat_at(o.view, lane_x, x, o.snap, o.grid, &mods);
    let spanned = |y0: f32, y1: f32| -> Vec<(u64, egui::Rect)> {
        let (lo, hi) = (y0.min(y1), y0.max(y1));
        rows.iter()
            .filter(|(_, r)| r.top() <= hi && r.bottom() >= lo)
            .copied()
            .collect()
    };
    // The rows move under a held press when the view scrolls or pans.
    let moved = ctx.input(|i| {
        i.key_pressed(egui::Key::Escape)
            || i.smooth_scroll_delta != egui::Vec2::ZERO
            || i.pointer.middle_down()
    });
    if moved {
        line.cancel(ctx);
    }
    if let Some(pos) = pos.filter(|_| hovered) {
        for (button, drop_shorter) in [
            (egui::PointerButton::Primary, false),
            (egui::PointerButton::Secondary, true),
        ] {
            if ctx.input(|i| i.pointer.button_pressed(button)) {
                line.press(ctx, pos, drop_shorter);
            }
        }
    }
    let pressed = line.pressed(ctx);
    if let (Some(cur), true) = (pos, ctx.input(|i| i.pointer.any_released())) {
        let at = egui::pos2(
            cur.x.clamp(area.left(), area.right()),
            cur.y.clamp(area.top(), area.bottom()),
        );
        if let Some(end) = line.release(ctx, at) {
            actions.cut = Some(super::actions::CutAction {
                track_ids: spanned(end.anchor.y, end.at.y)
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect(),
                beat: beat_at(end.at.x),
                drop_shorter: end.drop_shorter,
                repeat: crate::controls::current().cut_repeats(&mods),
                click: end.click,
                only: None,
            });
            return;
        }
    }
    // The line follows the pointer over the lanes, over the row under the pointer, over the rows a pressed one spans.
    let shown = match (pressed, pos) {
        (Some(p), Some(cur)) => Some((spanned(p.anchor.y, cur.y), cur)),
        (None, Some(cur)) if hovered => Some((spanned(cur.y, cur.y), cur)),
        _ => None,
    };
    if let Some((hit, cur)) = shown {
        let span = span(&hit);
        if span.is_positive() {
            let painter = cut_line_painter(ctx, area);
            let x = o.view.beat_to_x(lane_x, beat_at(cur.x));
            crate::ui::CutLine::paint(&painter, x, span.top(), span.bottom());
        }
    }
}

/// The Cut line's own layer, above every clip, shared by the lanes' overlay and a take row.
pub(super) fn cut_line_painter(ctx: &egui::Context, clip: egui::Rect) -> egui::Painter {
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("tracks_cut_line_layer"),
    ))
    .with_clip_rect(clip)
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
#[derive(Debug)]
pub(crate) enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
    /// A sample clip's fade handles (`fade_handles::FadeHandles::hit`, tested before any
    /// of the above): the triangle in a top corner, the curve and its circle.
    FadeIn(u64),
    FadeOut(u64),
    FadeInTension(u64),
    FadeOutTension(u64),
    /// The gain semicircle on the clip's lower edge (also from `FadeHandles::hit`).
    Gain(u64),
    /// A sample clip's stretch grips in the lower corners (also from `FadeHandles::hit`).
    StretchLeft(u64),
    StretchRight(u64),
}

/// Which part of an item spanning `[left_x, right_x]` on screen a press
/// grabs. Shared by the Tracks lanes and the piano roll's notes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EdgeGrab {
    Left,
    Right,
    Body,
}

/// Widest an edge's grab zone inside an item gets, in pixels.
pub(super) const EDGE_GRAB_MAX_PX: f32 = 4.0;
/// An edge zone's share of the item's width, so a short item stays
/// mostly body: moving is the common gesture, trimming the rare one.
const EDGE_GRAB_FRACTION: f32 = 0.2;
/// Below this width an item only has a right edge (the length handle),
/// so the few pixels it has are still mostly grabbable as a whole.
const EDGE_GRAB_NARROW_PX: f32 = 12.0;
/// How far outside an item its edge can still be grabbed; small, so it
/// never reaches far into a neighbour's body.
pub(crate) const EDGE_GRAB_OUTSIDE_PX: f32 = 2.0;

/// Classifies a press at `x` on an item spanning `[left_x, right_x]`:
/// `None` outside it, else its left or right edge zone (at most
/// `EDGE_GRAB_MAX_PX`, at most `EDGE_GRAB_FRACTION` of the width, no left
/// zone below `EDGE_GRAB_NARROW_PX`), else its body.
pub(crate) fn edge_grab_inside(left_x: f32, right_x: f32, x: f32) -> Option<EdgeGrab> {
    if x < left_x || x > right_x {
        return None;
    }
    let width = right_x - left_x;
    let zone = EDGE_GRAB_MAX_PX.min(width * EDGE_GRAB_FRACTION);
    if right_x - x <= zone {
        Some(EdgeGrab::Right)
    } else if width >= EDGE_GRAB_NARROW_PX && x - left_x <= zone {
        Some(EdgeGrab::Left)
    } else {
        Some(EdgeGrab::Body)
    }
}

/// An edge grabbed from just outside the item (within
/// `EDGE_GRAB_OUTSIDE_PX`), so a trim can start on a hairline-thin item
/// or right at the end of one. Left edges only from `EDGE_GRAB_NARROW_PX`
/// up, matching `edge_grab_inside`.
pub(crate) fn edge_grab_outside(left_x: f32, right_x: f32, x: f32) -> Option<EdgeGrab> {
    if x > right_x && x - right_x <= EDGE_GRAB_OUTSIDE_PX {
        Some(EdgeGrab::Right)
    } else if x < left_x
        && left_x - x <= EDGE_GRAB_OUTSIDE_PX
        && right_x - left_x >= EDGE_GRAB_NARROW_PX
    {
        Some(EdgeGrab::Left)
    } else {
        None
    }
}

/// Hit-tests `pos` against `instances` of any kind: the topmost instance
/// under the pointer decides (edge zone or body, `edge_grab_inside`);
/// off every instance, an edge just outside one (`edge_grab_outside`).
/// Generic over any placed span: the lanes' clips and the ruler's loop
/// range alike.
pub(crate) fn hit_test_edges<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
    view: TimelineView,
    rect: egui::Rect,
    pos: egui::Pos2,
) -> Option<InstanceHit> {
    // Reversed for the same reason as `hit_test_body`: the instance drawn
    // on top (last in the list) wins an overlap.
    let items: Vec<(u64, f32, f32)> = instances
        .iter()
        .rev()
        .map(|inst| {
            let p = inst.placement();
            let start = p.start_beat;
            let end = start + p.effective_length(natural_length(inst));
            (
                inst.id(),
                view.beat_to_x(rect, start),
                view.beat_to_x(rect, end),
            )
        })
        .collect();
    let to_hit = |id: u64, grab: EdgeGrab| match grab {
        EdgeGrab::Left => InstanceHit::LeftEdge(id),
        EdgeGrab::Right => InstanceHit::RightEdge(id),
        EdgeGrab::Body => InstanceHit::Body(id),
    };
    items
        .iter()
        .find_map(|&(id, l, r)| edge_grab_inside(l, r, pos.x).map(|g| to_hit(id, g)))
        .or_else(|| {
            items
                .iter()
                .find_map(|&(id, l, r)| edge_grab_outside(l, r, pos.x).map(|g| to_hit(id, g)))
        })
}

/// What a press on a lane starts: a body drag (with where inside the
/// instance it was grabbed, so that point stays under the cursor) or an
/// edge resize captured as `InstanceDragState`. Shared by every kind.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PressAction {
    Body { id: u64, grab_offset_beats: f32 },
    Resize(InstanceDragState),
}

impl PressAction {
    /// The instance the press landed on.
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Body { id, .. } => *id,
            Self::Resize(state) => state.instance_id,
        }
    }
}

pub(crate) fn classify_press<T: PlacedClip>(
    instances: &[T],
    natural_length: impl Fn(&T) -> f32,
    min_length: impl Fn(&T) -> Option<f32>,
    view: TimelineView,
    rect: egui::Rect,
    press_pos: Option<egui::Pos2>,
) -> Option<PressAction> {
    let pos = press_pos?;
    let hit = hit_test_edges(instances, &natural_length, view, rect, pos)?;
    let (id, kind) = match hit {
        InstanceHit::Body(id) => {
            let inst = instances.iter().find(|c| c.id() == id)?;
            let grab_offset_beats = view.x_to_beat(rect, pos.x) - inst.placement().start_beat;
            return Some(PressAction::Body {
                id,
                grab_offset_beats,
            });
        }
        InstanceHit::LeftEdge(id) => (id, InstanceDragKind::ResizeLeft),
        InstanceHit::RightEdge(id) => (id, InstanceDragKind::ResizeRight),
        // Never produced by `hit_test_edges`: the lane tests the handles first.
        InstanceHit::FadeIn(_)
        | InstanceHit::FadeOut(_)
        | InstanceHit::FadeInTension(_)
        | InstanceHit::FadeOutTension(_)
        | InstanceHit::Gain(_)
        | InstanceHit::StretchLeft(_)
        | InstanceHit::StretchRight(_) => return None,
    };
    let inst = instances.iter().find(|c| c.id() == id)?;
    Some(PressAction::Resize(InstanceDragState::begin(
        inst,
        kind,
        natural_length(inst),
        min_length(inst),
    )))
}

/// The outcome of a "select, or select-then-open, or double-click-to-
/// open-directly" gesture: a click on an unselected object selects it;
/// a click on an already-selected object opens it; a double-click opens
/// it directly regardless of prior selection (a double-click on that
/// one object, per [`list_click`](super::super::list_click::list_click), so a
/// quick click on A then B never opens B). Shared by every track-
/// name button and an effect slot (`plans/done/20260923.
/// SelectThenOpenPattern.md`) -- previously four independent copies of
/// the same `if/else` across the four track kinds.
pub(crate) enum SelectOpen {
    None,
    Select,
    Open,
}

pub(crate) fn select_or_open(click: ListClick, already_selected: bool) -> SelectOpen {
    match click {
        ListClick::Double => SelectOpen::Open,
        ListClick::Single if already_selected => SelectOpen::Open,
        ListClick::Single => SelectOpen::Select,
        ListClick::None => SelectOpen::None,
    }
}
