//! The Tracks ruler's loop range gestures through the real pane: a click
//! sets the start position, a drag creates, resizes or moves the range,
//! a right-click removes it, a middle-drag pans; each gesture one undo step.

use eframe::egui;

use super::TracksLayoutProbe;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::loop_range::LoopRange;
use crate::ui::TimelineView;
use crate::SlimphonicApp;

const SCREEN: egui::Vec2 = egui::vec2(1200.0, 700.0);

/// An app on the fake backend (so a seek moves the playhead), one empty
/// Instrument track, a quarter grid with Snap on, 4 bars on screen.
fn app() -> (SlimphonicApp, FakeDriver, egui::Context) {
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    app.add_empty_instrument_track();
    // Only the gestures under test count.
    app.undo.undo_stack.clear();
    app.grid_division = 1;
    app.snap_enabled = true;
    app.tracks_view.tracks_visible_bars = 4.0;
    app.tracks_view.tracks_scroll_beats = 0.0;
    (app, driver, ctx)
}

fn frame_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: f64,
    modifiers: egui::Modifiers,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(time),
        modifiers,
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    })
}

/// The last frame's input time; every frame moves on from it.
fn now(ctx: &egui::Context) -> f64 {
    ctx.input(|i| i.time)
}

fn layout(app: &mut SlimphonicApp, ctx: &egui::Context) -> TracksLayoutProbe {
    // Twice: the first frame of a fresh context has no layout memory yet.
    for _ in 0..2 {
        let t = now(ctx) + 0.01;
        frame_at(app, ctx, t, egui::Modifiers::NONE, Vec::new());
    }
    TracksLayoutProbe::last(ctx)
}

fn view_of(app: &SlimphonicApp) -> TimelineView {
    TimelineView::new(
        app.tracks_view.tracks_visible_bars,
        app.tracks_view.tracks_scroll_beats,
        app.bar_beats(),
    )
}

/// The point on the ruler over `beat`.
fn at(app: &mut SlimphonicApp, ctx: &egui::Context, beat: f32) -> egui::Pos2 {
    let ruler = layout(app, ctx).ruler;
    egui::pos2(view_of(app).beat_to_x(ruler, beat), ruler.center().y)
}

fn button(
    button: egui::PointerButton,
    pos: egui::Pos2,
    pressed: bool,
    modifiers: egui::Modifiers,
) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    }
}

/// A drag with `which` from `start` to `end`, a few pixels a frame so egui
/// registers it, with `modifiers` held throughout.
fn drag_with(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    which: egui::PointerButton,
    start: egui::Pos2,
    end: egui::Pos2,
    modifiers: egui::Modifiers,
) {
    let t0 = now(ctx) + 1.0;
    frame_at(
        app,
        ctx,
        t0,
        modifiers,
        vec![
            egui::Event::PointerMoved(start),
            button(which, start, true, modifiers),
        ],
    );
    const STEPS: usize = 20;
    for step in 1..=STEPS {
        let f = step as f32 / STEPS as f32;
        let pos = start + (end - start) * f;
        let time = t0 + 0.2 * f as f64;
        frame_at(
            app,
            ctx,
            time,
            modifiers,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    frame_at(
        app,
        ctx,
        t0 + 0.21,
        modifiers,
        vec![button(which, end, false, modifiers)],
    );
    frame_at(app, ctx, t0 + 0.22, modifiers, Vec::new());
}

fn drag(app: &mut SlimphonicApp, ctx: &egui::Context, start: egui::Pos2, end: egui::Pos2) {
    drag_with(
        app,
        ctx,
        egui::PointerButton::Primary,
        start,
        end,
        egui::Modifiers::NONE,
    );
}

fn click_with(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    which: egui::PointerButton,
    pos: egui::Pos2,
) {
    let none = egui::Modifiers::NONE;
    let t0 = now(ctx) + 1.0;
    frame_at(
        app,
        ctx,
        t0,
        none,
        vec![
            egui::Event::PointerMoved(pos),
            button(which, pos, true, none),
        ],
    );
    frame_at(
        app,
        ctx,
        t0 + 0.05,
        none,
        vec![button(which, pos, false, none)],
    );
    frame_at(app, ctx, t0 + 0.1, none, Vec::new());
}

fn range(start: f32, end: f32) -> LoopRange {
    LoopRange::new(start, end).unwrap()
}

/// Sets a range as if a gesture had made it, with no undo step.
fn with_range(app: &mut SlimphonicApp, start: f32, end: f32) {
    app.song_loop.range = Some(range(start, end));
}

fn bounds(app: &SlimphonicApp) -> Option<(f32, f32)> {
    app.song_loop.range.map(|r| (r.start(), r.end()))
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn a_click_sets_the_start_position_and_seeks() {
    let (mut app, driver, ctx) = app();
    app.snap_enabled = false;
    let pos = at(&mut app, &ctx, 5.3);
    click_with(&mut app, &ctx, egui::PointerButton::Primary, pos);
    assert!(
        close(app.transport_start.start_beat, 5.3),
        "exact with Snap off"
    );
    assert!(driver.pump(512));
    assert!(close(app.audio.as_ref().unwrap().playhead_beats(), 5.3));
    assert!(app.song_loop.range.is_none(), "a click makes no range");
    assert!(app.undo.undo_stack.is_empty(), "a click is no undo step");
}

#[test]
fn a_click_snaps_to_the_nearest_grid_line_with_snap_on() {
    let (mut app, _driver, ctx) = app();
    let pos = at(&mut app, &ctx, 5.3);
    click_with(&mut app, &ctx, egui::PointerButton::Primary, pos);
    assert!(close(app.transport_start.start_beat, 5.0));
    let pos = at(&mut app, &ctx, 5.7);
    click_with(&mut app, &ctx, egui::PointerButton::Primary, pos);
    assert!(close(app.transport_start.start_beat, 6.0));
}

#[test]
fn a_click_snaps_to_a_bar_line_between_grid_lines_in_seven_eight() {
    let (mut app, _driver, ctx) = app();
    app.time_sig_num = 7;
    app.time_sig_den = 8;
    app.grid_division = 1;
    // A 7/8 bar is 3.5 quarters: bar lines at 3.5 and 7.0.
    let pos = at(&mut app, &ctx, 3.45);
    click_with(&mut app, &ctx, egui::PointerButton::Primary, pos);
    assert!(
        close(app.transport_start.start_beat, 3.5),
        "{}",
        app.transport_start.start_beat
    );
}

#[test]
fn a_click_with_snap_off_stays_exact() {
    let (mut app, _driver, ctx) = app();
    app.snap_enabled = false;
    let pos = at(&mut app, &ctx, 5.3);
    click_with(&mut app, &ctx, egui::PointerButton::Primary, pos);
    assert!(close(app.transport_start.start_beat, 5.3));
}

#[test]
fn an_alt_click_bypasses_snap() {
    let (mut app, _driver, ctx) = app();
    let pos = at(&mut app, &ctx, 5.3);
    let alt = egui::Modifiers::ALT;
    let t0 = now(&ctx) + 1.0;
    frame_at(
        &mut app,
        &ctx,
        t0,
        alt,
        vec![
            egui::Event::PointerMoved(pos),
            button(egui::PointerButton::Primary, pos, true, alt),
        ],
    );
    frame_at(
        &mut app,
        &ctx,
        t0 + 0.05,
        alt,
        vec![button(egui::PointerButton::Primary, pos, false, alt)],
    );
    frame_at(&mut app, &ctx, t0 + 0.1, alt, Vec::new());
    assert!(close(app.transport_start.start_beat, 5.3));
}

#[test]
fn a_drag_on_an_empty_spot_creates_a_snapped_range() {
    let (mut app, driver, ctx) = app();
    let (from, to) = (at(&mut app, &ctx, 4.2), at(&mut app, &ctx, 7.8));
    drag(&mut app, &ctx, from, to);
    assert_eq!(bounds(&app), Some((4.0, 8.0)));
    assert_eq!(app.transport_start.start_beat, 4.0, "the start position");
    assert!(driver.pump(512));
    assert_eq!(app.audio.as_ref().unwrap().playhead_beats(), 4.0);
    assert_eq!(app.undo.undo_stack.len(), 1, "one undo step");
    app.undo();
    assert_eq!(bounds(&app), None);
}

#[test]
fn a_leftward_drag_with_the_grid_key_creates_an_unsnapped_range() {
    use crate::controls::{with_scheme, Controls, Preset};
    // Default's second key; Ableton's grid key, and its fine key, which leaves the snap on.
    for (preset, mods, wanted) in [
        (Preset::Slimphonic, egui::Modifiers::ALT, (4.2, 7.8)),
        (Preset::Ableton, egui::Modifiers::ALT, (4.2, 7.8)),
        (Preset::Ableton, egui::Modifiers::SHIFT, (4.0, 8.0)),
    ] {
        let (mut app, _driver, ctx) = app();
        let (from, to) = (at(&mut app, &ctx, 7.8), at(&mut app, &ctx, 4.2));
        let primary = egui::PointerButton::Primary;
        with_scheme(Controls::preset_with(preset, true), || {
            drag_with(&mut app, &ctx, primary, from, to, mods)
        });
        let (start, end) = bounds(&app).expect("a range");
        assert!(
            close(start, wanted.0) && close(end, wanted.1),
            "{preset:?} {mods:?}: {start}..{end}"
        );
    }
}

#[test]
fn an_edge_drag_resizes_also_past_where_a_clip_would_stop() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    let ruler = layout(&mut app, &ctx).ruler;
    let view = view_of(&app);
    let y = ruler.center().y;
    // Just inside the right edge, to beat 13.
    let right = egui::pos2(view.beat_to_x(ruler, 8.0) - 1.5, y);
    drag(
        &mut app,
        &ctx,
        right,
        egui::pos2(view.beat_to_x(ruler, 13.0), y),
    );
    assert_eq!(bounds(&app), Some((4.0, 13.0)));
    // The left edge out to beat 1: a clip untrimmed at 4 can't go there.
    let left = egui::pos2(view.beat_to_x(ruler, 4.0) + 1.5, y);
    drag(
        &mut app,
        &ctx,
        left,
        egui::pos2(view.beat_to_x(ruler, 1.0), y),
    );
    assert_eq!(bounds(&app), Some((1.0, 13.0)));
    assert_eq!(app.transport_start.start_beat, 1.0);
    assert_eq!(app.undo.undo_stack.len(), 2, "one step per gesture");
    app.undo();
    assert_eq!(bounds(&app), Some((4.0, 13.0)));
}

#[test]
fn a_body_drag_moves_the_range() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    let (from, to) = (at(&mut app, &ctx, 6.0), at(&mut app, &ctx, 10.1));
    drag(&mut app, &ctx, from, to);
    assert_eq!(bounds(&app), Some((8.0, 12.0)), "length kept, snapped");
    assert_eq!(app.transport_start.start_beat, 8.0);
    assert_eq!(app.undo.undo_stack.len(), 1);
}

#[test]
fn a_drag_under_the_minimum_is_a_click() {
    let (mut app, driver, ctx) = app();
    // Both ends snap onto beat 4: no range, a click at the press, snapped.
    let (from, to) = (at(&mut app, &ctx, 4.1), at(&mut app, &ctx, 4.4));
    assert!(to.x - from.x > 6.0, "far enough for egui to call it a drag");
    drag(&mut app, &ctx, from, to);
    assert_eq!(bounds(&app), None);
    assert!(close(app.transport_start.start_beat, 4.0), "snapped");
    assert!(driver.pump(512));
    assert!(close(app.audio.as_ref().unwrap().playhead_beats(), 4.0));
    assert!(app.undo.undo_stack.is_empty(), "no undo step");
}

#[test]
fn a_body_drag_back_to_where_it_started_leaves_no_undo_step() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    let (from, to) = (at(&mut app, &ctx, 6.0), at(&mut app, &ctx, 6.2));
    drag(&mut app, &ctx, from, to);
    assert_eq!(bounds(&app), Some((4.0, 8.0)));
    assert!(app.undo.undo_stack.is_empty());
}

#[test]
fn a_middle_drag_pans_and_edits_nothing() {
    let (mut app, _driver, ctx) = app();
    app.tracks_view.tracks_visible_bars = 2.0;
    let from = at(&mut app, &ctx, 6.0);
    // Ends over the headers: the pan goes on past the lanes' left edge.
    let to = egui::pos2(layout(&mut app, &ctx).ruler.left() - 100.0, from.y);
    let start_before = app.transport_start.start_beat;
    drag_with(
        &mut app,
        &ctx,
        egui::PointerButton::Middle,
        from,
        to,
        egui::Modifiers::NONE,
    );
    assert!(app.tracks_view.tracks_scroll_beats > 6.3, "panned on");
    assert_eq!(bounds(&app), None);
    assert_eq!(app.transport_start.start_beat, start_before);
    assert!(app.undo.undo_stack.is_empty());
}

#[test]
fn a_ctrl_wheel_zoom_keeps_the_pointed_beat_or_near_it_the_left_edge() {
    let (mut app, _driver, ctx) = app();
    // Pixels right of the lanes' left edge, and whether that edge holds instead.
    let rows = [(40.0, false), (25.0, false), (23.0, true), (0.0, true)];
    for (from_left, held) in rows.into_iter().chain([(-5.0, true)]) {
        app.tracks_view.tracks_visible_bars = 4.0;
        app.tracks_view.tracks_scroll_beats = 8.0;
        let ruler = layout(&mut app, &ctx).ruler;
        let pos = egui::pos2(ruler.left() + from_left, ruler.center().y);
        let beat = view_of(&app).x_to_beat(ruler, pos.x);
        let modifiers = egui::Modifiers::COMMAND;
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, 1.0),
            modifiers,
        };
        let t = now(&ctx) + 0.01;
        let events = vec![egui::Event::PointerMoved(pos), wheel];
        frame_at(&mut app, &ctx, t, modifiers, events);
        assert!(app.tracks_view.tracks_visible_bars < 4.0, "zoomed");
        if held {
            let scroll = app.tracks_view.tracks_scroll_beats;
            assert_eq!(scroll, 8.0, "left edge held at {from_left}");
        } else {
            let after = view_of(&app).beat_to_x(ruler, beat);
            assert!((after - pos.x).abs() < 0.5, "{from_left} moved to {after}");
        }
    }
}

#[test]
fn a_right_click_on_the_range_removes_it() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    app.transport_start.start_beat = 4.0;
    // Off the range: nothing.
    let off = at(&mut app, &ctx, 12.0);
    click_with(&mut app, &ctx, egui::PointerButton::Secondary, off);
    assert_eq!(bounds(&app), Some((4.0, 8.0)));
    let on = at(&mut app, &ctx, 6.0);
    click_with(&mut app, &ctx, egui::PointerButton::Secondary, on);
    assert_eq!(bounds(&app), None);
    assert_eq!(
        app.transport_start.start_beat, 4.0,
        "the start position stays"
    );
    assert_eq!(app.undo.undo_stack.len(), 1);
    app.undo();
    assert_eq!(bounds(&app), Some((4.0, 8.0)));
}

/// Every filled rect painted this frame, by colour.
fn rect_fills(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::Color32)> {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(r) => Some((r.rect, r.fill)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_band_and_the_lane_tint_are_painted_in_the_playhead_derived_colours() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    let probe = layout(&mut app, &ctx);
    let output = frame_at(
        &mut app,
        &ctx,
        now(&ctx) + 1.0,
        egui::Modifiers::NONE,
        Vec::new(),
    );
    let colors = crate::theme::loop_range_colors();
    assert_eq!(
        colors,
        crate::theme::LoopRangeColors::from_playhead(crate::theme::palette().playhead)
    );
    let view = view_of(&app);
    let fills = rect_fills(&output);
    let spans = |fill| {
        fills
            .iter()
            .filter(|(_, f)| *f == fill)
            .map(|(r, _)| *r)
            .collect::<Vec<_>>()
    };
    let band = spans(colors.band);
    let ruler = probe.ruler;
    assert!(
        band.iter()
            .any(|r| close(r.left(), view.beat_to_x(ruler, 4.0))
                && close(r.right(), view.beat_to_x(ruler, 8.0))
                && r.top() <= ruler.top() + 0.5
                && r.bottom() >= ruler.bottom() - 0.5),
        "the band spans the range in the ruler: {band:?}"
    );
    let lane = probe.rows[0].1;
    let tint = spans(colors.tint);
    assert!(
        tint.iter()
            .any(|r| close(r.left(), view.beat_to_x(lane, 4.0))
                && close(r.right(), view.beat_to_x(lane, 8.0))
                && close(r.top(), lane.top())),
        "the tint spans the range across the lane: {tint:?}"
    );

    // Without a range, neither.
    app.song_loop.range = None;
    let output = frame_at(
        &mut app,
        &ctx,
        now(&ctx) + 1.0,
        egui::Modifiers::NONE,
        Vec::new(),
    );
    let fills = rect_fills(&output);
    assert!(!fills
        .iter()
        .any(|(_, f)| *f == colors.band || *f == colors.tint));
}

#[test]
fn the_range_colours_follow_the_playhead_colour() {
    use crate::theme::LoopRangeColors;
    let red = LoopRangeColors::from_playhead(egui::Color32::from_rgb(255, 90, 90));
    let blue = LoopRangeColors::from_playhead(egui::Color32::from_rgb(40, 90, 255));
    assert_eq!(red.edge, egui::Color32::from_rgb(255, 90, 90));
    assert_ne!(red.band, blue.band);
    assert_ne!(red.tint, blue.tint);
    // Faint washes of it: translucent, the tint fainter than the band.
    assert!(red.tint.a() < red.band.a() && red.band.a() < 255);
}

#[test]
fn the_range_edges_show_the_clips_resize_cursor() {
    let (mut app, _driver, ctx) = app();
    with_range(&mut app, 4.0, 8.0);
    let ruler = layout(&mut app, &ctx).ruler;
    let view = view_of(&app);
    let mut cursor_at = |beat: f32, nudge: f32| {
        let pos = egui::pos2(view.beat_to_x(ruler, beat) + nudge, ruler.center().y);
        let t = now(&ctx) + 0.1;
        frame_at(
            &mut app,
            &ctx,
            t,
            egui::Modifiers::NONE,
            vec![egui::Event::PointerMoved(pos)],
        );
        let t = now(&ctx) + 0.1;
        frame_at(&mut app, &ctx, t, egui::Modifiers::NONE, Vec::new())
            .platform_output
            .cursor_icon
    };
    assert_eq!(cursor_at(8.0, -1.5), egui::CursorIcon::ResizeHorizontal);
    assert_eq!(cursor_at(4.0, 1.5), egui::CursorIcon::ResizeHorizontal);
    assert_eq!(cursor_at(6.0, 0.0), egui::CursorIcon::Default);
}
