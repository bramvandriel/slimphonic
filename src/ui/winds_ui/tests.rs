//! Test-only: the Slim Wind Instruments' panel headless: one row per family that has an
//! instrument, one pill width, the pills' actions, the strip greyed outside the instrument's
//! keys, and the window size.

use super::*;
use crate::ui::effects_ui::panel_knob_formats;
use crate::ui::panel_probe::{find_text, lit_white_keys};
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
            ("Brass", vec![(0, "Trumpet")]),
            ("Woodwinds", vec![(1, "Sax")])
        ]
    );
    let (_, shapes) = frame(&ctx, &handle(), u128::MAX, vec![]);
    let at = |text| find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not drawn"));
    assert!(find_text(&shapes, "Harmonica").is_none());
    // Pills of one width start at one place, so their centred names share a centre.
    assert!((at("Trumpet").center().x - at("Sax").center().x).abs() < 0.5);
    for label in [
        "Brass",
        "Woodwinds",
        "Play",
        "Breath",
        "Vibrato rate",
        "Level",
    ] {
        at(label);
    }
}

#[test]
fn the_instrument_and_play_pills_set_their_parameters() {
    let ctx = crate::fonts::context();
    for (label, param, value) in [
        ("Sax", INSTRUMENT_PARAM, 1.0),
        ("Mono", PLAY_PARAM, 1.0),
        ("Mono glide", PLAY_PARAM, 2.0),
    ] {
        let h = handle();
        let (_, shapes) = frame(&ctx, &h, u128::MAX, vec![]);
        let actions = click(&ctx, &h, find_text(&shapes, label).unwrap().center());
        assert_eq!(actions.len(), 1, "{label}");
        apply_winds_action(&h.controls, actions[0]);
        assert_eq!(
            find(&h.controls, param).unwrap().value.get(),
            value,
            "{label}"
        );
    }
}

#[test]
fn the_strip_greys_the_keys_outside_the_range() {
    let ctx = crate::fonts::context();
    let range = |keys: std::ops::RangeInclusive<u8>| keys.fold(0u128, |m, k| m | 1 << k);
    let lit = |playable| lit_white_keys(&frame(&ctx, &handle(), playable, vec![]).1);
    let (all, some, none) = (lit(u128::MAX), lit(range(53..=84)), lit(0));
    assert!(all > some && some > 0, "{all} {some}");
    assert_eq!(none, 0);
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
    assert!(size.x >= 4.0 * COLUMN_WIDTH, "{size:?}");
    eprintln!("winds panel size: {size:?}");
}
