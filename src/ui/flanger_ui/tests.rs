//! Test-only: the Slim Flanger panel headless: its panes and controls, the graph's curve at the
//! live delay, the handle's drag and reset as one undo step each, the tapers and the probe against
//! the bundled plugin.

use super::*;
use crate::ui::panel_probe::{painted_shapes, probe_effect_slot, walk};

const SCREEN: egui::Vec2 = egui::vec2(900.0, 400.0);
const GRAPH_WIDTH: f32 = 300.0;

fn input(events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        events,
        ..Default::default()
    }
}

/// One frame of the graph alone over `c` with `events`; returns the graph's rect.
fn graph_frame(
    ctx: &egui::Context,
    c: &[effects::EffectControl],
    events: Vec<egui::Event>,
) -> egui::Rect {
    let mut rect = egui::Rect::NOTHING;
    crate::headless_frame::run_frame(ctx, input(events), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let top_left = ui.cursor().min;
            draw_graph(ui, c, 1, None, GRAPH_WIDTH);
            rect = egui::Rect::from_min_size(top_left, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
        });
    });
    rect
}

/// Every shape one frame of `draw` paints, as one string.
fn shapes_of(ctx: &egui::Context, mut draw: impl FnMut(&mut egui::Ui)) -> String {
    let out = crate::headless_frame::run_frame(ctx, input(Vec::new()), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
    });
    format!(
        "{:?}",
        out.shapes.iter().map(|s| &s.shape).collect::<Vec<_>>()
    )
}

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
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
        "SWEEP", "FEEDBACK", "OUT", "Manual", "Depth", "Rate", "Free", "Sync", "Feedback",
        "Low cut", "Width", "Tape", "Mix",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn a_negative_delay_draws_the_curve_of_its_magnitude() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
    for feedback in [0.5, -0.5] {
        assert_eq!(
            graph_points(-2.0, feedback, None, rect),
            graph_points(2.0, feedback, None, rect)
        );
    }
}

#[test]
fn without_a_readout_the_graph_draws_at_manual_and_a_readout_moves_it() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let at_manual = shapes_of(&ctx, |ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
    let live = |ms| {
        shapes_of(&ctx, |ui| {
            draw_panel_contents(ui, &c, 1, ms);
        })
    };
    assert_eq!(at_manual, live(Some(2.0)), "Manual is 2 ms");
    assert_ne!(at_manual, live(Some(5.0)));

    // A sleeping flanger's last reading is stale: the panel draws at Manual.
    let slot = probe_effect_slot("Slim Flanger", probe_controls());
    let panel = |ui: &mut egui::Ui| {
        draw_panel(ui, &slot);
    };
    let slot_at_manual = shapes_of(&ctx, panel);
    slot.readouts.set_sweep_ms(Some(5.0));
    assert_ne!(
        slot_at_manual,
        shapes_of(&ctx, panel),
        "awake: the readout moves it"
    );
    slot.readouts.set_asleep(true);
    assert_eq!(
        slot_at_manual,
        shapes_of(&ctx, panel),
        "asleep: back at Manual"
    );
}

#[test]
fn dragging_the_handle_sets_manual_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let (manual, feedback) = (find(&c, "Manual").unwrap(), find(&c, "Feedback").unwrap());
    let rect = graph_frame(&ctx, &c, vec![]);
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let button = |at, button, pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let primary = egui::PointerButton::Primary;
    // One whole drag of the handle by `by`, a frame per event, through the undo gesture.
    let mut drag = |by: egui::Vec2| {
        let start = handle_pos(manual, feedback, rect);
        let to = start + by;
        let mut frames = vec![
            (vec![egui::Event::PointerMoved(start)], false),
            (vec![button(start, primary, true)], true),
        ];
        for step in 1..=4 {
            let at = start + by * (step as f32 / 4.0);
            frames.push((vec![egui::Event::PointerMoved(at)], true));
        }
        frames.push((vec![button(to, primary, false)], false));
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
    };
    drag(egui::vec2(60.0, 20.0));
    assert!(
        value(&c, "Manual") < 2.0,
        "right is a shorter delay: a higher notch"
    );
    assert!(value(&c, "Feedback") < 50.0, "down lowers Feedback");

    let manual_before = value(&c, "Manual");
    drag(egui::vec2(0.0, -15.0));
    assert_eq!(
        value(&c, "Manual").to_bits(),
        manual_before.to_bits(),
        "vertical only"
    );
    assert!(value(&c, "Feedback") > 0.0 && value(&c, "Feedback") != 50.0);
    assert_eq!(undo.pushed(), 2, "one step per drag, both parameters in it");

    let secondary = egui::PointerButton::Secondary;
    let at = rect.center();
    graph_frame(&ctx, &c, vec![egui::Event::PointerMoved(at)]);
    graph_frame(&ctx, &c, vec![button(at, secondary, true)]);
    graph_frame(&ctx, &c, vec![button(at, secondary, false)]);
    assert_eq!(value(&c, "Manual"), 2.0);
    assert_eq!(value(&c, "Feedback"), 50.0);
}

#[test]
fn tapered_knobs_match_the_panel() {
    let controls = probe_controls();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_FLANGER_ID,
        false,
        &controls,
        |ui| {
            draw_panel_contents(ui, &controls, 1, None);
        },
    );
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Flanger", &probe_controls());
}

#[test]
fn every_heading_rule_fits_and_every_pill_is_borderless() {
    let controls = probe_controls();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
    assert_eq!(rules, 3, "the three pane titles");
    crate::ui::panel_probe::assert_pills_are_borderless(3, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
}
