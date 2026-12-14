//! Test-only: the Slim Flanger panel headless: its panes and controls, their places, the graph's
//! curve at the live delay, the handle's drag and reset as one undo step each, Tape's Invert, the
//! Style pills, the tapers and the probe against the bundled plugin.

use super::*;
use crate::ui::panel_probe::{
    drag_through_undo, find_text, graph_frame, painted_shapes, painted_texts, probe_effect_slot,
    secondary_click, shape_colours, walk,
};
use crate::ui::parametric_eq_ui::x_to_freq;
use crate::ui::sweep_panel::GRAPH_HEIGHT;
use crate::ui::widgets::response_columns;

const GRAPH_WIDTH: f32 = 300.0;

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
}

/// The panel at Style `style`: where its panes went and what it painted.
fn lay_out(style: f32) -> (Placed, Vec<egui::epaint::ClippedShape>) {
    let c = probe_controls();
    find(&c, "Style").unwrap().value.set(style);
    let mut laid = None;
    let shapes = painted_shapes(|ui| laid = Some(draw_panel_contents(ui, &c, 1, None)));
    let shapes = shapes
        .into_iter()
        .map(|shape| egui::epaint::ClippedShape {
            clip_rect: egui::Rect::EVERYTHING,
            shape,
        })
        .collect();
    (laid.unwrap().1, shapes)
}

/// The colours `label` is drawn in.
fn label_colours(shapes: &[egui::epaint::ClippedShape], label: &str) -> Vec<egui::Color32> {
    let mut found = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut |shape| {
            if matches!(shape, egui::Shape::Text(t) if t.galley.text() == label) {
                found.extend(shape_colours(shape));
            }
        });
    }
    found
}

#[test]
fn the_panel_names_every_pane_and_control() {
    let c = probe_controls();
    let texts = painted_texts(|ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
    for label in [
        "FLANGER",
        "SWEEP",
        "OUT",
        "Delay",
        "Depth",
        "Rate",
        "Free",
        "Sync",
        "Feedback",
        "Low cut",
        "Width",
        "Mix",
        "Envelope",
        "Env release",
        "Clean",
        "Bucket",
        "Tape",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

#[test]
fn env_looks_inactive_in_tape_where_it_changes_nothing_and_low_cut_does_not() {
    let (_, clean) = lay_out(0.0);
    let (_, tape) = lay_out(2.0);
    for (label, differs) in [
        ("Envelope", true),
        ("Env release", true),
        ("Low cut", false),
    ] {
        let same = label_colours(&clean, label) == label_colours(&tape, label);
        assert_eq!(!same, differs, "{label}");
    }
}

#[test]
fn in_tape_invert_takes_the_feedback_knobs_cell_and_flips_its_sign_in_one_undo_step() {
    let (placed, shapes) = lay_out(2.0);
    let invert = find_text(&shapes, "Invert").unwrap();
    assert!(placed.left.contains_rect(invert));
    assert!(
        find_text(&shapes, "Feedback").is_none(),
        "no Feedback knob in Tape"
    );

    let ctx = crate::fonts::context();
    let c = probe_controls();
    find(&c, "Style").unwrap().value.set(2.0);
    let draw = |ui: &mut egui::Ui| {
        draw_panel_contents(ui, &c, 1, None);
    };
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let mut click = || {
        let frame = |events| graph_frame(&ctx, events, egui::Vec2::ZERO, draw);
        drag_through_undo(&c, &mut undo, (invert.center(), egui::Vec2::ZERO), frame);
    };
    click();
    assert_eq!(value(&c, "Feedback"), -50.0);
    click();
    assert_eq!(value(&c, "Feedback"), 50.0);
    find(&c, "Feedback").unwrap().value.set(0.0);
    click();
    assert_eq!(
        value(&c, "Feedback"),
        -1.0,
        "from 0 the least that shows a sign"
    );
    assert_eq!(undo.pushed(), 3, "one step per click");
}

#[test]
fn a_negative_delay_draws_the_curve_of_its_magnitude() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
    for feedback in [0.5, -0.5] {
        let at = |delay| {
            let column = column_at(delay, feedback, None, (1.0, flanger::Style::Clean), false);
            response_columns(rect, column)
        };
        assert_eq!(at(-2.0), at(2.0));
    }
}

#[test]
fn tapes_curve_ignores_feedbacks_amount_and_keeps_its_sign() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT));
    let at = |feedback, tape| {
        let column = column_at(2.0, feedback, None, (1.0, flanger::Style::Clean), tape);
        response_columns(rect, column)
    };
    assert_eq!(at(0.9, true), at(0.1, true), "no loop gain in Tape");
    assert_ne!(at(0.5, true), at(-0.5, true), "the polarity is kept");
    assert_ne!(at(0.9, false), at(0.1, false), "Clean still resonates");
    // With the Low cut on, the wet ahead of the dry is another curve than the wet behind it.
    let low_cut = |delay| {
        let style = (1.0, flanger::Style::Clean);
        response_columns(rect, column_at(delay, 0.5, Some(1000.0), style, true))
    };
    assert_ne!(low_cut(2.0), low_cut(-2.0));
}

#[test]
fn past_half_a_tooth_per_column_the_graph_stays_put_as_the_delay_creeps() {
    let size = egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let db = |y: f32| (rect.bottom() - y) / rect.height() * 72.0 - 36.0;
    let (base, style) = (20.0, (1.0, flanger::Style::Clean));
    for feedback in [0.5, 0.9] {
        let columns =
            |delay| response_columns(rect, column_at(delay, feedback, None, style, false));
        let still = columns(base);
        // Columns that stay in the envelope for every step below (the largest moves the teeth by
        // 2.5 %): 0.55 teeth at the base delay.
        let settled = |i: usize| {
            let (lo, hi) = (
                x_to_freq(still.line[i].x - 1.0, rect),
                x_to_freq(still.line[i].x + 1.0, rect),
            );
            (hi - lo) * base / 1000.0 >= 0.55
        };
        for step in [0.01, 0.05, 0.1, 0.5] {
            let moved = columns(base + step);
            for i in (0..still.line.len()).filter(|i| settled(*i)) {
                for (a, b) in [
                    (&still.line, &moved.line),
                    (&still.lowest, &moved.lowest),
                    (&still.highest, &moved.highest),
                ] {
                    let shift = (db(a[i].y) - db(b[i].y)).abs();
                    assert!(
                        shift <= 0.5,
                        "{feedback} {step}: column {i} moved {shift} dB"
                    );
                }
            }
        }
    }
}

#[test]
fn a_column_is_sampled_at_a_quarter_tooth_and_the_envelope_at_half_a_tooth() {
    let (delay_ms, feedback, mix) = (20.0, 0.5, 1.0);
    let style = (mix, flanger::Style::Clean);
    let column = column_at(delay_ms, feedback, None, style, false);
    // The teeth are 50 Hz apart.
    let (lo, quarter, half) = (1000.0, 1012.5, 1025.0);
    assert_eq!(
        column(lo, quarter),
        sampled(response_at(delay_ms, feedback, None, style, false))(lo, quarter)
    );
    let (mean, lowest, highest) = flanger::tooth_envelope(
        delay_ms * GRAPH_RATE / 1000.0,
        feedback,
        None,
        GRAPH_RATE,
        (lo * half).sqrt(),
        mix,
        flanger::Style::Clean,
    );
    let want = Spread {
        mean,
        lowest,
        highest,
    };
    assert_eq!(column(lo, half), want);
}

#[test]
fn the_style_pills_pick_one_and_undo_as_one_step() {
    let c = probe_controls();
    crate::ui::panel_probe::assert_style_pills_pick_one_and_undo(&c, ("Clean", "Bucket"), |ui| {
        draw_panel_contents(ui, &c, 1, None);
    });
}

#[test]
fn without_a_readout_the_graph_draws_at_delay_and_a_readout_moves_it() {
    // A sleeping flanger's last reading is stale: the panel draws at Delay.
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
        "asleep: back at Delay"
    );
}

#[test]
fn dragging_the_handle_sets_delay_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    // In Tape the dot moves Delay alone: Feedback is a sign there, not an amount.
    for tape in [false, true] {
        let ctx = crate::fonts::context();
        let c = probe_controls();
        find(&c, "Style")
            .unwrap()
            .value
            .set(if tape { 2.0 } else { 0.0 });
        let (delay, feedback) = (find(&c, "Delay").unwrap(), find(&c, "Feedback").unwrap());
        let frame = |events| {
            let size = egui::vec2(GRAPH_WIDTH, GRAPH_HEIGHT);
            let draw = |ui: &mut egui::Ui| {
                draw_graph(ui, &c, 1, None, size);
            };
            graph_frame(&ctx, events, size, draw)
        };
        let rect = frame(vec![]);
        let mut undo = crate::param_undo::ParamUndo::default();
        undo.bind(&c);
        // One whole drag of the handle by `by`, a frame per event, through the undo gesture.
        let mut drag = |by| {
            let start = handle_pos(delay, feedback, rect);
            drag_through_undo(&c, &mut undo, (start, by), frame);
        };
        let before = (value(&c, "Delay"), value(&c, "Feedback"));
        drag(egui::vec2(0.0, -15.0));
        assert_eq!(value(&c, "Delay"), before.0, "vertical only");
        assert_eq!(
            value(&c, "Feedback") != before.1,
            !tape,
            "up moves Feedback"
        );

        drag(egui::vec2(60.0, 20.0));
        assert!(value(&c, "Delay") < before.0, "right: a higher notch");
        assert_eq!(
            value(&c, "Feedback") < before.1,
            !tape,
            "down lowers Feedback"
        );
        let steps = if tape { 1 } else { 2 };
        assert_eq!(undo.pushed(), steps, "tape {tape}: one step per drag");

        feedback.value.set(20.0);
        secondary_click(rect.center(), frame);
        assert_eq!(value(&c, "Delay"), 2.0, "tape {tape}: reset Delay");
        assert_eq!(
            value(&c, "Feedback") == 50.0,
            !tape,
            "tape {tape}: reset Feedback"
        );
    }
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
fn delay_feedback_and_low_cut_share_one_row_with_feedback_on_one_line() {
    let label = |shapes: &[egui::epaint::ClippedShape], text| find_text(shapes, text).unwrap();
    let (_, clean) = lay_out(0.0);
    let (_, tape) = lay_out(2.0);
    let [delay, feedback, low_cut] = ["Delay", "Feedback", "Low cut"].map(|t| label(&clean, t));
    assert!(delay.left() < feedback.left() && feedback.left() < low_cut.left());
    assert!(
        (delay.center().y - low_cut.center().y).abs() < 0.5,
        "one row"
    );
    assert!(
        (delay.center().y - feedback.center().y).abs() < 0.5,
        "one row"
    );
    assert_eq!(feedback.height(), delay.height(), "Feedback on one line");
    // Tape: the other two columns stay where they were, Invert sits level with the knobs.
    for text in ["Delay", "Low cut"] {
        assert_eq!(label(&tape, text), label(&clean, text), "{text} in place");
    }
    // The knob sits under its label: half a knob below the label's foot is above its centre.
    let above_knob_centre = feedback.bottom() + KnobSize::L.px() / 2.0;
    let invert = label(&tape, "Invert").center().y;
    assert!((0.0..8.0).contains(&(invert - above_knob_centre)));
}

#[test]
fn the_rate_knob_writes_its_division_or_its_number_without_a_unit_in_its_centre() {
    let c = probe_controls();
    let sync = find(&c, "Sync").unwrap();
    let rate = find(&c, "Rate").unwrap();
    let division = find(&c, "Rate Division").unwrap();
    let mut cases: Vec<(f32, f32, String)> = (0..note_values::CHORUS_LABELS.len())
        .map(|i| (1.0, i as f32, note_values::CHORUS_LABELS[i].to_string()))
        .collect();
    for (hz, text) in [
        (0.02, "0.02"),
        (0.25, "0.25"),
        (9.99, "9.99"),
        (10.0, "10.00"),
    ] {
        cases.push((0.0, hz, text.to_string()));
    }
    for (synced, set, text) in cases {
        sync.value.set(synced);
        if synced > 0.5 {
            division.value.set(set);
        } else {
            rate.value.set(set);
        }
        let texts = painted_texts(|ui| {
            draw_panel_contents(ui, &c, 1, None);
        });
        assert!(texts.contains(&text), "{text} in {texts:?}");
    }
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
    crate::ui::panel_probe::assert_pills_are_borderless(5, |ui| {
        draw_panel_contents(ui, &controls, 1, None);
    });
}
