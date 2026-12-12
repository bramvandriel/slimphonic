//! Test-only: the De-esser panel headless: the display above two panes of one height, every
//! label, Listen and Band as one undo step each, the tapers and the probe against the plugin.

use super::*;
use crate::param_undo::ParamUndo;
use crate::ui::panel_probe::{drag_through_undo, find_text, walk, MEASURED_SIZE_SAFETY_MARGIN};
use crate::ui::widgets::DYNAMICS_TOP_ROW_HEIGHT;

const SCREEN: egui::Vec2 = egui::vec2(900.0, 400.0);

/// One frame of the panel `width` wide on a slot with the mono tap (so the display is drawn).
fn frame(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    width: f32,
    events: Vec<egui::Event>,
) -> (Vec<egui::epaint::ClippedShape>, [egui::Rect; 2]) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        events,
        ..Default::default()
    };
    let mut panes = [egui::Rect::NOTHING; 2];
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.allocate_ui(egui::vec2(width, SCREEN.y), |ui| {
                panes = draw_panel_rects(ui, slot);
            });
        });
    });
    (out.shapes, panes)
}

fn tapped_slot() -> Arc<effects::EffectSlot> {
    crate::ui::panel_probe::probe_tapped_slot(
        "De-esser",
        probe_controls(),
        effects::TapLayout::Mono,
    )
}

#[test]
fn the_panel_has_the_display_above_two_panes() {
    let slot = tapped_slot();
    let width = measure_panel_size().x;
    assert!(
        (width - PANEL_WIDTH).abs() <= MEASURED_SIZE_SAFETY_MARGIN + 1.0,
        "{width}"
    );
    let (shapes, [detect, reduce]) = frame(&crate::fonts::context(), &slot, width, vec![]);
    let (mut display, mut knobs) = (None, Vec::new());
    for s in &shapes {
        walk(&s.shape, &mut |shape| match shape {
            egui::Shape::Rect(r) if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01 => {
                display = Some(r.rect);
            }
            egui::Shape::Circle(c) if c.fill == egui::Color32::BLACK => knobs.push(c.center),
            _ => {}
        });
    }
    let display = display.expect("the display is drawn");
    let row = detect.union(reduce);
    assert!(display.bottom() <= row.top(), "{display:?} {row:?}");
    assert_eq!(display.left(), row.left());
    assert!((display.width() - row.width()).abs() <= MEASURED_SIZE_SAFETY_MARGIN + 1.0);
    assert!(
        (row.width() - PANEL_WIDTH).abs() <= MEASURED_SIZE_SAFETY_MARGIN,
        "{row:?}"
    );
    // Each widened pane centres its controls (a label's galley sits a pixel or two off its pill).
    let x = |text| find_text(&shapes, text).unwrap().center().x;
    let listen = x("Listen");
    assert!(
        (listen - detect.center().x).abs() < 3.0,
        "{listen} {detect:?}"
    );
    let pills = (x("Split") + x("Wide")) / 2.0;
    assert!(
        (pills - reduce.center().x).abs() < 3.0,
        "{pills} {reduce:?}"
    );
    assert!(
        (detect.height() - reduce.height()).abs() < 0.01,
        "{detect:?} {reduce:?}"
    );
    for label in [
        "DETECT",
        "REDUCE",
        "Frequency",
        "Threshold",
        "Range",
        "Split",
        "Wide",
        "Listen",
    ] {
        assert!(find_text(&shapes, label).is_some(), "{label} was not drawn");
    }
    // Threshold (L) and Range (M) are one line: one knob centre and one label centre.
    knobs.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(knobs.len(), 3);
    assert!((knobs[1].y - knobs[2].y).abs() < 0.5, "{knobs:?}");
    let label_y = |text| find_text(&shapes, text).unwrap().center().y;
    assert!((label_y("Threshold") - label_y("Range")).abs() < 0.5);
}

#[test]
fn every_pill_is_borderless() {
    let slot = probe_effect_slot("De-esser", probe_controls());
    crate::ui::panel_probe::assert_pills_are_borderless(3, |ui| {
        draw_panel(ui, &slot);
    });
}

#[test]
fn listen_and_band_undo_as_one_step_each() {
    let slot = tapped_slot();
    let c = &slot.controls;
    let mut undo = ParamUndo::default();
    undo.bind(c);
    let ctx = crate::fonts::context();
    let shapes = frame(&ctx, &slot, 400.0, vec![]).0;
    for label in ["Listen", "Wide"] {
        let at = find_text(&shapes, label).unwrap().center();
        drag_through_undo(c, &mut undo, (at, egui::Vec2::ZERO), |events| {
            frame(&ctx, &slot, 400.0, events);
            egui::Rect::NOTHING
        });
    }
    let value = |name| find(c, name).unwrap().value.get();
    assert_eq!((value("Listen"), value("Band")), (1.0, 1.0));
    assert!(undo.undo(c, None));
    assert_eq!((value("Listen"), value("Band")), (1.0, 0.0));
    assert!(undo.undo(c, None));
    assert_eq!(value("Listen"), 0.0);
    assert!(!undo.undo(c, None));
}

#[test]
fn tapered_knobs_match_the_panel() {
    let slot = probe_effect_slot("De-esser", probe_controls());
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_DEESSER_ID,
        false,
        &slot.controls,
        |ui| {
            draw_panel(ui, &slot);
        },
    );
}

/// `probe_controls` mirrors the real plugin's params.
#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim De-esser", &probe_controls());
}
