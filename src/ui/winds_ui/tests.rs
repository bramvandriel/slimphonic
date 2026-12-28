//! Test-only: the Slim Wind Instruments' panel headless: one row per family that has an
//! instrument, one pill width, the pills' actions, and the window size.

use super::*;
use crate::ui::effects_ui::panel_knob_formats;
use crate::ui::panel_probe::{drag_through_undo, find_text, shape_colours, walk};
use crate::ui::BundledInstrumentKind;

fn handle() -> Arc<InstrumentHandle> {
    probe_instrument_handle(
        crate::BUNDLED_WINDS_ID,
        "Slim Wind Instruments",
        probe_controls(0),
    )
}

/// One frame of the panel over `handle` with `events`: the actions and the painted shapes.
fn frame(
    ctx: &egui::Context,
    handle: &InstrumentHandle,
    playable: u128,
    events: Vec<egui::Event>,
) -> (Vec<WindsAction>, Vec<egui::epaint::ClippedShape>) {
    let mut actions = Vec::new();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 400.0),
        )),
        events,
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let view = winds_view(&handle.controls, None, playable);
            actions = draw_view(ui, &view, &handle.controls, 1).actions;
        });
    });
    (actions, out.shapes)
}

fn click(ctx: &egui::Context, h: &InstrumentHandle, at: egui::Pos2) -> Vec<WindsAction> {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(ctx, h, u128::MAX, vec![egui::Event::PointerMoved(at)]);
    frame(ctx, h, u128::MAX, vec![button(true)]);
    frame(ctx, h, u128::MAX, vec![button(false)]).0
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin(
        "Slim Wind Instruments",
        &probe_controls(0),
    );
}

#[test]
fn a_family_with_no_instrument_draws_no_row_and_the_others_one_pill_width() {
    let ctx = crate::fonts::context();
    let view = winds_view(&handle().controls, None, u128::MAX);
    let rows: Vec<_> = view
        .rows
        .iter()
        .map(|r| (r.label, r.pills.clone()))
        .collect();
    assert_eq!(
        rows,
        [
            (
                "Trumpet",
                vec![(0, "Open"), (9, "Straight"), (10, "Harmon")]
            ),
            ("Brass", vec![(6, "Horn"), (7, "Tuba"), (8, "Trombone")]),
            (
                "Woodwinds",
                vec![
                    (1, "Sax"),
                    (2, "Clarinet"),
                    (3, "Flute"),
                    (4, "Bassoon"),
                    (5, "Oboe")
                ]
            )
        ]
    );
    let (_, shapes) = frame(&ctx, &handle(), u128::MAX, vec![]);
    let at = |text| find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not drawn"));
    assert!(find_text(&shapes, "Harmonica").is_none());
    // Pills of one width start at one place, so their centred names share a centre.
    assert!((at("Open").center().x - at("Sax").center().x).abs() < 0.5);
}

#[test]
fn each_pill_sets_its_instrument_and_is_then_the_only_one_lit() {
    let ctx = crate::fonts::context();
    let h = handle();
    // A lit pill's label has a colour of its own.
    let colour = |name: &str| {
        let mut colour = None;
        for s in &frame(&ctx, &h, u128::MAX, vec![]).1 {
            walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Text(t) if t.galley.text() == name => {
                    colour = Some(shape_colours(shape))
                }
                _ => {}
            });
        }
        colour.expect("the pill is drawn")
    };
    for value in (0..INSTRUMENTS.len()).rev() {
        let (_, shapes) = frame(&ctx, &h, u128::MAX, vec![]);
        let pill = find_text(&shapes, INSTRUMENTS[value].name).unwrap();
        for action in click(&ctx, &h, pill.center()) {
            apply_winds_action(&h.controls, action);
        }
        let chosen = find(&h.controls, INSTRUMENT_PARAM).unwrap().value.get();
        assert_eq!(chosen, value as f32);
        frame(&ctx, &h, u128::MAX, vec![egui::Event::PointerGone]);
        let lit = colour(INSTRUMENTS[value].name);
        let same = INSTRUMENTS.iter().filter(|i| colour(i.name) == lit);
        assert_eq!(same.count(), 1, "{value}");
    }
}

#[test]
fn section_turns_in_whole_steps_as_one_undo_step_on_the_knobs_one_line() {
    let ctx = crate::fonts::context();
    let h = handle();
    let section = find(&h.controls, "Section").unwrap();
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&h.controls);
    let (_, shapes) = frame(&ctx, &h, u128::MAX, vec![]);
    let mut faces = Vec::new();
    for s in &shapes {
        walk(&s.shape, &mut |shape| match shape {
            egui::Shape::Circle(c) if c.fill == egui::Color32::BLACK => faces.push(c.center),
            _ => {}
        });
    }
    assert_eq!(faces.len(), KNOBS.len());
    // The Section's number and the Play pill stand on the knobs' line.
    let [number, play] = ["1", "Mono"].map(|t| find_text(&shapes, t).unwrap().center().y);
    for y in faces.iter().map(|f| f.y).chain([number, play]) {
        assert!((y - faces[0].y).abs() < 1.0, "{y} against {}", faces[0].y);
    }
    let mut seen = vec![1.0];
    let up = (faces[4], egui::vec2(0.0, -400.0));
    drag_through_undo(&h.controls, &mut undo, up, |events| {
        frame(&ctx, &h, u128::MAX, events);
        seen.push(section.value.get());
        egui::Rect::NOTHING
    });
    assert!(seen.iter().all(|v| [1.0, 2.0, 3.0].contains(v)), "{seen:?}");
    assert_eq!(section.value.get(), 3.0);
    assert!(undo.undo(&h.controls, None));
    assert_eq!(section.value.get(), 1.0);
}

#[test]
fn the_play_pill_cycles_the_three_steps_and_reads_one_line_in_each() {
    let ctx = crate::fonts::context();
    let h = handle();
    // (the word clicked, the value after the click, whether "Glide" is drawn before it)
    for (word, value, glide) in [
        ("Mono", 1.0, false),
        ("Mono", 2.0, false),
        ("Glide", 0.0, true),
    ] {
        let (_, shapes) = frame(&ctx, &h, u128::MAX, vec![]);
        assert_eq!(find_text(&shapes, "Glide").is_some(), glide, "{value}");
        click(&ctx, &h, find_text(&shapes, word).unwrap().center());
        assert_eq!(find(&h.controls, PLAY_PARAM).unwrap().value.get(), value);
    }
}

#[test]
fn each_play_label_fits_the_pill_with_its_normal_margin_at_every_scale() {
    for scale in [1.0_f32, 1.5] {
        let ctx = crate::fonts::context_at(scale);
        crate::ui::panel_probe::probe_frame_in(ctx, |ui| {
            for label in PLAY_LABELS {
                let needed = pill_width_tight(ui, &[label]);
                assert!(needed <= play_pill_width(), "{label} at {scale}: {needed}");
                assert_eq!(label.lines().count(), 1, "{label}");
            }
        });
    }
}

#[test]
fn the_panel_gets_its_formats_and_its_id_however_the_plugin_was_loaded() {
    assert_eq!(
        BundledInstrumentKind::from_plugin_id("com.slimphonic.winds"),
        Some(BundledInstrumentKind::Winds)
    );
    assert!(!BundledInstrumentKind::Winds.has_preset_bar());
    let controls = probe_controls(0);
    let formats = panel_knob_formats(Some(crate::BUNDLED_WINDS_ID), true, &controls);
    for (control, format) in controls.iter().zip(&formats) {
        let drawn = KNOBS.iter().any(|k| control.has_name(k.param));
        assert_eq!(format.is_some(), drawn, "{}", control.name());
    }
}

#[test]
fn the_window_holds_the_rows_the_knobs_and_the_strip() {
    let size = measure_panel_size();
    let rows = 3.0 * crate::ui::widgets::PILL_HEIGHT;
    let strip = crate::ui::sampler_ui::STRIP_HEIGHT;
    assert!(size.y >= rows + KNOB.px() + strip, "{size:?}");
    assert!(size.x >= 6.0 * COLUMN_WIDTH, "{size:?}");
}
