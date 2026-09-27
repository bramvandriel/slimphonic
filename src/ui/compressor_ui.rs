//! Slim Compressor's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets.rs`, house visual
//! language" shape as `ui/gate_ui.rs`; see that file's own top-of-file
//! doc comment for the reasoning this one doesn't repeat. All 13 params
//! (`plugins/slimphonic_compressor/src/lib.rs`'s own `PARAM_*`
//! constants) looked up by name.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    dynamics_waveform_overlay_ui, gain_reduction_meter, labeled_knob_control_sized, pane_title,
    pill_button, styled_pane, transfer_curve_graph, KnobFormat, KnobSize,
};
use crate::effects;
use dynamics_core::{GainComputer, GainMode};

const ROW_GAP: f32 = 3.0;
const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, 150.0);
const WAVEFORM_HEIGHT: f32 = 150.0;
/// The Compressor's own reasonable dB span for the transfer-curve
/// graph's x/y axes — Threshold's own range is -60..0.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -60.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter — a
/// compressor has no hard cap on how much it can pull down (unlike the
/// Gate's own Range param), so this is a reasonable ceiling for the
/// meter's own display range, not a real limit on the DSP.
const METER_MAX_DB: f32 = 30.0;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

fn ms_format(decimals: usize) -> KnobFormat {
    KnobFormat::Raw {
        decimals,
        suffix: " ms",
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    ui.horizontal(|ui| {
        draw_graph_and_meter(ui, c, slot, salt);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                dynamics_waveform_overlay_ui(ui, WAVEFORM_HEIGHT, tap);
            });
        }
    });
    ui.horizontal(|ui| {
        draw_shape_pane(ui, c, salt);
        draw_envelope_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
        draw_sidechain_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

fn draw_graph_and_meter(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
) {
    let (Some(threshold), Some(ratio), Some(knee)) =
        (find(c, "Threshold"), find(c, "Ratio"), find(c, "Knee"))
    else {
        return;
    };
    let mut computer = GainComputer::new(
        GainMode::Compress,
        threshold.value.get(),
        ratio.value.get(),
        knee.value.get(),
    );
    let changed = transfer_curve_graph(
        ui,
        egui::Id::new((salt, "graph")),
        GRAPH_SIZE,
        &mut computer,
        GRAPH_DB_RANGE,
        threshold.min()..=threshold.max(),
        ratio.min()..=ratio.max(),
    );
    if changed {
        crate::parameters::apply_user_edit(threshold, computer.threshold_db);
        crate::parameters::apply_user_edit(ratio, computer.ratio);
    }

    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        METER_SIZE,
        reduction_db,
        METER_MAX_DB,
        dt,
    );
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Shape");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Threshold") {
                    labeled_knob_control_sized(
                        ui,
                        "Threshold",
                        (salt, "threshold"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Ratio") {
                    labeled_knob_control_sized(
                        ui,
                        "Ratio",
                        (salt, "ratio"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: ":1",
                        },
                        2.0,
                    );
                }
                if let Some(ctrl) = find(c, "Knee") {
                    labeled_knob_control_sized(
                        ui,
                        "Knee",
                        (salt, "knee"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        2.0,
                    );
                }
            });
        });
    });
}

fn draw_envelope_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Envelope");
            if let Some(ctrl) = find(c, "Auto Release") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Auto", on).on_hover_text("Program-dependent release — faster for light reduction, slower once heavily engaged").clicked() {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Attack") {
                    labeled_knob_control_sized(ui, "Attack", (salt, "attack"), ctrl, KnobSize::M, ms_format(1), 2.4);
                }
                if let Some(ctrl) = find(c, "Release") {
                    labeled_knob_control_sized(ui, "Release", (salt, "release"), ctrl, KnobSize::M, ms_format(0), 2.4);
                }
            });
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Output");
            if let Some(ctrl) = find(c, "Auto Makeup") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Auto", on)
                    .on_hover_text("Compensate makeup gain automatically from Threshold/Ratio")
                    .clicked()
                {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Makeup Gain") {
                    labeled_knob_control_sized(
                        ui,
                        "Makeup",
                        (salt, "makeup"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Mix") {
                    labeled_knob_control_sized(
                        ui,
                        "Mix",
                        (salt, "mix"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.0,
                    );
                }
            });
        });
    });
}

fn draw_sidechain_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Sidechain");
            if let Some(ctrl) = find(c, "External Sidechain") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Ext", on)
                    .on_hover_text(
                        "Detect from the external sidechain input instead of the main signal",
                    )
                    .clicked()
                {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Sidechain HP") {
                    labeled_knob_control_sized(
                        ui,
                        "HP",
                        (salt, "sc_hp"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Frequency,
                        2.6,
                    );
                }
                if let Some(ctrl) = find(c, "Sidechain LP") {
                    labeled_knob_control_sized(
                        ui,
                        "LP",
                        (salt, "sc_lp"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Frequency,
                        2.6,
                    );
                }
                if let Some(ctrl) = find(c, "Stereo Link") {
                    labeled_knob_control_sized(
                        ui,
                        "Link",
                        (salt, "link"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.2,
                    );
                }
            });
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
    *MEASURED.get_or_init(|| {
        let controls = probe_controls();
        let slot = probe_slot(controls);
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel(ui, &slot);
            });
        });
        egui::vec2(
            size.x.max(GRAPH_SIZE.x + METER_SIZE.x),
            size.y + GRAPH_SIZE.y + ROW_GAP,
        ) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

fn probe_controls() -> Vec<effects::EffectControl> {
    [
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
    ]
    .into_iter()
    .map(|(name, min, max, default)| {
        effects::EffectControl::new(
            name.to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(default)),
            min,
            max,
            default,
        )
    })
    .collect()
}

fn probe_slot(controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Compressor".to_string(),
        effects::EffectSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        Box::new(NoopEffect),
        None,
    )
}

struct NoopEffect;
impl effects::Effect for NoopEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

#[cfg(test)]
mod taper_tests {
    use super::*;

    #[test]
    fn tapered_knobs_match_the_panel() {
        let slot = probe_slot(probe_controls());
        crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
            crate::BUNDLED_COMPRESSOR_ID,
            false,
            &slot.controls,
            |ui| {
                draw_panel(ui, &slot);
            },
        );
    }
}
