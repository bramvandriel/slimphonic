//! Slim De-esser's panel (`BundledEffectKind::DeEsser`, a mono tap): the level display across
//! the panel's width (the shared `WaveformOverlay`, the plugin's reduction as its accent line on
//! a 0 to -24 dB axis), then two panes of one height with their knobs on the floor: Detect
//! (Frequency, Listen under it) and Reduce (Threshold and Range, Split | Wide under them).
//! Params are looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot, PerScale};
use super::widgets::{
    control_pill_row, db_format, dynamics_knob_sized, dynamics_top_row_with,
    measure_dynamics_panel, on_floor, pane_probe, titled_pane, toggle_pill, KnobFormat, KnobSize,
    PillSpec, WaveformOverlay, PANEL_ROW_GAP, PILL_SPACING, PUSH_TO_FLOOR_SLACK,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::texts;

/// Salt offset for the in-frame probe that measures the panes' heights.
const PROBE_SALT: usize = 0x0de5_c0de;
/// Column widths as multiples of the knob's size, measured on the labels ("Frequency",
/// "Threshold", "Range") and the value texts ("12.0 kHz", "-40.0 dB").
const FREQUENCY_FACTOR: f32 = 3.0;
const THRESHOLD_FACTOR: f32 = 2.2;
const RANGE_FACTOR: f32 = 2.0;
const BAND_LABELS: [&str; 2] = ["Split", "Wide"];

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let panes = draw_panel_rects(ui, slot);
    panes[0].union(panes[1]).size()
}

/// The panel, returning the two panes' rects.
fn draw_panel_rects(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> [egui::Rect; 2] {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    dynamics_top_row_with(ui, slot, salt, None, WaveformOverlay::DE_ESSER, |_| {});
    ui.horizontal(|ui| {
        let height = pane_height(ui, salt);
        [
            draw_detect_pane(ui, c, salt, height),
            draw_reduce_pane(ui, c, salt, height),
        ]
    })
    .inner
}

/// Both panes' height: the taller one's own (measured on the probe controls) plus the room
/// `push_to_floor` leaves under a floor row, so both panes' knobs sit on that floor.
fn pane_height(ui: &mut egui::Ui, salt: usize) -> f32 {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    let salt = salt.wrapping_add(PROBE_SALT);
    let natural = [
        draw_detect_pane(&mut probe, &controls, salt, 0.0),
        draw_reduce_pane(&mut probe, &controls, salt, 0.0),
    ];
    natural.iter().map(|r| r.height()).fold(0.0, f32::max) + PUSH_TO_FLOOR_SLACK
}

fn draw_detect_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Detect", height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.vertical(|ui| {
                let size = KnobSize::M;
                let knob = dynamics_knob_sized(
                    ui,
                    c,
                    salt,
                    "Frequency",
                    "Frequency",
                    size,
                    KnobFormat::Frequency,
                    FREQUENCY_FACTOR,
                );
                if let Some(knob) = knob {
                    knob.on_hover_text(texts::text("deesser.frequency"));
                }
                if let Some(listen) = find(c, "Listen") {
                    let width = size.px() * FREQUENCY_FACTOR;
                    toggle_pill(ui, listen, "Listen", width)
                        .on_hover_text(texts::text("deesser.listen"));
                }
            });
        });
    })
    .0
}

fn draw_reduce_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, "Reduce", height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.vertical(|ui| {
                let columns = [
                    (
                        "Threshold",
                        KnobSize::L,
                        THRESHOLD_FACTOR,
                        "deesser.threshold",
                    ),
                    ("Range", KnobSize::M, RANGE_FACTOR, "deesser.range"),
                ];
                ui.horizontal_top(|ui| {
                    for (name, size, factor, hover) in columns {
                        // The smaller knob is dropped half the size difference, so both knobs
                        // share one centre.
                        ui.vertical(|ui| {
                            ui.add_space((KnobSize::L.px() - size.px()) / 2.0);
                            let knob = dynamics_knob_sized(
                                ui,
                                c,
                                salt,
                                name,
                                name,
                                size,
                                db_format(1),
                                factor,
                            );
                            if let Some(knob) = knob {
                                knob.on_hover_text(texts::text(hover));
                            }
                        });
                    }
                });
                // The two pills span the knob columns above them.
                let row = columns
                    .iter()
                    .map(|(_, size, factor, _)| size.px() * factor)
                    .sum::<f32>()
                    + ui.spacing().item_spacing.x;
                if let Some(band) = find(c, "Band") {
                    let hover = texts::text("deesser.band");
                    let pills: Vec<PillSpec> = BAND_LABELS
                        .iter()
                        .enumerate()
                        .map(|(value, label)| PillSpec::new(value, label).with_hover(hover))
                        .collect();
                    let width = (row - PILL_SPACING) / 2.0;
                    control_pill_row(ui, band, &pills, width, PILL_SPACING);
                }
            });
        });
    })
    .0
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    (name == "Frequency").then_some(KnobFormat::Frequency)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    measure_dynamics_panel(&MEASURED, 0.0, |ui| {
        draw_panel(ui, &probe_effect_slot("De-esser", probe_controls()))
    })
}

/// The plugin's ranges and defaults.
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Threshold", -40.0, 0.0, -20.0),
        ("Range", 0.0, 24.0, 8.0),
        ("Frequency", 2000.0, 12000.0, 6000.0),
        ("Band", 0.0, 1.0, 0.0),
        ("Listen", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod tests;
