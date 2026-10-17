//! Slim Compressor's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets/`, house visual
//! language" shape as `ui/gate_ui.rs`; see that file's own top-of-file
//! doc comment for the reasoning this one doesn't repeat. All 14 params
//! (`plugins/slimphonic_compressor/src/lib.rs`'s own `PARAM_*`
//! constants) looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot};
use super::widgets::{
    control_toggle_pill, dynamics_knob as knob, dynamics_sidechain_pane, dynamics_top_row,
    measure_dynamics_panel, pill_width_for, titled_pane, DynamicsGraph, KnobFormat,
    DYNAMICS_METER_SIZE, PANEL_ROW_GAP, PILL_WIDTH,
};
use super::widgets::{db_format, ms_format, PERCENT_FORMAT};
use crate::effects;
use crate::effects::find_control as find;
use dynamics_core::GainMode;

const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
/// The Compressor's own reasonable dB span for the transfer-curve
/// graph's x/y axes — Threshold's own range is -60..0.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -60.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter — a
/// compressor has no hard cap on how much it can pull down (unlike the
/// Gate's own Range param), so this is a reasonable ceiling for the
/// meter's own display range, not a real limit on the DSP.
const METER_MAX_DB: f32 = 30.0;

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let graph = match (find(c, "Threshold"), find(c, "Ratio"), find(c, "Knee")) {
        (Some(threshold), Some(ratio), Some(knee)) => Some(DynamicsGraph {
            mode: GainMode::Compress,
            threshold,
            ratio: Some(ratio),
            fixed_ratio: 1.0,
            knee,
            size: GRAPH_SIZE,
            db_range: GRAPH_DB_RANGE,
            meter_max_db: METER_MAX_DB,
        }),
        _ => None,
    };
    dynamics_top_row(ui, slot, salt, graph, |_| {});
    ui.horizontal(|ui| {
        draw_shape_pane(ui, c, salt);
        draw_envelope_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
        dynamics_sidechain_pane(ui, c, salt, true);
    })
    .response
    .rect
    .size()
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Shape", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Threshold", "Threshold", db_format(1), 2.4);
            let ratio = KnobFormat::Raw {
                decimals: 1,
                suffix: ":1",
            };
            knob(ui, c, salt, "Ratio", "Ratio", ratio, 2.0);
            knob(ui, c, salt, "Knee", "Knee", db_format(1), 2.0);
        });
    });
}

fn draw_envelope_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Envelope", 0.0, None, |ui| {
        // Lookahead (the attack side) first, then Auto (the release's).
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Lookahead") {
                let width = pill_width_for(ui, &["Lookahead"]);
                control_toggle_pill(ui, ctrl, "Lookahead", width).on_hover_text(
                    "Delay the audio 10 ms behind the detector (reported as latency), so the \
                     reduction is in place when a transient arrives, and attack the first 9 ms \
                     after silence three times as fast: no loud first moments",
                );
            }
            if let Some(ctrl) = find(c, "Auto Release") {
                control_toggle_pill(ui, ctrl, "Auto", PILL_WIDTH).on_hover_text(
                    "Program-dependent release — faster for light reduction, slower once \
                     heavily engaged",
                );
            }
        });
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Attack", "Attack", ms_format(1), 2.4);
            knob(ui, c, salt, "Release", "Release", ms_format(0), 2.4);
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Output", 0.0, None, |ui| {
        if let Some(ctrl) = find(c, "Auto Makeup") {
            control_toggle_pill(ui, ctrl, "Auto", PILL_WIDTH)
                .on_hover_text("Compensate makeup gain automatically from Threshold/Ratio");
        }
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Makeup Gain", "Makeup", db_format(1), 2.4);
            knob(ui, c, salt, "Mix", "Mix", PERCENT_FORMAT, 2.0);
        });
    });
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    matches!(name, "Sidechain HP" | "Sidechain LP").then_some(KnobFormat::Frequency)
}

pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    measure_dynamics_panel(&MEASURED, GRAPH_SIZE.x + DYNAMICS_METER_SIZE.x, |ui| {
        draw_panel(ui, &probe_effect_slot("Compressor", probe_controls()))
    })
}

fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Threshold", -60.0, 0.0, -20.0),
        ("Ratio", 1.0, 20.0, 4.0),
        ("Knee", 0.0, 24.0, 6.0),
        ("Attack", 0.1, 200.0, 10.0),
        ("Release", 1.0, 2000.0, 150.0),
        ("Auto Release", 0.0, 1.0, 0.0),
        ("Makeup Gain", -12.0, 24.0, 0.0),
        ("Auto Makeup", 0.0, 1.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Sidechain HP", 20.0, 2000.0, 20.0),
        ("Sidechain LP", 200.0, 20_000.0, 20_000.0),
        ("External Sidechain", 0.0, 1.0, 0.0),
        ("Stereo Link", 0.0, 100.0, 100.0),
        ("Lookahead", 0.0, 1.0, 1.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_COMPRESSOR_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 4);
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Compressor",
            &super::probe_controls(),
        );
    }
}
