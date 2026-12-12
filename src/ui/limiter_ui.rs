//! The Limiter's dedicated editor panel, laid out like the Compressor's
//! and the Gate's: the transfer graph at the left, then one level chart
//! (the shared `WaveformOverlay`, so it scrolls at their speed) with the
//! gain reduction as its accent line on a magnified 0 to -18 dB axis (the levels keep 0 to -48) and the output's
//! momentary LUFS written at its top left, no gain-reduction meter. Params are looked up by name, with no
//! Attack/Ratio knobs (fixed in the plugin). Four panes, all as tall as
//! the tallest, their knobs on the floor (`on_floor`).

use std::sync::Arc;

use eframe::egui;

use super::effects_ui::face_with_knobs;
use super::panel_probe::{probe_controls_from, probe_effect_slot, PerScale};
use super::widgets::{db_format, ms_format, ms_time_format, KnobFormat, PERCENT_FORMAT};
use super::widgets::{
    dynamics_graph, dynamics_knob as knob, dynamics_knob_sized, dynamics_top_row_with,
    measure_dynamics_panel, on_floor, pane_probe, pill_width_for, titled_pane, toggle_pill,
    DynamicsGraph, KnobSize, LevelDot, WaveformOverlay, PANEL_ROW_GAP, PUSH_TO_FLOOR_SLACK,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::texts;
use dynamics_core::GainMode;

const GRAPH_SIZE: egui::Vec2 = egui::vec2(190.0, 150.0);
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -40.0..=0.0;
/// Mirrors the plugin's `FIXED_RATIO` (a cdylib can't be imported); only
/// draws the curve's shape.
const FIXED_RATIO: f32 = 1000.0;
/// Salt offset for the in-frame probe that measures the panes' heights
/// (StyleGuide section 3).
const PROBE_SALT: usize = 0x11f1_c0de;

/// The pane titles, left to right.
const PANE_TITLES: [&str; 4] = ["Ceiling", "Release", "Detect", "Gain"];
/// The toggle labels. The bit-depth pill shows the state it is in.
const AUTO_LABEL: &str = "Auto";
const TRUE_PEAK_LABEL: &str = "TP";
const DELTA_LABEL: &str = "Delta";
const MATCH_LABEL: &str = "Match";
const LOOKAHEAD_LABEL: &str = "Ahead";

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    // No user-facing Ratio: the graph's ratio is fixed, its handle (still
    // drawn for consistency) can't move.
    let graph = limiter_graph(c, GRAPH_SIZE);
    dynamics_top_row_with(
        ui,
        slot,
        salt,
        graph,
        WaveformOverlay::levels_with_lufs_number(sample_rate),
        |_| {},
    );
    ui.horizontal(|ui| {
        let height = lower_pane_height(ui, salt);
        draw_ceiling_pane(ui, c, salt, height);
        draw_release_pane(ui, c, salt, height);
        draw_detect_pane(ui, c, salt, height);
        draw_gain_pane(ui, c, salt, height);
    })
    .response
    .rect
    .size()
}

/// The transfer curve of the panel and of the slot's face, at `size`.
fn limiter_graph(c: &[effects::EffectControl], size: egui::Vec2) -> Option<DynamicsGraph<'_>> {
    let (ceiling, knee) = (find(c, "Ceiling")?, find(c, "Knee")?);
    Some(DynamicsGraph {
        mode: GainMode::Compress,
        threshold: ceiling,
        ratio: None,
        fixed_ratio: FIXED_RATIO,
        ratio_is_amount: false,
        knee_db: knee.shown_value(),
        size,
        db_range: GRAPH_DB_RANGE,
        level_dot: LevelDot::OnCurve,
        gain_floor_db: None,
        close_below_db: None,
        show_makeup: false,
    })
}

/// The face's knobs: param, label, format (the panel's own).
const FACE_KNOBS: [(&str, &str, KnobFormat); 4] = [
    ("Gain", "GAI", db_format(1)),
    ("Ceiling", "CEI", db_format(2)),
    ("Release", "REL", RELEASE_FORMAT),
    ("Lookahead", "AHD", ms_format(1)),
];

/// The slot's embedded face: the panel's transfer curve at the left, four knobs at the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    let knobs = FACE_KNOBS
        .iter()
        .filter_map(|&(name, label, format)| Some((label, find(c, name)?, format)));
    let square = |ui: &mut egui::Ui, side| {
        if let Some(graph) = limiter_graph(c, side) {
            dynamics_graph(ui, slot, salt, &graph);
        }
    };
    face_with_knobs(ui, salt, square, knobs);
}

/// Every pane's height: the tallest pane's own (measured on the probe
/// controls), plus the room `push_to_floor` leaves under a floor row, so
/// every pane's knobs sit on that floor.
fn lower_pane_height(ui: &mut egui::Ui, salt: usize) -> f32 {
    let mut probe = pane_probe(ui);
    let controls = probe_controls();
    let salt = salt.wrapping_add(PROBE_SALT);
    let natural = [
        draw_ceiling_pane(&mut probe, &controls, salt, 0.0),
        draw_release_pane(&mut probe, &controls, salt, 0.0),
        draw_detect_pane(&mut probe, &controls, salt, 0.0),
        draw_gain_pane(&mut probe, &controls, salt, 0.0),
    ];
    natural.iter().map(|r| r.height()).fold(0.0, f32::max) + PUSH_TO_FLOOR_SLACK
}

/// Each pane is `height` tall (`0.0`: its content's height). Returns the
/// pane's rect.
fn draw_ceiling_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    titled_pane(ui, PANE_TITLES[0], height, None, |ui| {
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Ceiling", "Ceiling", db_format(2), 2.6);
                knob(ui, c, salt, "Knee", "Knee", db_format(1), 2.0);
            });
        });
    })
    .0
}

fn draw_release_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    let width = pill_width_for(ui, &[AUTO_LABEL]);
    titled_pane(ui, PANE_TITLES[1], height, None, |ui| {
        if let Some(ctrl) = find(c, "Auto Release") {
            toggle_pill(ui, ctrl, AUTO_LABEL, width)
                .on_hover_text(texts::text("limiter.auto_release"));
        }
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Release", "Release", RELEASE_FORMAT, 2.4);
                knob(ui, c, salt, "Lookahead", LOOKAHEAD_LABEL, ms_format(1), 2.2);
            });
        });
    })
    .0
}

fn draw_detect_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    let width = pill_width_for(ui, &[TRUE_PEAK_LABEL, DELTA_LABEL]);
    titled_pane(ui, PANE_TITLES[2], height, None, |ui| {
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "True Peak") {
                toggle_pill(ui, ctrl, TRUE_PEAK_LABEL, width)
                    .on_hover_text(texts::text("limiter.true_peak"));
            }
            if let Some(ctrl) = find(c, "Delta Monitor") {
                toggle_pill(ui, ctrl, DELTA_LABEL, width)
                    .on_hover_text(texts::text("limiter.delta_monitor"));
            }
        });
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                knob(ui, c, salt, "Stereo Link", "Link", PERCENT_FORMAT, 2.2);
            });
        });
    })
    .0
}

fn draw_gain_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> egui::Rect {
    let width = pill_width_for(ui, &[MATCH_LABEL]);
    titled_pane(ui, PANE_TITLES[3], height, None, |ui| {
        if let Some(ctrl) = find(c, "Match") {
            toggle_pill(ui, ctrl, MATCH_LABEL, width).on_hover_text(texts::text("limiter.match"));
        }
        on_floor(ui, salt, |ui, salt| {
            ui.horizontal(|ui| {
                if let Some(response) =
                    dynamics_knob_sized(ui, c, salt, "Gain", "Gain", KnobSize::M, db_format(1), 2.2)
                {
                    response.on_hover_text(texts::text("limiter.gain"));
                }
            });
        });
    })
    .0
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above.
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    (name == "Release").then_some(RELEASE_FORMAT)
}

// Min matches the plugin's range (`probe_controls`).
const RELEASE_FORMAT: KnobFormat = ms_time_format(0, 1.0);

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    measure_dynamics_panel(&MEASURED, GRAPH_SIZE.x, |ui| {
        draw_panel(ui, &probe_effect_slot("Limiter", probe_controls()), 48_000)
    })
}

pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Gain", 0.0, 24.0, 0.0),
        ("Ceiling", -3.0, 0.0, -1.0),
        ("Knee", 0.0, 12.0, 1.0),
        ("Lookahead", 0.0, 10.0, 3.0),
        ("Release", 1.0, 2000.0, 100.0),
        ("Auto Release", 0.0, 1.0, 0.0),
        ("Stereo Link", 0.0, 100.0, 100.0),
        ("True Peak", 0.0, 1.0, 1.0),
        ("Match", 0.0, 1.0, 0.0),
        ("Delta Monitor", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod tests;
