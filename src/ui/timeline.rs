//! The timeline cluster shared by the track lanes and the piano roll:
//! `TimelineView` (beat to x mapping), Ctrl+scroll zoom, middle-drag
//! pan, the ruler and the playhead. The underlying span math
//! (`span_to_x`, `apply_span_*_gesture`, `draw_span_scrollbar`) is
//! unit-agnostic; the Sampler's waveform uses it with seconds.

use eframe::egui;

use crate::clip_placement::{apply_resize, InstanceDragState};
use crate::loop_range::{LoopRange, RangeCreate};
use crate::span_edit::SnapGrid;
use crate::theme;
use crate::time_signature::{grid_lines, GridLine, TimeSignature};
use crate::ui::tracks::{classify_press, hit_test_body, hit_test_edges, InstanceHit, PressAction};

/// Bars of headroom past the real content length, for scrolling room.
pub(crate) const OVERSCROLL_BARS: f32 = 4.0;

/// A zoomable, scrollable window onto a beat timeline, mapping beats to
/// x pixels; shared so zoom and pan behave identically everywhere.
#[derive(Clone, Copy)]
pub(crate) struct TimelineView {
    visible_beats: f32,
    scroll_beats: f32,
}

impl TimelineView {
    pub(crate) fn new(visible_bars: f32, scroll_beats: f32, beats_per_bar: f32) -> Self {
        Self {
            visible_beats: (visible_bars * beats_per_bar).max(0.01),
            scroll_beats,
        }
    }
    pub(crate) fn beat_to_x(&self, rect: egui::Rect, beat: f32) -> f32 {
        span_to_x(rect, beat, self.scroll_beats, self.visible_beats)
    }
    pub(crate) fn x_to_beat(&self, rect: egui::Rect, x: f32) -> f32 {
        self.x_to_beat_f64(rect, x) as f32
    }
    /// `x_to_beat` in f64: far into a song at the closest zoom an f32 beat is coarser than a pixel.
    pub(crate) fn x_to_beat_f64(&self, rect: egui::Rect, x: f32) -> f64 {
        let across = f64::from(x - rect.left()) / f64::from(rect.width().max(1.0));
        (f64::from(self.scroll_beats) + across * f64::from(self.visible_beats)).max(0.0)
    }
    /// The bars (counted from 0) that touch the view, capped at `total_bars`:
    /// the one range every grid and ruler iterates, so a frame's cost follows
    /// the zoom, not the song's length. A bar half in view is included.
    pub(crate) fn visible_bar_range(
        &self,
        meter: TimeSignature,
        total_bars: u32,
    ) -> std::ops::RangeInclusive<u32> {
        let bar_beats = meter.bar_beats().max(f32::EPSILON);
        let first = (self.scroll_beats.max(0.0) / bar_beats).floor() as u32;
        let last = ((self.scroll_beats + self.visible_beats) / bar_beats).floor() as u32;
        first..=last.min(total_bars)
    }
    /// The beats the view shows, `(first, last)`.
    pub(crate) fn visible_range(&self) -> (f32, f32) {
        (self.scroll_beats, self.scroll_beats + self.visible_beats)
    }
    /// How many beats one pixel-width's worth of drag delta corresponds
    /// to, at the current zoom level.
    pub(crate) fn visible_beats(&self) -> f32 {
        self.visible_beats
    }
}

/// Keeps a `visible_bars`-style zoom level at a *constant beats-per-
/// pixel scale* across a window/panel resize, instead of restretching
/// the same bar count across whatever the new pixel width happens to
/// be — which is what `TimelineView::new(visible_bars, ...)` alone
/// does, since it has no notion of "the width changed," only "how many
/// bars currently fit." A window resize was reading as the timeline
/// zooming in/out on every resize (reported live against the piano
/// roll's own pop-out window, which really is resized independently of
/// anything else, unlike the main window's Tracks-pane timeline — same
/// underlying field shape, `tracks_visible_bars`, not wired to this yet
/// since only the piano roll was reported).
///
/// Call once per frame, before deriving a `TimelineView` from
/// `visible_bars`, with the pixel width the timeline is about to be
/// drawn at. A genuine Ctrl+scroll zoom (`apply_span_zoom_gesture`) is
/// unaffected: it sets `visible_bars` to a new, deliberately-chosen
/// value on the very same frame this also updates `last_width_px` to,
/// so the next frame sees no width *change* to react to.
pub(crate) fn preserve_zoom_across_resize(
    visible_bars: &mut f32,
    last_width_px: &mut f32,
    current_width_px: f32,
) {
    if *last_width_px > 0.0 && (current_width_px - *last_width_px).abs() > f32::EPSILON {
        *visible_bars *= current_width_px / *last_width_px;
    }
    *last_width_px = current_width_px;
}

/// The pure "visible span + scroll offset -> x" mapping, in any unit.
pub(crate) fn span_to_x(rect: egui::Rect, value: f32, scroll: f32, visible: f32) -> f32 {
    rect.left() + (value - scroll) / visible.max(0.0001) * rect.width()
}

/// A pointer this close to the left edge holds that edge, so aiming at the first beat never
/// pushes it out of view.
const LEFT_HOLD: f32 = 24.0;

/// Where the wheel zooms `area`. Beat 1's line sits on the left edge: one pixel beside it
/// must zoom too.
pub(crate) fn zoom_area(area: egui::Rect) -> egui::Rect {
    area.with_min_x(area.left() - 8.0)
}

/// The pointer's move this frame while a middle-drag that started in `area` runs, so it goes
/// on past the edge. egui keeps one `press_origin` for all buttons (accepted).
pub(crate) fn middle_drag(ctx: &egui::Context, area: egui::Rect) -> Option<egui::Vec2> {
    let delta = ctx.input(|i| {
        let from = i.pointer.press_origin()?;
        (area.contains(from) && i.pointer.button_down(egui::PointerButton::Middle))
            .then(|| i.pointer.delta())
    });
    if delta.is_some() {
        ctx.set_cursor_icon(egui::CursorIcon::Grab);
    }
    delta
}

/// Ctrl+scroll zoom in any unit, around the point under the pointer so
/// it stays fixed on screen (the left edge instead within `LEFT_HOLD` of it).
pub(crate) fn apply_span_zoom_gesture(
    ctx: &egui::Context,
    area: egui::Rect,
    total: f32,
    min_visible: f32,
    visible: &mut f32,
    scroll: &mut f32,
) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    // MAC-CHECK: Cmd + wheel zooms the timeline around the pointer.
    if !zoom_area(area).contains(pos) || !ctx.input(|i| i.modifiers.command) {
        return;
    }
    let scroll_y = ctx.input(|i| crate::ui::widgets::raw_scroll_delta(i).y);
    if scroll_y == 0.0 {
        return;
    }
    // Taking the wheel events keeps the other raw readers from also acting on this notch.
    ctx.input_mut(|i| {
        i.events
            .retain(|e| !matches!(e, egui::Event::MouseWheel { .. }));
    });

    let from_left = pos.x - area.left();
    let pointed = if from_left < LEFT_HOLD {
        0.0
    } else {
        from_left
    };
    let frac = (pointed / area.width().max(1.0)).clamp(0.0, 1.0);
    let anchor = *scroll + frac * *visible;
    let zoom_factor = (scroll_y * 0.003).exp();
    let new_visible = (*visible / zoom_factor).clamp(min_visible, total.max(min_visible));
    *scroll = (anchor - frac * new_visible).clamp(0.0, (total - new_visible).max(0.0));
    *visible = new_visible;
}

/// How far one press of the zoom keys zooms: the visible span shrinks or grows by this.
const KEY_ZOOM_STEP: f32 = 1.25;

/// The factor the zoom-in / zoom-out keys ask for this frame (`visible / factor` is the new
/// span), `None` when neither was pressed.
pub(crate) fn key_zoom_factor(ctx: &egui::Context) -> Option<f32> {
    use crate::actions::{pressed, Action};
    if pressed(ctx, Action::ZoomIn) {
        Some(KEY_ZOOM_STEP)
    } else {
        pressed(ctx, Action::ZoomOut).then_some(1.0 / KEY_ZOOM_STEP)
    }
}

/// Zooms `(visible, scroll)` by `factor` around the view's centre, within `min_visible` and
/// `total`.
pub(crate) fn zoom_span_around_centre(
    total: f32,
    min_visible: f32,
    factor: f32,
    visible: &mut f32,
    scroll: &mut f32,
) {
    let centre = *scroll + *visible / 2.0;
    let new_visible = (*visible / factor).clamp(min_visible, total.max(min_visible));
    *scroll = (centre - new_visible / 2.0).clamp(0.0, (total - new_visible).max(0.0));
    *visible = new_visible;
}

/// Middle-mouse-drag panning, generalized the same way as
/// [`apply_span_zoom_gesture`] — see this module's own doc comment.
pub(crate) fn apply_span_pan_gesture(
    ctx: &egui::Context,
    area: egui::Rect,
    total: f32,
    visible: f32,
    scroll: &mut f32,
) {
    let Some(delta_x) = middle_drag(ctx, area).map(|d| d.x).filter(|x| *x != 0.0) else {
        return;
    };
    let delta = -delta_x / area.width().max(1.0) * visible;
    *scroll = (*scroll + delta).clamp(0.0, (total - visible).max(0.0));
}

/// Ctrl+scroll zoom on `(visible_bars, scroll_beats)` while hovering
/// `area`, consuming the delta so the enclosing `ScrollArea` doesn't
/// also scroll.
pub(crate) fn apply_timeline_zoom(
    ctx: &egui::Context,
    area: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    min_bars: f32,
    visible_bars: &mut f32,
    scroll_beats: &mut f32,
) {
    let total_beats = total_bars * beats_per_bar;
    let mut visible_beats = (*visible_bars * beats_per_bar).max(0.01);
    apply_span_zoom_gesture(
        ctx,
        area,
        total_beats,
        min_bars * beats_per_bar,
        &mut visible_beats,
        scroll_beats,
    );
    *visible_bars = visible_beats / beats_per_bar;
}

/// True while a mouse button other than the primary one is held -- i.e.
/// a pan (or other non-edit) gesture is in progress. For editors whose
/// press handling reads `press_origin()`, which has no per-button
/// variant (`StyleGuideAndTips.md` section 6, button-agnostic drags).
pub(crate) fn non_primary_button_held(ui: &egui::Ui) -> bool {
    ui.input(|i| i.pointer.any_down() && !i.pointer.button_down(egui::PointerButton::Primary))
}

/// Middle-drag panning while over `area`: a "grab and pull" hand tool.
pub(crate) fn apply_timeline_pan(
    ctx: &egui::Context,
    area: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    visible_bars: f32,
    scroll_beats: &mut f32,
) {
    let total_beats = total_bars * beats_per_bar;
    let visible_beats = (visible_bars * beats_per_bar).max(0.01);
    apply_span_pan_gesture(ctx, area, total_beats, visible_beats, scroll_beats);
}

/// A short static fade trailing the playhead while playing: a few thin
/// strokes, each more transparent.
pub(crate) fn draw_playhead_fade(
    painter: &egui::Painter,
    rect: egui::Rect,
    x: f32,
    color: egui::Color32,
) {
    const FADE_WIDTH: f32 = 14.0;
    const STEPS: i32 = 10;
    for i in 0..STEPS {
        let t = i as f32 / STEPS as f32;
        let fx = x - t * FADE_WIDTH;
        if fx < rect.left() {
            break;
        }
        let alpha = (1.0 - t) * 0.5;
        painter.line_segment(
            [egui::pos2(fx, rect.top()), egui::pos2(fx, rect.bottom())],
            egui::Stroke::new(1.0_f32, color.gamma_multiply(alpha)),
        );
    }
}

/// One section as the lanes' washes and the ruler's lines draw it: its span and muted colour.
/// Culled to the view once per frame (`sections_lane::visible_spans`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SectionSpan {
    pub start: f32,
    pub end: f32,
    pub color: egui::Color32,
}

/// The beats a line is drawn at, each with its colour: every span's start and end, a beat two
/// touching sections share once.
pub(crate) fn section_edges(spans: &[SectionSpan]) -> Vec<(f32, egui::Color32)> {
    let mut edges: Vec<(f32, egui::Color32)> = Vec::new();
    for span in spans {
        for beat in [span.start, span.end] {
            if !edges.iter().any(|&(b, _)| b == beat) {
                edges.push((beat, span.color));
            }
        }
    }
    edges
}

/// A 1 px line at each section edge over the full height of `rect`.
pub(crate) fn draw_section_lines(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: TimelineView,
    spans: &[SectionSpan],
) {
    for (beat, color) in section_edges(spans) {
        let x = view.beat_to_x(rect, beat);
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, color), // line, not a border: a section's edge
        );
    }
}

pub(crate) fn draw_playhead(
    painter: &egui::Painter,
    rect: egui::Rect,
    playhead_beats: f32,
    view: TimelineView,
    playing: bool,
) {
    let x = view.beat_to_x(rect, playhead_beats);
    let color = theme::palette().playhead;
    if playing {
        draw_playhead_fade(painter, rect, x, color);
    }
    painter.line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        egui::Stroke::new(2.0_f32, color), // line, not a border: the playhead
    );
}

/// A round handle for an edge at `x` on a strip `rect`, centred at height
/// `y`: kept inside the strip, so an edge scrolled off either side stays
/// reachable, with the side it went off (`-1.0` left, `1.0` right). The
/// piano roll's loop handles and the Tracks ruler's loop range share it.
pub(crate) fn pinned_handle(
    rect: egui::Rect,
    x: f32,
    y: f32,
    radius: f32,
) -> (egui::Pos2, Option<f32>) {
    let off = if x < rect.left() {
        Some(-1.0)
    } else if x > rect.right() {
        Some(1.0)
    } else {
        None
    };
    let clamped = x.clamp(rect.left() + radius, rect.right() - radius);
    (egui::pos2(clamped, y), off)
}

/// Paints a [`pinned_handle`]: a filled circle, plus an arrow pointing to
/// the side its edge went off.
pub(crate) fn paint_pinned_handle(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    fill: egui::Color32,
    off: Option<f32>,
) {
    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(20)),
    );
    if let Some(dir) = off {
        let tip = center + egui::vec2(dir * (radius + 3.0), 0.0);
        let base_x = center.x + dir * (radius - 1.0);
        painter.add(egui::Shape::convex_polygon(
            vec![
                tip,
                egui::pos2(base_x, center.y - 3.0),
                egui::pos2(base_x, center.y + 3.0),
            ],
            fill,
            egui::Stroke::NONE,
        ));
    }
}

/// What the ruler's gestures asked for this frame; the Tracks pane
/// applies it after its row loop (`StyleGuideAndTips.md` section 16).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RulerOutput {
    /// A click (or a create drag that ended under the minimum): the start
    /// position and the playhead go here (the pane snaps it).
    pub click_at: Option<f32>,
    /// This frame's part of a loop range gesture.
    pub range: Option<RangeGesture>,
    /// A right-click on the range.
    pub remove_range: bool,
    /// The scheme's rename gesture on the range, or the new-section button: the range's band in
    /// the ruler, where the Tracks pane opens the field that names the range into a section.
    pub name_range: Option<egui::Rect>,
    /// The loop range's band in the ruler, every frame it shows.
    pub band: Option<egui::Rect>,
}

/// One frame of a range gesture (create, either edge, move), applied in
/// order: `begin` (the undo checkpoint), the range, then `end`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RangeGesture {
    pub begin: bool,
    /// The range as the gesture has it; `None` while a create drag is
    /// under the minimum (the range stays as it was before the gesture).
    pub range: Option<LoopRange>,
    pub end: bool,
}

/// What a primary press on the ruler started, kept across the drag.
#[derive(Clone, Copy, Debug)]
enum RulerDrag {
    /// On an empty spot: a new range from the press.
    Create(RangeCreate),
    /// On an edge: the clips' own resize.
    Resize(InstanceDragState),
    /// On the body: the clips' own move, the grab point under the pointer.
    Move { grab_offset_beats: f32 },
}

/// The range a ruler drag gives with the pointer at `pointer_x`, pressed
/// at `press_x`: the lanes' clip snapping and minimum.
#[allow(clippy::too_many_arguments)]
fn ruler_drag_range(
    drag: RulerDrag,
    current: Option<LoopRange>,
    press_x: f32,
    pointer_x: f32,
    rect: egui::Rect,
    view: TimelineView,
    grid: SnapGrid,
    snap: bool,
    max_beat: Option<f32>,
) -> Option<LoopRange> {
    match drag {
        RulerDrag::Create(create) => {
            let cap = |beat: f32| max_beat.map_or(beat, |m| beat.min(m));
            RangeCreate {
                anchor: cap(create.anchor),
            }
            .apply(cap(view.x_to_beat(rect, pointer_x)), grid, snap)
        }
        RulerDrag::Resize(state) => {
            let mut range = [current?];
            let delta_beats = (pointer_x - press_x) / rect.width().max(1.0) * view.visible_beats();
            apply_resize(&mut range, &state, delta_beats, grid, snap);
            match max_beat {
                // The right edge stops at the cap.
                Some(m) => LoopRange::new(range[0].start(), range[0].end().min(m)),
                None => Some(range[0]),
            }
        }
        RulerDrag::Move { grab_offset_beats } => {
            let raw = view.x_to_beat(rect, pointer_x) - grab_offset_beats;
            let moved = current?.moved_to(raw, grid, snap);
            match max_beat {
                // The whole range stops at the cap, length kept.
                Some(m) if moved.end() > m => {
                    LoopRange::new((m - moved.length()).max(0.0), m).or(Some(moved))
                }
                _ => Some(moved),
            }
        }
    }
}

/// Everything the Tracks ruler reads besides its rect.
pub(crate) struct RulerCtx<'a> {
    pub meter: TimeSignature,
    /// The caller's current span, not a constant.
    pub total_bars: u32,
    pub view: TimelineView,
    pub playhead_beats: f32,
    pub playing: bool,
    pub visuals: &'a egui::Visuals,
    /// The song's loop range, drawn as a band and edited here.
    pub loop_range: Option<LoopRange>,
    pub grid: SnapGrid,
    /// Snap on and Alt not held.
    pub snap: bool,
    /// Beat spans dimmed on the ruler (the piano roll's content the
    /// placement doesn't play); empty on the Tracks pane.
    pub greyed: &'a [(f32, f32)],
    /// Thin ticks on the meter's beats between the bar lines.
    pub beat_ticks: bool,
    /// A range gesture may not reach past this beat (the piano roll's
    /// clip length); `None` on the Tracks pane.
    pub max_beat: Option<f32>,
    /// The song span an open piano roll's play range covers, drawn as a
    /// second band under the loop range's; no handles, no gestures.
    pub secondary_band: Option<(f32, f32)>,
    /// The sections in view, a line at each edge; empty on the piano roll's ruler.
    pub sections: &'a [SectionSpan],
}

/// The range's edge handles' radius: small, sitting on the ruler's floor
/// so the bar numbers above stay readable.
const RANGE_HANDLE_RADIUS: f32 = 4.0;

/// The ruler: bar numbers, the song's loop range and the playhead. A
/// click sets the start position (and moves the playhead there); a drag
/// on an empty spot creates a range, on the range's edge resizes it and
/// on its body moves it, through the lanes' own clip code
/// (`classify_press`, `apply_resize`, `LoopRange::moved_to`); a
/// right-click on it removes it. A middle-drag is the pane's pan.
pub(crate) fn draw_ruler(ui: &mut egui::Ui, rect: egui::Rect, ctx: RulerCtx<'_>) -> RulerOutput {
    let RulerCtx {
        meter,
        total_bars,
        view,
        playhead_beats,
        playing,
        visuals,
        loop_range,
        grid,
        snap,
        greyed,
        beat_ticks,
        max_beat,
        secondary_band,
        sections,
    } = ctx;
    let response = ui.interact(rect, ui.id().with("ruler"), egui::Sense::click_and_drag());
    let drag_id = response.id.with("range_drag");
    let ranges: Vec<LoopRange> = loop_range.into_iter().collect();
    let band = loop_range.map(|r| {
        egui::Rect::from_x_y_ranges(
            view.beat_to_x(rect, r.start())..=view.beat_to_x(rect, r.end()),
            rect.y_range(),
        )
    });
    let mut out = RulerOutput {
        band,
        ..Default::default()
    };

    // Primary only: a middle-drag starting on the ruler is a pan.
    if response.drag_started_by(egui::PointerButton::Primary) {
        if let Some(press) = ui.input(|i| i.pointer.press_origin()) {
            let drag =
                match classify_press(&ranges, |r| r.length(), |_| None, view, rect, Some(press)) {
                    Some(PressAction::Body {
                        grab_offset_beats, ..
                    }) => RulerDrag::Move { grab_offset_beats },
                    Some(PressAction::Resize(state)) => RulerDrag::Resize(state),
                    None => RulerDrag::Create(RangeCreate {
                        anchor: view.x_to_beat(rect, press.x),
                    }),
                };
            ui.memory_mut(|m| m.data.insert_temp(drag_id, Some((drag, press.x))));
            out.range = Some(RangeGesture {
                begin: true,
                range: loop_range,
                end: false,
            });
        }
    }
    let held = response.dragged_by(egui::PointerButton::Primary);
    let released = response.drag_stopped_by(egui::PointerButton::Primary);
    if held || released {
        let state = ui
            .memory(|m| m.data.get_temp::<Option<(RulerDrag, f32)>>(drag_id))
            .flatten();
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if let (Some((drag, press_x)), Some(pointer)) = (state, pointer) {
            let range = ruler_drag_range(
                drag, loop_range, press_x, pointer.x, rect, view, grid, snap, max_beat,
            );
            let gesture = out.range.get_or_insert(RangeGesture {
                begin: false,
                range: None,
                end: false,
            });
            gesture.range = range;
            if released {
                gesture.end = true;
                if let (RulerDrag::Create(create), None) = (drag, range) {
                    out.click_at = Some(create.anchor);
                }
            }
            if matches!(drag, RulerDrag::Resize(_)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        if released {
            ui.memory_mut(|m| m.data.remove::<Option<(RulerDrag, f32)>>(drag_id));
        }
    } else if response.clicked() {
        let beat = response
            .interact_pointer_pos()
            .map(|pos| view.x_to_beat(rect, pos.x));
        // Naming the range is the Tracks pane's (a piano roll's ruler has no sections).
        let on_range = max_beat.is_none()
            && beat.is_some_and(|b| hit_test_body(&ranges, b, |r| r.length()).is_some());
        let click = on_range.then(|| {
            crate::ui::list_click::list_click(ui, response.id.with("range_click"), &response)
        });
        if click.is_some_and(|c| crate::ui::list_click::rename_click(ui, c, &response)) {
            out.name_range = band;
        } else {
            out.click_at = beat;
        }
    } else if response.secondary_clicked() {
        // On the range itself, as a clip's right-click is on its body.
        out.remove_range = response
            .interact_pointer_pos()
            .and_then(|pos| hit_test_body(&ranges, view.x_to_beat(rect, pos.x), |r| r.length()))
            .is_some();
    } else if let Some(pos) = response.hover_pos() {
        if matches!(
            hit_test_edges(&ranges, |r| r.length(), view, rect, pos),
            Some(InstanceHit::LeftEdge(_) | InstanceHit::RightEdge(_))
        ) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    let bar_beats = meter.quarters_per_bar();
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    let colors = theme::loop_range_colors();
    let range_x = loop_range.map(|r| {
        (
            view.beat_to_x(rect, r.start()),
            view.beat_to_x(rect, r.end()),
        )
    });
    if let Some((from, to)) = secondary_band {
        let band = egui::Rect::from_x_y_ranges(
            view.beat_to_x(rect, from)..=view.beat_to_x(rect, to),
            rect.y_range(),
        );
        painter.rect_filled(band, 0.0, theme::clip_range_band());
    }
    if let Some((x0, x1)) = range_x {
        let band = egui::Rect::from_x_y_ranges(x0..=x1, rect.y_range());
        painter.rect_filled(band, 0.0, colors.band);
    }
    for &(from, to) in greyed {
        let band = egui::Rect::from_x_y_ranges(
            view.beat_to_x(rect, from)..=view.beat_to_x(rect, to),
            rect.y_range(),
        );
        painter.rect_filled(band, 0.0, egui::Color32::from_black_alpha(70));
    }
    for bar in view.visible_bar_range(meter, total_bars) {
        let beat = (bar as f64 * bar_beats) as f32;
        let x = view.beat_to_x(rect, beat);
        if beat_ticks && bar < total_bars {
            let unit = meter.beat_unit();
            for k in 1..meter.units_per_bar() {
                let tick_x =
                    view.beat_to_x(rect, (bar as f64 * bar_beats + k as f64 * unit) as f32);
                painter.line_segment(
                    [
                        egui::pos2(tick_x, rect.bottom() - 4.0),
                        egui::pos2(tick_x, rect.bottom()),
                    ],
                    egui::Stroke::new(1.0_f32, visuals.text_color().gamma_multiply(0.5)),
                );
            }
        }
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, visuals.text_color()),
        );
        if bar < total_bars {
            painter.text(
                egui::pos2(x + 3.0, rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{}", bar + 1),
                egui::FontId::proportional(10.0),
                visuals.text_color(),
            );
        }
    }
    draw_section_lines(&painter, rect, view, sections);
    if let Some((x0, x1)) = range_x {
        let y = rect.bottom() - RANGE_HANDLE_RADIUS - 1.0;
        for x in [x0, x1] {
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                egui::Stroke::new(1.5_f32, colors.edge), // line, not a border: a loop marker
            );
            let (center, off) = pinned_handle(rect, x, y, RANGE_HANDLE_RADIUS);
            // Unclipped, so the arrow of a pinned handle shows whole.
            paint_pinned_handle(ui.painter(), center, RANGE_HANDLE_RADIUS, colors.edge, off);
        }
    }
    if max_beat.is_none() && new_section_button(ui, rect, view, loop_range) {
        out.name_range = band;
    }
    draw_playhead(&painter, rect, playhead_beats, view, playing);
    out
}

/// The "+" at the loop range's right end, shown when the range is wide enough for it: a click
/// asks to name the range into a section. Whether it was clicked.
fn new_section_button(
    ui: &egui::Ui,
    rect: egui::Rect,
    view: TimelineView,
    loop_range: Option<LoopRange>,
) -> bool {
    let Some(range) = loop_range else {
        return false;
    };
    let side = rect.height() - 4.0;
    let left = view.beat_to_x(rect, range.start()).max(rect.left());
    let right = view.beat_to_x(rect, range.end()).min(rect.right());
    if right - left < 2.0 * side + 2.0 * RANGE_HANDLE_RADIUS {
        return false;
    }
    let button = egui::Rect::from_min_size(
        egui::pos2(
            right - side - 2.0 * RANGE_HANDLE_RADIUS,
            rect.center().y - side / 2.0,
        ),
        egui::vec2(side, side),
    );
    let response = ui
        .interact(button, ui.id().with("new_section"), egui::Sense::click())
        .on_hover_text(crate::texts::text("sections.new"));
    crate::ui::widgets::plus_square(
        &ui.painter().with_clip_rect(rect),
        ui.visuals(),
        button,
        response.hovered(),
    );
    response.clicked()
}

/// A thin hand-drawn horizontal scrollbar over `scroll`/`visible` in
/// `[0, total)`, any unit; a second handle onto the same state the
/// gestures pan. `id_salt` keeps several instances distinct.
pub(crate) fn draw_span_scrollbar(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    rect: egui::Rect,
    total: f32,
    visible: f32,
    scroll: &mut f32,
) {
    let total = total.max(0.01);
    let visible = visible.clamp(0.01, total);
    let id = ui.id().with(id_salt);
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());

    // A minimum thumb width so it never shrinks into an unclickable
    // sliver at a deep zoom-out — same idea as every native scrollbar.
    const MIN_THUMB_FRAC: f32 = 0.03;
    let thumb_frac = (visible / total).max(MIN_THUMB_FRAC);
    let max_scroll = (total - visible).max(0.0);
    let start_frac = if max_scroll > 0.0 {
        (*scroll / max_scroll * (1.0 - thumb_frac)).clamp(0.0, 1.0 - thumb_frac)
    } else {
        0.0
    };
    let thumb_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + start_frac * rect.width(), rect.top()),
        egui::pos2(
            rect.left() + (start_frac + thumb_frac) * rect.width(),
            rect.bottom(),
        ),
    );

    // Primary only: a middle-drag here is also the pan gesture, which
    // moves the opposite way and would fight this one.
    if response.dragged_by(egui::PointerButton::Primary) {
        let delta_frac = response.drag_delta().x / rect.width().max(1.0);
        *scroll = (*scroll + delta_frac * total).clamp(0.0, max_scroll);
    } else if response.clicked() {
        // A track click jumps so the thumb centers under the pointer.
        if let Some(pos) = response.interact_pointer_pos() {
            let clicked_frac = ((pos.x - rect.left()) / rect.width().max(1.0) - thumb_frac / 2.0)
                .clamp(0.0, 1.0 - thumb_frac);
            *scroll = if max_scroll > 0.0 {
                clicked_frac / (1.0 - thumb_frac).max(0.0001) * max_scroll
            } else {
                0.0
            };
        }
    }

    let visuals = ui.visuals();
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let thumb_color = if response.dragged_by(egui::PointerButton::Primary) {
        visuals.widgets.active.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.widgets.inactive.bg_fill
    };
    painter.rect_filled(thumb_rect, 2.0, thumb_color);
}

/// Bars/beats wrapper over [`draw_span_scrollbar`].
pub(crate) fn draw_horizontal_scrollbar(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    visible_bars: f32,
    scroll_beats: &mut f32,
) {
    let total_beats = total_bars * beats_per_bar;
    let visible_beats = visible_bars * beats_per_bar;
    let id_salt = ("h_scrollbar", rect.min.x as i32, rect.min.y as i32);
    draw_span_scrollbar(ui, id_salt, rect, total_beats, visible_beats, scroll_beats);
}

/// The snap-grid dropdown ("1/N"), shared by the top bar and the piano
/// roll; `width` lets the top bar keep its fixed width.
/// The "Grid" combo plus the Snap toggle every clip editor's toolbar
/// shows (the piano roll, the automation editor); `snap_enabled` is the
/// main timeline's own toggle, shared by reference.
pub(crate) fn grid_snap_controls(
    ui: &mut egui::Ui,
    id_salt: &str,
    grid_division: &mut u32,
    snap_enabled: &mut bool,
) {
    ui.label("Grid");
    grid_division_combo(ui, id_salt, None, grid_division);
    // This editor's own window: its keyboard shortcut lands here, not in
    // the main window, while it has focus.
    apply_snap_shortcut(ui.ctx(), snap_enabled);
    let snap = super::widgets::pill_toggle(ui, "Snap", *snap_enabled);
    if snap.clicked() {
        *snap_enabled = !*snap_enabled;
        crate::edit_history::note_view_change();
    }
    snap.on_hover_text(crate::texts::fill(
        "piano_roll.snap",
        &[
            ("shortcut", &snap_shortcut_label()),
            ("key", &crate::controls::current().precision().label()),
        ],
    ));
}

/// How the snap toggle's shortcut reads in hover text.
pub(crate) fn snap_shortcut_label() -> String {
    crate::platform::os::Os::CURRENT.key_names("Alt + S")
}

/// Whether `events` hold a press of the snap-toggle shortcut, Alt+S
/// (Option+S on a Mac; Ctrl+Shift+S is Save As, as everywhere). The
/// physical key counts too, since Option+S types another character on a
/// Mac.
pub(crate) fn snap_shortcut_pressed(events: &[egui::Event]) -> bool {
    events.iter().any(|event| match event {
        egui::Event::Key {
            key,
            physical_key,
            pressed: true,
            repeat: false,
            modifiers,
        } => {
            let is_s = *key == egui::Key::S || *physical_key == Some(egui::Key::S);
            let combo = modifiers.alt && !modifiers.command && !modifiers.shift;
            is_s && combo
        }
        _ => false,
    })
}

/// Whether this frame holds a Copy, Cut or Paste request, in that order. Ctrl+C/X/V never
/// arrive as key presses: egui-winit turns them into these events and swallows the key. The
/// paste payload is the OS text clipboard, ignored: the clip and note clipboards are our own.
pub(crate) fn clipboard_events(i: &egui::InputState) -> (bool, bool, bool) {
    let has = |wanted: fn(&egui::Event) -> bool| i.events.iter().any(wanted);
    (
        has(|e| matches!(e, egui::Event::Copy)),
        has(|e| matches!(e, egui::Event::Cut)),
        has(|e| matches!(e, egui::Event::Paste(_))),
    )
}

/// Toggles `snap_enabled` when the focused window of `ctx` got the snap
/// shortcut, unless a text field has the keyboard.
pub(crate) fn apply_snap_shortcut(ctx: &egui::Context, snap_enabled: &mut bool) {
    if !ctx.egui_wants_keyboard_input() && ctx.input(|i| snap_shortcut_pressed(&i.events)) {
        *snap_enabled = !*snap_enabled;
        crate::edit_history::note_view_change();
    }
}

/// The vertical beat grid a timeline shows (the track lanes and every clip
/// editor's canvas): the snap grid's subdivisions faintest, beat-unit lines
/// above them, bar lines at true bar lengths strongest
/// (`time_signature::grid_lines`). `bars` is the whole bars spanned;
/// `painter` should already be clipped to `rect`.
pub(crate) fn draw_beat_grid(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &TimelineView,
    bars: u32,
    meter: TimeSignature,
    grid_division: u32,
    visuals: &egui::Visuals,
) {
    for (beat, kind) in grid_lines(meter, grid_division, view.visible_bar_range(meter, bars)) {
        paint_grid_line(
            painter,
            view.beat_to_x(rect, beat),
            rect.y_range(),
            kind,
            visuals,
        );
    }
}

/// One line of the beat grid, the way every timeline draws it: bar lines
/// strongest, beat-unit lines above the snap grid's faint subdivisions.
/// Shared with the Wummsgeber's cycle view, which draws the same grid
/// over one cycle.
pub(crate) fn paint_grid_line(
    painter: &egui::Painter,
    x: f32,
    y_range: egui::Rangef,
    kind: GridLine,
    visuals: &egui::Visuals,
) {
    let beat_color = visuals.widgets.noninteractive.bg_stroke.color;
    let (width, color) = match kind {
        GridLine::Bar => (1.0_f32, visuals.weak_text_color()),
        GridLine::Beat => (0.5_f32, beat_color),
        GridLine::Sub => (0.5_f32, beat_color.gamma_multiply(0.5)),
    };
    painter.line_segment(
        [egui::pos2(x, y_range.min), egui::pos2(x, y_range.max)],
        egui::Stroke::new(width, color),
    );
}

pub(crate) fn grid_division_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: Option<f32>,
    division: &mut u32,
) {
    let mut opts = crate::ui::widgets::DropdownOpts::new(crate::grid_option_label(*division));
    opts.width = width;
    crate::ui::widgets::dropdown(ui, id_salt, opts, |ui| {
        for option in crate::GRID_OPTIONS {
            ui.selectable_value(division, option, crate::grid_option_label(option));
        }
    });
}

#[cfg(test)]
mod preserve_zoom_across_resize_tests {
    use super::*;

    /// Regression test for a real, reported bug: resizing the piano
    /// roll's own window stretched the timeline (fewer/more beats fit
    /// per pixel) instead of just revealing more or less of it at the
    /// same zoom. Widening the panel must scale `visible_bars` up by
    /// the same ratio the width grew by, holding beats-per-pixel (and
    /// so beats-per-bar-on-screen) constant.
    #[test]
    fn widening_scales_visible_bars_up_by_the_same_ratio_the_width_grew() {
        let mut visible_bars = 4.0_f32;
        let mut last_width = 700.0_f32;
        preserve_zoom_across_resize(&mut visible_bars, &mut last_width, 1400.0);
        assert!(
            (visible_bars - 8.0).abs() < 1e-4,
            "doubling the width must double the bars shown, got {visible_bars}"
        );
        assert_eq!(last_width, 1400.0);
    }

    #[test]
    fn narrowing_scales_visible_bars_down_by_the_same_ratio() {
        let mut visible_bars = 8.0_f32;
        let mut last_width = 1000.0_f32;
        preserve_zoom_across_resize(&mut visible_bars, &mut last_width, 500.0);
        assert!(
            (visible_bars - 4.0).abs() < 1e-4,
            "halving the width must halve the bars shown, got {visible_bars}"
        );
    }

    /// A frame where the width didn't actually change (the overwhelming
    /// majority of frames) must leave `visible_bars` completely
    /// untouched -- including a Ctrl+scroll zoom gesture that set it to
    /// a new value the very same frame, which must not be second-
    /// guessed here.
    #[test]
    fn an_unchanged_width_never_touches_visible_bars() {
        let mut visible_bars = 6.5_f32;
        let mut last_width = 900.0_f32;
        preserve_zoom_across_resize(&mut visible_bars, &mut last_width, 900.0);
        assert_eq!(visible_bars, 6.5);
    }

    /// The very first frame (`last_width_px` still its `0.0` sentinel,
    /// meaning "never measured yet") must not scale anything -- there's
    /// no real previous width to compute a ratio against.
    #[test]
    fn the_first_ever_frame_only_records_the_width_without_scaling() {
        let mut visible_bars = 4.0_f32;
        let mut last_width = 0.0_f32;
        preserve_zoom_across_resize(&mut visible_bars, &mut last_width, 733.0);
        assert_eq!(visible_bars, 4.0);
        assert_eq!(last_width, 733.0);
    }
}

#[cfg(test)]
mod snap_shortcut_tests {
    use super::*;

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn alt_s_toggles_snap() {
        assert!(snap_shortcut_pressed(&[key(
            egui::Key::S,
            egui::Modifiers::ALT
        )]));
    }

    #[test]
    fn other_combinations_do_not() {
        assert!(!snap_shortcut_pressed(&[key(
            egui::Key::S,
            egui::Modifiers::NONE
        )]));
        assert!(!snap_shortcut_pressed(&[key(
            egui::Key::S,
            egui::Modifiers::COMMAND
        )]));
        assert!(!snap_shortcut_pressed(&[key(
            egui::Key::S,
            egui::Modifiers::SHIFT
        )]));
        let all = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT | egui::Modifiers::ALT;
        assert!(!snap_shortcut_pressed(&[key(egui::Key::S, all)]));
        // Ctrl+Shift+S is Save As.
        let ctrl_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        assert!(!snap_shortcut_pressed(&[key(egui::Key::S, ctrl_shift)]));
        assert!(!snap_shortcut_pressed(&[key(egui::Key::D, ctrl_shift)]));
        let mut release = key(egui::Key::S, egui::Modifiers::ALT);
        if let egui::Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        assert!(!snap_shortcut_pressed(&[release]));
    }

    /// Option+S on a Mac types "ß": the logical key isn't S, the physical
    /// one still is.
    #[test]
    fn the_physical_s_key_counts_when_the_logical_one_differs() {
        let event = egui::Event::Key {
            key: egui::Key::Questionmark,
            physical_key: Some(egui::Key::S),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::ALT,
        };
        assert!(snap_shortcut_pressed(&[event]));
    }
}

#[cfg(test)]
mod ruler_band_tests {
    use super::*;

    /// Whether a rect filled with `color` was painted by one frame of the
    /// ruler with the given second band.
    fn band_painted(
        secondary_band: Option<(f32, f32)>,
        color: egui::Color32,
    ) -> Option<egui::Rect> {
        let ctx = egui::Context::default();
        let visuals = egui::Visuals::dark();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 200.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 24.0));
                let meter = TimeSignature::COMMON;
                draw_ruler(
                    ui,
                    rect,
                    RulerCtx {
                        meter,
                        total_bars: 8,
                        view: TimelineView::new(8.0, 0.0, meter.bar_beats()),
                        playhead_beats: 0.0,
                        playing: false,
                        visuals: &visuals,
                        loop_range: None,
                        grid: SnapGrid {
                            division: 4,
                            meter,
                            offset: 0.0,
                            scale: 1.0,
                        },
                        snap: true,
                        greyed: &[],
                        beat_ticks: false,
                        max_beat: None,
                        secondary_band,
                        sections: &[],
                    },
                );
            });
        });
        fn find(shape: &egui::Shape, color: egui::Color32) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, color)),
                egui::Shape::Rect(r) if r.fill == color => Some(r.rect),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| find(&c.shape, color))
    }

    #[test]
    fn the_second_band_is_painted_over_its_beats_only_when_given() {
        let color = theme::clip_range_band();
        let band = band_painted(Some((8.0, 16.0)), color).expect("the band is painted");
        // Eight bars across 800 px: 25 px a beat.
        let (x0, x1) = (band.left(), band.right());
        assert!((x1 - x0 - 8.0 * 25.0).abs() < 1.0, "{x0}..{x1}");
        assert!(band_painted(None, color).is_none());
    }
}

#[cfg(test)]
mod visible_bars_tests {
    use super::*;

    const METER: TimeSignature = TimeSignature::COMMON;

    /// Counts of line segments and text runs one frame paints with `draw`.
    fn painted(mut draw: impl FnMut(&mut egui::Ui)) -> (usize, usize) {
        fn count(shape: &egui::Shape, lines: &mut usize, texts: &mut usize) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| count(s, lines, texts)),
                egui::Shape::LineSegment { .. } => *lines += 1,
                egui::Shape::Text(_) => *texts += 1,
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 400.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, &mut draw);
        });
        let (mut lines, mut texts) = (0, 0);
        out.shapes
            .iter()
            .for_each(|c| count(&c.shape, &mut lines, &mut texts));
        (lines, texts)
    }

    #[test]
    fn the_visible_bar_range_keeps_a_bar_half_in_view() {
        let view = TimelineView::new(8.0, 6.0, 4.0);
        assert_eq!(view.visible_bar_range(METER, 2000), 1..=9);
        assert_eq!(view.visible_bar_range(METER, 5), 1..=5);
        assert!(view.visible_bar_range(METER, 0).is_empty());
    }

    #[test]
    fn a_lane_paints_grid_lines_only_for_the_visible_bars() {
        let visuals = egui::Visuals::dark();
        let view = TimelineView::new(8.0, 0.0, 4.0);
        let (lines, _) = painted(|ui| {
            let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 20.0));
            for _ in 0..30 {
                draw_beat_grid(ui.painter(), rect, &view, 2000, METER, 1, &visuals);
            }
        });
        // 8 bars of 4 beats plus the closing line, per lane.
        assert_eq!(lines, 30 * 33);
    }

    #[test]
    fn the_ruler_labels_only_visible_bars() {
        let visuals = egui::Visuals::dark();
        let (_, texts) = painted(|ui| {
            let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 24.0));
            draw_ruler(
                ui,
                rect,
                RulerCtx {
                    meter: METER,
                    total_bars: 2000,
                    view: TimelineView::new(8.0, 0.0, METER.bar_beats()),
                    playhead_beats: 0.0,
                    playing: false,
                    visuals: &visuals,
                    loop_range: None,
                    grid: SnapGrid {
                        division: 4,
                        meter: METER,
                        offset: 0.0,
                        scale: 1.0,
                    },
                    snap: true,
                    greyed: &[],
                    beat_ticks: false,
                    max_beat: None,
                    secondary_band: None,
                    sections: &[],
                },
            );
        });
        // Bars 0..=8: the ninth label sits on the right edge, where the ruler clips it.
        assert_eq!(texts, 9);
    }
}
