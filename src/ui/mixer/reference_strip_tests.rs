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
fn a_pinned_row_has_gain_and_pan_knobs_in_line_and_no_connector_or_cable() {
    let (ctx, mut app) = rig();
    let [reference, bus] = [true, false].map(|outside| {
        (app.tracks.iter())
            .position(|t| t.kind.is_outside_mix() == outside)
            .unwrap()
    });
    for salt in ["mixer_pan", "mixer_vol"] {
        let [at, above] = [reference, bus].map(|i| {
            let id = egui::Id::new((salt, i)).with("test_rect");
            ctx.data(|d| d.get_temp::<egui::Rect>(id))
                .expect("the knob was drawn")
        });
        assert_eq!(at.x_range(), above.x_range(), "{salt}");
    }
    assert!(!positions(&ctx).contains_key(&app.tracks[reference].id));
    // Nothing is selected, so the one cable there could be is the reference's.
    assert_eq!(nubs(&mut app, &ctx), Vec::new());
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
