use super::*;
use crate::InstrumentKind;

fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 800.0),
        )),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.update_eraser(ctx);
        app.draw_mixer(ui);
    })
}

fn click(app: &mut SlimphonicApp, ctx: &egui::Context, track_idx: usize) {
    let id = app.tracks[track_idx].id;
    let pos = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .and_then(|m| m.get(&id).map(|p| p.input))
        .expect("the endpoint was drawn");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    frame(app, ctx, vec![button(false)]);
    frame(app, ctx, Vec::new());
}

/// An unconnected connector (with its right-click menu on top) and a
/// receiving one (a gain knob) both select their track on a click.
#[test]
fn clicking_a_connector_selects_its_track() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let c = app.add_track(InstrumentKind::Bus);
    let b_id = app.tracks[b].id;
    app.tracks[a].route_targets.push(RouteEdge {
        target: RouteTarget::Track(b_id),
        gain: 50.0,
    });
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());

    click(&mut app, &ctx, c);
    assert_eq!(app.focus_track_idx(), Some(c), "an empty connector");

    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    click(&mut app, &ctx, b);
    assert_eq!(app.focus_track_idx(), Some(b), "a receiving gain knob");
    let edge = app.tracks[a]
        .route_targets
        .iter()
        .find(|e| e.target == RouteTarget::Track(b_id))
        .expect("the edge survives");
    assert_eq!(edge.gain, 50.0, "a click edits nothing");
}

fn master_connector(ctx: &egui::Context) -> egui::Pos2 {
    ctx.data(|d| d.get_temp::<Option<ConnectorPos>>(egui::Id::new(MASTER_ENDPOINT_PROBE_ID)))
        .flatten()
        .expect("Master's connector was drawn")
        .input
}

fn press(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2, secondary: bool) {
    let button = if secondary {
        egui::PointerButton::Secondary
    } else {
        egui::PointerButton::Primary
    };
    let event = |pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), event(true)]);
    frame(app, ctx, vec![event(false)]);
    frame(app, ctx, Vec::new());
    frame(app, ctx, Vec::new());
}

/// Opens the menu on `pos` and clicks its `n`th entry (0 = Route,
/// 1 = Sidechain), found by its text; whether the menu offered it.
fn pick_entry(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2, n: usize) -> bool {
    press(app, ctx, pos, true);
    let prefix = ["Route to", "Sidechain to"][n];
    let mut at = None;
    for clipped in &frame(app, ctx, Vec::new()).shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text().starts_with(prefix) {
                    at = Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                }
            }
        });
    }
    let Some(at) = at else { return false };
    press(app, ctx, at, false);
    true
}

/// A rig: track `a` selected and not routed to Master.
fn master_menu_rig() -> (egui::Context, SlimphonicApp, usize) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    app.add_track(InstrumentKind::Bus);
    app.tracks[a].route_targets.clear();
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    (ctx, app, a)
}

fn master_edge(app: &SlimphonicApp, idx: usize) -> Option<f32> {
    app.tracks[idx]
        .route_targets
        .iter()
        .find(|e| e.target == RouteTarget::Master)
        .map(|e| e.gain)
}

/// Right-clicking Master's empty connector with another track
/// selected offers the track menu: Route is a 100 % edge, Sidechain a
/// 0 % one.
#[test]
fn the_master_connector_menu_routes_and_sidechains() {
    let (ctx, mut app, a) = master_menu_rig();
    let pos = master_connector(&ctx);
    assert!(pick_entry(&mut app, &ctx, pos, 0));
    assert_eq!(master_edge(&app, a), Some(100.0));

    let (ctx, mut app, a) = master_menu_rig();
    let pos = master_connector(&ctx);
    assert!(pick_entry(&mut app, &ctx, pos, 1));
    assert_eq!(master_edge(&app, a), Some(0.0));
}

/// No menu once Master is connected (its connector is a gain knob) or
/// when Master itself is selected; a plain click selects Master.
#[test]
fn the_master_connector_menu_is_absent_when_connected_or_master_selected() {
    let (ctx, mut app, a) = master_menu_rig();
    app.tracks[a].route_targets.push(RouteEdge {
        target: RouteTarget::Master,
        gain: 50.0,
    });
    frame(&mut app, &ctx, Vec::new());
    let pos = master_connector(&ctx);
    assert!(!pick_entry(&mut app, &ctx, pos, 1), "connected: no menu");
    // A right-click on a connected knob unplugs it (existing
    // behaviour); the menu's entries must not have added an edge.
    assert_eq!(master_edge(&app, a), None, "connected: no menu entry ran");

    let (ctx, mut app, a) = master_menu_rig();
    let pos = master_connector(&ctx);
    press(&mut app, &ctx, pos, false);
    assert_eq!(app.selection, crate::Selection::Master);
    app.tracks[a].route_targets.clear();
    let pos = master_connector(&ctx);
    assert!(
        !pick_entry(&mut app, &ctx, pos, 0),
        "Master selected: no menu"
    );
    assert_eq!(master_edge(&app, a), None, "Master selected: no menu");
}

/// A right-button drag across a cable removes it (the eraser), one
/// undo step; a right-click on it is the same stroke of length zero.
#[test]
fn a_right_drag_across_a_cable_removes_it_as_one_undo_step() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let _b = app.add_track(InstrumentKind::Bus);
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    let a_id = app.tracks[a].id;
    let from = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .and_then(|m| m.get(&a_id).and_then(|p| p.output))
        .expect("track a's connector");
    let to = master_connector(&ctx);
    assert_eq!(
        master_edge(&app, a),
        Some(100.0),
        "a new track feeds Master"
    );
    let depth = app.undo.undo_stack.len();
    // Sweep horizontally through the rope's belly, well either side.
    let belly = sample_cubic_bezier(rope_bezier(from, to, 0.0, 1400.0), 2)[1];
    let (start, end) = (belly - egui::vec2(40.0, 0.0), belly + egui::vec2(40.0, 0.0));
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(start, true)],
    );
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
    frame(&mut app, &ctx, vec![press(end, false)]);
    frame(&mut app, &ctx, Vec::new());
    assert_eq!(master_edge(&app, a), None, "the cable went");
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert_eq!(app.status.text(), Some("1 cable removed (Ctrl+Z undoes)"));
    app.undo();
    assert_eq!(master_edge(&app, a), Some(100.0), "undo brings it back");
}

/// The eraser works on a selected track's incoming rope like an outgoing one.
#[test]
fn an_incoming_rope_can_be_erased() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let _a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let c = app.add_track(InstrumentKind::Bus);
    let (b_id, c_id) = (app.tracks[b].id, app.tracks[c].id);
    for track in &mut app.tracks {
        track.route_targets.clear();
    }
    app.tracks[c].route_targets.push(RouteEdge {
        target: RouteTarget::Track(b_id),
        gain: 100.0,
    });
    app.select_track(b);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    let probe = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .expect("the endpoints were drawn");
    let from = probe[&c_id].output.expect("C's OUT");
    let to = probe[&b_id].input;
    let depth = app.undo.undo_stack.len();
    let belly = sample_cubic_bezier(rope_bezier(from, to, 0.0, 1400.0), 2)[1];
    let (start, end) = (belly - egui::vec2(40.0, 0.0), belly + egui::vec2(40.0, 0.0));
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(start), press(start, true)],
    );
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
    frame(&mut app, &ctx, vec![press(end, false)]);
    frame(&mut app, &ctx, Vec::new());
    assert!(app.tracks[c].route_targets.is_empty(), "the cable went");
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tracks[c].route_targets.len(), 1, "undo brings it back");
}

/// The track connector's menu is the same shared code.
#[test]
fn a_track_connector_menu_still_routes_and_sidechains() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let b_id = app.tracks[b].id;
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    let pos = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .and_then(|m| m.get(&b_id).map(|p| p.input))
        .expect("the endpoint was drawn");
    assert!(pick_entry(&mut app, &ctx, pos, 1));
    let edge = app.tracks[a]
        .route_targets
        .iter()
        .find(|e| e.target == RouteTarget::Track(b_id))
        .expect("a sidechain edge");
    assert_eq!(edge.gain, 0.0);
}

/// A strip click honours Ctrl/Cmd and Shift like a Tracks-pane row,
/// and the ropes follow the last-clicked track.
#[test]
fn ctrl_and_shift_clicks_on_strips_extend_the_selection() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    app.add_track(InstrumentKind::Bus);
    let c = app.add_track(InstrumentKind::Bus);
    let d = app.add_track(InstrumentKind::Bus);
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    let modified_click = |app: &mut SlimphonicApp, idx: usize, modifiers| {
        let id = app.tracks[idx].id;
        let pos = ctx
            .data(|data| {
                data.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                    ENDPOINT_PROBE_ID,
                ))
            })
            .and_then(|m| m.get(&id).map(|p| p.input))
            .expect("the endpoint was drawn");
        let run = |app: &mut SlimphonicApp, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 800.0),
                )),
                modifiers,
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_mixer(ui));
        };
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        run(app, vec![egui::Event::PointerMoved(pos), button(true)]);
        run(app, vec![button(false)]);
        run(app, Vec::new());
    };
    modified_click(&mut app, c, egui::Modifiers::COMMAND);
    let selected = |app: &SlimphonicApp| -> Vec<usize> {
        (0..app.tracks.len())
            .filter(|&i| app.selection.contains(app.tracks[i].id))
            .collect()
    };
    assert_eq!(selected(&app), vec![a, c]);
    assert_eq!(app.focus_track_idx(), Some(c));
    // Shift alone is the rename click in the default scheme: Ctrl+Shift ranges.
    modified_click(
        &mut app,
        d,
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    );
    assert_eq!(selected(&app), vec![c, d], "a range from the anchor");
    modified_click(&mut app, a, egui::Modifiers::NONE);
    assert_eq!(selected(&app), vec![a]);
}

/// The plug nubs (`draw_rope`'s white dot at the receiving end) painted
/// in one frame: one per cable.
fn rope_plugs(app: &mut SlimphonicApp, ctx: &egui::Context) -> usize {
    fn count(shape: &egui::Shape) -> usize {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().map(count).sum(),
            egui::Shape::Circle(c)
                if c.fill == egui::Color32::WHITE && c.radius == KNOB_SIZE * 0.12 =>
            {
                1
            }
            _ => 0,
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
    output.shapes.iter().map(|s| count(&s.shape)).sum()
}

/// The centres of the plug nubs painted in one frame.
fn rope_plug_centres(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Pos2> {
    fn collect(shape: &egui::Shape, out: &mut Vec<egui::Pos2>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            egui::Shape::Circle(c)
                if c.fill == egui::Color32::WHITE && c.radius == KNOB_SIZE * 0.12 =>
            {
                out.push(c.center)
            }
            _ => {}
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
    let mut centres = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|s| collect(&s.shape, &mut centres));
    centres
}

/// A rope ends in its plug nub on the target's IN; it starts at the source's OUT.
#[test]
fn a_rope_runs_from_the_source_out_to_the_target_in() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let b_id = app.tracks[b].id;
    app.tracks[a].route_targets.push(RouteEdge {
        target: RouteTarget::Track(b_id),
        gain: 100.0,
    });
    app.select_track(a);
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    let positions = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .expect("drawn");
    let nubs = rope_plug_centres(&mut app, &ctx);
    assert!(nubs.contains(&positions[&b_id].input), "nub on b's IN");
    assert!(
        nubs.contains(&master_pair(&ctx).input),
        "nub on Master's IN"
    );
    assert!(
        !nubs.contains(&positions[&app.tracks[a].id].output.expect("OUT")),
        "no nub on the source's OUT"
    );
}

fn master_pair(ctx: &egui::Context) -> ConnectorPos {
    ctx.data(|d| d.get_temp::<Option<ConnectorPos>>(egui::Id::new(MASTER_ENDPOINT_PROBE_ID)))
        .flatten()
        .expect("Master's connector was drawn")
}

#[test]
fn master_has_an_in_connector_only() {
    let (ctx, _app, _) = master_menu_rig();
    assert_eq!(master_pair(&ctx).output, None);
}

/// A just-added route's rope shows for a moment even when its source is
/// not the focus track, and is gone after the fade.
#[test]
fn a_new_rope_shows_for_two_seconds_with_another_track_focused() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let c = app.add_track(InstrumentKind::Bus);
    let (a_id, b_id) = (app.tracks[a].id, app.tracks[b].id);
    for track in &mut app.tracks {
        track.route_targets.clear();
    }
    app.select_track(c);
    app.ui_time = 10.0;
    assert_eq!(
        rope_plugs(&mut app, &ctx),
        0,
        "no rope for an unfocused track"
    );
    assert!(app.connect_route(a_id, RouteTarget::Track(b_id), 0.0));
    app.show_new_rope(a_id, RouteTarget::Track(b_id));
    app.ui_time = 11.0;
    rope_plugs(&mut app, &ctx);
    assert_eq!(rope_plugs(&mut app, &ctx), 1, "shown at 1.0 s");
    assert!(app.new_rope.is_some_and(|r| r.seeded));
    app.ui_time = 12.1;
    assert_eq!(rope_plugs(&mut app, &ctx), 0, "gone at 2.1 s");
    assert!(app.new_rope.is_none());
}

/// A Collapsed track has no endpoint to depart from or arrive at, so
/// a cable to or from it is not drawn.
#[test]
fn no_cable_runs_from_or_to_a_collapsed_track() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let a = app.add_track(InstrumentKind::Bus);
    let b = app.add_track(InstrumentKind::Bus);
    let b_id = app.tracks[b].id;
    app.tracks[a].route_targets.push(RouteEdge {
        target: RouteTarget::Track(b_id),
        gain: 100.0,
    });
    app.select_track(a);
    rope_plugs(&mut app, &ctx);
    // Every track also routes to Master, so that cable stays.
    let both = rope_plugs(&mut app, &ctx);
    assert_eq!(both, 2, "the control: the cable to b and the one to Master");

    app.tracks[b].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    rope_plugs(&mut app, &ctx);
    assert_eq!(
        rope_plugs(&mut app, &ctx),
        1,
        "collapsed target: Master's only"
    );

    app.tracks[b].height.state = HeightState::Standard;
    app.tracks[a].height.state = HeightState::Collapsed;
    app.refresh_track_layout();
    rope_plugs(&mut app, &ctx);
    assert_eq!(rope_plugs(&mut app, &ctx), 0, "collapsed source");
}

/// A MIDI track draws no strip, so it has no connector pair and its route into the Bus
/// has no rope, whichever of the two is selected.
#[test]
fn a_midi_track_has_an_empty_mixer_row_and_no_rope_into_its_bus() {
    use crate::app_bus_hardware::{HardwareKind, PortPick, Signal};
    use crate::ui::bus_window::BusAction;
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let bus = app.add_track(InstrumentKind::Bus);
    let bus = app.tracks[bus].id;
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
    app.apply_bus_action(
        bus,
        BusAction::SetPort(Some(PortPick::Midi {
            id: crate::midi::DeviceId::new("synth"),
            channel: 1,
        })),
    );
    let send = app
        .tracks
        .iter()
        .position(|t| t.linked_to == Some(bus))
        .expect("the Bus has a send track");
    assert_eq!(app.tracks[send].kind, crate::TrackKind::Midi);
    assert!(
        !app.tracks[send].route_targets.is_empty(),
        "the control: a route into the Bus"
    );
    let send_id = app.tracks[send].id;
    for selected in [send, app.tracks.iter().position(|t| t.id == bus).unwrap()] {
        app.select_track(selected);
        rope_plugs(&mut app, &ctx);
        assert_eq!(rope_plugs(&mut app, &ctx), 0, "no rope into the Bus");
    }
    let endpoints = ctx
        .data(|d| {
            d.get_temp::<std::collections::HashMap<u64, ConnectorPos>>(egui::Id::new(
                ENDPOINT_PROBE_ID,
            ))
        })
        .unwrap_or_default();
    assert!(endpoints.contains_key(&bus), "the Bus keeps its connectors");
    assert!(!endpoints.contains_key(&send_id), "the MIDI track has none");
}
