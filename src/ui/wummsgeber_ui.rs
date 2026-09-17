//! Slimphony Wummsgeber's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, same
//! pattern `gate_ui`/`compressor_ui`/`limiter_ui` already use for
//! their own bundled plugins. All 7 params (`plugins/
//! slimphony_wummsgeber/src/lib.rs`'s own `PARAM_*` constants) looked
//! up by name, same reasoning `delay_ui`'s own top-of-file doc comment
//! gives for why that beats mirroring a positional index here.
//!
//! **v1 "Simple view" only** (`plans/Q.EnvelopeShaper.md`'s own build
//! order — the Advanced view's multiband free-draw curve editor is a
//! later, separately-scoped phase): Rate/Depth/Attack/Hold/Release/
//! Curve/Output Gain, a live shape preview, the shared gain-reduction
//! meter and waveform overlay (`ui/widgets.rs`, the exact same
//! `plans/O.Dynamics.md` phase-2 widgets the Dynamics plugins already
//! use — reused, not reimplemented).

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    dynamics_waveform_overlay_ui, gain_reduction_meter, labeled_knob_control_sized, pill_button,
    pill_row, styled_pane, KnobFormat, KnobSize,
};
use crate::effects;

const ROW_GAP: f32 = 3.0;
const PREVIEW_SIZE: egui::Vec2 = egui::vec2(220.0, 120.0);
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, 120.0);
const WAVEFORM_HEIGHT: f32 = 120.0;
/// This plugin's own `Depth` param range (`-40..=0`dB) — the shape
/// preview's own y-axis always spans the *current* depth, not a fixed
/// worst-case span, so a shallow duck still fills the plot instead of
/// reading as a flat line near the top.
const RATE_LABELS: [&str; 6] = ["1/1", "1/2", "1/4", "1/8", "1/16", "1/32"];
/// How many points the shape-preview curve is sampled/painted at —
/// enough to read as smooth, same order of magnitude `ui/
/// automation_ui.rs`'s own `CURVE_SAMPLES_PER_SEGMENT` uses per
/// segment.
const PREVIEW_SAMPLES: usize = 128;

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    ui.horizontal(|ui| {
        draw_preview_and_meter(ui, c, slot, salt);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                dynamics_waveform_overlay_ui(ui, WAVEFORM_HEIGHT, tap);
            });
        }
    });
    ui.horizontal(|ui| {
        draw_rate_pane(ui, c);
        draw_shape_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
        draw_trigger_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

/// The live shape preview (this plugin's own 4-point envelope curve,
/// re-derived fresh every frame from the current Attack/Hold/Release/
/// Curve/Depth params — same "rebuild derived state from the live
/// atomics every frame" convention `gate_ui::draw_graph_and_meter`
/// already uses for its transfer-curve graph) plus the shared gain-
/// reduction meter, side by side.
fn draw_preview_and_meter(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
) {
    let (Some(depth), Some(attack), Some(hold), Some(release), Some(curve_ctrl)) = (
        find(c, "Depth"),
        find(c, "Attack"),
        find(c, "Hold"),
        find(c, "Release"),
        find(c, "Curve"),
    ) else {
        return;
    };
    let points = wummsgeber_core::build_shape_points(
        attack.value.get() / 100.0,
        hold.value.get() / 100.0,
        release.value.get() / 100.0,
        curve_ctrl.value.get(),
    );
    draw_shape_preview(
        ui,
        egui::Id::new((salt, "preview")),
        PREVIEW_SIZE,
        &points,
        depth.value.get(),
    );

    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        METER_SIZE,
        reduction_db,
        depth.value.get().abs().max(1.0),
        dt,
    );
}

/// Hand-painted, non-interactive (Simple view has no draggable curve —
/// see this file's own top-of-file doc comment on the Advanced view
/// being a later phase): samples `points` across the whole cycle and
/// draws it as a filled area, y-axis scaled to `depth_db`'s own
/// current magnitude so a shallow duck still reads clearly.
fn draw_shape_preview(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    points: &[curve::CurvePoint; 4],
    depth_db: f32,
) {
    let _ = id; // no interaction yet — kept for parity with a future draggable version
    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let visuals = ui.visuals();
    let bg_color = visuals.extreme_bg_color;
    let border_color = visuals.widgets.noninteractive.bg_stroke.color;
    let line_color = visuals.selection.bg_fill;
    ui.painter().rect_filled(rect, 2.0, bg_color);

    let depth_mag = depth_db.abs().max(0.1);
    let mut screen_points = Vec::with_capacity(PREVIEW_SAMPLES + 1);
    for i in 0..=PREVIEW_SAMPLES {
        let phase = i as f32 / PREVIEW_SAMPLES as f32;
        let reduction_frac =
            (curve::evaluate_curve(points, phase).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let gain_db = -reduction_frac * depth_mag;
        let x = rect.left() + phase * rect.width();
        // `0`dB (unity, no reduction) at the top, `-depth_mag`dB (full
        // reduction) at the bottom — same "more negative reads lower"
        // convention `transfer_curve_graph`'s own y-axis uses.
        let y = rect.top() + (-gain_db / depth_mag) * rect.height();
        screen_points.push(egui::pos2(x, y.clamp(rect.top(), rect.bottom())));
    }
    // Filled area under the curve, down to the bottom (full reduction)
    // edge, so the "how much is ducked right now" shape reads at a
    // glance rather than needing to trace a thin line.
    let mut filled: Vec<egui::Pos2> = screen_points.clone();
    filled.push(egui::pos2(rect.right(), rect.bottom()));
    filled.push(egui::pos2(rect.left(), rect.bottom()));
    ui.painter().add(egui::Shape::convex_polygon(
        filled,
        line_color.gamma_multiply(0.25),
        egui::Stroke::NONE,
    ));
    ui.painter().add(egui::Shape::line(
        screen_points,
        egui::Stroke::new(1.5_f32, line_color),
    ));
    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
}

fn draw_rate_pane(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Rate");
            if let Some(ctrl) = find(c, "Rate") {
                pill_row(ui, ctrl, &RATE_LABELS);
            }
        });
    });
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Shape");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Attack") {
                    labeled_knob_control_sized(
                        ui,
                        "Attack",
                        (salt, "attack"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.2,
                    );
                }
                if let Some(ctrl) = find(c, "Hold") {
                    labeled_knob_control_sized(
                        ui,
                        "Hold",
                        (salt, "hold"),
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
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Release") {
                    labeled_knob_control_sized(
                        ui,
                        "Release",
                        (salt, "release"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "%",
                        },
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Curve") {
                    labeled_knob_control_sized(
                        ui,
                        "Curve",
                        (salt, "curve"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 2,
                            suffix: "",
                        },
                        2.0,
                    );
                }
            });
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Output");
            if let Some(ctrl) = find(c, "Depth") {
                labeled_knob_control_sized(
                    ui,
                    "Depth",
                    (salt, "depth"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    2.4,
                );
            }
            if let Some(ctrl) = find(c, "Output Gain") {
                labeled_knob_control_sized(
                    ui,
                    "Gain",
                    (salt, "output_gain"),
                    ctrl,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    2.4,
                );
            }
        });
    });
}

/// Trigger Mode (Sync/Audio) plus the Audio-mode-only detector knobs
/// (Sensitivity/Smooth/Retrigger Guard) — shown regardless of which
/// mode is currently selected, same "always visible, not conditionally
/// hidden" convention `gate_ui::draw_sidechain_pane`'s own HP/LP knobs
/// already use for its identically-optional External Sidechain path.
/// "Audio" mode reads off whichever track the Routing tab
/// (`ui/effects_ui.rs`, `plans/P.Sidechain.md`) has this slot's own
/// `sidechain_source` pointed at — nothing plugin-specific to draw for
/// that part, it's the same generic mechanism every sidechain-capable
/// effect now gets for free.
fn draw_trigger_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Trigger");
            if let Some(ctrl) = find(c, "Trigger Mode") {
                let audio_mode = ctrl.value.get() >= 0.5;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if pill_button(ui, "Sync", !audio_mode).clicked() {
                        ctrl.value.set(0.0);
                    }
                    if pill_button(ui, "Audio", audio_mode).on_hover_text("Retrigger from the Routing tab's own sidechain source (or this track's own input, if none is set)").clicked() {
                        ctrl.value.set(1.0);
                    }
                });
            }
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Sensitivity") {
                    labeled_knob_control_sized(ui, "Sens.", (salt, "sensitivity"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" }, 2.2);
                }
                if let Some(ctrl) = find(c, "Smooth") {
                    labeled_knob_control_sized(ui, "Smooth", (salt, "smooth"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " ms" }, 2.2);
                }
            });
            if let Some(ctrl) = find(c, "Retrigger Guard") {
                labeled_knob_control_sized(ui, "Guard", (salt, "retrigger_guard"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: " ms" }, 2.4);
            }
        });
    });
}

/// This panel's real content size, same "measured, not hand-typed"
/// technique `gate_ui::measure_panel_size` already uses for its own
/// wrapper window.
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
            size.x.max(PREVIEW_SIZE.x + METER_SIZE.x),
            size.y + PREVIEW_SIZE.y + ROW_GAP,
        ) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

fn probe_controls() -> Vec<effects::EffectControl> {
    [
        ("Rate", 0.0, 5.0, 2.0),
        ("Depth", -40.0, 0.0, -12.0),
        ("Attack", 0.0, 30.0, 2.0),
        ("Hold", 0.0, 50.0, 0.0),
        ("Release", 1.0, 90.0, 70.0),
        ("Curve", -1.0, 1.0, 0.3),
        ("Output Gain", -12.0, 12.0, 0.0),
        ("Trigger Mode", 0.0, 1.0, 0.0),
        ("Sensitivity", -40.0, 0.0, -20.0),
        ("Smooth", 0.1, 50.0, 3.0),
        ("Retrigger Guard", 0.0, 200.0, 30.0),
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
/// panel_size`'s probe pass can call the real `draw_panel` — same
/// reasoning `gate_ui::probe_slot`'s own doc comment gives.
fn probe_slot(controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Wummsgeber".to_string(),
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
