//! Test-only: the automation glow under knobs (`GlowSlot`), through real frames.

use super::*;
use crate::parameters::{ParameterId, ParameterOwner};

const RED: egui::Color32 = egui::Color32::from_rgb(200, 40, 40);
const BLUE: egui::Color32 = egui::Color32::from_rgb(40, 60, 210);

fn rgb(c: egui::Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

/// Every shape of a frame in paint order, with `Vec`s flattened.
fn flat(out: &egui::FullOutput) -> Vec<egui::Shape> {
    fn walk(shape: &egui::Shape, into: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|s| walk(s, into)),
            other => into.push(other.clone()),
        }
    }
    let mut shapes = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut shapes);
    }
    shapes
}

fn run_frames(mut draw: impl FnMut(&mut egui::Ui)) -> Vec<egui::Shape> {
    let ctx = crate::fonts::context();
    let mut shapes = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            time: Some(f64::from(frame) * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
        });
        shapes = flat(&out);
    }
    shapes
}

fn plugin_knob_frame(control: &crate::effects::EffectControl) -> Vec<egui::Shape> {
    run_frames(|ui| {
        knob_control_ui(
            ui,
            egui::Id::new("glow_test_knob"),
            control,
            KnobSize::M,
            KnobFormat::Raw {
                decimals: 2,
                suffix: "",
            },
        );
    })
}

/// Indices of the glow discs of fill `fill`.
fn glow_discs(shapes: &[egui::Shape], fills: Vec<egui::Color32>) -> Vec<usize> {
    shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s, egui::Shape::Circle(c) if fills.contains(&c.fill)))
        .map(|(i, _)| i)
        .collect()
}

/// An app with a Triadic Synth track and an Automation track aimed at its first parameter.
fn app_with_automated_synth() -> (crate::SlimphonicApp, usize, usize) {
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = app.add_track(crate::InstrumentKind::TriadicSynth);
    let lane = app.add_automation_track();
    let target = ParameterId::PluginParam(ParameterOwner::Instrument(app.tracks[synth].id), 0);
    app.tracks[lane].automation_targets = crate::lane_targets(vec![target]);
    app.resolve_targets();
    (app, synth, lane)
}

fn synth_control(app: &crate::SlimphonicApp, synth: usize) -> crate::effects::EffectControl {
    let crate::InstrumentSlot::Plugin(handle) = &app.tracks[synth].slot else {
        panic!("expected a plugin slot");
    };
    handle.controls[0].clone()
}

#[test]
fn an_automated_plugin_knob_glows_in_its_automation_tracks_colour() {
    let (mut app, synth, lane) = app_with_automated_synth();
    app.tracks[lane].color_override = Some(RED);
    app.mark_lane_coverage(&[]);
    let control = synth_control(&app, synth);
    let shapes = plugin_knob_frame(&control);
    assert_eq!(
        glow_discs(&shapes, glow_layer_fills(rgb(RED), false)).len(),
        6,
        "a plugin panel's knob draws the glow in the lane's colour"
    );
    app.tracks[lane].automation_targets.clear();
    app.mark_lane_coverage(&[]);
    assert!(control.heard.glow().is_none(), "no lane, no glow");
}

#[test]
fn a_linked_automation_track_glows_in_its_instruments_colour() {
    let (mut app, synth, lane) = app_with_automated_synth();
    app.tracks[synth].color_override = Some(BLUE);
    app.tracks[lane].linked_to = Some(app.tracks[synth].id);
    app.refresh_inherited_colors();
    app.mark_lane_coverage(&[]);
    let shapes = plugin_knob_frame(&synth_control(&app, synth));
    assert_eq!(
        glow_discs(&shapes, glow_layer_fills(rgb(BLUE), false)).len(),
        6
    );
}

#[test]
fn the_glow_dims_while_latched() {
    let (app, synth, _) = app_with_automated_synth();
    app.mark_lane_coverage(&[]);
    let control = synth_control(&app, synth);
    let color = control.heard.glow().unwrap();
    control.heard.set_lanes(crate::atomic_value::LANE_ABSOLUTE);
    let shapes = plugin_knob_frame(&control);
    assert_eq!(glow_discs(&shapes, glow_layer_fills(color, false)).len(), 6);
    control.latch_automation_override();
    let shapes = plugin_knob_frame(&control);
    assert!(glow_discs(&shapes, glow_layer_fills(color, false)).is_empty());
    assert_eq!(glow_discs(&shapes, glow_layer_fills(color, true)).len(), 6);
}

#[test]
fn an_adjust_only_knob_never_dims() {
    let (app, synth, _) = app_with_automated_synth();
    app.mark_lane_coverage(&[]);
    let control = synth_control(&app, synth);
    let color = control.heard.glow().unwrap();
    control.heard.set_lanes(crate::atomic_value::LANE_ADJUST);
    control.latch_automation_override();
    let shapes = plugin_knob_frame(&control);
    assert_eq!(glow_discs(&shapes, glow_layer_fills(color, false)).len(), 6);
    assert!(glow_discs(&shapes, glow_layer_fills(color, true)).is_empty());
}

#[test]
fn the_strip_knobs_glow_and_no_ring_is_drawn() {
    let (mut app, _, lane) = app_with_automated_synth();
    app.tracks[lane].color_override = Some(RED);
    let strip = app.add_track(crate::InstrumentKind::TriadicSynth);
    let id = app.tracks[strip].id;
    app.tracks[lane].automation_targets = crate::lane_targets(vec![ParameterId::PluginParam(
        ParameterOwner::TrackStrip(id),
        crate::parameters::strip::VOLUME,
    )]);
    app.resolve_targets();
    app.mark_lane_coverage(&[]);
    let track = &app.tracks[strip];
    let param = crate::parameters::track_volume(track);
    let shapes = run_frames(|ui| {
        crate::ui::mixer::strip_param_knob(
            ui,
            egui::Id::new("glow_test_strip"),
            &param,
            &track.track.volume_control,
            KnobSize::L,
            None,
        );
    });
    assert_eq!(
        glow_discs(&shapes, glow_layer_fills(rgb(RED), false)).len(),
        6
    );
    let ring = shapes.iter().any(|s| {
        matches!(s, egui::Shape::Circle(c)
            if c.stroke.width == 1.5 && c.stroke.color == crate::theme::palette().selection_stroke)
    });
    assert!(!ring, "the 1.5 pt ring is gone");
}

#[test]
fn the_glow_sits_under_the_knob() {
    let (app, synth, _) = app_with_automated_synth();
    app.mark_lane_coverage(&[]);
    let control = synth_control(&app, synth);
    let color = control.heard.glow().unwrap();
    let shapes = plugin_knob_frame(&control);
    let discs = glow_discs(&shapes, glow_layer_fills(color, false));
    let last_disc = *discs.last().expect("a glow");
    assert!(
        shapes.len() > last_disc + 1,
        "the knob's own shapes come after the glow"
    );
    assert!(
        shapes[..discs[0]]
            .iter()
            .all(|s| !matches!(s, egui::Shape::Path(_))),
        "no knob arc is painted before the glow"
    );
}

/// The glow keeps its strength at the face and falls fast towards its rim (Bram, 2026-11-05):
/// the stacked discs add up to `GLOW_ALPHA`, and the outermost ring holds a 36th of it.
#[test]
fn the_glow_falls_off_fast_towards_its_rim() {
    let alphas: Vec<f32> = glow_layer_fills([255, 255, 255], false)
        .iter()
        .map(|c| c.a() as f32 / 255.0)
        .collect();
    let total: f32 = alphas.iter().sum();
    assert!(
        (total - crate::ui::widgets::GLOW_ALPHA).abs() < 0.02,
        "{alphas:?}"
    );
    assert!(
        alphas[0] < total / 30.0,
        "the rim is nearly the background: {alphas:?}"
    );
    assert!(
        alphas.windows(2).all(|w| w[0] < w[1]),
        "inner discs carry more: {alphas:?}"
    );
}
