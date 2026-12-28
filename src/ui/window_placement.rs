//! Where an editor window (plugin wrapper, piano roll, automation editor)
//! opens: the one placement rule every such window shares.
//!
//! A first open from a double-click on a placed clip puts the window just below
//! that clip, or above it where only that fits (`beside_clip`). Any other centres
//! it halfway between the cursor (where the user clicked to open it) and the
//! centre of the Tracks pane's visible lane area, so it lands near the user's
//! attention without covering the click spot. A window the user moved reopens
//! where they left it, for this session only. Every way the whole window is kept
//! on the monitor.
//!
//! A dialog that is no editor (`place_dialog_in_main_window`) opens inside the main window,
//! vertically centred and horizontally centred on a fraction of its width, once per opening.
//!
//! All positions are screen coordinates in points, of the window's *outer*
//! rect (decorations included): that is what `ViewportBuilder::
//! with_position` sets and `ViewportInfo::outer_rect` reports.

use std::collections::{HashMap, HashSet};

pub(crate) use crate::editor_window::EditorWindow;

/// Between a clip and the editor opened beside it, in points.
const CLIP_GAP: f32 = 4.0;

/// The top-left of a window of `outer_size` just below `clip` (on screen), else just above it,
/// left edges aligned (`window_top_left` moves it sideways onto `monitor`); `None` where its
/// height fits neither way.
fn beside_clip(clip: egui::Rect, size: egui::Vec2, monitor: egui::Rect) -> Option<egui::Pos2> {
    let (below, above) = (clip.bottom() + CLIP_GAP, clip.top() - CLIP_GAP - size.y);
    let fits = |y: &f32| *y >= monitor.top() && y + size.y <= monitor.bottom();
    let y = [below, above].into_iter().find(fits)?;
    Some(egui::pos2(clip.left(), y))
}

/// The top-left at which to open a window of `outer_size`: `chosen` if it has
/// a place (where the user left it, or beside its clip), else centred halfway
/// between `cursor` and `lane_centre` (or on whichever one is known), then kept
/// on `monitor`. `None` when there is nothing to place it by.
pub(crate) fn window_top_left(
    cursor: Option<egui::Pos2>,
    lane_centre: Option<egui::Pos2>,
    outer_size: egui::Vec2,
    monitor: Option<egui::Rect>,
    chosen: Option<egui::Pos2>,
) -> Option<egui::Pos2> {
    let top_left = match (chosen, cursor, lane_centre) {
        (Some(pos), _, _) => pos,
        (None, Some(c), Some(l)) => c.lerp(l, 0.5) - outer_size / 2.0,
        (None, Some(p), None) | (None, None, Some(p)) => p - outer_size / 2.0,
        (None, None, None) => return None,
    };
    Some(match monitor {
        Some(m) => clamp_on_screen(top_left, outer_size, m),
        None => top_left,
    })
}

/// Moves a window left/up until it fits on `monitor`, and right/down off a
/// negative edge; a window larger than the monitor gets its top-left on the
/// monitor's top-left, so its title bar stays reachable.
pub(crate) fn clamp_on_screen(
    top_left: egui::Pos2,
    outer_size: egui::Vec2,
    monitor: egui::Rect,
) -> egui::Pos2 {
    let x = top_left
        .x
        .min(monitor.max.x - outer_size.x)
        .max(monitor.min.x);
    let y = top_left
        .y
        .min(monitor.max.y - outer_size.y)
        .max(monitor.min.y);
    egui::pos2(x, y)
}

/// The top-left of a dialog of outer `size`: centred vertically in the main window `main` and
/// horizontally on the point `x_fraction` of `main`'s width from its left edge, kept inside
/// `main` where it fits (a larger one gets `main`'s top-left, so its title bar stays reachable).
pub(crate) fn dialog_in_main_window(
    main: egui::Rect,
    size: egui::Vec2,
    x_fraction: f32,
) -> egui::Pos2 {
    let centre = egui::pos2(main.min.x + main.width() * x_fraction, main.center().y);
    clamp_on_screen(centre - size / 2.0, size, main)
}

/// `builder` with the position `dialog_in_main_window` gives a dialog of inner `size`, on the
/// frames it opens only (it was not drawn the frame before): the dialog stays wherever the
/// user then drags it. A window manager's own placement stays when the main window's rect is
/// unknown (headless).
pub(crate) fn place_dialog_in_main_window(
    ctx: &egui::Context,
    builder: egui::ViewportBuilder,
    viewport: egui::ViewportId,
    size: egui::Vec2,
    x_fraction: f32,
) -> egui::ViewportBuilder {
    let seen_id = egui::Id::new(("dialog_drawn_at_pass", viewport));
    let pass = root_pass(ctx);
    let last = ctx.data(|d| d.get_temp::<u64>(seen_id));
    ctx.data_mut(|d| d.insert_temp(seen_id, pass));
    if last.is_some_and(|at| pass.saturating_sub(at) <= 1) {
        return builder;
    }
    let main = ctx.input(|i| {
        let info = i.raw.viewports.get(&egui::ViewportId::ROOT)?;
        let decoration = match (info.outer_rect, info.inner_rect) {
            (Some(o), Some(inner)) => (o.size() - inner.size()).max(egui::Vec2::ZERO),
            _ => egui::Vec2::ZERO,
        };
        Some((info.outer_rect.or(info.inner_rect)?, decoration))
    });
    match main {
        Some((main, decoration)) => {
            builder.with_position(dialog_in_main_window(main, size + decoration, x_fraction))
        }
        None => builder,
    }
}

/// The monitor the main window is on. egui reports only its size, so this
/// assumes equally sized monitors tiled from the origin: exact for one
/// monitor, a fair guess for the usual side-by-side pair.
pub(crate) fn monitor_rect(monitor_size: egui::Vec2, main_window: egui::Rect) -> egui::Rect {
    if monitor_size.x <= 0.0 || monitor_size.y <= 0.0 {
        return egui::Rect::from_min_size(egui::Pos2::ZERO, monitor_size);
    }
    let c = main_window.center();
    let origin = egui::pos2(
        (c.x / monitor_size.x).floor() * monitor_size.x,
        (c.y / monitor_size.y).floor() * monitor_size.y,
    );
    egui::Rect::from_min_size(origin, monitor_size)
}

/// How long after opening a window its reported position still counts as
/// the window manager placing it, not the user moving it.
const SETTLE_SECS: f64 = 0.5;
/// A move smaller than this is rounding, not the user.
const MOVE_TOLERANCE: f32 = 1.0;

/// The main window's state this frame, as `WindowPlacements` needs it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RootFrame {
    pub now: f64,
    /// The main window's content origin on screen (`inner_rect.min`).
    pub content_origin: Option<egui::Pos2>,
    /// Title bar and borders: main window outer size minus inner size.
    pub decoration: egui::Vec2,
    pub monitor: Option<egui::Rect>,
    /// A maximised main window's inner rect: clear of the taskbar and panels, which its outer
    /// rect overhangs on Windows.
    pub work_area: Option<egui::Rect>,
    /// The pointer, main-window local, when a button went down or up.
    pub click: Option<egui::Pos2>,
    /// The pointer's last known position, main-window local.
    pub pointer: Option<egui::Pos2>,
}

impl RootFrame {
    pub(crate) fn read(ctx: &egui::Context) -> Self {
        ctx.input(|i| {
            let vp = i.viewport();
            let decoration = match (vp.outer_rect, vp.inner_rect) {
                (Some(o), Some(inner)) => (o.size() - inner.size()).max(egui::Vec2::ZERO),
                _ => egui::Vec2::ZERO,
            };
            let main_window = vp.outer_rect.or(vp.inner_rect);
            let pressed_or_released = i.pointer.any_pressed() || i.pointer.any_released();
            RootFrame {
                now: i.time,
                content_origin: vp.inner_rect.map(|r| r.min),
                decoration,
                monitor: vp
                    .monitor_size
                    .zip(main_window)
                    .map(|(size, main)| monitor_rect(size, main)),
                work_area: vp.inner_rect.filter(|_| vp.maximized == Some(true)),
                click: pressed_or_released
                    .then(|| i.pointer.interact_pos())
                    .flatten(),
                pointer: i.pointer.latest_pos(),
            }
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct OpenWindow {
    viewport: egui::ViewportId,
    opened_at: f64,
    /// Where the window manager settled it; a later difference is a move.
    settled_at: Option<egui::Pos2>,
    last_seen: Option<egui::Pos2>,
}

/// Session-only memory of where each editor window is and was, plus what
/// the placement rule needs from the main window. Owned by `SlimphonicApp`.
///
/// Per frame: `begin_frame` once, `position_for` before building each
/// editor's viewport (pass a `Some` result to `with_position`), `observe`
/// inside it while it is shown.
#[derive(Debug, Default)]
pub(crate) struct WindowPlacements {
    frame: RootFrame,
    /// The last click in the main window, on screen: where an editor was
    /// opened from, since every open is a click there.
    last_click: Option<egui::Pos2>,
    /// The Tracks pane's visible lane area, main-window local.
    lane_area: Option<egui::Rect>,
    /// The editor last opened from a placed clip, and the clip's visible part, main-window local.
    pub(crate) beside: Option<(EditorWindow, egui::Rect)>,
    remembered: HashMap<EditorWindow, egui::Pos2>,
    open: HashMap<EditorWindow, OpenWindow>,
    pub(crate) seen: HashSet<EditorWindow>,
}

impl WindowPlacements {
    pub(crate) fn begin_frame(&mut self, frame: RootFrame) {
        // A window not drawn last frame was closed by egui: its next open
        // is placed afresh.
        let seen = std::mem::take(&mut self.seen);
        self.open.retain(|key, _| seen.contains(key));
        if let (Some(click), Some(origin)) = (frame.click, frame.content_origin) {
            self.last_click = Some(origin + click.to_vec2());
        }
        self.frame = frame;
    }

    /// Forgets where the user put any window: each opens at its own place again.
    pub(crate) fn forget(&mut self) {
        self.remembered.clear();
        self.open.clear();
    }

    #[cfg(test)]
    pub(crate) fn remembered_mut(&mut self) -> &mut HashMap<EditorWindow, egui::Pos2> {
        &mut self.remembered
    }

    /// The Tracks pane's visible lane area (right of the header/lane
    /// separator), main-window local, as drawn this frame.
    pub(crate) fn set_lane_area(&mut self, rect: egui::Rect) {
        self.lane_area = Some(rect);
    }

    /// `key`'s window is opened from the placed clip seen at `clip`, main-window local; `None`
    /// for one opened any other way.
    pub(crate) fn open_beside(&mut self, key: EditorWindow, clip: Option<egui::Rect>) {
        self.beside = clip.map(|rect| (key, rect));
    }

    /// Call every frame `key`'s window is drawn and shown. `Some` on the
    /// frame it opens (or reappears in a new viewport): where to put it.
    pub(crate) fn position_for(
        &mut self,
        key: EditorWindow,
        viewport: egui::ViewportId,
        inner_size: egui::Vec2,
    ) -> Option<egui::Pos2> {
        self.seen.insert(key);
        let now = self.frame.now;
        let outer_size = inner_size + self.frame.decoration;
        match self.open.get_mut(&key) {
            Some(open) if open.viewport == viewport => None,
            Some(open) => {
                // Same window, new viewport (an instrument swap): stay put.
                let pos = self.remembered.get(&key).copied().or(open.last_seen);
                *open = OpenWindow {
                    viewport,
                    opened_at: now,
                    settled_at: None,
                    last_seen: pos,
                };
                pos.map(|p| match self.frame.monitor {
                    Some(m) => clamp_on_screen(p, outer_size, m),
                    None => p,
                })
            }
            None => {
                self.open.insert(
                    key,
                    OpenWindow {
                        viewport,
                        opened_at: now,
                        settled_at: None,
                        last_seen: None,
                    },
                );
                let origin = self.frame.content_origin?;
                let cursor = self
                    .last_click
                    .or_else(|| self.frame.pointer.map(|p| origin + p.to_vec2()));
                let lane_centre = self.lane_area.map(|r| origin + r.center().to_vec2());
                let remembered = self.remembered.get(&key).copied();
                // The user may have put a window over the taskbar: it stays there.
                let work_area = self.frame.work_area.filter(|_| remembered.is_none());
                let area = work_area.or(self.frame.monitor);
                let beside = || {
                    let (_, clip) = self.beside.filter(|(of, _)| *of == key)?;
                    beside_clip(clip.translate(origin.to_vec2()), outer_size, area?)
                };
                let chosen = remembered.or_else(beside);
                window_top_left(cursor, lane_centre, outer_size, area, chosen)
            }
        }
    }

    /// Draws the window of an editor of ours (a clip's or a Bus's) this frame, placed and its
    /// place remembered, `draw` its contents; true when its own close button was pressed.
    pub(crate) fn show_editor(
        &mut self,
        ctx: &egui::Context,
        key: EditorWindow,
        viewport: egui::ViewportId,
        (builder, size): (egui::ViewportBuilder, egui::Vec2),
        mut draw: impl FnMut(&mut egui::Ui),
    ) -> bool {
        let builder = self.place(builder, key, viewport, size);
        ctx.show_viewport_immediate(viewport, builder, |ui, _class| {
            let ctx = &ui.ctx().clone();
            super::widgets::note_misdrop(ctx);
            let outer = ctx.input(|i| i.viewport().outer_rect);
            self.observe(key, outer.map(|r| r.min));
            draw(ui);
            // Last, so a widget that wants Escape (a note-name field) took it first.
            crate::app_tracks::EditorEscape::report_if_pressed(ctx);
            ctx.input(|i| i.viewport().close_requested())
        })
    }

    /// `builder` with `position_for`'s position, if it has one: how an
    /// editor window's viewport builder gets placed.
    ///
    /// How a window of ours is built, a wrapper or any other (they all draw with OpenGL):
    /// - Created visible, with its size and its place in the builder. winit shows a window before
    ///   it places it, so it may show at a wrong place for an instant: that is no reason to hide it.
    /// - One that may not show yet is not created yet (`wrapper_waits`).
    /// - Allowed: hiding a window that exists and showing it again (`sync_wrapper_visible`, for a
    ///   modal dialog).
    /// - Forbidden: `with_visible(false)`, to show it later. On Windows, in optimised builds only,
    ///   once a third-party plugin's editor had been open, every window of ours opened after it
    ///   stayed white, the main window froze and the graphics driver faulted. The mechanism is
    ///   unknown (`docs/windows-port.md`, "Docked plugin editors on Windows").
    pub(crate) fn place(
        &mut self,
        builder: egui::ViewportBuilder,
        key: EditorWindow,
        viewport: egui::ViewportId,
        inner_size: egui::Vec2,
    ) -> egui::ViewportBuilder {
        match self.position_for(key, viewport, inner_size) {
            Some(pos) => builder.with_position(pos),
            None => builder,
        }
    }

    /// `from`'s window becomes `to`'s (a printed clip's piano roll taking over its
    /// original's): `to` opens where `from` was, as a window that moved to a new viewport.
    pub(crate) fn hand_over(&mut self, from: EditorWindow, to: EditorWindow) {
        if let Some(pos) = self.remembered.remove(&from) {
            self.remembered.insert(to, pos);
        }
        if let Some(open) = self.open.remove(&from) {
            self.open.insert(to, open);
            // Kept past the next `begin_frame`, which drops a window it did not see.
            self.seen.insert(to);
        }
    }

    /// Tests: the last position `observe` took for `key`.
    #[cfg(test)]
    pub(crate) fn last_seen(&self, key: EditorWindow) -> Option<egui::Pos2> {
        self.open.get(&key)?.last_seen
    }

    /// Reports `key`'s window's current outer position (`ViewportInfo::
    /// outer_rect.min`, read inside its viewport). Remembers it once the
    /// user has moved the window.
    pub(crate) fn observe(&mut self, key: EditorWindow, outer_pos: Option<egui::Pos2>) {
        let (Some(open), Some(pos)) = (self.open.get_mut(&key), outer_pos) else {
            return;
        };
        open.last_seen = Some(pos);
        let settling = self.frame.now - open.opened_at < SETTLE_SECS;
        match open.settled_at {
            _ if settling => open.settled_at = Some(pos),
            None => open.settled_at = Some(pos),
            Some(settled) => {
                let moved = (pos - settled).length() > MOVE_TOLERANCE;
                if moved || self.remembered.contains_key(&key) {
                    self.remembered.insert(key, pos);
                }
            }
        }
    }
}

fn modal_dialog_id() -> egui::Id {
    egui::Id::new("window_placement_modal_dialog_pass")
}

/// Root passes, not the calling viewport's own count: the dialog is noted
/// from the main window and read from every wrapper's viewport.
fn root_pass(ctx: &egui::Context) -> u64 {
    ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT)
}

/// Marks this frame as showing a modal dialog in the main window; open
/// plugin wrappers hide until it is answered, so it can't be missed
/// behind them.
pub(crate) fn note_modal_dialog(ctx: &egui::Context) {
    let pass = root_pass(ctx);
    ctx.data_mut(|d| d.insert_temp(modal_dialog_id(), pass));
}

/// Whether a modal dialog was noted this pass or the one before.
pub(crate) fn modal_dialog_showing(ctx: &egui::Context) -> bool {
    let pass = root_pass(ctx);
    let modal = ctx
        .data(|d| d.get_temp::<u64>(modal_dialog_id()))
        .is_some_and(|at| pass.saturating_sub(at) <= 1);
    if modal {
        // The pass after the answer notes nothing; make sure it happens.
        ctx.request_repaint_after_for(std::time::Duration::from_millis(50), egui::ViewportId::ROOT);
    }
    modal
}

/// Whether a wrapper viewport should be mapped: its editor is open and no
/// modal dialog is showing in the main window.
pub(crate) fn wrapper_wanted_visible(ctx: &egui::Context, editor_open: bool) -> bool {
    editor_open && !modal_dialog_showing(ctx)
}

/// Bookkeeping of `sync_wrapper_visible`, per viewport.
#[derive(Clone, Copy, Debug, Default)]
struct VisibleState {
    sent: Option<bool>,
    scale: f32,
    /// As `TransientState::last_pass`.
    last_pass: u64,
}

/// The state and its key; `None` for a wrapper not drawn in the pass before: it has no window.
fn visible_state(ctx: &egui::Context, of: egui::ViewportId) -> (egui::Id, Option<VisibleState>) {
    let id = egui::Id::new("wrapper_visible_state").with(of);
    let pass = root_pass(ctx);
    let state = ctx.data(|d| d.get_temp::<VisibleState>(id));
    (id, state.filter(|s| pass.saturating_sub(s.last_pass) <= 1))
}

/// Whether a wrapper is not to be drawn yet: it has no window, and one created now would have to
/// be hidden at once, as a modal dialog shows (why: `WindowPlacements::place`).
pub(crate) fn wrapper_waits(ctx: &egui::Context, of: egui::ViewportId, editor_open: bool) -> bool {
    visible_state(ctx, of).1.is_none() && !wrapper_wanted_visible(ctx, editor_open)
}

/// Keeps the viewport's mapped state at `wanted`, sending a command only on
/// a change (each one also requests a repaint).
pub(crate) fn sync_wrapper_visible(
    ctx: &egui::Context,
    viewport_id: egui::ViewportId,
    wanted: bool,
) {
    let scale = ctx.pixels_per_point();
    let outer = ctx.input(|i| i.viewport().outer_rect);
    let (id, state) = visible_state(ctx, viewport_id);
    let mut state = state.unwrap_or_default();
    state.last_pass = root_pass(ctx);
    if state.scale != scale {
        crate::embedded_gui::gui_debug!(
            "wrapper {viewport_id:?}: scale {} -> {scale}, at {outer:?} (points)",
            state.scale
        );
        state.scale = scale;
    }
    if state.sent != Some(wanted) {
        crate::embedded_gui::gui_debug!("wrapper {viewport_id:?}: visible {wanted}");
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(wanted));
        state.sent = Some(wanted);
    }
    ctx.data_mut(|d| d.insert_temp(id, state));
}

/// How many frames a wrapper keeps looking for its X11 window to make it
/// transient for the main window.
const TRANSIENT_ATTEMPTS: u32 = 30;

/// Retry bookkeeping of `ensure_transient_for_main`, per viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TransientState {
    attempts: u32,
    done: bool,
    /// Root pass of the last call: a gap means the viewport was closed in
    /// between, so a rebuilt one starts over.
    last_pass: u64,
}

/// Called from a wrapper viewport's own frame: makes its window transient
/// for the main window (`set` does the X11 call, true when it took), once,
/// trying for at most `TRANSIENT_ATTEMPTS` frames. The window manager then
/// keeps the wrapper above the main window and above nothing else.
pub(crate) fn ensure_transient_for_main(
    ctx: &egui::Context,
    viewport_id: egui::ViewportId,
    set: impl FnOnce(&str) -> bool,
) {
    let id = egui::Id::new("wrapper_transient_state").with(viewport_id);
    let pass = root_pass(ctx);
    let mut state = ctx
        .data(|d| d.get_temp::<TransientState>(id))
        .filter(|s| pass.saturating_sub(s.last_pass) <= 1)
        .unwrap_or(TransientState {
            attempts: 0,
            done: false,
            last_pass: pass,
        });
    state.last_pass = pass;
    if !state.done && state.attempts < TRANSIENT_ATTEMPTS {
        state.attempts += 1;
        state.done = set(&crate::embedded_gui::wrapper_app_id(viewport_id));
        if !state.done && state.attempts == TRANSIENT_ATTEMPTS {
            eprintln!(
                "[gui] wrapper {viewport_id:?}: could not be made transient for the main window"
            );
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, state));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Rect};

    const SCREEN: Rect = Rect {
        min: pos2(0.0, 0.0),
        max: pos2(1920.0, 1080.0),
    };

    #[test]
    fn centre_lands_halfway_between_cursor_and_lane_centre() {
        let size = vec2(400.0, 300.0);
        let pos = window_top_left(
            Some(pos2(200.0, 400.0)),
            Some(pos2(1000.0, 600.0)),
            size,
            Some(SCREEN),
            None,
        )
        .unwrap();
        assert_eq!(pos + size / 2.0, pos2(600.0, 500.0));
    }

    #[test]
    fn a_window_past_the_right_or_bottom_edge_moves_back_on_screen() {
        let size = vec2(800.0, 600.0);
        let pos = window_top_left(
            Some(pos2(1900.0, 1060.0)),
            Some(pos2(1700.0, 1000.0)),
            size,
            Some(SCREEN),
            None,
        )
        .unwrap();
        assert_eq!(pos, pos2(1120.0, 480.0));
    }

    #[test]
    fn a_window_past_the_left_or_top_edge_moves_back_on_screen() {
        let pos = clamp_on_screen(pos2(-50.0, -20.0), vec2(300.0, 200.0), SCREEN);
        assert_eq!(pos, pos2(0.0, 0.0));
    }

    #[test]
    fn a_window_larger_than_the_screen_aligns_to_its_top_left() {
        let monitor = Rect::from_min_size(pos2(1920.0, 0.0), vec2(1280.0, 720.0));
        let pos = clamp_on_screen(pos2(2500.0, 300.0), vec2(1500.0, 900.0), monitor);
        assert_eq!(pos, monitor.min);
    }

    #[test]
    fn a_remembered_position_wins_but_stays_on_screen() {
        let size = vec2(400.0, 300.0);
        let cursor = Some(pos2(200.0, 400.0));
        let lane = Some(pos2(1000.0, 600.0));
        let inside = window_top_left(cursor, lane, size, Some(SCREEN), Some(pos2(50.0, 60.0)));
        assert_eq!(inside, Some(pos2(50.0, 60.0)));
        let outside = window_top_left(cursor, lane, size, Some(SCREEN), Some(pos2(1800.0, 900.0)));
        assert_eq!(outside, Some(pos2(1520.0, 780.0)));
    }

    #[test]
    fn with_one_anchor_the_window_centres_on_it_and_with_none_it_is_unplaced() {
        let size = vec2(100.0, 100.0);
        let only_lane = window_top_left(None, Some(pos2(500.0, 500.0)), size, None, None);
        assert_eq!(only_lane, Some(pos2(450.0, 450.0)));
        assert_eq!(window_top_left(None, None, size, Some(SCREEN), None), None);
    }

    #[test]
    fn the_monitor_is_the_tile_holding_the_main_windows_centre() {
        let size = vec2(1920.0, 1080.0);
        let main = Rect::from_min_size(pos2(100.0, 100.0), vec2(1100.0, 750.0));
        assert_eq!(monitor_rect(size, main), SCREEN);
        let right = main.translate(vec2(1920.0, 0.0));
        assert_eq!(monitor_rect(size, right).min, pos2(1920.0, 0.0));
    }

    fn frame(now: f64) -> RootFrame {
        RootFrame {
            now,
            content_origin: Some(pos2(0.0, 30.0)),
            decoration: vec2(0.0, 30.0),
            monitor: Some(SCREEN),
            ..Default::default()
        }
    }

    /// Opens `key`, lets the window manager settle it at `settled`, then
    /// runs one frame per `pos` after the settle time.
    fn open_settle_then(
        p: &mut WindowPlacements,
        key: EditorWindow,
        vp: egui::ViewportId,
        settled: egui::Pos2,
        later: &[egui::Pos2],
    ) {
        p.begin_frame(frame(10.0));
        p.position_for(key, vp, vec2(400.0, 300.0));
        p.observe(key, Some(settled));
        for (i, pos) in later.iter().enumerate() {
            p.begin_frame(frame(11.0 + i as f64));
            p.position_for(key, vp, vec2(400.0, 300.0));
            p.observe(key, Some(*pos));
        }
    }

    /// A frame where `key`'s window isn't drawn: egui closes it.
    fn close(p: &mut WindowPlacements, now: f64) {
        p.begin_frame(frame(now));
        p.begin_frame(frame(now + 0.1));
    }

    #[test]
    fn an_opened_window_is_placed_from_the_click_and_the_lane_area() {
        let mut p = WindowPlacements::default();
        p.set_lane_area(Rect::from_min_max(pos2(400.0, 0.0), pos2(1200.0, 600.0)));
        p.begin_frame(RootFrame {
            click: Some(pos2(200.0, 100.0)),
            ..frame(1.0)
        });
        let key = EditorWindow::PianoRoll(1);
        let vp = egui::ViewportId::from_hash_of("a");
        let pos = p.position_for(key, vp, vec2(400.0, 270.0)).unwrap();
        // Click (200, 130) and lane centre (800, 330) on screen; outer
        // size 400x300.
        assert_eq!(pos, pos2(300.0, 80.0));
        // Placed once per open, not every frame.
        p.begin_frame(frame(1.1));
        assert_eq!(p.position_for(key, vp, vec2(400.0, 270.0)), None);
    }

    #[test]
    fn an_editor_opens_below_its_clip_else_above_it_else_by_the_click_and_a_remembered_place_wins()
    {
        let key = EditorWindow::Sample(1);
        let clip = |x, y, height| Some(Rect::from_min_size(pos2(x, y), vec2(200.0, height)));
        let (high, left_at) = (clip(500.0, 100.0, 50.0), Some(pos2(50.0, 770.0)));
        // Maximised on Windows: 48 of the screen's 1080 are the taskbar's, the borders overhang.
        let main = Rect::from_min_max(pos2(0.0, 30.0), pos2(1920.0, 1032.0));
        let (mut input, mut root) = (egui::RawInput::default(), egui::ViewportInfo::default());
        (root.maximized, root.monitor_size) = (Some(true), Some(SCREEN.size()));
        (root.inner_rect, root.outer_rect) = (Some(main), Some(main.expand(8.0)));
        input.viewports.insert(egui::ViewportId::ROOT, root);
        let (ctx, mut at) = (egui::Context::default(), RootFrame::default());
        crate::headless_frame::run_frame(&ctx, input, |ui| at = RootFrame::read(ui.ctx()));
        // The editor's outer size is 400 x 300.
        let by_the_click = (300.0, 80.0);
        for (case, clip, remembered, expected) in [
            ("room below", high, None, (500.0, 184.0)),
            ("right", clip(1700.0, 100.0, 50.0), None, (1520.0, 184.0)),
            ("low", clip(500.0, 800.0, 50.0), None, (500.0, 526.0)),
            ("tall", clip(500.0, 200.0, 700.0), None, by_the_click),
            ("taskbar", clip(500.0, 690.0, 50.0), None, (500.0, 416.0)),
            ("remembered", high, left_at, (50.0, 770.0)),
        ] {
            let mut p = WindowPlacements::default();
            p.set_lane_area(Rect::from_min_max(pos2(400.0, 0.0), pos2(1200.0, 600.0)));
            p.begin_frame(RootFrame {
                click: Some(pos2(200.0, 100.0)),
                ..at
            });
            p.remembered.extend(remembered.map(|at| (key, at)));
            p.open_beside(key, clip);
            let vp = egui::ViewportId::from_hash_of("a");
            let pos = p.position_for(key, vp, vec2(384.0, 284.0));
            assert_eq!(pos, Some(expected.into()), "{case}");
        }
    }

    #[test]
    fn a_moved_window_reopens_where_the_user_left_it() {
        let mut p = WindowPlacements::default();
        let key = EditorWindow::Effect(7);
        let vp = egui::ViewportId::from_hash_of("fx");
        open_settle_then(&mut p, key, vp, pos2(100.0, 100.0), &[pos2(500.0, 250.0)]);
        close(&mut p, 20.0);
        p.begin_frame(frame(21.0));
        assert_eq!(
            p.position_for(key, vp, vec2(400.0, 300.0)),
            Some(pos2(500.0, 250.0))
        );
    }

    #[test]
    fn an_unmoved_window_is_placed_afresh_on_reopening() {
        let mut p = WindowPlacements::default();
        let key = EditorWindow::Automation(3);
        let vp = egui::ViewportId::from_hash_of("auto");
        // The window manager nudging it while settling isn't a user move.
        p.begin_frame(frame(10.0));
        p.position_for(key, vp, vec2(400.0, 300.0));
        p.observe(key, Some(pos2(100.0, 100.0)));
        p.begin_frame(frame(10.1));
        p.position_for(key, vp, vec2(400.0, 300.0));
        p.observe(key, Some(pos2(110.0, 130.0)));
        p.begin_frame(frame(11.0));
        p.position_for(key, vp, vec2(400.0, 300.0));
        p.observe(key, Some(pos2(110.0, 130.0)));
        close(&mut p, 20.0);
        // Placed by the rule again: centred on the lane area, as no click
        // happened.
        p.set_lane_area(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0)));
        p.begin_frame(frame(21.0));
        assert_eq!(
            p.position_for(key, vp, vec2(400.0, 300.0)),
            Some(pos2(300.0, 165.0))
        );
        assert!(p.remembered.is_empty());
    }

    #[test]
    fn a_swapped_instrument_keeps_its_windows_spot() {
        let mut p = WindowPlacements::default();
        let key = EditorWindow::Instrument(2);
        let old = egui::ViewportId::from_hash_of("old");
        open_settle_then(&mut p, key, old, pos2(300.0, 200.0), &[pos2(300.0, 200.0)]);
        p.begin_frame(frame(30.0));
        let new = egui::ViewportId::from_hash_of("new");
        assert_eq!(
            p.position_for(key, new, vec2(400.0, 300.0)),
            Some(pos2(300.0, 200.0))
        );
    }

    #[test]
    fn a_remembered_spot_off_the_current_monitor_is_clamped_back() {
        let mut p = WindowPlacements::default();
        let key = EditorWindow::Instrument(4);
        let vp = egui::ViewportId::from_hash_of("i");
        open_settle_then(&mut p, key, vp, pos2(100.0, 100.0), &[pos2(1700.0, 900.0)]);
        close(&mut p, 20.0);
        p.begin_frame(frame(21.0));
        // 400x300 inner plus a 30px title bar.
        assert_eq!(
            p.position_for(key, vp, vec2(400.0, 300.0)),
            Some(pos2(1520.0, 750.0))
        );
    }

    fn pass(ctx: &egui::Context, mut f: impl FnMut(&egui::Context)) -> egui::FullOutput {
        crate::headless_frame::run_frame(ctx, egui::RawInput::default(), |ui| {
            let c = &ui.ctx().clone();
            f(c)
        })
    }

    fn root_commands(out: &egui::FullOutput) -> Vec<egui::ViewportCommand> {
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .clone()
    }

    #[test]
    fn the_transient_hint_is_set_once_and_then_left_alone() {
        let ctx = egui::Context::default();
        let vp = egui::ViewportId::from_hash_of("w");
        let mut calls = 0;
        for _ in 0..5 {
            pass(&ctx, |ctx| {
                ensure_transient_for_main(ctx, vp, |_| {
                    calls += 1;
                    calls == 2
                })
            });
        }
        assert_eq!(calls, 2, "retried until it took, then never again");
    }

    #[test]
    fn the_transient_hint_gives_up_after_its_attempts() {
        let ctx = egui::Context::default();
        let vp = egui::ViewportId::from_hash_of("w");
        let mut calls = 0;
        for _ in 0..TRANSIENT_ATTEMPTS + 10 {
            pass(&ctx, |ctx| {
                ensure_transient_for_main(ctx, vp, |_| {
                    calls += 1;
                    false
                })
            });
        }
        assert_eq!(calls, TRANSIENT_ATTEMPTS);
    }

    #[test]
    fn a_rebuilt_viewport_and_a_new_id_each_start_over() {
        let ctx = egui::Context::default();
        let a = egui::ViewportId::from_hash_of("a");
        let b = egui::ViewportId::from_hash_of("b");
        let mut calls = Vec::new();
        let run = |ctx: &egui::Context, vp, calls: &mut Vec<String>| {
            ensure_transient_for_main(ctx, vp, |class| {
                calls.push(class.to_string());
                true
            })
        };
        pass(&ctx, |ctx| run(ctx, a, &mut calls));
        pass(&ctx, |ctx| run(ctx, a, &mut calls));
        pass(&ctx, |ctx| run(ctx, b, &mut calls));
        // Two passes without the viewport: it was closed and is rebuilt.
        pass(&ctx, |_| {});
        pass(&ctx, |_| {});
        pass(&ctx, |ctx| run(ctx, a, &mut calls));
        assert_eq!(
            calls,
            vec![
                crate::embedded_gui::wrapper_app_id(a),
                crate::embedded_gui::wrapper_app_id(b),
                crate::embedded_gui::wrapper_app_id(a),
            ]
        );
    }

    #[test]
    fn a_modal_dialog_hides_the_wrapper_once_and_its_end_shows_it_once() {
        let ctx = egui::Context::default();
        let vp = egui::ViewportId::from_hash_of("w");
        let frame = |ctx: &egui::Context, modal: bool| {
            pass(ctx, |ctx| {
                if modal {
                    note_modal_dialog(ctx);
                }
                let wanted = wrapper_wanted_visible(ctx, true);
                sync_wrapper_visible(ctx, vp, wanted);
            })
        };
        let visible = egui::ViewportCommand::Visible(true);
        let hidden = egui::ViewportCommand::Visible(false);
        assert_eq!(root_commands(&frame(&ctx, false)), vec![visible.clone()]);
        assert!(
            root_commands(&frame(&ctx, false)).is_empty(),
            "no change, no command"
        );
        assert_eq!(root_commands(&frame(&ctx, true)), vec![hidden.clone()]);
        assert!(root_commands(&frame(&ctx, true)).is_empty());
        // The dialog was answered: the pass after still counts, then it shows.
        let mut sent = Vec::new();
        for _ in 0..3 {
            sent.extend(root_commands(&frame(&ctx, false)));
        }
        assert_eq!(sent, vec![visible]);
    }

    #[test]
    fn a_dialog_is_centred_vertically_and_on_the_point_a_third_across() {
        let main = Rect::from_min_size(pos2(100.0, 50.0), vec2(1200.0, 800.0));
        let pos = dialog_in_main_window(main, vec2(440.0, 400.0), 1.0 / 3.0);
        assert_eq!(pos, pos2(100.0 + 400.0 - 220.0, 50.0 + 400.0 - 200.0));
        let middle = dialog_in_main_window(main, vec2(440.0, 400.0), 0.5);
        assert_eq!(middle, pos2(100.0 + 600.0 - 220.0, 250.0));
    }

    #[test]
    fn a_dialog_stays_inside_the_main_window_where_it_fits() {
        let main = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        let size = vec2(440.0, 400.0);
        assert_eq!(dialog_in_main_window(main, size, 0.0).x, 0.0, "left edge");
        assert_eq!(
            dialog_in_main_window(main, size, 1.0).x,
            560.0,
            "right edge"
        );
        let tall = dialog_in_main_window(main, vec2(300.0, 900.0), 0.5);
        assert_eq!(
            tall.y, 0.0,
            "taller than the window: top-left on the window's"
        );
        let wide = dialog_in_main_window(main, vec2(1200.0, 300.0), 0.5);
        assert_eq!(wide.x, 0.0);
    }

    #[test]
    fn a_dialog_is_placed_on_the_frame_it_opens_and_left_alone_while_it_stays_open() {
        let ctx = egui::Context::default();
        let vp = egui::ViewportId::from_hash_of("dialog");
        let placed = |ctx: &egui::Context, with_main: bool| {
            let mut input = egui::RawInput::default();
            if with_main {
                let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
                root.outer_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0)));
                root.inner_rect = root.outer_rect;
            }
            let mut position = None;
            crate::headless_frame::run_frame(ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                let builder = egui::ViewportBuilder::default();
                position =
                    place_dialog_in_main_window(ctx, builder, vp, vec2(440.0, 400.0), 0.5).position;
            });
            position
        };
        assert_eq!(
            placed(&ctx, false),
            None,
            "no main window rect, no position"
        );
        // Not drawn the frame before: opens now.
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |_| {});
        }
        assert_eq!(placed(&ctx, true), Some(pos2(280.0, 150.0)));
        assert_eq!(placed(&ctx, true), None, "still open: not moved again");
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |_| {});
        }
        assert_eq!(placed(&ctx, true), Some(pos2(280.0, 150.0)), "reopened");
    }

    #[test]
    fn a_closed_editor_stays_hidden_through_a_modal() {
        let ctx = egui::Context::default();
        pass(&ctx, note_modal_dialog);
        pass(&ctx, |ctx| assert!(!wrapper_wanted_visible(ctx, false)));
        for _ in 0..3 {
            pass(&ctx, |ctx| assert!(!wrapper_wanted_visible(ctx, false)));
        }
    }
}
