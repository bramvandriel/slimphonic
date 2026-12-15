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

/// A Bus and a Reference above it in the list, nothing selected, drawn twice.
fn rig() -> (egui::Context, SlimphonicApp) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    app.add_track(InstrumentKind::Reference);
    app.add_track(InstrumentKind::Bus);
    app.selection = crate::Selection::None;
    app.refresh_track_layout();
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, Vec::new());
    (ctx, app)
}

fn positions(ctx: &egui::Context) -> std::collections::HashMap<u64, ConnectorPos> {
    ctx.data(|d| d.get_temp(egui::Id::new(ENDPOINT_PROBE_ID)))
        .expect("the Mixer was drawn")
}

/// The plug nubs painted in one frame: a rope ends in one on its target's IN.
fn nubs(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Pos2> {
    let mut out = Vec::new();
    for clipped in &frame(app, ctx, Vec::new()).shapes {
        crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill == egui::Color32::WHITE && c.radius == KNOB_SIZE * 0.12 {
                    out.push(c.center);
                }
            }
        });
    }
    out
}

#[test]
fn the_rope_from_a_pinned_row_reaches_master_and_is_drawn_without_focus() {
    let (ctx, mut app) = rig();
    assert_eq!(app.focus_track_id(), None, "nothing is selected");
    let master_in = ctx
        .data(|d| d.get_temp::<Option<ConnectorPos>>(egui::Id::new(MASTER_ENDPOINT_PROBE_ID)))
        .flatten()
        .expect("Master's connector")
        .input;
    assert!(
        nubs(&mut app, &ctx).contains(&master_in),
        "a rope ends on Master's IN"
    );
    // The song's own Bus, routed nowhere here, draws none: the one rope is the reference's.
    assert_eq!(nubs(&mut app, &ctx).len(), 1);
    let reference = app
        .tracks
        .iter()
        .find(|t| t.kind.is_outside_mix())
        .unwrap()
        .id;
    assert!(
        positions(&ctx)[&reference].output.is_some(),
        "its OUT jack is drawn"
    );
}

#[test]
fn a_pinned_row_has_gain_and_pan_knobs_and_nothing_pulls_a_cable_from_it() {
    let (ctx, mut app) = rig();
    let reference = app
        .tracks
        .iter()
        .position(|t| t.kind.is_outside_mix())
        .unwrap();
    for salt in ["mixer_pan", "mixer_vol"] {
        let id = egui::Id::new((salt, reference));
        assert!(
            ctx.data(|d| d.get_temp::<egui::Rect>(id.with("test_rect")))
                .is_some(),
            "{salt} drawn on the reference row"
        );
    }
    let out = positions(&ctx)[&app.tracks[reference].id].output.unwrap();
    let press = |pressed| egui::Event::PointerButton {
        pos: out,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(out), press(true)],
    );
    for step in 1..=10 {
        let pos = out + egui::vec2(0.0, 12.0 * step as f32);
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        assert!(
            app.dragging.is_none(),
            "no cable is pulled from a reference"
        );
    }
}

#[test]
fn the_pinned_strip_sits_directly_above_the_master_pane() {
    let (ctx, app) = rig();
    let reference = app
        .tracks
        .iter()
        .find(|t| t.kind.is_outside_mix())
        .unwrap()
        .id;
    let row = ctx
        .data(|d| d.get_temp::<Vec<(u64, egui::Rect)>>(egui::Id::new(ROWS_PROBE_ID)))
        .unwrap()
        .into_iter()
        .find(|(id, _)| *id == reference)
        .unwrap()
        .1;
    let master = ctx
        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(MASTER_PANE_PROBE_ID)))
        .unwrap();
    // `master` is the pane's inside: its margin (8), the row spacing and the strip's floor
    // are all between them.
    let spacing = crate::settings::TrackLayoutConfig::DEFAULT.track_spacing;
    let floor = strip_floor(&ctx.global_style());
    assert_eq!(row.bottom() + spacing + floor, master.top() - 8.0);
}
