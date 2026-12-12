//! Test-only: the Slim Flanger panel headless: its panes and controls, the graph's curve at the
//! live delay, the handle's drag and reset as one undo step each, the tapers and the probe against
//! the bundled plugin.

use super::*;
use crate::ui::panel_probe::{
    drag_through_undo, graph_frame, painted_shapes, painted_texts, probe_effect_slot,
    secondary_click,
};

const GRAPH_WIDTH: f32 = 300.0;

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
}

#[test]
fn the_panel_names_every_pane_and_control() {
    let c = probe_controls();
    let texts = painted_texts(|ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
    for label in [
        "SWEEP",
        "FEEDBACK",
        "OUT",
        "Manual",
        "Depth",
        "Rate",
        "Free",
        "Sync",
        "Feedback",
        "Low cut",
        "Width",
        "Tape",
        "Mix",
        "Env",
        "Env release",
        "Clean",
        "Bucket",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn a_negative_delay_draws_the_curve_of_its_magnitude() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
    for feedback in [0.5, -0.5] {
        assert_eq!(
            graph_points(-2.0, feedback, None, (1.0, flanger::Style::Clean), rect),
            graph_points(2.0, feedback, None, (1.0, flanger::Style::Clean), rect)
        );
    }
}

#[test]
fn the_style_pills_pick_one_and_undo_as_one_step() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let style = find(&c, "Style").unwrap();
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let frame = |events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel_contents(ui, &c, 1, None);
            });
        })
        .shapes
    };
    let shapes = frame(vec![]);
    for (label, want) in [("Bucket", 1.0), ("Clean", 0.0)] {
        let at = crate::ui::panel_probe::find_text(&shapes, label)
            .unwrap()
            .center();
        drag_through_undo(&c, &mut undo, (at, egui::Vec2::ZERO), |events| {
            frame(events);
            egui::Rect::NOTHING
        });
        assert_eq!(style.value.get(), want, "{label}");
    }
    assert!(undo.undo(&c, None));
    assert_eq!(style.value.get(), 1.0, "one step back to Bucket");
    assert!(undo.undo(&c, None));
    assert_eq!(style.value.get(), 0.0);
    assert!(!undo.undo(&c, None));
}

#[test]
fn without_a_readout_the_graph_draws_at_manual_and_a_readout_moves_it() {
    // A sleeping flanger's last reading is stale: the panel draws at Manual.
    let slot = probe_effect_slot("Slim Flanger", probe_controls());
    let panel = |ui: &mut egui::Ui| {
        draw_panel(ui, &slot);
    };
    let slot_at_manual = format!("{:?}", painted_shapes(panel));
    slot.readouts.set_sweep(Some(5.0));
    assert_ne!(
        slot_at_manual,
        format!("{:?}", painted_shapes(panel)),
        "awake: the readout moves it"
    );
    slot.readouts.set_asleep(true);
    assert_eq!(
        slot_at_manual,
        format!("{:?}", painted_shapes(panel)),
        "asleep: back at Manual"
    );
}

#[test]
fn dragging_the_handle_sets_manual_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let (manual, feedback) = (find(&c, "Manual").unwrap(), find(&c, "Feedback").unwrap());
    let frame = |events| {
        let draw =
            |ui: &mut egui::Ui| draw_graph(ui, &c, 1, None, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
        graph_frame(&ctx, events, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT), draw)
    };
    let rect = frame(vec![]);
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    // One whole drag of the handle by `by`, a frame per event, through the undo gesture.
    let mut drag = |by| {
        let start = handle_pos(manual, feedback, rect);
        drag_through_undo(&c, &mut undo, (start, by), frame);
    };
    let manual_before = value(&c, "Manual");
    drag(egui::vec2(0.0, -15.0));
    assert_eq!(
        value(&c, "Manual").to_bits(),
        manual_before.to_bits(),
        "vertical only"
    );
    assert!(value(&c, "Feedback") > 0.0 && value(&c, "Feedback") != 50.0);

    drag(egui::vec2(60.0, 20.0));
    assert!(
        value(&c, "Manual") < 2.0,
        "right is a shorter delay: a higher notch"
    );
    assert!(value(&c, "Feedback") < 50.0, "down lowers Feedback");
    assert_eq!(undo.pushed(), 2, "one step per drag, both parameters in it");

    secondary_click(rect.center(), frame);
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
