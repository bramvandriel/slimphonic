//! Test-only: the Slim Phaser panel headless: its panes and controls, the notch at the live
//! frequency or Centre, the handle's drag and reset, the tapers and the probe against the
//! bundled plugin.

use super::*;
use crate::ui::panel_probe::{
    drag_through_undo, graph_frame, painted_shapes, painted_texts, probe_effect_slot,
    secondary_click,
};

const GRAPH_WIDTH: f32 = 300.0;

fn graph_size() -> egui::Vec2 {
    egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT)
}

fn graph_rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, graph_size())
}

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
}

/// The deepest notch below 1 kHz of the curve at `live_hz` (4 stages, Feedback 0.35), in Hz.
fn first_notch_hz(live_hz: f32) -> f32 {
    let rect = graph_rect();
    graph_points(live_hz, 4, 0.35, (1.0, phaser::Style::Clean), rect)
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
    let texts = painted_texts(|ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
    for label in [
        "SWEEP",
        "NOTCHES",
        "OUT",
        "Centre",
        "Depth",
        "Rate",
        "Free",
        "Sync",
        "Feedback",
        "Width",
        "Mix",
        "Env",
        "Env release",
        "Clean",
        "Vintage",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn a_click_at_the_stages_bars_end_picks_twelve_stages() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let draw = |ui: &mut egui::Ui| {
        draw_graph(ui, &c, 1, None, graph_size());
        draw_stages_bar(ui, &c, 1, GRAPH_WIDTH);
    };
    let rect = graph_frame(&ctx, vec![], graph_size(), draw);
    // The bar sits under the graph, one item spacing below it.
    let at = egui::pos2(
        rect.right() - 1.0,
        rect.bottom() + 3.0 + SCROLLBAR_THICKNESS / 2.0,
    );
    crate::ui::panel_probe::hover_and_click(&ctx, at, &mut { draw });
    assert_eq!(value(&c, "Stages"), 5.0);
}

#[test]
fn the_graph_follows_the_live_readout() {
    // Four stages put the first notch at about tan(pi/8) times the sweep frequency.
    let (at_centre, at_live) = (first_notch_hz(700.0), first_notch_hz(1400.0));
    assert!(
        (at_live / at_centre - 2.0).abs() < 0.15,
        "{at_centre} Hz at Centre, {at_live} Hz at 1400"
    );
    // A sleeping phaser's last reading is stale: the panel draws at Centre.
    let slot = probe_effect_slot("Slim Phaser", probe_controls());
    let panel = |ui: &mut egui::Ui| {
        draw_panel(ui, &slot);
    };
    let at_centre_shapes = format!("{:?}", painted_shapes(panel));
    slot.readouts.set_sweep(Some(1400.0));
    assert_ne!(
        at_centre_shapes,
        format!("{:?}", painted_shapes(panel)),
        "awake: the readout moves it"
    );
    slot.readouts.set_asleep(true);
    assert_eq!(
        at_centre_shapes,
        format!("{:?}", painted_shapes(panel)),
        "asleep: back at Centre"
    );
}

#[test]
fn dragging_the_handle_sets_centre_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let (centre, feedback) = (find(&c, "Centre").unwrap(), find(&c, "Feedback").unwrap());
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let frame = |events| {
        let draw = |ui: &mut egui::Ui| draw_graph(ui, &c, 1, None, graph_size());
        graph_frame(&ctx, events, graph_size(), draw)
    };
    let rect = frame(vec![]);
    let start = handle_pos(centre, feedback, rect);
    drag_through_undo(&c, &mut undo, (start, egui::vec2(60.0, 20.0)), frame);
    assert!(value(&c, "Centre") > 700.0, "right raises Centre");
    assert!(value(&c, "Feedback") < 35.0, "down lowers Feedback");
    assert_eq!(undo.pushed(), 1, "one step, both parameters in it");

    secondary_click(rect.center(), frame);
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
fn the_style_pills_pick_one_and_undo_as_one_step() {
    let c = probe_controls();
    crate::ui::panel_probe::assert_style_pills_pick_one_and_undo(&c, ("Clean", "Vintage"), |ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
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
    crate::ui::panel_probe::assert_pills_are_borderless(4, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
}
