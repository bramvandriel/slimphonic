//! Slimphony Gate's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, the
//! same pattern `delay_ui`/`reverb_ui`/`parametric_eq_ui` already use
//! for their own bundled plugins. All 12 params (`plugins/
//! slimphony_gate/src/lib.rs`'s own `PARAM_*` constants) looked up by
//! name, same reasoning `delay_ui`'s own top-of-file doc comment gives
//! for why that beats mirroring a positional index here.
//!
//! `plans/O.Dynamics.md` section 2's own "Shared UI widgets" — the
//! transfer-curve graph, gain-reduction meter, and waveform overlay —
//! all come from `ui/widgets.rs`, not reimplemented per plugin; this
//! file's own job is just laying its particular 12 params and those
//! three widgets out.
//!
//! Visual language reused wholesale from `triadic_synth_ui`/`delay_ui`, not
//! reinvented: `widgets::styled_pane`'s gradient box, `widgets::
//! pill_row`/`pill_button` for every stepped on/off control, and
//! `widgets::labeled_knob_control_sized` for every continuous one.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    dynamics_waveform_overlay_ui, gain_reduction_meter, labeled_knob_control_sized, pill_button,
    styled_pane, transfer_curve_graph, KnobFormat, KnobSize,
};
use crate::effects;
use dynamics_core::{GainComputer, GainMode};

const ROW_GAP: f32 = 3.0;
const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 150.0);
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, 150.0);
const WAVEFORM_HEIGHT: f32 = 150.0;
/// The Gate's own reasonable dB span for the transfer-curve graph's x/y
/// axes — Threshold's own range is -80..0, Range's own max is 80, so
/// this comfortably shows the whole expansion curve without wasted
/// margin.
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -80.0..=0.0;
/// How much reduction reads as "full" on the gain-reduction meter —
/// Range's own max (80dB).
const METER_MAX_DB: f32 = 80.0;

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
        draw_lookahead_pane(ui, c, salt);
        draw_sidechain_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

/// The transfer-curve graph + gain-reduction meter, side by side — the
/// graph mutates a scratch `GainComputer` built fresh from the current
/// Threshold/Ratio/Knee params each frame (the same "rebuild derived
/// state from the live atomics every frame" convention the plugin's own
/// `apply_derived_state` uses), and pushes a drag-changed threshold or
/// ratio straight back into the real controls.
fn draw_graph_and_meter(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
) {
    let (Some(threshold), Some(ratio), Some(knee), Some(range)) = (
        find(c, "Threshold"),
        find(c, "Ratio"),
        find(c, "Knee"),
        find(c, "Range"),
    ) else {
        return;
    };
    let mut computer = GainComputer::new(
        GainMode::Expand,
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
        threshold.min..=threshold.max,
        ratio.min..=ratio.max,
    );
    if changed {
        threshold.value.set(computer.threshold_db);
        ratio.value.set(computer.ratio);
    }

    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        METER_SIZE,
        reduction_db,
        range.value.get().clamp(1.0, METER_MAX_DB),
        dt,
    );
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Shape");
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
                if let Some(ctrl) = find(c, "Range") {
                    labeled_knob_control_sized(
                        ui,
                        "Range",
                        (salt, "range"),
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
            ui.horizontal(|ui| {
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
            ui.strong("Envelope");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Attack") {
                    labeled_knob_control_sized(
                        ui,
                        "Attack",
                        (salt, "attack"),
                        ctrl,
                        KnobSize::M,
                        ms_format(1),
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Hold") {
                    labeled_knob_control_sized(
                        ui,
                        "Hold",
                        (salt, "hold"),
                        ctrl,
                        KnobSize::M,
                        ms_format(0),
                        2.0,
                    );
                }
            });
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Release") {
                    labeled_knob_control_sized(
                        ui,
                        "Release",
                        (salt, "release"),
                        ctrl,
                        KnobSize::M,
                        ms_format(0),
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Hysteresis") {
                    labeled_knob_control_sized(
                        ui,
                        "Hyst.",
                        (salt, "hysteresis"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        1.8,
                    );
                }
            });
        });
    });
}

fn draw_lookahead_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Lookahead");
            if let Some(ctrl) = find(c, "Lookahead") {
                labeled_knob_control_sized(
                    ui,
                    "Lookahead",
                    (salt, "lookahead"),
                    ctrl,
                    KnobSize::M,
                    ms_format(1),
                    3.0,
                );
            }
        });
    });
}

fn draw_sidechain_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Sidechain");
            if let Some(ctrl) = find(c, "External Sidechain") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Ext", on)
                    .on_hover_text(
                        "Detect from the external sidechain input instead of the main signal",
                    )
                    .clicked()
                {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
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
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: " Hz",
                        },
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
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: " Hz",
                        },
                        2.6,
                    );
                }
            });
        });
    });
}

/// This panel's real content size, same "measured, not hand-typed"
/// technique `delay_ui::measure_panel_size`/`reverb_ui::measure_panel_
/// size` already use for their own wrapper windows.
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

/// A throwaway `EffectSlot` wrapping `controls`, purely so `measure_
/// panel_size`'s probe pass can call the real `draw_panel` (which needs
/// `&Arc<EffectSlot>` for its meter/waveform-tap calls) — a `None`
/// `spectrum_tap` just means the probe pass skips the waveform overlay,
/// and a slot with no real processor is fine since `with_clap_effect_
/// mut` also just returns `None` for it, same "layout only depends on
/// which named params exist" reasoning `delay_ui::probe_controls`'s own
/// doc comment gives.
fn probe_slot(controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Gate".to_string(),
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
