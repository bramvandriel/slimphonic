//! Slimphony Limiter's own dedicated editor panel — same "plugin-id
//! dispatch, shared widgets from `ui/widgets.rs`, house visual
//! language" shape as `ui/gate_ui.rs`/`compressor_ui.rs`; see `gate_
//! ui.rs`'s own top-of-file doc comment for the reasoning this one
//! doesn't repeat. All 10 params (`plugins/slimphony_limiter/src/
//! lib.rs`'s own `PARAM_*` constants) looked up by name — deliberately
//! no Attack/Ratio knobs, matching that plugin's own "internally fixed,
//! near-instant, extreme" design (see its own top-of-file doc comment).
//!
//! LUFS metering is the one piece genuinely specific to this panel
//! (`plans/O.Dynamics.md` section 2's own "LUFS metering (Limiter
//! only)" note) — reuses `metering::KWeighting`/`lufs_momentary` (the
//! real ITU-R BS.1770 K-weighting math), run fresh each frame over the
//! most recently tapped *post*-processing audio (`effects::SpectrumTap`,
//! same tap the waveform overlay already reads), not the Master strip's
//! own chart widget (a different signal, its own viewport — see that
//! section's own reuse note for why only the *rendering approach*, a
//! scrolling chart, is shared, not the widget instance).

use crate::lock::LockIgnorePoison;
use std::collections::VecDeque;
use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    dynamics_waveform_overlay_ui, gain_reduction_meter, labeled_knob_control_sized, pill_button,
    styled_pane, transfer_curve_graph, KnobFormat, KnobSize,
};
use crate::effects;
use crate::theme;
use dynamics_core::{GainComputer, GainMode};

const ROW_GAP: f32 = 3.0;
const GRAPH_SIZE: egui::Vec2 = egui::vec2(190.0, 150.0);
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, 150.0);
const LUFS_SIZE: egui::Vec2 = egui::vec2(150.0, 150.0);
const WAVEFORM_HEIGHT: f32 = 150.0;
const GRAPH_DB_RANGE: std::ops::RangeInclusive<f32> = -40.0..=0.0;
/// Mirrors, but deliberately doesn't import, `plugins/slimphony_
/// limiter/src/lib.rs`'s own `FIXED_RATIO` — same "a cdylib isn't meant
/// to be depended on as an rlib, the two sides agree by convention"
/// reasoning `delay_ui.rs`'s own `DIVISION_LABELS` comment gives. Only
/// used to draw the transfer curve's own shape; there's no user-facing
/// Ratio knob to keep in sync with it.
const FIXED_RATIO: f32 = 1000.0;
/// How much reduction reads as "full" on the gain-reduction meter.
const METER_MAX_DB: f32 = 24.0;
/// How many of the most recent per-frame LUFS readings the scrolling
/// chart keeps — a few seconds' worth at a typical frame rate, "stretch
/// the display to cover more time than a standard VU meter would" per
/// the plan's own framing, without needing a real fixed-timebase
/// history (a GUI redraw rate is good enough for a loudness trend, not
/// a precision timebase).
const LUFS_HISTORY_LEN: usize = 240;
const LUFS_DISPLAY_RANGE: std::ops::RangeInclusive<f32> = -40.0..=0.0;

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

pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    ui.horizontal(|ui| {
        draw_graph_and_meter(ui, c, slot, salt);
        draw_lufs_meter(ui, slot, salt, sample_rate);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                dynamics_waveform_overlay_ui(ui, WAVEFORM_HEIGHT, tap);
            });
        }
    });
    ui.horizontal(|ui| {
        draw_shape_pane(ui, c, salt);
        draw_release_pane(ui, c, salt);
        draw_detection_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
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
    let (Some(ceiling), Some(knee)) = (find(c, "Ceiling"), find(c, "Knee")) else {
        return;
    };
    let mut computer = GainComputer::new(
        GainMode::Compress,
        ceiling.value.get(),
        FIXED_RATIO,
        knee.value.get(),
    );
    // The Limiter has no user-facing Ratio — `ratio_range` is pinned to
    // `FIXED_RATIO` so the graph's own ratio handle (still drawn, for
    // visual consistency with the Gate/Compressor curves) has nowhere
    // to actually move a drag to.
    let changed = transfer_curve_graph(
        ui,
        egui::Id::new((salt, "graph")),
        GRAPH_SIZE,
        &mut computer,
        GRAPH_DB_RANGE,
        ceiling.min..=ceiling.max,
        FIXED_RATIO..=FIXED_RATIO,
    );
    if changed {
        ceiling.value.set(computer.threshold_db);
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

/// The most recent tapped *post*-processing audio, K-weighted and
/// reduced to one momentary LUFS reading — `None` if this slot has no
/// tap (shouldn't happen for a real Limiter slot, but the probe slot
/// `measure_panel_size` uses has none) or nothing's been captured yet.
fn current_lufs(tap: &effects::SpectrumTap, sample_rate: u32) -> Option<f32> {
    let mut post = vec![0.0f32; 8192];
    let n = tap.post.lock_ignore_poison().copy_latest(&mut post);
    if n == 0 {
        return None;
    }
    let mut weighting = crate::metering::KWeighting::new(sample_rate as f32);
    Some(crate::metering::lufs_momentary(&post[..n], &mut weighting))
}

fn draw_lufs_meter(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    sample_rate: u32,
) {
    let reading = slot
        .spectrum_tap
        .as_ref()
        .and_then(|tap| current_lufs(tap, sample_rate));

    let id = egui::Id::new((salt, "lufs_history"));
    if let Some(lufs) = reading {
        ui.memory_mut(|m| {
            let history = m
                .data
                .get_temp_mut_or_insert_with::<VecDeque<f32>>(id, VecDeque::new);
            history.push_back(lufs);
            if history.len() > LUFS_HISTORY_LEN {
                history.pop_front();
            }
        });
    }
    let history: VecDeque<f32> = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();

    ui.vertical(|ui| {
        ui.label("LUFS (momentary)");
        let (rect, _response) = ui.allocate_exact_size(LUFS_SIZE, egui::Sense::hover());
        let visuals = ui.visuals();
        let bg_color = visuals.extreme_bg_color;
        let border_color = visuals.widgets.noninteractive.bg_stroke.color;
        let text_color = visuals.strong_text_color();
        ui.painter().rect_filled(rect, 2.0, bg_color);
        ui.painter()
            .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));

        let lo = *LUFS_DISPLAY_RANGE.start();
        let hi = *LUFS_DISPLAY_RANGE.end();
        if history.len() >= 2 {
            let points: Vec<egui::Pos2> = history
                .iter()
                .enumerate()
                .map(|(i, &db)| {
                    let x = rect.left() + rect.width() * i as f32 / (LUFS_HISTORY_LEN - 1) as f32;
                    let y = rect.bottom() - ((db.clamp(lo, hi) - lo) / (hi - lo)) * rect.height();
                    egui::pos2(x, y)
                })
                .collect();
            ui.painter().add(egui::Shape::line(
                points,
                egui::Stroke::new(1.5_f32, theme::palette().active_note),
            ));
        }
        let latest = history.back().copied();
        let text = match latest {
            Some(db) if db.is_finite() => format!("{db:.1} LUFS"),
            _ => "-inf LUFS".to_string(),
        };
        ui.painter().text(
            rect.center_top() + egui::vec2(0.0, 2.0),
            egui::Align2::CENTER_TOP,
            text,
            egui::FontId::proportional(11.0),
            text_color,
        );
    });
}

fn draw_shape_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Ceiling");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Ceiling") {
                    labeled_knob_control_sized(
                        ui,
                        "Ceiling",
                        (salt, "ceiling"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 2,
                            suffix: " dB",
                        },
                        2.6,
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

fn draw_release_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Release");
            if let Some(ctrl) = find(c, "Auto Release") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Auto", on)
                    .on_hover_text(
                        "Program-dependent release, adapting to transient vs. sustained material",
                    )
                    .clicked()
                {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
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
                if let Some(ctrl) = find(c, "Lookahead") {
                    labeled_knob_control_sized(
                        ui,
                        "L.Ahead",
                        (salt, "lookahead"),
                        ctrl,
                        KnobSize::M,
                        ms_format(1),
                        2.2,
                    );
                }
            });
        });
    });
}

fn draw_detection_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Detection");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "True Peak") {
                    let on = ctrl.value.get() >= 0.5;
                    if pill_button(ui, "TP", on).on_hover_text("True Peak (inter-sample) detection — costs a little CPU, catches overs a sample-peak reading would miss").clicked() {
                        ctrl.value.set(if on { 0.0 } else { 1.0 });
                    }
                }
                if let Some(ctrl) = find(c, "Delta Monitor") {
                    let on = ctrl.value.get() >= 0.5;
                    if pill_button(ui, "Δ", on).on_hover_text("Delta Monitor — listen to only what's being removed").clicked() {
                        ctrl.value.set(if on { 0.0 } else { 1.0 });
                    }
                }
            });
            if let Some(ctrl) = find(c, "Stereo Link") {
                labeled_knob_control_sized(ui, "Link", (salt, "link"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: "%" }, 2.2);
            }
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], _salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Dither");
            if let Some(ctrl) = find(c, "Dither") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "On", on).on_hover_text("TPDF dither, added just before output — relevant right before a final bit-depth-reducing export").clicked() {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
            if let Some(ctrl) = find(c, "Dither Bit Depth") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, if on { "24-bit" } else { "16-bit" }, on).on_hover_text("Target bit depth the dither noise is shaped for").clicked() {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
        });
    });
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
                size = draw_panel(ui, &slot, 48_000);
            });
        });
        egui::vec2(
            size.x.max(GRAPH_SIZE.x + METER_SIZE.x + LUFS_SIZE.x),
            size.y + GRAPH_SIZE.y + ROW_GAP,
        ) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

fn probe_controls() -> Vec<effects::EffectControl> {
    [
        ("Ceiling", -3.0, 0.0, -0.3),
        ("Release", 1.0, 2000.0, 100.0),
        ("Auto Release", 0.0, 1.0, 0.0),
        ("Lookahead", 0.0, 10.0, 3.0),
        ("True Peak", 0.0, 1.0, 1.0),
        ("Stereo Link", 0.0, 100.0, 100.0),
        ("Knee", 0.0, 12.0, 1.0),
        ("Delta Monitor", 0.0, 1.0, 0.0),
        ("Dither", 0.0, 1.0, 0.0),
        ("Dither Bit Depth", 0.0, 1.0, 0.0),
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
        "Limiter".to_string(),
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
