//! The Gate's dedicated editor panel; params are looked up by name. The
//! transfer-curve graph, gain-reduction meter and waveform overlay come
//! from `ui/widgets/`; this file lays out its 12 params and those
//! three widgets with the house `styled_pane`/pill/knob language.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot};
use super::widgets::{db_format, ms_format};
use super::widgets::{
    dynamics_knob as knob, dynamics_sidechain_pane, dynamics_top_row, measure_dynamics_panel,
    titled_pane, DynamicsGraph, KnobFormat, DYNAMICS_METER_SIZE, PANEL_ROW_GAP,
};
use crate::effects;
use crate::effects::find_control as find;
use dynamics_core::GainMode;

const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
/// The graph's dB span, covering Threshold (-80..0) and Range (max 80).
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -80.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter —
/// Range's own max (80dB).
const METER_MAX_DB: f32 = 80.0;

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let graph = match (
        find(c, "Threshold"),
        find(c, "Ratio"),
        find(c, "Knee"),
        find(c, "Range"),
    ) {
        (Some(threshold), Some(ratio), Some(knee), Some(range)) => Some(DynamicsGraph {
            mode: GainMode::Expand,
            threshold,
            ratio: Some(ratio),
            fixed_ratio: 1.0,
            ratio_is_amount: false,
            knee_db: knee.value.get(),
            size: GRAPH_SIZE,
            db_range: GRAPH_DB_RANGE,
            // The meter reads full at the gate's own Range.
            meter_max_db: range.value.get().clamp(1.0, METER_MAX_DB),
            show_level_dot: false,
            show_makeup: false,
        }),
        _ => None,
    };
    dynamics_top_row(ui, slot, salt, graph, |_| {});
    ui.horizontal(|ui| {
        draw_shape_pane(ui, c, salt);
        draw_envelope_pane(ui, c, salt);
        draw_lookahead_pane(ui, c, salt);
        dynamics_sidechain_pane(ui, c, salt, false);
    })
    .response
    .rect
    .size()
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Shape", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Threshold", "Threshold", db_format(1), 2.4);
            knob(ui, c, salt, "Range", "Range", db_format(1), 2.0);
        });
        ui.horizontal(|ui| {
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
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Attack", "Attack", ms_format(1), 2.4);
            knob(ui, c, salt, "Hold", "Hold", ms_format(0), 2.0);
        });
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Release", "Release", ms_format(0), 2.4);
            knob(ui, c, salt, "Hysteresis", "Hyst.", db_format(1), 1.8);
        });
    });
}

fn draw_lookahead_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Lookahead", 0.0, None, |ui| {
        knob(ui, c, salt, "Lookahead", "Lookahead", ms_format(1), 3.0);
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
        draw_panel(ui, &probe_effect_slot("Gate", probe_controls()))
    })
}

pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Threshold", -80.0, 0.0, -40.0),
        ("Range", 0.0, 80.0, 80.0),
        ("Attack", 0.1, 100.0, 2.0),
        ("Hold", 0.0, 2000.0, 50.0),
        ("Release", 1.0, 2000.0, 150.0),
        ("Hysteresis", 0.0, 20.0, 6.0),
        ("Ratio", 1.0, 20.0, 4.0),
        ("Knee", 0.0, 24.0, 3.0),
        ("Lookahead", 0.0, 10.0, 0.0),
        ("Sidechain HP", 20.0, 2000.0, 20.0),
        ("Sidechain LP", 200.0, 20_000.0, 20_000.0),
        ("External Sidechain", 0.0, 1.0, 0.0),
    ])
}

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_effect_slot("Gate", probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_GATE_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Gate", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 4);
    }

    #[test]
    fn every_pill_is_borderless() {
        let slot = probe_effect_slot("Gate", probe_controls());
        crate::ui::panel_probe::assert_pills_are_borderless(1, |ui| {
            draw_panel(ui, &slot);
        });
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Gate",
            &super::probe_controls(),
        );
    }
}
