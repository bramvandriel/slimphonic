//! Test-only: the Slim Phaser panel headless: its panes and controls, the notch at the live
//! frequency or Centre, the handle's drag and reset, the tapers and the probe against the
//! bundled plugin.

use super::*;
use crate::ui::panel_probe::{painted_shapes, probe_effect_slot, walk};

const GRAPH_WIDTH: f32 = 300.0;

fn graph_rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT))
}

/// One frame of the graph alone over `c` with `events`.
fn graph_frame(
    ctx: &egui::Context,
    c: &[effects::EffectControl],
    events: Vec<egui::Event>,
) -> egui::Rect {
    let screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(900.0, 400.0),
    ));
    let input = egui::RawInput {
        screen_rect,
        events,
        ..Default::default()
    };
    let mut rect = egui::Rect::NOTHING;
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let top_left = ui.cursor().min;
            draw_graph(ui, c, 1, None, GRAPH_WIDTH);
            rect = egui::Rect::from_min_size(top_left, graph_rect().size());
        });
    });
    rect
}

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
}

/// The deepest notch below 1 kHz of the curve at `live_hz` (4 stages, Feedback 0.35), in Hz.
fn first_notch_hz(live_hz: f32) -> f32 {
    let rect = graph_rect();
    graph_points(live_hz, 4, 0.35, rect)
        .into_iter()
        .map(|p| (x_to_freq(p.x, rect), p.y))
        .filter(|(f, _)| *f < 1000.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
        .0
}

#[test]
fn the_panel_names_every_pane_and_control() {
    let c = probe_controls();
    let mut texts = Vec::new();
    for shape in painted_shapes(|ui| {
        draw_panel_contents(ui, &c, 1, None);
    }) {
        walk(&shape, &mut |s| {
            if let egui::Shape::Text(t) = s {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    for label in [
        "SWEEP", "NOTCHES", "OUT", "Centre", "Depth", "Rate", "Free", "Sync", "Stages", "4",
        "Feedback", "Width", "Mix",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn the_graph_follows_the_live_readout() {
    // Four stages put the first notch at about tan(pi/8) times the sweep frequency.
    let (at_centre, at_live) = (first_notch_hz(700.0), first_notch_hz(1400.0));
    assert!(
        (at_live / at_centre - 2.0).abs() < 0.15,
        "{at_centre} Hz at Centre, {at_live} Hz at 1400"
    );
    let slot = probe_effect_slot("Slim Phaser", probe_controls());
    let panel = |ui: &mut egui::Ui| {
        draw_panel(ui, &slot);
    };
    let at_centre_shapes = format!("{:?}", painted_shapes(panel));
    slot.readouts.set_sweep(Some(1400.0));
    assert_ne!(at_centre_shapes, format!("{:?}", painted_shapes(panel)));
}

#[test]
fn asleep_it_draws_at_centre() {
    let slot = probe_effect_slot("Slim Phaser", probe_controls());
    let panel = |ui: &mut egui::Ui| {
        draw_panel(ui, &slot);
    };
    let at_centre = format!("{:?}", painted_shapes(panel));
    slot.readouts.set_sweep(Some(1400.0));
    slot.readouts.set_asleep(true);
    assert_eq!(at_centre, format!("{:?}", painted_shapes(panel)));
}

#[test]
fn dragging_the_handle_sets_centre_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let (centre, feedback) = (find(&c, "Centre").unwrap(), find(&c, "Feedback").unwrap());
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let button = |at, button, pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let primary = egui::PointerButton::Primary;
    let rect = graph_frame(&ctx, &c, vec![]);
    let start = handle_pos(centre, feedback, rect);
    let by = egui::vec2(60.0, 20.0);
    let mut frames = vec![
        (vec![egui::Event::PointerMoved(start)], false),
        (vec![button(start, primary, true)], true),
    ];
    for step in 1..=4 {
        let at = start + by * (step as f32 / 4.0);
        frames.push((vec![egui::Event::PointerMoved(at)], true));
    }
    frames.push((vec![button(start + by, primary, false)], false));
    frames.push((Vec::new(), false));
    for (now, (events, pointer_down)) in frames.into_iter().enumerate() {
        let gesture = crate::param_undo::GestureInput {
            pointer_down,
            now: now as f64,
            ..Default::default()
        };
        undo.frame(&c, gesture, || {
            graph_frame(&ctx, &c, events);
        });
    }
    assert!(value(&c, "Centre") > 700.0, "right raises Centre");
    assert!(value(&c, "Feedback") < 35.0, "down lowers Feedback");
    assert_eq!(undo.pushed(), 1, "one step, both parameters in it");

    let secondary = egui::PointerButton::Secondary;
    let at = rect.center();
    graph_frame(&ctx, &c, vec![egui::Event::PointerMoved(at)]);
    graph_frame(&ctx, &c, vec![button(at, secondary, true)]);
    graph_frame(&ctx, &c, vec![button(at, secondary, false)]);
    assert_eq!(value(&c, "Centre"), 700.0);
    assert_eq!(value(&c, "Feedback"), 35.0);
}

#[test]
fn tapered_knobs_match_the_panel() {
    let controls = probe_controls();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_PHASER_ID,
        false,
        &controls,
        |ui| {
            draw_panel_contents(ui, &controls, 1, None);
        },
    );
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Phaser", &probe_controls());
}

#[test]
fn every_heading_rule_fits_and_every_pill_is_borderless() {
    let controls = probe_controls();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
    assert_eq!(rules, 3, "the three pane titles");
    crate::ui::panel_probe::assert_pills_are_borderless(2, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
}
