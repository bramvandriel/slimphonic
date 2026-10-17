//! Slim Compressor's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets/`, house visual
//! language" shape as `ui/gate_ui.rs`; see that file's own top-of-file
//! doc comment for the reasoning this one doesn't repeat. All 8 params
//! (`plugins/slimphonic_compressor/src/lib.rs`'s own `PARAM_*`
//! constants) looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, probe_effect_slot};
use super::widgets::{
    control_pill_row, control_toggle_pill, dynamics_knob as knob, dynamics_top_row, indexed_pills,
    measure_dynamics_panel, pill_width_for, titled_pane, DynamicsGraph, KnobFormat, PillLook,
    DYNAMICS_METER_SIZE, PANEL_ROW_GAP, PILL_SPACING,
};
use super::widgets::{db_format, PERCENT_FORMAT};
use crate::effects;
use crate::effects::find_control as find;
use dynamics_core::{amount_to_ratio, GainMode, Knee, COMPRESSOR_CHARACTERS};

const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
/// The Compressor's own reasonable dB span for the transfer-curve
/// graph's x/y axes — Threshold's own range is -60..0.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -60.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter — a
/// compressor has no hard cap on how much it can pull down (unlike the
/// Gate's own Range param), so this is a reasonable ceiling for the
/// meter's own display range, not a real limit on the DSP.
const METER_MAX_DB: f32 = 30.0;

/// The external-sidechain switch: its param name and pill label.
const SIDECHAIN_LABEL: &str = "Sidechain";
/// The sidechain high-pass switch: its param name and pill label.
const IGNORE_BASS_LABEL: &str = "Ignore Bass";
/// Character's values by index (`COMPRESSOR_CHARACTERS`).
const CHARACTER_LABELS: [&str; 2] = ["Smooth", "Punchy"];

const ATTACK_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 1,
    suffix: " ms",
};
const RELEASE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " ms",
};
/// Amount with the ratio it amounts to, as the plugin's own text reads.
const AMOUNT_FORMAT: KnobFormat = KnobFormat::Mapped {
    show: |v| format!("{v:.0} % ~{:.1}:1", amount_to_ratio(v / 100.0)),
    number: |v| format!("{v:.0}"),
    from_number: |v| v,
};

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    let character = find(c, "Character").map_or(0, |ctrl| {
        (ctrl.value.get().round().max(0.0) as usize).min(COMPRESSOR_CHARACTERS.len() - 1)
    });
    let graph = match (find(c, "Threshold"), find(c, "Amount")) {
        (Some(threshold), Some(amount)) => Some(DynamicsGraph {
            mode: GainMode::Compress,
            threshold,
            ratio: Some(amount),
            ratio_is_amount: true,
            fixed_ratio: 1.0,
            knee_db: COMPRESSOR_CHARACTERS[character].knee_db,
            knee: Knee::Upper,
            size: GRAPH_SIZE,
            db_range: GRAPH_DB_RANGE,
            meter_max_db: METER_MAX_DB,
            show_level_dot: true,
            show_makeup: true,
        }),
        _ => None,
    };
    dynamics_top_row(ui, slot, salt, graph, |_| {});
    ui.horizontal(|ui| {
        draw_compress_pane(ui, c, salt);
        draw_envelope_pane(ui, c, salt);
        draw_out_pane(ui, c, salt);
        draw_sidechain_pane(ui, c);
    })
    .response
    .rect
    .size()
}

fn draw_compress_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Compress", 0.0, None, |ui| {
        if let Some(ctrl) = find(c, "Character") {
            let width = pill_width_for(ui, &CHARACTER_LABELS);
            let pills = indexed_pills(&CHARACTER_LABELS);
            control_pill_row(ui, ctrl, &pills, width, PILL_SPACING, PillLook::Accent);
        }
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Threshold", "Threshold", db_format(1), 2.4);
            knob(ui, c, salt, "Amount", "Amount", AMOUNT_FORMAT, 2.8);
        });
    });
}

fn draw_envelope_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Envelope", 0.0, None, |ui| {
        ui.horizontal(|ui| {
            knob(ui, c, salt, "Attack", "Attack", ATTACK_FORMAT, 2.4);
            knob(ui, c, salt, "Release", "Release", RELEASE_FORMAT, 2.4);
        });
    });
}

fn draw_out_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    titled_pane(ui, "Out", 0.0, None, |ui| {
        knob(ui, c, salt, "Mix", "Mix", PERCENT_FORMAT, 2.0);
    });
}

fn draw_sidechain_pane(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    titled_pane(ui, "Sidechain", 0.0, None, |ui| {
        let width = pill_width_for(ui, &[SIDECHAIN_LABEL, IGNORE_BASS_LABEL]);
        if let Some(ctrl) = find(c, SIDECHAIN_LABEL) {
            control_toggle_pill(ui, ctrl, SIDECHAIN_LABEL, width).on_hover_text(
                "Detect from the external sidechain input instead of the main signal; \
                 no makeup then, so ducking gets quieter",
            );
        }
        if let Some(ctrl) = find(c, IGNORE_BASS_LABEL) {
            control_toggle_pill(ui, ctrl, IGNORE_BASS_LABEL, width).on_hover_text(
                "Keep the detector from hearing below about 120 Hz, so a bass line or a \
                 kick doesn't pump the rest of the mix",
            );
        }
    });
}

/// The panel's non-linear knobs by param name, for
/// `effects_ui::panel_knob_formats`; must match the knobs drawn above
/// (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Attack" => Some(ATTACK_FORMAT),
        "Release" => Some(RELEASE_FORMAT),
        _ => None,
    }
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
        ("Amount", 0.0, 100.0, 50.0),
        ("Attack", 0.1, 100.0, 10.0),
        ("Release", 20.0, 2000.0, 150.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Character", 0.0, 1.0, 0.0),
        (SIDECHAIN_LABEL, 0.0, 1.0, 0.0),
        (IGNORE_BASS_LABEL, 0.0, 1.0, 0.0),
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
mod readout_tests {
    use super::*;
    use crate::ui::panel_probe::painted_shapes;
    use crate::ui::widgets::LEVEL_DOT_RADIUS;
    use dynamics_core::GainComputer;

    fn level_dots(shapes: &[egui::Shape]) -> Vec<egui::Pos2> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Circle(c) if c.radius == LEVEL_DOT_RADIUS => Some(c.center),
                _ => None,
            })
            .collect()
    }

    fn texts(shapes: &[egui::Shape]) -> Vec<String> {
        shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_level_dot_rides_the_curve_and_the_makeup_reads_under_it() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(-10.0));
        slot.readouts.set_makeup_db(Some(3.44));
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        // The graph's background: the one rect exactly the graph's size.
        let graph = shapes
            .iter()
            .find_map(|s| match s {
                egui::Shape::Rect(r) if r.rect.size() == GRAPH_SIZE => Some(r.rect),
                _ => None,
            })
            .expect("the graph's background");
        let mut computer = GainComputer::new(
            GainMode::Compress,
            -20.0,
            amount_to_ratio(0.5),
            COMPRESSOR_CHARACTERS[0].knee_db,
        );
        computer.knee = Knee::Upper;
        let (lo, hi) = (*GRAPH_DB_RANGE.start(), *GRAPH_DB_RANGE.end());
        let out_db = -10.0 + computer.gain_db(-10.0);
        let expected = egui::pos2(
            graph.left() + (-10.0 - lo) / (hi - lo) * graph.width(),
            graph.bottom() - (out_db - lo) / (hi - lo) * graph.height(),
        );
        let dots = level_dots(&shapes);
        assert_eq!(dots.len(), 1, "{dots:?}");
        assert!(
            (dots[0] - expected).length() < 0.5,
            "{:?} vs {expected:?}",
            dots[0]
        );
        assert!(texts(&shapes).iter().any(|t| t == "auto +3.4 dB"));
    }

    #[test]
    fn without_a_reported_level_there_is_no_dot_and_the_makeup_reads_zero() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        assert!(level_dots(&shapes).is_empty());
        assert!(texts(&shapes).iter().any(|t| t == "auto 0.0 dB"));
    }

    #[test]
    fn a_level_below_the_graph_hides_the_dot() {
        let slot = probe_effect_slot("Compressor", probe_controls());
        slot.readouts.set_input_level_db(Some(-90.0));
        let shapes = painted_shapes(|ui| {
            draw_panel(ui, &slot);
        });
        assert!(level_dots(&shapes).is_empty());
    }

    #[test]
    fn the_gate_and_limiter_panels_paint_no_dot_and_no_makeup() {
        type Draw = fn(&mut egui::Ui, &Arc<effects::EffectSlot>);
        let gate: Draw = |ui, slot| {
            crate::ui::gate_ui::draw_panel(ui, slot);
        };
        let limiter: Draw = |ui, slot| {
            crate::ui::limiter_ui::draw_panel(ui, slot, 48_000);
        };
        for (name, controls, draw) in [
            ("Gate", crate::ui::gate_ui::probe_controls(), gate),
            ("Limiter", crate::ui::limiter_ui::probe_controls(), limiter),
        ] {
            let slot = probe_effect_slot(name, controls);
            slot.readouts.set_input_level_db(Some(-10.0));
            slot.readouts.set_makeup_db(Some(3.4));
            let shapes = painted_shapes(|ui| draw(ui, &slot));
            assert!(level_dots(&shapes).is_empty(), "{name}");
            assert!(
                !texts(&shapes).iter().any(|t| t.starts_with("auto")),
                "{name}"
            );
        }
    }

    #[test]
    fn the_makeup_text_has_one_decimal_and_a_sign_unless_zero() {
        use crate::ui::widgets::makeup_readout_text;
        assert_eq!(makeup_readout_text(3.44), "auto +3.4 dB");
        assert_eq!(makeup_readout_text(0.0), "auto 0.0 dB");
        assert_eq!(makeup_readout_text(0.04), "auto 0.0 dB");
        assert_eq!(makeup_readout_text(12.0), "auto +12.0 dB");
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
