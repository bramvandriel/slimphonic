//! Slim De-esser's panel (`BundledEffectKind::DeEsser`, a mono tap): the level display across
//! the panel's width (the shared `WaveformOverlay`, the plugin's reduction as its accent line on
//! a 0 to -24 dB axis), then two panes of one height with their knobs on the floor: Detect
//! (Frequency, Listen under it) and Reduce (Threshold and Range, Split | Wide under them).
//! Params are looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot, PerScale};
use super::widgets::{
    control_pill_row, db_format, dynamics_knob_sized, dynamics_top_row_with, indexed_pills,
    knob_column, knob_control_ui, measure_dynamics_panel, on_floor, pane_probe, titled_pane,
    toggle_pill, KnobFormat, KnobSize, PillSpec, WaveformOverlay, PANEL_ROW_GAP, PILL_SPACING,
    PUSH_TO_FLOOR_SLACK,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::texts;

/// Salt offset for the in-frame probe that measures the panes' heights.
const PROBE_SALT: usize = 0x0de5_c0de;
/// The panel's width, like the Transient Shaper's scope floor: the level display needs room.
const PANEL_WIDTH: f32 = 320.0;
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
        let (height, [detect, reduce]) = pane_sizes(ui, salt);
        [
            draw_detect_pane(ui, c, salt, height, Some(detect)),
            draw_reduce_pane(ui, c, salt, height, Some(reduce)),
        ]
    })
    .inner
}

/// Both panes' height (the taller one's own, measured on the probe controls, plus the room
/// `push_to_floor` leaves under a floor row, so both panes' knobs sit on that floor) and their
/// widths: the natural ones scaled so the row, the gap unchanged, is `PANEL_WIDTH` wide.
fn pane_sizes(ui: &mut egui::Ui, salt: usize) -> (f32, [f32; 2]) {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    let salt = salt.wrapping_add(PROBE_SALT);
    let natural = [
        draw_detect_pane(&mut probe, &controls, salt, 0.0, None),
        draw_reduce_pane(&mut probe, &controls, salt, 0.0, None),
    ];
    let height = natural.iter().map(|r| r.height()).fold(0.0, f32::max) + PUSH_TO_FLOOR_SLACK;
    let scale =
        (PANEL_WIDTH - ui.spacing().item_spacing.x) / (natural[0].width() + natural[1].width());
    (height, natural.map(|r| r.width() * scale))
}

/// `width` is the pane's outer width, `None` for the content's own.
fn draw_detect_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Detect", height, width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.with_layout(pane_layout(width), |ui| {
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

/// A pane's contents centred when the pane was widened; a content-sized probe stays
/// content-sized.
fn pane_layout(width: Option<f32>) -> egui::Layout {
    egui::Layout::top_down(if width.is_some() {
        egui::Align::Center
    } else {
        egui::Align::Min
    })
}

fn draw_reduce_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
    width: Option<f32>,
) -> egui::Rect {
    titled_pane(ui, "Reduce", height, width, |ui| {
        on_floor(ui, salt, |ui, salt| {
            let columns = [
                (
                    "Threshold",
                    KnobSize::L,
                    THRESHOLD_FACTOR,
                    "deesser.threshold",
                ),
                ("Range", KnobSize::M, RANGE_FACTOR, "deesser.range"),
            ];
            // The two pills span the knob columns above them.
            let row = columns
                .iter()
                .map(|(_, size, factor, _)| size.px() * factor)
                .sum::<f32>()
                + ui.spacing().item_spacing.x;
            ui.with_layout(pane_layout(width), |ui| {
                // The knob and pill rows as one block, as wide as the columns.
                let block = egui::vec2(row, ui.available_height());
                ui.allocate_ui_with_layout(block, egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.horizontal_top(|ui| {
                        for (name, size, factor, hover) in columns {
                            let Some(ctrl) = find(c, name) else { continue };
                            // Each knob is centred in a cell as tall as the L knob: one centre line
                            // and, the cells being equal, one label line.
                            let knob = knob_column(ui, name, size.px() * factor, |ui| {
                                let cell = egui::vec2(ui.available_width(), KnobSize::L.px());
                                let layout = egui::Layout::left_to_right(egui::Align::Center)
                                    .with_main_align(egui::Align::Center);
                                let id = egui::Id::new((salt, name));
                                ui.allocate_ui_with_layout(cell, layout, |ui| {
                                    knob_control_ui(ui, id, ctrl, size, db_format(1))
                                })
                                .inner
                            });
                            knob.on_hover_text(texts::text(hover));
                        }
                    });
                    if let Some(band) = find(c, "Band") {
                        let hover = texts::text("deesser.band");
                        let pills: Vec<PillSpec> = indexed_pills(&BAND_LABELS)
                            .into_iter()
                            .map(|pill| pill.with_hover(hover))
                            .collect();
                        let width = (row - PILL_SPACING) / 2.0;
                        control_pill_row(ui, band, &pills, width, PILL_SPACING);
                    }
                });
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
    measure_dynamics_panel(&MEASURED, PANEL_WIDTH, |ui| {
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
