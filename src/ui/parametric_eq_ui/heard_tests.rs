//! An Add or Multiply lane moves what the EQ draws, never what a drag edits.

use super::*;
use crate::atomic_value::{with_shown_block, LANE_ADJUST};

/// Band 7 (index 6) with base Freq 20 kHz and a heard 5 kHz stamped in block 10.
fn controls_with_band_7_heard() -> Vec<EffectControl> {
    let controls = probe_controls();
    let freq = band_control(&controls, 6, SLOT_FREQ);
    freq.value.set(20_000.0);
    freq.heard.set_lanes(LANE_ADJUST);
    freq.heard.stamp(&freq.value, 10, 5000.0);
    controls
}

fn flatten(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Shape> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(inner) => inner.iter().for_each(|s| walk(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// One frame of the real panel after `events`; the seven tokens' centres (band 1 first).
fn token_centres(
    ctx: &egui::Context,
    controls: &[EffectControl],
    events: Vec<egui::Event>,
) -> Vec<egui::Pos2> {
    let out = crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(PANEL_WIDTH);
                draw_panel(ui, 0, controls, 48_000, None);
            });
        },
    );
    let tokens: Vec<egui::Pos2> = flatten(&out.shapes)
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Circle(c)
                if c.fill != egui::Color32::TRANSPARENT
                    && (c.radius == TOKEN_SIZE / 2.0 || c.radius == SELECTED_TOKEN_SIZE / 2.0) =>
            {
                Some(c.center)
            }
            _ => None,
        })
        .collect();
    assert_eq!(tokens.len(), BAND_COUNT, "one token per band");
    tokens
}

#[test]
fn the_bands_read_the_heard_value_while_the_lane_is_current() {
    let controls = controls_with_band_7_heard();
    assert_eq!(
        with_shown_block(10, || read_band(&controls, 6).freq_hz),
        5000.0
    );
    assert_eq!(
        with_shown_block(10, || band_control(&controls, 6, SLOT_FREQ).value.get()),
        20_000.0,
        "the base stays"
    );
}

#[test]
fn the_token_returns_to_the_set_value_when_the_lane_ends() {
    let controls = controls_with_band_7_heard();
    let ctx = crate::fonts::context();
    let heard = with_shown_block(10, || token_centres(&ctx, &controls, Vec::new()));
    // Band 6's own Freq is 5 kHz: the heard token sits over it.
    assert_eq!(heard[6].x, heard[5].x);
    let later = with_shown_block(10_000, || token_centres(&ctx, &controls, Vec::new()));
    assert!(later[6].x > heard[6].x + 100.0, "back at 20 kHz");
}

#[test]
fn a_drag_of_a_heard_token_edits_relative_to_the_base() {
    let controls = controls_with_band_7_heard();
    let ctx = crate::fonts::context();
    let at = with_shown_block(10, || token_centres(&ctx, &controls, Vec::new()))[6];
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let to = at - egui::vec2(40.0, 0.0);
    for events in [
        vec![egui::Event::PointerMoved(at)],
        vec![button(at, true)],
        vec![egui::Event::PointerMoved(to)],
        vec![button(to, false)],
    ] {
        with_shown_block(10, || token_centres(&ctx, &controls, events));
    }
    let freq = band_control(&controls, 6, SLOT_FREQ);
    // 40 px left of the heard 5 kHz would be near 3 kHz; of the base 20 kHz, about 13 kHz.
    assert!(freq.value.get() > 10_000.0, "got {}", freq.value.get());
    assert!(freq.value.get() < 20_000.0, "it moved");
    assert_eq!(
        freq.heard.at(10),
        Some(5000.0),
        "the stamp is the audio pass's"
    );
}
