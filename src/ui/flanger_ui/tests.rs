//! Test-only: the Slim Flanger panel headless: its panes and controls, the graph's notch at the
//! live delay, the handle's drag and reset as one undo step each, the tapers and the probe against
//! the bundled plugin.

use super::*;

const SCREEN: egui::Vec2 = egui::vec2(900.0, 400.0);

/// One frame of the panel over `c` with `events`, `live_ms` as the plugin's readout, through
/// `undo` when given; returns every text drawn.
fn frame(
    ctx: &egui::Context,
    c: &[effects::EffectControl],
    live_ms: Option<f32>,
    events: Vec<egui::Event>,
) -> Vec<String> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        events,
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel_contents(ui, c, 1, live_ms);
        });
    });
    let mut texts = Vec::new();
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    out.shapes
        .iter()
        .for_each(|s| collect(&s.shape, &mut texts));
    texts
}

fn value(c: &[effects::EffectControl], name: &str) -> f32 {
    find(c, name).unwrap().value.get()
}

#[test]
fn the_panel_names_every_pane_and_control() {
    let texts = frame(&crate::fonts::context(), &probe_controls(), None, vec![]);
    for label in [
        "SWEEP", "FEEDBACK", "OUT", "Manual", "Depth", "Rate", "Free", "Sync", "Feedback",
        "Low cut", "Width", "Tape", "Mix",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
    }
}

/// The graph's rect on the screen the tests draw at: found by drawing it once.
fn graph_rect(ctx: &egui::Context, c: &[effects::EffectControl]) -> egui::Rect {
    let mut rect = egui::Rect::NOTHING;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                titled_pane(ui, "Sweep", 0.0, None, |ui| {
                    let width = 3.0 * l_knob_column_width() + 2.0 * PANEL_ROW_GAP;
                    let before = ui.cursor().min;
                    draw_graph(ui, c, 1, None, width);
                    rect = egui::Rect::from_min_size(before, egui::vec2(width, GRAPH_HEIGHT));
                });
            });
        });
    });
    rect
}

#[test]
fn the_graphs_deepest_point_sits_at_the_first_notch_and_follows_the_delay() {
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(300.0, GRAPH_HEIGHT));
    for delay_ms in [0.5, 2.0, 6.0] {
        let points = graph_points(delay_ms, 0.5, None, rect);
        let deepest = points
            .iter()
            .rev()
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        let notch = freq_to_x(first_notch_hz(delay_ms), rect);
        assert!(
            (deepest.x - notch).abs() <= 2.0,
            "{delay_ms} ms: {deepest:?} vs {notch}"
        );
    }
}

#[test]
fn a_negative_feedback_puts_its_notches_on_the_multiples_of_the_delay_rate() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, GRAPH_HEIGHT));
    let points = graph_points(2.0, -0.5, None, rect);
    // 1 / 2 ms = 500 Hz, then 1 kHz: every notch reaches the floor of the graph.
    for hz in [500.0, 1000.0] {
        let x = freq_to_x(hz, rect);
        assert!(points
            .iter()
            .any(|p| (p.x - x).abs() < 0.5 && p.y > rect.bottom() - 1.0));
    }
}

#[test]
fn without_a_readout_the_graph_draws_at_manual_and_a_readout_moves_it() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let shapes_of = |live_ms| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel_contents(ui, &c, 1, live_ms);
            });
        });
        format!(
            "{:?}",
            out.shapes.iter().map(|s| &s.shape).collect::<Vec<_>>()
        )
    };
    let at_manual = shapes_of(None);
    assert_eq!(at_manual, shapes_of(Some(2.0)), "Manual is 2 ms");
    assert_ne!(at_manual, shapes_of(Some(5.0)));
}

#[test]
fn dragging_the_handle_sets_manual_and_feedback_in_one_undo_step_and_a_right_click_resets() {
    let ctx = crate::fonts::context();
    let c = probe_controls();
    let rect = graph_rect(&ctx, &c);
    let start = handle_pos(2.0, 50.0, rect);
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&c);
    let button = |at, button, pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let primary = egui::PointerButton::Primary;
    let to = start + egui::vec2(60.0, 20.0);
    let mut frames = vec![
        (vec![egui::Event::PointerMoved(start)], false),
        (vec![button(start, primary, true)], true),
    ];
    for step in 1..=4 {
        let at = start + (to - start) * (step as f32 / 4.0);
        frames.push((vec![egui::Event::PointerMoved(at)], true));
    }
    frames.push((vec![button(to, primary, false)], false));
    frames.push((Vec::new(), false));
    for (now, (events, pointer_down)) in frames.into_iter().enumerate() {
        let input = crate::param_undo::GestureInput {
            pointer_down,
            now: now as f64,
            ..Default::default()
        };
        undo.frame(&c, input, || {
            frame(&ctx, &c, None, events);
        });
    }
    assert!(
        value(&c, "Manual") < 2.0,
        "right is a shorter delay: a higher notch"
    );
    assert!(value(&c, "Feedback") < 50.0, "down lowers Feedback");
    assert_eq!(undo.pushed(), 1, "one step for both parameters");

    let secondary = egui::PointerButton::Secondary;
    let at = rect.center();
    frame(&ctx, &c, None, vec![egui::Event::PointerMoved(at)]);
    frame(&ctx, &c, None, vec![button(at, secondary, true)]);
    frame(&ctx, &c, None, vec![button(at, secondary, false)]);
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
fn the_low_cuts_lowest_position_reads_off() {
    assert_eq!(LOW_CUT_FORMAT.display(19.0), "Off");
    assert_eq!(LOW_CUT_FORMAT.display(100.0), "100 Hz");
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
