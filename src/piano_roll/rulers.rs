//! The loop ruler above the grid and the editor's own ruler: the loop markers, the playhead
//! click and the start-position keys.

use super::*;

/// The loop-start marker's color: a darker, still opaque, loop color, so
/// the two markers read as a pair but never get confused.
pub(crate) fn loop_start_color(loop_color: egui::Color32) -> egui::Color32 {
    let dim = |c: u8| (c as f32 * 0.55) as u8;
    egui::Color32::from_rgb(
        dim(loop_color.r()),
        dim(loop_color.g()),
        dim(loop_color.b()),
    )
}

/// The loop markers the ruler edits, plus what it needs to snap and
/// constrain them.
pub(super) struct LoopRulerCtx<'a> {
    pub(super) loop_start: &'a mut f32,
    pub(super) loop_end: &'a mut f32,
    pub(super) grid_division: u32,
    pub(super) meter: TimeSignature,
    pub(super) snap_enabled: bool,
}

/// One round handle on the loop ruler at `beat`, pinned to the ruler's
/// visible edge (with a small arrow pointing at the real spot) when
/// scrolled out of view. Returns its response, the pointer's beat while
/// it's dragged with the primary button (the ruler sits inside the
/// middle-drag pan area), and whether it's pinned off-screen.
fn loop_handle(
    ui: &mut egui::Ui,
    ruler_rect: egui::Rect,
    ruler_grid_rect: egui::Rect,
    view: TimelineView,
    beat: f32,
    id: &str,
    color: egui::Color32,
) -> (egui::Response, Option<f32>, bool) {
    let handle_radius = 6.0_f32;
    let x = view.beat_to_x(ruler_grid_rect, beat);
    let (center, off) =
        crate::ui::pinned_handle(ruler_grid_rect, x, ruler_rect.center().y, handle_radius);
    let hit_rect =
        egui::Rect::from_center_size(center, egui::vec2(handle_radius * 2.5, ruler_rect.height()));
    let response = ui.interact(hit_rect, ui.id().with(id), egui::Sense::click_and_drag());
    let dragged = response.dragged_by(egui::PointerButton::Primary);
    let pointer_beat = dragged
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pos| view.x_to_beat(ruler_grid_rect, pos.x));
    let fill = if dragged || response.hovered() {
        color
    } else {
        color.gamma_multiply(0.75)
    };
    crate::ui::paint_pinned_handle(ui.painter(), center, handle_radius, fill, off);
    (response, pointer_beat, off.is_some())
}

/// The strip above the note grid holding the loop handles: fixed, so
/// they're reachable at any vertical scroll. The loop-end handle waits on
/// the left margin until dragged out; once a loop end exists, a darker
/// loop-start handle waits there too. Both snap to the grid (Alt: free)
/// and keep the loop at least `MIN_LOOP_BEATS` long. Returns the ruler's
/// rect past the key column (where the zoom/pan area starts) and, on the
/// frame a handle drag starts, the markers from before it for the undo
/// history.
pub(super) fn draw_loop_ruler(
    ui: &mut egui::Ui,
    content_width: f32,
    view: TimelineView,
    ctx: LoopRulerCtx<'_>,
) -> (egui::Rect, Option<(f32, f32)>) {
    let LoopRulerCtx {
        loop_start,
        loop_end,
        grid_division,
        meter,
        snap_enabled,
    } = ctx;
    let ruler_height = 14.0_f32;
    let (ruler_rect, _) = ui.allocate_exact_size(
        egui::vec2(content_width, ruler_height),
        egui::Sense::hover(),
    );
    let ruler_grid_rect = egui::Rect::from_min_max(
        egui::pos2(ruler_rect.left() + KEY_COL_WIDTH, ruler_rect.top()),
        ruler_rect.max,
    );
    ui.painter()
        .rect_filled(ruler_rect, 0.0, ui.visuals().faint_bg_color);
    let loop_color = crate::theme::palette().loop_point;
    let start_color = loop_start_color(loop_color);
    let effective_snap = ui.input(|i| crate::controls::current().snap(snap_enabled, &i.modifiers));
    let grid = SnapGrid::new(grid_division, meter);
    let snapped = |beat: f32| crate::span_edit::snap(beat, grid, effective_snap).max(0.0);
    let before = (*loop_start, *loop_end);
    let mut drag_started = false;

    // Drawn first so the loop-end handle wins where the two overlap
    // (both pinned to the left edge when scrolled past them).
    if *loop_end > 0.0 {
        let (response, pointer_beat, pinned) = loop_handle(
            ui,
            ruler_rect,
            ruler_grid_rect,
            view,
            *loop_start,
            "piano_roll_loop_start_handle",
            start_color,
        );
        drag_started |= response.drag_started_by(egui::PointerButton::Primary);
        if let Some(beat) = pointer_beat {
            *loop_start = crate::midi_clip::constrain_loop_start(snapped(beat), *loop_end);
        }
        if *loop_start > 0.0 && !pinned {
            ui.painter().text(
                egui::pos2(
                    view.beat_to_x(ruler_grid_rect, *loop_start) + 9.0,
                    ruler_rect.center().y,
                ),
                egui::Align2::LEFT_CENTER,
                "loop start",
                crate::fonts::small_font(),
                start_color,
            );
        }
        let beats = format!("{loop_start:.2}");
        response.on_hover_text(texts::fill("piano_roll.loop_start", &[("beats", &beats)]));
    }

    let (response, pointer_beat, pinned) = loop_handle(
        ui,
        ruler_rect,
        ruler_grid_rect,
        view,
        *loop_end,
        "piano_roll_loop_handle",
        loop_color,
    );
    drag_started |= response.drag_started_by(egui::PointerButton::Primary);
    if let Some(beat) = pointer_beat {
        *loop_end = crate::midi_clip::constrain_loop_end(snapped(beat), *loop_start);
        if *loop_end == 0.0 {
            *loop_start = 0.0;
        }
    }
    if *loop_end > 0.0 && !pinned {
        ui.painter().text(
            egui::pos2(
                view.beat_to_x(ruler_grid_rect, *loop_end) + 9.0,
                ruler_rect.center().y,
            ),
            egui::Align2::LEFT_CENTER,
            "loop end",
            crate::fonts::small_font(),
            loop_color,
        );
    }
    response.on_hover_text(if *loop_end > 0.0 {
        let beats = format!("{loop_end:.2}");
        texts::fill("piano_roll.loop_end", &[("beats", &beats)])
    } else {
        texts::text("piano_roll.loop_end_unset").to_string()
    });
    (ruler_grid_rect, drag_started.then_some(before))
}

/// The shared ruler (`timeline::draw_ruler`) on the clip's own beats: bar
/// 1 at clip beat 0. Its range and playhead are the clip's runtime fields.
pub(super) struct EditorRulerCtx<'a> {
    pub(super) content_width: f32,
    pub(super) view: TimelineView,
    pub(super) total_bars: f32,
    pub(super) meter: TimeSignature,
    pub(super) grid_division: u32,
    pub(super) snap_enabled: bool,
    pub(super) natural_length: f32,
    pub(super) time: EditorTime,
    pub(super) playhead_beat: Option<f32>,
    pub(super) play_range: &'a mut Option<(f32, f32)>,
    pub(super) editor_playhead: &'a mut f32,
}

/// What the ruler's gestures do to the clip's runtime fields; no undo.
/// A click places the playhead (snapped, inside the clip); a range that
/// moved its start also places it there while nothing plays; a create
/// drag shrunk under the minimum puts the range back as it was before
/// the gesture (`before`). Returns the clicked beat while the transport plays, for the caller
/// to seek to.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_editor_ruler(
    out: crate::ui::RulerOutput,
    play_range: &mut Option<(f32, f32)>,
    editor_playhead: &mut f32,
    before: Option<(f32, f32)>,
    grid: SnapGrid,
    snap: bool,
    natural_length: f32,
    transport_playing: bool,
) -> Option<f32> {
    // Only a click asks for a seek: a seek on every playing frame would pin the playhead.
    let mut seek = None;
    if let Some(gesture) = out.range {
        let new = gesture.range.map(|r| (r.start(), r.end())).or(before);
        if new != *play_range {
            let start_changed = new.map(|r| r.0) != play_range.map(|r| r.0);
            if let (true, Some((start, _)), false) = (start_changed, new, transport_playing) {
                *editor_playhead = start;
            }
            *play_range = new;
        }
    }
    if let Some(beat) = out.click_at {
        *editor_playhead = crate::span_edit::snap(beat, grid, snap).clamp(0.0, natural_length);
        seek = transport_playing.then_some(*editor_playhead);
    }
    if out.remove_range {
        *play_range = None;
    }
    seek
}

/// The new ruler row above the loop-marker strip. Returns the row's rect
/// past the key column, and the beat a click asks the playing position to move to.
pub(super) fn draw_editor_ruler(
    ui: &mut egui::Ui,
    ctx: EditorRulerCtx<'_>,
) -> (egui::Rect, Option<f32>) {
    let EditorRulerCtx {
        content_width,
        view,
        total_bars,
        meter,
        grid_division,
        snap_enabled,
        natural_length,
        time,
        playhead_beat,
        play_range,
        editor_playhead,
    } = ctx;
    let natural_length = time.ruler_length.unwrap_or(natural_length);
    let (row, _) = ui.allocate_exact_size(
        egui::vec2(content_width, crate::RULER_HEIGHT),
        egui::Sense::hover(),
    );
    let rect = egui::Rect::from_min_max(egui::pos2(row.left() + KEY_COL_WIDTH, row.top()), row.max);
    ui.painter()
        .rect_filled(row, 0.0, ui.visuals().faint_bg_color);
    let snap = ui.input(|i| crate::controls::current().snap(snap_enabled, &i.modifiers));
    let grid = SnapGrid::new(grid_division, meter);
    let total_beats = total_bars * meter.bar_beats();
    let greyed: Vec<(f32, f32)> = match time.audible {
        Some((a, b)) => [(0.0, a), (b, total_beats)]
            .into_iter()
            .filter(|(from, to)| to > from)
            .collect(),
        None => Vec::new(),
    };
    let visuals = ui.visuals().clone();
    let out = crate::ui::draw_ruler(
        ui,
        rect,
        crate::ui::RulerCtx {
            meter,
            total_bars: total_bars.ceil() as u32,
            view,
            visuals: &visuals,
            loop_range: (*play_range)
                .and_then(|(start, end)| crate::loop_range::LoopRange::new(start, end)),
            grid,
            snap,
            greyed: &greyed,
            beat_ticks: true,
            max_beat: Some(natural_length),
            secondary_band: None,
            sections: &[],
        },
    );
    // The ruler's piece of the editor's playhead; the grid draws its own.
    draw_playhead(
        &ui.painter().with_clip_rect(rect),
        rect,
        playhead_beat.unwrap_or(*editor_playhead),
        view,
        playhead_beat.is_some(),
    );
    // The range as it was before a gesture, for a create drag that falls
    // back under the minimum.
    let before_id = ui.id().with("editor_range_before");
    if out.range.is_some_and(|g| g.begin) {
        ui.memory_mut(|m| m.data.insert_temp(before_id, *play_range));
    }
    let before = ui
        .memory(|m| m.data.get_temp::<Option<(f32, f32)>>(before_id))
        .flatten();
    let seek = apply_editor_ruler(
        out,
        play_range,
        editor_playhead,
        before,
        grid,
        snap,
        natural_length,
        time.transport_playing,
    );
    let key_seek = step_editor_start(
        ui.ctx(),
        (meter.bar_beats(), grid_division),
        natural_length,
        playhead_beat.filter(|_| time.transport_playing),
        editor_playhead,
    );
    (rect, key_seek.or(seek))
}

/// The start-position keys in an editor window: the editor playhead (the start marker) moves a
/// bar or a grid step within the clip, as a ruler click would. While the transport plays
/// (`playing_at` is where the clip plays now) the playhead jumps from there and the beat to
/// seek to is returned.
fn step_editor_start(
    ctx: &egui::Context,
    (bar_beats, grid_division): (f32, u32),
    natural_length: f32,
    playing_at: Option<f32>,
    editor_playhead: &mut f32,
) -> Option<f32> {
    if ctx.egui_wants_keyboard_input() || modal_dialog_showing(ctx) {
        return None;
    }
    let step = crate::actions::start_step(ctx, playing_at.is_none(), bar_beats, grid_division)?;
    let from = playing_at.unwrap_or(*editor_playhead);
    *editor_playhead = (from + step).clamp(0.0, natural_length);
    playing_at.map(|_| *editor_playhead)
}
