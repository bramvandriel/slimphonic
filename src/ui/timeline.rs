//! The timeline cluster shared by the track lanes and the piano roll:
//! `TimelineView` (beat to x mapping), Ctrl+scroll zoom, middle-drag
//! pan, the ruler and the playhead. The underlying span math
//! (`span_to_x`, `apply_span_*_gesture`, `draw_span_scrollbar`) is
//! unit-agnostic; the Sampler's waveform uses it with seconds.

use eframe::egui;

use crate::theme;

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
        x_to_span(rect, x, self.scroll_beats, self.visible_beats).max(0.0)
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
pub(crate) fn x_to_span(rect: egui::Rect, x: f32, scroll: f32, visible: f32) -> f32 {
    scroll + (x - rect.left()) / rect.width().max(1.0) * visible
}

/// Ctrl+scroll zoom in any unit, around the point under the pointer so
/// it stays fixed on screen.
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
    if !area.contains(pos) || !ctx.input(|i| i.modifiers.ctrl) {
        return;
    }
    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
    if scroll_y == 0.0 {
        return;
    }
    ctx.input_mut(|i| i.raw_scroll_delta.y = 0.0);

    let frac = ((pos.x - area.left()) / area.width().max(1.0)).clamp(0.0, 1.0);
    let anchor = *scroll + frac * *visible;
    let zoom_factor = (scroll_y * 0.003).exp();
    let new_visible = (*visible / zoom_factor).clamp(min_visible, total.max(min_visible));
    *scroll = (anchor - frac * new_visible).clamp(0.0, (total - new_visible).max(0.0));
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
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    if !area.contains(pos) || !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle)) {
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grab);
    let delta_x = ctx.input(|i| i.pointer.delta().x);
    if delta_x == 0.0 {
        return;
    }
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
        egui::Stroke::new(2.0_f32, color),
    );
}

/// The ruler: bar numbers plus the playhead; click or drag to seek.
/// `total_bars` is the caller's current span, not a constant.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_ruler(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    time_sig_num: u32,
    total_bars: u32,
    view: TimelineView,
    playhead_beats: f32,
    playing: bool,
    visuals: &egui::Visuals,
) -> Option<f32> {
    let response = ui.interact(rect, ui.id().with("ruler"), egui::Sense::click_and_drag());
    let mut seek_to = None;
    // Primary only: a middle-drag starting on the ruler is a pan.
    if response.clicked() || response.dragged_by(egui::PointerButton::Primary) {
        if let Some(pos) = response.interact_pointer_pos() {
            seek_to = Some(view.x_to_beat(rect, pos.x));
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    for bar in 0..=total_bars {
        let beat = (bar * beats_per_bar) as f32;
        let x = view.beat_to_x(rect, beat);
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
    draw_playhead(&painter, rect, playhead_beats, view, playing);
    seek_to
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
    ui.toggle_value(snap_enabled, "Snap").on_hover_text(format!(
        "Snap edits to the grid (same toggle as the main timeline's own Snap button, {SNAP_SHORTCUT_LABEL}) — Alt bypasses it for the duration of a single drag either way"
    ));
}

/// How the snap toggle's shortcut reads in hover text and help lists.
pub(crate) const SNAP_SHORTCUT_LABEL: &str = "Ctrl + Shift + S / Alt + S";

/// Whether `events` hold a press of the snap-toggle shortcut: Ctrl+Shift+S
/// or Alt+S (Cmd+Shift+S or Option+S on a Mac, which `Modifiers::command`
/// and `alt` already cover). The physical key counts too, since Option+S
/// types another character on a Mac.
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
            let combo = (modifiers.command && modifiers.shift && !modifiers.alt)
                || (modifiers.alt && !modifiers.command && !modifiers.shift);
            is_s && combo
        }
        _ => false,
    })
}

/// Toggles `snap_enabled` when the focused window of `ctx` got the snap
/// shortcut, unless a text field has the keyboard.
pub(crate) fn apply_snap_shortcut(ctx: &egui::Context, snap_enabled: &mut bool) {
    if !ctx.wants_keyboard_input() && ctx.input(|i| snap_shortcut_pressed(&i.events)) {
        *snap_enabled = !*snap_enabled;
    }
}

/// The vertical beat grid a clip editor's canvas shows: the snap grid's
/// subdivisions faintest, beat lines above them, bar lines strongest.
/// `total_lines` is the beats spanned; `painter` should already be
/// clipped to `rect`.
pub(crate) fn draw_beat_grid(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &TimelineView,
    total_lines: u32,
    beats_per_bar: u32,
    grid_division: u32,
    visuals: &egui::Visuals,
) {
    if grid_division > 1 {
        let sub_color = visuals
            .widgets
            .noninteractive
            .bg_stroke
            .color
            .gamma_multiply(0.5);
        for beat in 0..total_lines {
            for sub in 1..grid_division {
                let beat_frac = beat as f32 + sub as f32 / grid_division as f32;
                let x = view.beat_to_x(rect, beat_frac);
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    egui::Stroke::new(0.5_f32, sub_color),
                );
            }
        }
    }
    for beat in 0..=total_lines {
        let x = view.beat_to_x(rect, beat as f32);
        let is_bar = beat % beats_per_bar.max(1) == 0;
        let color = if is_bar {
            visuals.weak_text_color()
        } else {
            visuals.widgets.noninteractive.bg_stroke.color
        };
        let width = if is_bar { 1.0_f32 } else { 0.5_f32 };
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(width, color),
        );
    }
}

pub(crate) fn grid_division_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: Option<f32>,
    division: &mut u32,
) {
    let mut combo =
        egui::ComboBox::from_id_salt(id_salt).selected_text(crate::grid_option_label(*division));
    if let Some(width) = width {
        combo = combo.width(width);
    }
    combo.show_ui(ui, |ui| {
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
    fn ctrl_shift_s_and_alt_s_toggle_snap() {
        let ctrl_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        assert!(snap_shortcut_pressed(&[key(egui::Key::S, ctrl_shift)]));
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
        let ctrl_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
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
