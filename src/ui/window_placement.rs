//! Where an editor window (plugin wrapper, piano roll, automation editor)
//! opens: the one placement rule every such window shares.
//!
//! A first open centres the window halfway between the cursor (where the
//! user clicked to open it) and the centre of the Tracks pane's visible lane
//! area, so it lands near the user's attention without covering the click
//! spot. A window the user moved reopens where they left it, for this
//! session only. Either way the whole window is kept on the monitor.
//!
//! All positions are screen coordinates in points, of the window's *outer*
//! rect (decorations included): that is what `ViewportBuilder::
//! with_position` sets and `ViewportInfo::outer_rect` reports.

use std::collections::{HashMap, HashSet};

/// One editor window, keyed by what it edits rather than by its viewport,
/// so an instrument swap (a new wrapper viewport) keeps the track's spot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EditorWindow {
    /// A track's instrument editor (a Sample track's hidden Sampler too).
    Instrument(u64),
    /// An effect slot's editor, by slot id.
    Effect(u64),
    /// A MIDI clip's piano roll, by clip id.
    PianoRoll(u64),
    /// An automation clip's editor, by clip id.
    Automation(u64),
    /// A Web catalogue entry's inspector, by `web_inspector::placement_key`'s hash of its id.
    WebInspector(u64),
}

/// The top-left at which to open a window of `outer_size`: `remembered` if
/// the user placed it before, else centred halfway between `cursor` and
/// `lane_centre` (or on whichever one is known), then kept on `monitor`.
/// `None` when there is nothing to place it by.
pub(crate) fn window_top_left(
    cursor: Option<egui::Pos2>,
    lane_centre: Option<egui::Pos2>,
    outer_size: egui::Vec2,
    monitor: Option<egui::Rect>,
    remembered: Option<egui::Pos2>,
) -> Option<egui::Pos2> {
    let top_left = match (remembered, cursor, lane_centre) {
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
    remembered: HashMap<EditorWindow, egui::Pos2>,
    open: HashMap<EditorWindow, OpenWindow>,
    seen: HashSet<EditorWindow>,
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

    /// The Tracks pane's visible lane area (right of the header/lane
    /// separator), main-window local, as drawn this frame.
    pub(crate) fn set_lane_area(&mut self, rect: egui::Rect) {
        self.lane_area = Some(rect);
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
                window_top_left(
                    cursor,
                    lane_centre,
                    outer_size,
                    self.frame.monitor,
                    self.remembered.get(&key).copied(),
                )
            }
        }
    }

    /// `builder` with `position_for`'s position, if it has one: how an
    /// editor window's viewport builder gets placed.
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

/// How long the app may be without a focused window before the open
/// editor stops staying on top: moving focus between our own windows
/// passes through a moment where none has it.
const FOCUS_GRACE_SECS: f64 = 0.3;

fn app_focus_id() -> egui::Id {
    egui::Id::new("window_placement_app_focused_at")
}

fn modal_dialog_id() -> egui::Id {
    egui::Id::new("window_placement_modal_dialog_pass")
}

/// Called every frame by the main window and every editor with whether
/// that window (or a plugin GUI docked in it) has the keyboard focus.
pub(crate) fn note_window_focus(ctx: &egui::Context, focused: bool) {
    if focused {
        let now = ctx.input(|i| i.time);
        ctx.data_mut(|d| d.insert_temp(app_focus_id(), now));
    }
}

/// Marks this frame as showing a modal dialog in the main window; the
/// open editor then stacks normally so the dialog can't hide behind it.
pub(crate) fn note_modal_dialog(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(modal_dialog_id(), pass));
}

/// The window level of the one open plugin editor: on top (of the main
/// window too) while this app is in use, so the main window can't cover
/// it; normal while another application is, so that one can, and while a
/// modal dialog shows in the main window. Call from inside the editor's
/// viewport after `note_window_focus`; schedules the repaint that drops it
/// once the focus grace ends.
pub(crate) fn editor_window_level(ctx: &egui::Context) -> egui::WindowLevel {
    let pass = ctx.cumulative_pass_nr();
    let modal = ctx
        .data(|d| d.get_temp::<u64>(modal_dialog_id()))
        .is_some_and(|at| pass.saturating_sub(at) <= 1);
    let now = ctx.input(|i| i.time);
    let unfocused_for = ctx
        .data(|d| d.get_temp::<f64>(app_focus_id()))
        .map_or(f64::INFINITY, |at| now - at);
    if modal || unfocused_for >= FOCUS_GRACE_SECS {
        return egui::WindowLevel::Normal;
    }
    if unfocused_for > 0.0 {
        // The root's frame draws every editor viewport.
        ctx.request_repaint_after_for(
            std::time::Duration::from_secs_f64(FOCUS_GRACE_SECS - unfocused_for),
            egui::ViewportId::ROOT,
        );
    }
    egui::WindowLevel::AlwaysOnTop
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
            click: None,
            pointer: None,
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
}

#[cfg(all(test, target_os = "linux"))]
#[path = "window_level_live_tests.rs"]
mod window_level_live_tests;
