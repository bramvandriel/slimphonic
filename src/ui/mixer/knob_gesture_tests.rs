use super::*;
use crate::InstrumentKind;

pub(super) fn run(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: f64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 800.0),
        )),
        time: Some(time),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| app.draw_mixer(ui))
}

pub(super) fn button(pos: egui::Pos2, pressed: bool, which: egui::PointerButton) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: which,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(super) const LEFT: egui::PointerButton = egui::PointerButton::Primary;

/// Two Bus tracks, the first selected, the project saved: an app that reads "saved".
fn rig() -> (egui::Context, SlimphonicApp) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.add_track(InstrumentKind::Bus);
    app.add_track(InstrumentKind::Bus);
    app.select_track(0);
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    for k in 0..3 {
        run(&mut app, &ctx, k as f64 * 0.01, Vec::new());
    }
    app.undo.undo_stack.clear();
    (ctx, app)
}

pub(super) fn rect_of(ctx: &egui::Context, id: egui::Id) -> egui::Rect {
    ctx.data(|d| d.get_temp::<egui::Rect>(id.with("test_rect")))
        .expect("the knob was drawn")
}

fn volume(app: &SlimphonicApp, i: usize) -> f32 {
    parameters::track_volume(&app.tracks[i]).get()
}

/// Press on `start`, drag `steps` frames of 5 px upward, release; ends 0.5 s after `t`.
pub(super) fn drag(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    t: f64,
    start: egui::Pos2,
    steps: u32,
) {
    run(
        app,
        ctx,
        t,
        vec![egui::Event::PointerMoved(start), button(start, true, LEFT)],
    );
    let mut pos = start;
    for k in 1..=steps {
        pos.y -= 5.0;
        run(
            app,
            ctx,
            t + k as f64 * 0.02,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    run(app, ctx, t + 0.4, vec![button(pos, false, LEFT)]);
    run(app, ctx, t + 0.5, Vec::new());
}

fn assert_one_unsaved_step(app: &SlimphonicApp) {
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert!(app.has_unsaved_work());
}

#[test]
fn a_knob_drag_is_one_step() {
    let (ctx, mut app) = rig();
    let start = volume(&app, 1);
    app.mark_saved();
    let at = rect_of(&ctx, egui::Id::new(("mixer_vol", 1))).center();
    drag(&mut app, &ctx, 1.0, at, 8);
    let moved = volume(&app, 1);
    assert_ne!(moved, start);
    assert_one_unsaved_step(&app);
    app.undo();
    assert_eq!(volume(&app, 1), start);
    app.redo();
    assert_eq!(volume(&app, 1), moved);
}

#[test]
fn a_wheel_run_is_one_step() {
    let (ctx, mut app) = rig();
    let start = volume(&app, 1);
    app.mark_saved();
    let at = rect_of(&ctx, egui::Id::new(("mixer_vol", 1))).center();
    run(&mut app, &ctx, 1.0, vec![egui::Event::PointerMoved(at)]);
    let notch = |app: &mut SlimphonicApp, t: f64| {
        let event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, 30.0),
            modifiers: egui::Modifiers::NONE,
        };
        run(app, &ctx, t, vec![event]);
    };
    for k in 0..4 {
        notch(&mut app, 1.1 + k as f64 * 0.1);
    }
    assert_ne!(volume(&app, 1), start);
    assert_one_unsaved_step(&app);
    notch(&mut app, 3.0);
    assert_eq!(
        app.undo.undo_stack.len(),
        2,
        "a notch after the settle time"
    );
    app.undo();
    app.undo();
    assert_eq!(volume(&app, 1), start);
}

#[test]
fn the_master_chart_spans_the_knobs_and_the_connector() {
    let (ctx, _app) = rig();
    let chart = rect_of(&ctx, egui::Id::new("master_chart"));
    let pan = rect_of(&ctx, egui::Id::new("master_pan"));
    let connector = rect_of(&ctx, egui::Id::new("master_endpoint"));
    assert_eq!(chart.min.x, pan.min.x, "from the Pan knob");
    assert_eq!(
        chart.max.x, connector.max.x,
        "to the connector's right edge"
    );
}

#[test]
fn a_double_click_reset_is_one_step() {
    let (ctx, mut app) = rig();
    app.master_volume = 40.0;
    app.mark_saved();
    let at = rect_of(&ctx, egui::Id::new("master_vol")).center();
    run(
        &mut app,
        &ctx,
        1.0,
        vec![egui::Event::PointerMoved(at), button(at, true, LEFT)],
    );
    run(&mut app, &ctx, 1.05, vec![button(at, false, LEFT)]);
    run(&mut app, &ctx, 1.1, vec![button(at, true, LEFT)]);
    run(&mut app, &ctx, 1.15, vec![button(at, false, LEFT)]);
    run(&mut app, &ctx, 1.6, Vec::new());
    assert_eq!(app.master_volume, crate::DEFAULT_VOLUME);
    assert_one_unsaved_step(&app);
    app.undo();
    assert_eq!(app.master_volume, 40.0);
}

#[test]
fn a_typed_knob_value_is_one_step() {
    let (ctx, mut app) = rig();
    let start = app.master_volume;
    app.mark_saved();
    let id = egui::Id::new("master_vol");
    let at = rect_of(&ctx, id).center();
    let secondary = egui::PointerButton::Secondary;
    run(
        &mut app,
        &ctx,
        1.0,
        vec![egui::Event::PointerMoved(at), button(at, true, secondary)],
    );
    run(&mut app, &ctx, 1.1, vec![button(at, false, secondary)]);
    run(&mut app, &ctx, 1.2, Vec::new());
    ctx.data_mut(|d| d.insert_temp(id.with("buf"), "30".to_string()));
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    run(&mut app, &ctx, 1.3, vec![enter]);
    run(&mut app, &ctx, 1.4, Vec::new());
    assert_ne!(app.master_volume, start);
    assert_one_unsaved_step(&app);
    app.undo();
    assert_eq!(app.master_volume, start);
}

#[test]
fn an_edge_gain_drag_is_one_step() {
    let (ctx, mut app) = rig();
    let b_id = app.tracks[1].id;
    app.tracks[0].route_targets.clear();
    app.tracks[0].route_targets.push(RouteEdge {
        target: RouteTarget::Track(b_id),
        gain: 50.0,
    });
    app.select_track(0);
    for k in 0..3 {
        run(&mut app, &ctx, 0.5 + k as f64 * 0.01, Vec::new());
    }
    app.mark_saved();
    let at = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .and_then(|m| m.get(&b_id).map(|p| p.input))
        .expect("the endpoint was drawn");
    drag(&mut app, &ctx, 1.0, at, 6);
    let gain = app.tracks[0].route_targets[0].gain;
    assert!(gain > 50.0, "the drag raised the send gain: {gain}");
    assert_one_unsaved_step(&app);
    app.undo();
    assert_eq!(app.tracks[0].route_targets[0].gain, 50.0);
}

#[test]
fn a_master_volume_drag_is_one_step() {
    let (ctx, mut app) = rig();
    let start = app.master_volume;
    app.mark_saved();
    let at = rect_of(&ctx, egui::Id::new("master_vol")).center();
    drag(&mut app, &ctx, 1.0, at, 8);
    let moved = app.master_volume;
    assert_ne!(moved, start);
    assert_one_unsaved_step(&app);
    app.undo();
    assert_eq!(app.master_volume, start);
    app.redo();
    assert_eq!(app.master_volume, moved);
}

fn click(app: &mut SlimphonicApp, ctx: &egui::Context, t: f64, at: egui::Pos2) {
    run(
        app,
        ctx,
        t,
        vec![egui::Event::PointerMoved(at), button(at, true, LEFT)],
    );
    run(app, ctx, t + 0.05, vec![button(at, false, LEFT)]);
}

#[test]
fn a_double_click_resets_a_mixer_strip_knob() {
    let (ctx, mut app) = rig();
    let default = volume(&app, 1);
    let at = rect_of(&ctx, egui::Id::new(("mixer_vol", 1))).center();
    drag(&mut app, &ctx, 1.0, at, 8);
    assert_ne!(volume(&app, 1), default);
    app.undo.undo_stack.clear();
    app.mark_saved();
    click(&mut app, &ctx, 2.0, at);
    click(&mut app, &ctx, 2.1, at);
    run(&mut app, &ctx, 2.6, Vec::new());
    assert_eq!(volume(&app, 1), default);
    assert_one_unsaved_step(&app);
}

#[test]
fn a_right_click_opens_the_value_box_of_a_mixer_strip_knob() {
    let (ctx, mut app) = rig();
    let id = egui::Id::new(("mixer_vol", 1));
    let at = rect_of(&ctx, id).center();
    let secondary = egui::PointerButton::Secondary;
    run(
        &mut app,
        &ctx,
        1.0,
        vec![egui::Event::PointerMoved(at), button(at, true, secondary)],
    );
    run(&mut app, &ctx, 1.1, vec![button(at, false, secondary)]);
    run(&mut app, &ctx, 1.2, Vec::new());
    let typing = ctx.data(|d| d.get_temp::<String>(id.with("buf"))).is_some();
    assert!(typing, "the value box is open");
}

fn row_of(ctx: &egui::Context, track_id: u64) -> egui::Rect {
    ctx.data(|d| d.get_temp::<Vec<(u64, egui::Rect)>>(egui::Id::new(ROWS_PROBE_ID)))
        .and_then(|rows| rows.iter().find(|(id, _)| *id == track_id).map(|(_, r)| *r))
        .expect("the row was drawn")
}

#[test]
fn a_click_on_an_empty_mixer_row_still_selects_the_track() {
    let (ctx, mut app) = rig();
    let id = app.tracks[1].id;
    let row = row_of(&ctx, id);
    click(&mut app, &ctx, 1.0, row.left_top() + egui::vec2(2.0, 2.0));
    run(&mut app, &ctx, 1.2, Vec::new());
    assert_eq!(app.selection.track_ids(), &[id]);
}

fn endpoint_of(ctx: &egui::Context, id: u64) -> ConnectorPos {
    ctx.data(|d| {
        d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(ENDPOINT_PROBE_ID))
    })
    .and_then(|m| m.get(&id).copied())
    .expect("the endpoint was drawn")
}

/// The cables of a track scrolled out at the top end at the rows' top edge (Bram,
/// 2026-12-19): nothing of them, handle and eraser included, is left over the menus.
#[test]
fn a_scrolled_out_track_s_cables_stay_under_the_mixer_heading() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    for _ in 0..40 {
        app.add_track(InstrumentKind::Bus);
    }
    let (source, near) = (app.tracks[0].id, app.tracks[1].id);
    app.tracks[0].route_targets = vec![RouteEdge {
        target: RouteTarget::Track(near),
        gain: 100.0,
    }];
    app.select_track(0);
    run(&mut app, &ctx, 4.0, Vec::new());
    // Scrolled until both ends sit in the Mixer's heading, still inside the window.
    let rows_top = endpoint_of(&ctx, source).input.y - KNOB_SIZE;
    app.tracks_view.tracks_scroll_y = endpoint_of(&ctx, near).input.y - 20.0;
    run(&mut app, &ctx, 4.0, Vec::new());
    let drawn = run(&mut app, &ctx, 4.0, Vec::new());
    let (from, to) = (
        endpoint_of(&ctx, source).output.unwrap(),
        endpoint_of(&ctx, near).input,
    );
    assert!((0.0..rows_top - 20.0).contains(&to.y), "{to:?}, {rows_top}");
    let nub = drawn.shapes.iter().find(|s| {
        matches!(&s.shape, egui::Shape::Circle(c) if c.center == to && c.fill == egui::Color32::WHITE)
    });
    assert!(
        nub.is_none_or(|s| !s.clip_rect.contains(to)),
        "over the menus"
    );
    let belly = rope_belly(rope_bezier(from, to, 0.0, 1400.0));
    let layer = ctx.layer_id_at(belly).map(|l| l.order);
    assert_ne!(layer, Some(crate::ui::widgets::CABLE_ORDER), "the handle");
    app.eraser_stroke = Some((belly, belly));
    run(&mut app, &ctx, 4.0, Vec::new());
    assert_eq!(app.tracks[0].route_targets.len(), 1, "the eraser");
}

/// Pulls a cable from track 0's OUT onto track 1's row.
fn pull_cable(app: &mut SlimphonicApp, ctx: &egui::Context) {
    let from = endpoint_of(ctx, app.tracks[0].id).output.expect("OUT");
    let to = row_of(ctx, app.tracks[1].id).center();
    drag_between(app, ctx, from, to);
}

/// Presses on `from`, moves to `to` in four frames, releases there.
fn drag_between(app: &mut SlimphonicApp, ctx: &egui::Context, from: egui::Pos2, to: egui::Pos2) {
    drag_between_by(app, ctx, from, to, LEFT);
}

fn drag_between_by(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    from: egui::Pos2,
    to: egui::Pos2,
    by: egui::PointerButton,
) {
    run(
        app,
        ctx,
        1.0,
        vec![egui::Event::PointerMoved(from), button(from, true, by)],
    );
    for k in 1..=4 {
        let pos = from + (to - from) * (k as f32 / 4.0);
        run(
            app,
            ctx,
            1.0 + k as f64 * 0.03,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    run(app, ctx, 1.3, vec![button(to, false, by)]);
    run(app, ctx, 1.5, Vec::new());
}

/// Three Bus tracks with only the given routes (none to Master), track 0 selected.
fn routed_rig(routes: &[(usize, usize, f32)]) -> (egui::Context, SlimphonicApp) {
    let (ctx, mut app) = rig();
    app.add_track(InstrumentKind::Bus);
    for track in &mut app.tracks {
        track.route_targets.clear();
    }
    for &(from, to, gain) in routes {
        let target = RouteTarget::Track(app.tracks[to].id);
        app.tracks[from]
            .route_targets
            .push(RouteEdge { target, gain });
    }
    app.select_track(0);
    for k in 0..3 {
        run(&mut app, &ctx, 0.5 + k as f64 * 0.01, Vec::new());
    }
    app.undo.undo_stack.clear();
    (ctx, app)
}

#[test]
fn the_connector_pair_is_as_tall_as_the_knobs_and_centred_with_them() {
    let (ctx, app) = rig();
    let pair = endpoint_of(&ctx, app.tracks[0].id);
    let (input, output) = (pair.input, pair.output.expect("OUT"));
    let height = output.y - input.y + CONNECTOR_DIAMETER;
    assert!((height - KNOB_SIZE).abs() <= 0.5, "height {height}");
    let pan = ctx
        .read_response(egui::Id::new(("mixer_pan", 0_usize)))
        .expect("the pan knob was drawn")
        .rect;
    assert!(((input.y + output.y) / 2.0 - pan.center().y).abs() <= 0.5);
    assert!(input.y < output.y, "IN above OUT");
}

#[test]
fn a_pull_from_the_in_circle_starts_the_cable_at_out() {
    let (ctx, mut app) = routed_rig(&[]);
    let from = endpoint_of(&ctx, app.tracks[0].id).input;
    let to = row_of(&ctx, app.tracks[1].id).center();
    drag_between(&mut app, &ctx, from, to);
    let b = app.tracks[1].id;
    assert!(app.routes_between(app.tracks[0].id, RouteTarget::Track(b)));
}

#[test]
fn an_output_bus_cable_dropped_on_anything_but_an_input_bus_says_so() {
    use crate::app_bus_hardware::{BusHardware, HardwareKind};
    let (ctx, mut app) = routed_rig(&[]);
    app.tracks[0].set_hardware(Some(BusHardware::new(HardwareKind::Output)));
    run(&mut app, &ctx, 0.6, Vec::new());
    let from = endpoint_of(&ctx, app.tracks[0].id).output.expect("OUT");
    // A plain Bus.
    let to = row_of(&ctx, app.tracks[1].id).center();
    drag_between(&mut app, &ctx, from, to);
    assert_eq!(app.status.text(), Some(OUTPUT_DROP_REFUSED));
    let b = app.tracks[1].id;
    assert!(!app.routes_between(app.tracks[0].id, RouteTarget::Track(b)));
    // An Input Bus takes it, with no refusal.
    let (ctx, mut app) = routed_rig(&[]);
    app.tracks[0].set_hardware(Some(BusHardware::new(HardwareKind::Output)));
    app.tracks[1].set_hardware(Some(BusHardware::new(HardwareKind::Input)));
    run(&mut app, &ctx, 0.6, Vec::new());
    let from = endpoint_of(&ctx, app.tracks[0].id).output.expect("OUT");
    let to = row_of(&ctx, app.tracks[1].id).center();
    drag_between(&mut app, &ctx, from, to);
    assert_ne!(app.status.text(), Some(OUTPUT_DROP_REFUSED));
    assert_eq!(app.tracks[1].returns_from, Some(app.tracks[0].id));
}

#[test]
fn a_drag_on_an_in_with_a_needle_turns_the_gain_and_pulls_no_cable() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    let from = endpoint_of(&ctx, app.tracks[1].id).input;
    let to = row_of(&ctx, app.tracks[2].id).center();
    drag_between(&mut app, &ctx, from, to);
    let (b, c) = (app.tracks[1].id, app.tracks[2].id);
    assert!(!app.routes_between(b, RouteTarget::Track(c)), "no cable");
    let gain = app.tracks[0].route_targets[0].gain;
    assert!(gain < 50.0, "dragging down lowered the gain: {gain}");
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    drag_between(&mut app, &ctx, from, from + egui::vec2(40.0, 0.0));
    let gain = app.tracks[0].route_targets[0].gain;
    assert!(gain > 50.0, "dragging right raised the gain: {gain}");
}

#[test]
fn a_right_or_middle_drag_on_a_connector_pulls_no_cable_and_turns_no_gain() {
    for by in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
        let (b, c) = (app.tracks[1].id, app.tracks[2].id);
        let to = row_of(&ctx, c).center();
        let input = endpoint_of(&ctx, b).input;
        drag_between_by(&mut app, &ctx, input, to, by);
        assert_eq!(
            app.tracks[0].route_targets[0].gain, 50.0,
            "{by:?}: gain kept"
        );
        let out = endpoint_of(&ctx, b).output.expect("OUT");
        drag_between_by(&mut app, &ctx, out, to, by);
        assert!(
            !app.routes_between(b, RouteTarget::Track(c)),
            "{by:?}: no cable"
        );
    }
}

#[test]
fn a_row_receiving_from_the_focus_track_can_pull_a_cable_from_out() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    let from = endpoint_of(&ctx, app.tracks[1].id).output.expect("OUT");
    let to = row_of(&ctx, app.tracks[2].id).center();
    drag_between(&mut app, &ctx, from, to);
    let (b, c) = (app.tracks[1].id, app.tracks[2].id);
    assert!(app.routes_between(b, RouteTarget::Track(c)));
    assert_eq!(
        app.tracks[0].route_targets[0].gain, 50.0,
        "the needle stayed"
    );
}

/// What the ropes drew for `focus` before the view: its own cables, then the tracks whose
/// stored cables reach it.
fn stored_rope_sources(app: &SlimphonicApp, focus: u64) -> Vec<(u64, Option<RouteTarget>)> {
    let into = RouteTarget::Track(focus);
    let mut sources = vec![(focus, None)];
    for t in app.tracks.iter().filter(|t| t.id != focus) {
        if t.route_targets.iter().any(|e| e.target == into) {
            sources.push((t.id, Some(into)));
        }
    }
    sources
}

#[test]
fn the_mixer_draws_the_resolved_cables() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (0, 2, 80.0), (2, 1, 100.0)]);
    for focus in 0..3 {
        app.select_track(focus);
        let id = app.tracks[focus].id;
        let drawn: Vec<_> = {
            app.rope_sources(&app.routing_view(), Some(id), 0.0)
                .into_iter()
                .map(|r| (r.source_id, r.only))
                .collect()
        };
        assert_eq!(drawn, stored_rope_sources(&app, id), "focus {focus}");
        let expected: usize = app
            .tracks
            .iter()
            .map(|t| {
                let into = t.id != id
                    && t.route_targets
                        .iter()
                        .any(|e| e.target == RouteTarget::Track(id));
                let own = if t.id == id { t.route_targets.len() } else { 0 };
                own + usize::from(into)
            })
            .sum();
        run(&mut app, &ctx, 2.0 + focus as f64, Vec::new());
        let plugs = shapes_of(&mut app, &ctx)
            .iter()
            .filter(|s| matches!(s, egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE && c.radius <= KNOB_SIZE * 0.12))
            .count();
        assert_eq!(plugs, expected, "focus {focus}");
    }
    for t in &app.tracks {
        assert_eq!(app.routing_view().routes_of(t.id), &t.route_targets[..]);
    }
}

/// Three Bus tracks cabled in a ring: the cable leaving the highest id is cut. That track.
fn looped_rig() -> (egui::Context, SlimphonicApp, usize) {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (1, 2, 60.0), (2, 0, 70.0)]);
    let cut = (0..3).max_by_key(|&i| app.tracks[i].id).expect("tracks");
    app.select_track(cut);
    for k in 0..3 {
        run(&mut app, &ctx, 3.0 + k as f64 * 0.01, Vec::new());
    }
    (ctx, app, cut)
}

/// How many rope meshes one frame paints in the warning colour: the stubs.
fn stubs_drawn(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    let warn = ctx.global_style().visuals.warn_fg_color;
    shapes_of(app, ctx)
        .iter()
        .filter(|s| matches!(s, egui::Shape::Mesh(m) if m.vertices.iter().any(|v| v.color == warn)))
        .count()
}

/// How many white plug nubs sit exactly at `at` in one frame.
fn nubs_at(app: &mut SlimphonicApp, ctx: &egui::Context, at: egui::Pos2) -> usize {
    shapes_of(app, ctx)
        .iter()
        .filter(|s| matches!(s, egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE && c.center.distance(at) < 0.5))
        .count()
}

/// The id the cut track's cable points at.
fn cut_target(app: &SlimphonicApp, cut: usize) -> u64 {
    match app.tracks[cut].route_targets[0].target {
        RouteTarget::Track(id) => id,
        RouteTarget::Master => unreachable!("a ring of Buses"),
    }
}

#[test]
fn a_cable_cut_as_a_loop_is_drawn_as_a_stub_with_its_reason() {
    let (ctx, mut app, cut) = looped_rig();
    assert_eq!(
        app.tracks[cut].route_targets.len(),
        1,
        "the cable stays stored"
    );
    assert!(app.routing_view().routes_of(app.tracks[cut].id).is_empty());
    let target = cut_target(&app, cut);
    let id = app.tracks[cut].id;
    assert_eq!(
        app.routing_view().cut_cables(id, None),
        vec![(target, "would close a loop".to_string())]
    );
    assert_eq!(stubs_drawn(&mut app, &ctx), 1);
    let warn = ctx.global_style().visuals.warn_fg_color;
    let out = endpoint_of(&ctx, id).output.expect("OUT");
    let shapes = shapes_of(&mut app, &ctx);
    assert_eq!(mark(&shapes, out), Mark::Filled(warn), "the stub leaves it");
    // The cut cable is no rope: nothing plugs into its target's IN.
    let target_in = endpoint_of(&ctx, target).input;
    assert_eq!(
        nubs_at(&mut app, &ctx, target_in),
        0,
        "no rope to the target"
    );
    // A track that neither holds nor receives the cut cable draws no stub.
    let other = (0..3)
        .find(|&i| i != cut && app.tracks[i].id != target)
        .expect("the third track");
    app.select_track(other);
    run(&mut app, &ctx, 4.1, Vec::new());
    assert_eq!(stubs_drawn(&mut app, &ctx), 0);
}

#[test]
fn a_cut_cable_shows_on_its_target_too() {
    let (ctx, mut app, cut) = looped_rig();
    let target = cut_target(&app, cut);
    app.select_track(app.tracks.iter().position(|t| t.id == target).unwrap());
    run(&mut app, &ctx, 4.0, Vec::new());
    assert_eq!(stubs_drawn(&mut app, &ctx), 1);
    let input = endpoint_of(&ctx, target).input;
    let shapes = shapes_of(&mut app, &ctx);
    assert_eq!(
        mark(&shapes, input),
        Mark::Empty,
        "the stub's plug is on it"
    );
}

/// Where the first stub of the cut track is drawn, and a point on it.
fn stub_point(ctx: &egui::Context, app: &SlimphonicApp, cut: usize) -> egui::Pos2 {
    let from = endpoint_of(ctx, app.tracks[cut].id).output.expect("OUT");
    let to = from + egui::vec2(STUB_LENGTH, STUB_STEP);
    sample_cubic_bezier(rope_bezier(from, to, 0.0, 1400.0), 2)[1]
}

#[test]
fn the_eraser_removes_a_cut_cable() {
    let (ctx, mut app, cut) = looped_rig();
    let at = stub_point(&ctx, &app, cut);
    app.eraser_stroke = Some((at, at));
    run(&mut app, &ctx, 4.0, Vec::new());
    assert!(
        app.tracks[cut].route_targets.is_empty(),
        "the stored cable went"
    );
    app.undo();
    assert_eq!(
        app.tracks[cut].route_targets.len(),
        1,
        "undo brings it back"
    );
}

#[test]
fn the_stub_hover_takes_no_click() {
    let (ctx, mut app, cut) = looped_rig();
    let at = stub_point(&ctx, &app, cut);
    run(&mut app, &ctx, 4.0, vec![egui::Event::PointerMoved(at)]);
    run(&mut app, &ctx, 4.1, vec![egui::Event::PointerMoved(at)]);
    let top = ctx.layer_id_at(at);
    assert!(
        top.is_none_or(
            |l| l.order != egui::Order::Tooltip && l.order != crate::ui::widgets::CABLE_ORDER
        ),
        "nothing of the stub's sits under the pointer: {top:?}"
    );
}

#[test]
fn drawing_a_cable_that_is_stored_but_cut_says_why() {
    let (_ctx, mut app, cut) = looped_rig();
    let (id, target) = (app.tracks[cut].id, cut_target(&app, cut));
    app.draw_rope(id, RouteTarget::Track(target), 100.0);
    assert_eq!(
        app.status.text(),
        Some("That cable is stored but not in effect: would close a loop.")
    );
    assert_eq!(
        app.tracks[cut].route_targets.len(),
        1,
        "still the one stored"
    );
}

#[test]
fn a_picker_connect_over_a_cut_cable_says_nothing() {
    let (_ctx, mut app, cut) = looped_rig();
    let (id, target) = (app.tracks[cut].id, cut_target(&app, cut));
    app.status.take();
    assert!(!app.connect_route(id, RouteTarget::Track(target), 0.0));
    assert_eq!(app.status.text(), None);
}

#[test]
fn dragging_a_cables_gain_writes_the_stored_edge() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    let (a, b) = (app.tracks[0].id, app.tracks[1].id);
    let from = endpoint_of(&ctx, b).input;
    let to = row_of(&ctx, app.tracks[2].id).center();
    drag_between(&mut app, &ctx, from, to);
    let stored = app.tracks[0].route_targets.clone();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].gain < 50.0, "the stored edge took the drag");
    assert_eq!(stored[0].target, RouteTarget::Track(b));
    assert_eq!(
        app.routing_view().routes_of(a),
        &stored[..],
        "and the view follows"
    );
}

#[test]
fn a_gain_drag_beside_a_cut_cable_writes_only_the_cable_in_effect() {
    // Track 2 closes the ring 0 -> 1 -> 2 -> 0 (its cable to 0 is cut) and also feeds 3.
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (1, 2, 60.0), (2, 0, 70.0)]);
    app.add_track(InstrumentKind::Bus);
    app.tracks[3].route_targets.clear();
    let (two, zero, three) = (app.tracks[2].id, app.tracks[0].id, app.tracks[3].id);
    assert!(app.connect_route(two, RouteTarget::Track(three), 50.0));
    app.select_track(2);
    for k in 0..3 {
        run(&mut app, &ctx, 0.9 + k as f64 * 0.01, Vec::new());
    }
    let cut = app.tracks[2]
        .route_targets
        .iter()
        .position(|e| e.target == RouteTarget::Track(zero))
        .expect("the cut cable is stored");
    let from = endpoint_of(&ctx, three).input;
    let to = row_of(&ctx, app.tracks[1].id).center();
    drag_between(&mut app, &ctx, from, to);
    let edges = &app.tracks[2].route_targets;
    assert_eq!(edges.len(), 2);
    assert!(edges
        .iter()
        .any(|e| e.target == RouteTarget::Track(three) && e.gain != 50.0));
    assert_eq!(edges[cut].gain, 70.0, "the stub is untouched");
}

/// Every shape painted in one frame, groups flattened.
fn shapes_of(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Shape> {
    fn flatten(shape: egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(inner) => inner.into_iter().for_each(|s| flatten(s, out)),
            other => out.push(other),
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 800.0),
        )),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_mixer(ui));
    let mut shapes = Vec::new();
    for clipped in output.shapes {
        flatten(clipped.shape, &mut shapes);
    }
    shapes
}

/// The line segments painted inside the connector circle at `centre`: a chevron is
/// two, a needle one.
fn lines_in_circle(shapes: &[egui::Shape], centre: egui::Pos2) -> usize {
    let inside = |p: egui::Pos2| p.distance(centre) <= CONNECTOR_DIAMETER / 2.0;
    shapes
        .iter()
        .filter(|s| match s {
            egui::Shape::LineSegment { points, .. } => points.iter().all(|&p| inside(p)),
            _ => false,
        })
        .count()
}

/// What one connector shows: its chevron, the gain needle, nothing (a cable's plug sits on
/// it) or a fill in the colour of the cable leaving it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Chevron,
    Needle,
    Empty,
    Filled(egui::Color32),
}

fn mark(shapes: &[egui::Shape], centre: egui::Pos2) -> Mark {
    match (fill_at(shapes, centre), lines_in_circle(shapes, centre)) {
        (Some(colour), 0) => Mark::Filled(colour),
        (None, 0) => Mark::Empty,
        (None, 1) => Mark::Needle,
        (None, 2) => Mark::Chevron,
        other => panic!("a fill and lines at {centre:?}: {other:?}"),
    }
}

/// Every strip's (IN, OUT) marks, then Master's IN.
fn marks(app: &mut SlimphonicApp, ctx: &egui::Context) -> (Vec<(Mark, Mark)>, Mark) {
    let shapes = shapes_of(app, ctx);
    let strips = app
        .tracks
        .iter()
        .map(|t| {
            let at = endpoint_of(ctx, t.id);
            let out = at.output.expect("OUT");
            (mark(&shapes, at.input), mark(&shapes, out))
        })
        .collect();
    let master = ctx
        .data(|d| d.get_temp::<Option<ConnectorPos>>(egui::Id::new(MASTER_ENDPOINT_PROBE_ID)))
        .flatten()
        .expect("Master's connector");
    (strips, mark(&shapes, master.input))
}

#[test]
fn a_connector_shows_its_mark_unless_a_cable_is_drawn_at_it() {
    use Mark::{Chevron, Empty, Needle};
    // 0 into 1, 2 into 0, 1 into 3, 3 into Master.
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (2, 0, 100.0)]);
    app.add_track(InstrumentKind::Bus);
    let ids: Vec<u64> = app.tracks.iter().map(|t| t.id).collect();
    app.tracks[3].route_targets = vec![RouteEdge {
        target: RouteTarget::Master,
        gain: 100.0,
    }];
    app.tracks[1].route_targets.push(RouteEdge {
        target: RouteTarget::Track(ids[3]),
        gain: 100.0,
    });
    let fills: Vec<Mark> = (app.tracks.iter())
        .map(|t| Mark::Filled(track_color(t)))
        .collect();

    app.select_track(0);
    run(&mut app, &ctx, 0.9, Vec::new());
    let focus_0 = vec![
        (Empty, fills[0]),
        (Needle, Chevron),
        (Chevron, fills[2]),
        (Chevron, Chevron),
    ];
    assert_eq!(marks(&mut app, &ctx), (focus_0.clone(), Chevron));

    // A cable being pulled leaves a free OUT.
    app.dragging = Some(DragPayload::RouteConnection {
        source_track_id: ids[3],
    });
    assert_eq!(marks(&mut app, &ctx).0[3].1, fills[3]);
    app.dragging = None;
    // Pulling moved the focus to its source.
    app.select_track(0);

    // A just-pulled cable is drawn whatever the focus: its plug takes Master's mark.
    app.show_new_rope(ids[3], RouteTarget::Master);
    let (strips, master) = marks(&mut app, &ctx);
    assert_eq!((strips[3].1, master), (fills[3], Empty));
    app.new_rope = None;

    app.select_track(3);
    run(&mut app, &ctx, 1.0, Vec::new());
    let focus_3 = vec![
        (Chevron, Chevron),
        (Chevron, fills[1]),
        (Chevron, Chevron),
        (Empty, fills[3]),
    ];
    assert_eq!(marks(&mut app, &ctx), (focus_3, Needle));

    // A Collapsed target has no connector, so no cable is drawn to it.
    app.select_track(0);
    app.tracks[1].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    run(&mut app, &ctx, 1.1, Vec::new());
    let shapes = shapes_of(&mut app, &ctx);
    let out = endpoint_of(&ctx, ids[0]).output.expect("OUT");
    assert_eq!(mark(&shapes, out), Chevron);
}

#[test]
fn the_selected_track_in_shows_no_needle() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    let receiving = endpoint_of(&ctx, app.tracks[1].id).input;
    let shapes = shapes_of(&mut app, &ctx);
    assert_eq!(
        lines_in_circle(&shapes, receiving),
        1,
        "the receiver: a needle"
    );
    app.select_track(1);
    let shapes = shapes_of(&mut app, &ctx);
    let receiving = endpoint_of(&ctx, app.tracks[1].id).input;
    assert_eq!(
        lines_in_circle(&shapes, receiving),
        0,
        "the focus: no needle"
    );
}

#[test]
fn no_connector_draws_an_arc() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (2, 1, 100.0)]);
    let centres: Vec<egui::Pos2> = (0..3)
        .flat_map(|i| {
            let p = endpoint_of(&ctx, app.tracks[i].id);
            [Some(p.input), p.output]
        })
        .flatten()
        .collect();
    let shapes = shapes_of(&mut app, &ctx);
    let near = |p: &egui::Pos2| centres.iter().any(|c| c.distance(*p) <= CONNECTOR_DIAMETER);
    assert!(!shapes.iter().any(|s| match s {
        egui::Shape::Path(path) => path.points.iter().any(near),
        _ => false,
    }));
}

#[test]
fn a_selected_track_draws_its_incoming_ropes_thinner() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0), (2, 1, 100.0)]);
    app.select_track(1);
    let plugs = rope_plug_radii(&mut app, &ctx);
    let to = endpoint_of(&ctx, app.tracks[1].id).input;
    let at_in: Vec<f32> = plugs
        .iter()
        .filter(|(c, _)| c.distance(to) < 0.5)
        .map(|(_, r)| *r)
        .collect();
    assert_eq!(at_in.len(), 2, "two ropes land on the selected IN");
    let full = KNOB_SIZE * 0.12;
    assert!(at_in
        .iter()
        .all(|&r| (r - full * RopeTaper::INCOMING.end).abs() < 1e-4));

    let pts = rope_bezier(egui::pos2(0.0, 0.0), egui::pos2(0.0, 100.0), 0.0, 1400.0);
    let (start, _) = rope_widths(pts, RopeTaper::INCOMING);
    let (standard, _) = rope_widths(pts, RopeTaper::STANDARD);
    assert!((start - standard * INCOMING_ROPE_WIDTH_SCALE).abs() < 1e-4);
}

/// A rope's width at its base and at its tip.
#[test]
fn the_drag_cable_settles_on_the_cursor_even_at_a_slow_frame_rate() {
    for dt in [1.0 / 120.0, 1.0 / 60.0, 1.0 / 30.0, 1.0 / 20.0] {
        let (mut pos, mut velocity) = (egui::pos2(0.0, 0.0), egui::Vec2::ZERO);
        let cursor = egui::pos2(400.0, 200.0);
        let mut worst = 0.0_f32;
        for frame in 0..200 {
            chase_cursor(&mut pos, &mut velocity, cursor, dt);
            if frame > 0 {
                worst = worst.max((pos - cursor).length());
            }
        }
        assert!((pos - cursor).length() < 0.5, "dt {dt}: ends at {pos:?}");
        assert!(
            worst <= (cursor - egui::Pos2::ZERO).length(),
            "dt {dt}: overshoots"
        );
    }
}

fn rope_widths(pts: [egui::Pos2; 4], taper: RopeTaper) -> (f32, f32) {
    let mesh = tapered_ribbon_mesh(pts, egui::Color32::WHITE, taper);
    let at = |i: usize| (mesh.vertices[i].pos - mesh.vertices[i + 1].pos).length();
    (at(0), at(mesh.vertices.len() - 2))
}

#[test]
fn the_selected_tracks_incoming_tips_thin_and_outgoing_bases_thicken() {
    let pts = rope_bezier(egui::pos2(0.0, 0.0), egui::pos2(0.0, 100.0), 0.0, 1400.0);
    let (base, tip) = rope_widths(pts, RopeTaper::STANDARD);
    let (in_base, in_tip) = rope_widths(pts, RopeTaper::INCOMING);
    let (out_base, out_tip) = rope_widths(pts, RopeTaper::OUTGOING);
    assert!(
        (in_base - base * INCOMING_ROPE_WIDTH_SCALE).abs() < 1e-4,
        "base as before"
    );
    assert!(
        (in_tip - tip * INCOMING_ROPE_WIDTH_SCALE * INCOMING_TIP_SCALE).abs() < 1e-4,
        "the tip is 25 % thinner"
    );
    assert!(
        (out_base - base * OUTGOING_BASE_SCALE).abs() < 1e-4,
        "the base is 30 % thicker"
    );
    assert!((out_tip - tip).abs() < 1e-4, "the tip as before");
}

/// The connector-sized circle filled in some colour at `centre`, if any (a rope's small
/// white plug nub is not a fill).
fn fill_at(shapes: &[egui::Shape], centre: egui::Pos2) -> Option<egui::Color32> {
    shapes.iter().find_map(|s| match s {
        egui::Shape::Circle(c)
            if c.center.distance(centre) < 0.5
                && c.radius > KNOB_SIZE * 0.12
                && c.fill != egui::Color32::TRANSPARENT =>
        {
            Some(c.fill)
        }
        _ => None,
    })
}

#[test]
fn the_cable_gain_needle_is_painted_after_the_ropes() {
    let (ctx, mut app) = routed_rig(&[(0, 1, 50.0)]);
    let from = endpoint_of(&ctx, app.tracks[0].id).output.expect("OUT");
    let receiving = endpoint_of(&ctx, app.tracks[1].id).input;
    let shapes = shapes_of(&mut app, &ctx);
    let rope = shapes
        .iter()
        .rposition(|s| match s {
            egui::Shape::Mesh(m) => m
                .vertices
                .first()
                .is_some_and(|v| v.pos.distance(from) < 4.0),
            _ => false,
        })
        .expect("the rope was painted");
    let needle = shapes
        .iter()
        .position(|s| match s {
            egui::Shape::LineSegment { points, .. } => points[0].distance(receiving) < 0.5,
            _ => false,
        })
        .expect("the needle was painted");
    assert!(needle > rope, "needle at {needle}, rope at {rope}");
}

/// Centre and radius of every white plug nub painted in one frame.
fn rope_plug_radii(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(egui::Pos2, f32)> {
    shapes_of(app, ctx)
        .into_iter()
        .filter_map(|s| match s {
            egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE => Some((c.center, c.radius)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_drawn_cable_is_one_step() {
    let (ctx, mut app) = rig();
    let b = app.tracks[1].id;
    app.tracks[0].route_targets.clear();
    app.mark_saved();
    pull_cable(&mut app, &ctx);
    assert!(app.routes_between(app.tracks[0].id, RouteTarget::Track(b)));
    assert_one_unsaved_step(&app);
    app.undo();
    assert!(!app.routes_between(app.tracks[0].id, RouteTarget::Track(b)));
}

#[test]
fn a_refused_cable_makes_no_step() {
    let (ctx, mut app) = rig();
    let (a, b) = (app.tracks[0].id, app.tracks[1].id);
    app.tracks[0].route_targets.clear();
    app.tracks[1].route_targets.clear();
    assert!(app.connect_route(b, RouteTarget::Track(a), 100.0));
    for k in 0..3 {
        run(&mut app, &ctx, 0.5 + k as f64 * 0.01, Vec::new());
    }
    app.mark_saved();
    pull_cable(&mut app, &ctx);
    assert!(!app.routes_between(a, RouteTarget::Track(b)));
    assert!(app.undo.undo_stack.is_empty());
    assert!(!app.has_unsaved_work());
}

/// An Output Bus (track 0, selected), an Input Bus (track 1) and a plain track (track 2).
fn hardware_rig() -> (egui::Context, SlimphonicApp) {
    use crate::app_bus_hardware::HardwareKind;
    use crate::ui::bus_window::BusAction;
    let (ctx, mut app) = rig();
    app.add_track(InstrumentKind::Bus);
    let (out, input) = (app.tracks[0].id, app.tracks[1].id);
    app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
    app.select_track(0);
    for k in 0..3 {
        run(&mut app, &ctx, 0.5 + k as f64 * 0.01, Vec::new());
    }
    app.undo.undo_stack.clear();
    (ctx, app)
}

/// The grey ribbons of hardware ropes and the white plug nubs painted in one frame.
fn hardware_rope_paint(app: &mut SlimphonicApp, ctx: &egui::Context) -> (usize, usize) {
    fn count(shape: &egui::Shape) -> (usize, usize) {
        match shape {
            egui::Shape::Vec(shapes) => shapes
                .iter()
                .map(count)
                .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1)),
            egui::Shape::Mesh(m)
                if !m.vertices.is_empty()
                    && m.vertices.iter().all(|v| v.color == HARDWARE_ROPE_GREY) =>
            {
                (1, 0)
            }
            egui::Shape::Circle(c)
                if c.fill == egui::Color32::WHITE && c.radius == KNOB_SIZE * 0.12 =>
            {
                (0, 1)
            }
            _ => (0, 0),
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 800.0),
        )),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_mixer(ui));
    output
        .shapes
        .iter()
        .map(|s| count(&s.shape))
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

#[test]
fn the_hardware_rope_is_a_plain_grey_ribbon() {
    let (ctx, mut app) = hardware_rig();
    let (out, input) = (app.tracks[0].id, app.tracks[1].id);
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let (ribbons, nubs) = hardware_rope_paint(&mut app, &ctx);
    assert_eq!(ribbons, 1, "Output Bus selected: one grey ribbon, no dots");
    assert_eq!(nubs, 1, "one plug nub");
    let ends = |app: &mut SlimphonicApp| {
        let shapes = shapes_of(app, &ctx);
        let from = endpoint_of(&ctx, out).output.expect("OUT");
        let to = endpoint_of(&ctx, input).input;
        (mark(&shapes, from), mark(&shapes, to))
    };
    let drawn = (Mark::Filled(HARDWARE_ROPE_GREY), Mark::Empty);
    assert_eq!(ends(&mut app), drawn);
    app.select_track(1);
    assert!(
        hardware_rope_paint(&mut app, &ctx).0 == 1,
        "Input Bus selected"
    );
    app.select_track(2);
    assert_eq!(hardware_rope_paint(&mut app, &ctx).0, 0, "neither end");
    assert_eq!(ends(&mut app), (Mark::Chevron, Mark::Chevron));
}

#[test]
fn a_cable_leaves_its_connector_horizontally() {
    let (from, to) = (egui::pos2(100.0, 50.0), egui::pos2(160.0, 300.0));
    let pts = rope_bezier(from, to, 0.0, 1400.0);
    assert_eq!(pts[1].y, from.y);
    assert_eq!(pts[2].y, to.y);
    assert!(pts[1].x > from.x && pts[2].x > to.x);
}

#[test]
fn a_longer_cable_arcs_wider() {
    let from = egui::pos2(100.0, 0.0);
    let reach = |len: f32| rope_bezier(from, egui::pos2(100.0, len), 0.0, 5000.0)[1].x - 100.0;
    assert!(reach(100.0) < reach(300.0) && reach(300.0) < reach(1500.0));
    assert!((reach(1500.0) - 675.0).abs() < 1e-3, "no upper clamp");
}

#[test]
fn the_pluck_belly_is_the_curves_midpoint() {
    let (from, to) = (egui::pos2(100.0, 50.0), egui::pos2(160.0, 300.0));
    let plain = rope_belly(rope_bezier(from, to, 0.0, 1400.0));
    let plucked = rope_belly(rope_bezier(from, to, 20.0, 1400.0));
    assert!(
        (plucked.x - plain.x - 15.0).abs() < 1e-3,
        "both control points move 20, the belly 3/4 of it"
    );
    assert!((plain.y - 175.0).abs() < 1e-3);
}

#[test]
fn a_1500_px_cable_keeps_its_belly_inside_the_window() {
    let (from, to) = (egui::pos2(100.0, 0.0), egui::pos2(120.0, 1500.0));
    let pts = rope_bezier(from, to, 0.0, 1400.0);
    assert!(pts[1].x <= 1400.0 - 12.0 + 1e-3 && pts[2].x <= 1400.0 - 12.0 + 1e-3);
    assert!(rope_belly(pts).x < 1400.0);
}

#[test]
fn a_strip_at_the_right_edge_still_gets_the_minimum_arc() {
    let (from, to) = (egui::pos2(1370.0, 0.0), egui::pos2(1370.0, 200.0));
    let pts = rope_bezier(from, to, 0.0, 1400.0);
    assert_eq!(pts[1].x, 1370.0 + 24.0);
}

#[test]
fn connecting_opens_the_receiving_bus_window() {
    let (ctx, mut app) = hardware_rig();
    let (out, input) = (app.tracks[0].id, app.tracks[1].id);
    let from = endpoint_of(&ctx, out).output.expect("OUT");
    let to = row_of(&ctx, input).center();
    drag_between(&mut app, &ctx, from, to);
    assert_eq!(app.returns_into(out), vec![input]);
    assert_eq!(
        app.open_editor_window(),
        Some(crate::editor_window::EditorWindow::Bus(input))
    );
    assert!(
        !app.routes_between(out, RouteTarget::Track(input)),
        "no software route"
    );
}

#[test]
fn a_track_rope_onto_an_input_bus_is_refused() {
    let (ctx, mut app) = hardware_rig();
    let (input, track) = (app.tracks[1].id, app.tracks[2].id);
    app.select_track(2);
    for k in 0..3 {
        run(&mut app, &ctx, 0.7 + k as f64 * 0.01, Vec::new());
    }
    let from = endpoint_of(&ctx, track).output.expect("OUT");
    let to = row_of(&ctx, input).center();
    drag_between(&mut app, &ctx, from, to);
    assert!(!app.routes_between(track, RouteTarget::Track(input)));
    assert_eq!(app.tracks[1].returns_from, None);
    assert_eq!(
        app.status.text(),
        Some("An Input Bus's IN takes only an Output Bus's rope")
    );
}

#[test]
fn an_output_bus_draws_no_cable_to_master() {
    let (ctx, mut app) = hardware_rig();
    assert!(
        app.tracks[0].route_targets.is_empty(),
        "an Output Bus keeps no Master edge"
    );
    assert_eq!(
        hardware_rope_paint(&mut app, &ctx),
        (0, 0),
        "no rope at all"
    );
}
