//! Test-only: the Slim Phaser panel headless: its panes and controls, the notch at the live
//! frequency or Centre, the handle's drag and reset, the tapers and the probe against the
//! bundled plugin.

use super::*;
use crate::ui::panel_probe::{
    drag_through_undo, find_text, graph_frame, painted_shapes, painted_texts, probe_effect_slot,
    secondary_click, walk,
};
use crate::ui::parametric_eq_ui::x_to_freq;
use crate::ui::sweep_panel::GRAPH_HEIGHT;
use crate::ui::widgets::response_columns;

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
    response_columns(rect, sampled(response_at(live_hz, 4, 0.35, 1.0)))
        .line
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
        "PHASER",
        "SWEEP",
        "OUT",
        "Centre",
        "Depth",
        "Rate",
        "Free",
        "Sync",
        "Feedback",
        "Stages",
        "Width",
        "Mix",
        "Envelope",
        "Env release",
        "Clean",
        "Vintage",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn centre_feedback_and_stages_share_one_row_and_stages_shows_its_count_in_the_knob() {
    let c = probe_controls();
    let shapes_at = |index: f32| {
        find(&c, "Stages").unwrap().value.set(index);
        painted_shapes(|ui| {
            draw_panel_contents(ui, &c, 1, None);
        })
        .into_iter()
        .map(|shape| egui::epaint::ClippedShape {
            clip_rect: egui::Rect::EVERYTHING,
            shape,
        })
        .collect::<Vec<_>>()
    };
    let shapes = shapes_at(1.0);
    let label = |text| find_text(&shapes, text).unwrap();
    let [centre, feedback, stages] = ["Centre", "Feedback", "Stages"].map(label);
    assert!(centre.left() < feedback.left() && feedback.left() < stages.left());
    for other in [feedback, stages] {
        assert!(
            (centre.center().y - other.center().y).abs() < 0.5,
            "one row"
        );
    }
    // The three knobs are drawn by two different calls: their discs must agree too, each under
    // its own label.
    let mut discs = Vec::new();
    for s in &shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill == egui::Color32::BLACK && c.radius > KnobSize::L.px() / 4.0 {
                    discs.push((c.center, c.radius));
                }
            }
        });
    }
    let under = |label: egui::Rect| {
        let [disc] = discs
            .iter()
            .filter(|(at, _)| (at.x - label.center().x).abs() < 1.0 && at.y > label.bottom())
            .collect::<Vec<_>>()[..]
        else {
            panic!("one disc under {label:?} in {discs:?}");
        };
        *disc
    };
    let [first, second, third] = [centre, feedback, stages].map(under);
    for other in [second, third] {
        assert!((first.0.y - other.0.y).abs() < 0.5, "one disc row");
        assert!((first.1 - other.1).abs() < 0.01, "one disc radius");
    }
    // The count is written in the knob: under the label, on its column's centre line, and the
    // widest one ("12") fits clear of the pointer's start.
    for (index, count) in [(1.0, "4"), (5.0, "12")] {
        let shapes = shapes_at(index);
        let digits = find_text(&shapes, count).unwrap();
        assert!(
            (digits.center().x - stages.center().x).abs() < 0.5,
            "{count} centred"
        );
        let under_label = stages.bottom()..stages.bottom() + KnobSize::L.px();
        assert!(
            under_label.contains(&digits.center().y),
            "{count} in the knob, {digits:?}"
        );
        assert!(
            digits.width() < 0.7 * KnobSize::L.px(),
            "{count} is {} wide",
            digits.width()
        );
    }
}

#[test]
fn the_panel_is_as_wide_as_the_flangers() {
    assert_eq!(
        measure_panel_size().x,
        super::super::flanger_ui::measure_panel_size().x
    );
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
