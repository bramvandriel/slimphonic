//! The timeline mini-tool cluster shared by the track lanes and the piano
//! roll: `TimelineView` (beat↔x-pixel mapping), Ctrl+scroll zoom and
//! middle-drag pan gestures, the ruler (bar numbers, click/drag-to-seek),
//! and the playhead line itself (with its short trailing fade while
//! playing). Isolated here rather than living in `ui/tracks.rs` — despite
//! that being where it originated — since `piano_roll.rs` shares every
//! piece of it too, and a file named after tracks isn't an honest home for
//! something the piano roll depends on just as much.

use eframe::egui;

use crate::{audio, theme};

/// A horizontally zoomable/scrollable window onto a beat timeline: maps
/// beats to x pixels within a rect given how many beats are currently
/// visible and how far scrolled in. Shared by the track lanes/ruler and
/// the piano roll so zoom and pan behave identically in both.
#[derive(Clone, Copy)]
pub(crate) struct TimelineView {
    visible_beats: f32,
    scroll_beats: f32,
}

impl TimelineView {
    pub(crate) fn new(visible_bars: f32, scroll_beats: f32, beats_per_bar: f32) -> Self {
        Self { visible_beats: (visible_bars * beats_per_bar).max(0.01), scroll_beats }
    }
    pub(crate) fn beat_to_x(&self, rect: egui::Rect, beat: f32) -> f32 {
        rect.left() + (beat - self.scroll_beats) / self.visible_beats * rect.width()
    }
    pub(crate) fn x_to_beat(&self, rect: egui::Rect, x: f32) -> f32 {
        (self.scroll_beats + (x - rect.left()) / rect.width().max(1.0) * self.visible_beats).max(0.0)
    }
    /// How many beats one pixel-width's worth of drag delta corresponds
    /// to, at the current zoom level.
    pub(crate) fn visible_beats(&self) -> f32 {
        self.visible_beats
    }
}

/// Applies a Ctrl+scroll zoom gesture to `(visible_bars, scroll_beats)` if
/// the pointer is hovering `area` — consuming the scroll delta so whatever
/// `ScrollArea` contains `area` doesn't also treat it as a vertical
/// scroll. Zooms around the beat currently under the pointer, so that beat
/// stays fixed on screen rather than the view recentering underneath you.
pub(crate) fn apply_timeline_zoom(
    ctx: &egui::Context,
    area: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    min_bars: f32,
    visible_bars: &mut f32,
    scroll_beats: &mut f32,
) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.modifiers.ctrl) {
        return;
    }
    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
    if scroll_y == 0.0 {
        return;
    }
    ctx.input_mut(|i| i.raw_scroll_delta.y = 0.0);

    let total_beats = total_bars * beats_per_bar;
    let old_visible_beats = (*visible_bars * beats_per_bar).max(0.01);
    let frac = ((pos.x - area.left()) / area.width().max(1.0)).clamp(0.0, 1.0);
    let anchor_beat = *scroll_beats + frac * old_visible_beats;

    let zoom_factor = (scroll_y * 0.003).exp();
    let new_visible_bars = (*visible_bars / zoom_factor).clamp(min_bars, total_bars);
    let new_visible_beats = new_visible_bars * beats_per_bar;
    *scroll_beats = (anchor_beat - frac * new_visible_beats).clamp(0.0, (total_beats - new_visible_beats).max(0.0));
    *visible_bars = new_visible_bars;
}

/// Middle-mouse-drag panning: while the pointer is over `area` and the
/// middle button is held, dragging scrolls the timeline horizontally —
/// the mouse becomes a "grab the timeline and pull" hand tool.
pub(crate) fn apply_timeline_pan(ctx: &egui::Context, area: egui::Rect, total_bars: f32, beats_per_bar: f32, visible_bars: f32, scroll_beats: &mut f32) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle)) {
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grab);
    let delta_x = ctx.input(|i| i.pointer.delta().x);
    if delta_x == 0.0 {
        return;
    }
    let total_beats = total_bars * beats_per_bar;
    let visible_beats = (visible_bars * beats_per_bar).max(0.01);
    let delta_beats = -delta_x / area.width().max(1.0) * visible_beats;
    *scroll_beats = (*scroll_beats + delta_beats).clamp(0.0, (total_beats - visible_beats).max(0.0));
}

/// A short, static fade trailing the playhead on its left (the direction
/// it's coming from) while playing — a plain, minimal stand-in for the
/// motion cue an animated effect would otherwise give, without actually
/// animating anything: a handful of thin strokes in the playhead's own
/// color, each a little more transparent than the last.
pub(crate) fn draw_playhead_fade(painter: &egui::Painter, rect: egui::Rect, x: f32, color: egui::Color32) {
    const FADE_WIDTH: f32 = 14.0;
    const STEPS: i32 = 10;
    for i in 0..STEPS {
        let t = i as f32 / STEPS as f32;
        let fx = x - t * FADE_WIDTH;
        if fx < rect.left() {
            break;
        }
        let alpha = (1.0 - t) * 0.5;
        painter.line_segment([egui::pos2(fx, rect.top()), egui::pos2(fx, rect.bottom())], egui::Stroke::new(1.0_f32, color.gamma_multiply(alpha)));
    }
}

pub(crate) fn draw_playhead(painter: &egui::Painter, rect: egui::Rect, playhead_beats: f32, view: TimelineView, playing: bool) {
    let x = view.beat_to_x(rect, playhead_beats);
    let color = theme::palette().playhead;
    if playing {
        draw_playhead_fade(painter, rect, x, color);
    }
    painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(2.0_f32, color));
}

/// The ruler above the track rows: bar numbers plus the playhead. Click
/// or drag to seek.
pub(crate) fn draw_ruler(ui: &mut egui::Ui, rect: egui::Rect, time_sig_num: u32, view: TimelineView, playhead_beats: f32, playing: bool, visuals: &egui::Visuals) -> Option<f32> {
    let response = ui.interact(rect, ui.id().with("ruler"), egui::Sense::click_and_drag());
    let mut seek_to = None;
    if response.clicked() || response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            seek_to = Some(view.x_to_beat(rect, pos.x));
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    for bar in 0..=audio::TIMELINE_BARS {
        let beat = (bar * beats_per_bar) as f32;
        let x = view.beat_to_x(rect, beat);
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0_f32, visuals.text_color()));
        if bar < audio::TIMELINE_BARS {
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
