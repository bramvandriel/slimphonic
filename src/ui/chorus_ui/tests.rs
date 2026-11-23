//! Test-only: the Slim Chorus panel headless: what it draws free and synced, the three panes in
//! one row, the Type pills, a reset, the measured size, the tapers and the probe against the
//! bundled plugin.

use super::*;

const SCREEN: egui::Vec2 = egui::vec2(900.0, 400.0);

/// One frame of the panel's contents over `c` with `events`; returns every text drawn with its
/// rect, and the panes' rects.
fn frame(
    ctx: &egui::Context,
    c: &[effects::EffectControl],
    events: Vec<egui::Event>,
) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        events,
        ..Default::default()
    };
    let mut panes = Vec::new();
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                panes = PANE_ORDER
                    .into_iter()
                    .map(|pane| draw_pane(ui, pane, c, 1, 0.0))
                    .collect();
            });
        });
    });
    let mut texts = Vec::new();
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    (texts, panes)
}

fn text_rect(texts: &[(String, egui::Rect)], text: &str) -> egui::Rect {
    texts
        .iter()
        .find(|(t, _)| t == text)
        .unwrap_or_else(|| panic!("{text} was not drawn in {texts:?}"))
        .1
}

fn set(c: &[effects::EffectControl], name: &str, value: f32) {
    find(c, name).unwrap().value.set(value);
}

fn click(at: egui::Pos2, times: usize) -> Vec<egui::Event> {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut events = vec![egui::Event::PointerMoved(at)];
    for _ in 0..times {
        events.push(button(true));
        events.push(button(false));
    }
    events
}

#[test]
fn chorus_view_names_every_control_and_pane() {
    let c = probe_controls();
    let (texts, _) = frame(&crate::fonts::context(), &c, vec![]);
    for label in [
        "CHORUS", "TONE", "OUT", "Classic", "Ensemble", "Wide", "Free", "Sync", "Rate", "Depth",
        "Width", "High cut", "Low cut", "Colour", "Mix",
    ] {
        text_rect(&texts, label);
    }
}

#[test]
fn chorus_view_shows_hertz_when_free_and_the_division_when_synced() {
    let c = probe_controls();
    let ctx = crate::fonts::context();
    set(&c, "Rate", 2.0);
    let (texts, _) = frame(&ctx, &c, vec![]);
    text_rect(&texts, "2.00 Hz");
    assert!(!texts
        .iter()
        .any(|(t, _)| t == note_values::CHORUS_LABELS[2]));
    set(&c, "Sync", 1.0);
    let (texts, _) = frame(&ctx, &c, vec![]);
    text_rect(&texts, note_values::CHORUS_LABELS[2]);
    assert!(!texts.iter().any(|(t, _)| t == "2.00 Hz"));
}

#[test]
fn chorus_view_sits_in_one_row_in_signal_order_on_one_top() {
    let (_, panes) = frame(&crate::fonts::context(), &probe_controls(), vec![]);
    assert_eq!(panes.len(), 3);
    for pair in panes.windows(2) {
        let gap = pair[1].left() - pair[0].right();
        assert!((0.0..=PANEL_ROW_GAP + 0.5).contains(&gap), "{pair:?}");
    }
    assert!(panes.iter().all(|p| p.top() == panes[0].top()), "{panes:?}");
}

#[test]
fn the_three_type_pills_select_values_0_1_and_2() {
    let c = probe_controls();
    let ctx = crate::fonts::context();
    let (texts, _) = frame(&ctx, &c, vec![]);
    for (value, label) in ["Classic", "Ensemble", "Wide"]
        .into_iter()
        .enumerate()
        .rev()
    {
        let at = text_rect(&texts, label).center();
        frame(&ctx, &c, click(at, 1));
        assert_eq!(
            find(&c, "Type").unwrap().value.get(),
            value as f32,
            "{label}"
        );
    }
}

#[test]
fn a_double_click_on_a_knob_resets_it_to_the_default() {
    let c = probe_controls();
    let ctx = crate::fonts::context();
    set(&c, "Depth", 80.0);
    let (texts, _) = frame(&ctx, &c, vec![]);
    let label = text_rect(&texts, "Depth");
    let at = egui::pos2(
        label.center().x,
        label.bottom() + KnobSize::L.px() / 2.0 + 4.0,
    );
    frame(&ctx, &c, click(at, 2));
    assert_eq!(find(&c, "Depth").unwrap().value.get(), 50.0);
}

#[test]
fn the_measured_size_is_stable_and_fits_one_row() {
    let size = measure_panel_size();
    assert_eq!(size, measure_panel_size());
    assert!(
        size.x > 100.0 && size.y > 80.0 && size.y <= 200.0,
        "{size:?}"
    );
}

#[test]
fn tapered_knobs_match_the_panel() {
    let controls = probe_controls();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_CHORUS_ID,
        false,
        &controls,
        |ui| {
            draw_panel_contents(ui, &controls, 1);
        },
    );
}

#[test]
fn every_heading_rule_fits_and_every_pill_is_borderless() {
    let controls = probe_controls();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel_contents(ui, &controls, 1);
    });
    assert_eq!(rules, 3, "the three pane titles");
    crate::ui::panel_probe::assert_pills_are_borderless(5, |ui| {
        draw_panel_contents(ui, &controls, 1);
    });
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Chorus", &probe_controls());
}

#[test]
fn the_tone_pane_is_three_label_knob_rows_in_order() {
    let c = probe_controls();
    let ctx = crate::fonts::context();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        ..Default::default()
    };
    let mut drawn = None;
    crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            drawn = Some(draw_tone_rows(ui, &c, 1, 0.0));
        });
    });
    let (pane, rows) = drawn.unwrap();
    let left = pane.left() + crate::ui::widgets::PANE_LEFT_MARGIN;
    let right = pane.right() - crate::ui::widgets::PANE_RIGHT_MARGIN;
    assert_eq!(rows.len(), 3);
    for pair in rows.windows(2) {
        assert!(
            pair[0].rect.bottom() <= pair[1].rect.top() + 0.5,
            "{rows:?}"
        );
    }
    for row in &rows {
        assert!((row.label.left() - left).abs() < 0.5, "{row:?} vs {left}");
        assert!((row.knob.right() - right).abs() < 0.5, "{row:?} vs {right}");
        assert_eq!(row.knob.size(), rows[0].knob.size());
    }
    let (texts, _) = frame(&ctx, &c, vec![]);
    let tops: Vec<f32> = ["High cut", "Low cut", "Colour"]
        .into_iter()
        .map(|l| text_rect(&texts, l).top())
        .collect();
    assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
}
