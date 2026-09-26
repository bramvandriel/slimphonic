//! The Saturation's dedicated editor panel; params are looked up by
//! name. The curve preview is new widget code (`transfer_curve_graph` is
//! tied to `GainComputer`'s threshold/ratio model), built with
//! `egui::Painter` and `drag_point_2d`. It draws the real curve: the app
//! depends on `crates/waveshaping`/`curve` directly, so the preview runs
//! the same `Waveshaper`/`evaluate_curve` the plugin does.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    drag_point_2d, dynamics_waveform_overlay_ui, labeled_knob_control_sized, pane_title,
    pill_button, pill_row, styled_pane, KnobFormat, KnobSize,
};
use crate::effects;
use crate::theme;
use waveshaping::Waveshaper;

const ROW_GAP: f32 = 3.0;
const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 190.0);
const WAVEFORM_HEIGHT: f32 = 150.0;

/// Mirrors the plugin's `CUSTOM_CURVE_POINT_TIMES`: six literal numbers
/// (the curve math itself is shared). Must stay in sync.
const CUSTOM_CURVE_POINT_TIMES: [f32; 6] = [-1.0, -0.6, -0.2, 0.2, 0.6, 1.0];

const CHARACTER_LABELS: [&str; 6] = ["Tube", "Tape", "Transistor", "Diode", "Digital", "Crush"];
const OVERSAMPLING_LABELS: [&str; 3] = ["Off", "Light", "Heavy"];

fn find<'a>(
    controls: &'a [effects::EffectControl],
    name: &str,
) -> Option<&'a effects::EffectControl> {
    controls.iter().find(|c| c.name == name)
}

fn get(c: &[effects::EffectControl], name: &str, default: f32) -> f32 {
    find(c, name)
        .map(|ctrl| ctrl.value.get())
        .unwrap_or(default)
}

/// The selected Character's real curve at `x`, mirroring the plugin's
/// Character-to-`Waveshaper` table. Crush (5) has no per-sample curve
/// (hold/downsample are time-domain); approximated as bit-depth
/// quantization, enough to read as a staircase.
fn character_preview_curve(character_index: i32, drive_db: f32, x: f32) -> f32 {
    match character_index {
        0 => waveshaping::AsymmetricTube::default().eval(x),
        1 => waveshaping::TanhSaturate.eval(x),
        2 => waveshaping::SoftClipCubic.eval(x),
        3 => waveshaping::DiodeClip::default().eval(x),
        4 => waveshaping::HardClip.eval(x),
        _ => {
            let drive_norm = (drive_db / 24.0).clamp(0.0, 1.0);
            let bit_depth = 16.0 - drive_norm * 13.0;
            let levels = 2f32.powf(bit_depth);
            (x * levels).round() / levels
        }
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);

    ui.horizontal(|ui| {
        draw_graph_and_character(ui, c, salt);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                dynamics_waveform_overlay_ui(ui, WAVEFORM_HEIGHT, tap);
            });
        }
    });
    ui.horizontal(|ui| {
        draw_character_pane(ui, c, salt);
        draw_output_pane(ui, c, salt);
        draw_advanced_pane(ui, c, salt);
    })
    .response
    .rect
    .size()
}

/// The curve preview plus the Character selector above it.
fn draw_graph_and_character(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    ui.vertical(|ui| {
        if let Some(ctrl) = find(c, "Character") {
            pill_row(ui, ctrl, &CHARACTER_LABELS);
        }
        saturation_curve_graph(ui, egui::Id::new((salt, "curve_graph")), GRAPH_SIZE, c);
    });
}

/// The curve preview/editor: the Character's real curve, or the
/// editable custom curve (drag a point's height, click to flip
/// Smooth/Corner) when Custom Curve is on.
fn saturation_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    c: &[effects::EffectControl],
) {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let bg_color = ui.visuals().extreme_bg_color;
    let weak_text_color = ui.visuals().weak_text_color();
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter().rect_filled(rect, 2.0, bg_color);

    let to_x = |v: f32| rect.left() + (v + 1.0) * 0.5 * rect.width();
    let to_y = |v: f32| rect.bottom() - (v + 1.0) * 0.5 * rect.height();
    let y_to_v = |y: f32| 2.0 * (rect.bottom() - y) / rect.height().max(1.0) - 1.0;

    for &g in &[-1.0, -0.5, 0.0, 0.5, 1.0] {
        let x = to_x(g);
        let y = to_y(g);
        ui.painter().line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, weak_text_color.gamma_multiply(0.25)),
        );
        ui.painter().line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, weak_text_color.gamma_multiply(0.25)),
        );
    }
    ui.painter().line_segment(
        [
            egui::pos2(to_x(-1.0), to_y(-1.0)),
            egui::pos2(to_x(1.0), to_y(1.0)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );

    let accent = theme::palette().active_note;
    let custom_enabled = get(c, "Custom Curve", 0.0) >= 0.5;

    if custom_enabled {
        let values: [f32; 6] = std::array::from_fn(|i| {
            get(
                c,
                &format!("Curve Point {} Value", i + 1),
                CUSTOM_CURVE_POINT_TIMES[i],
            )
        });
        let kinds: [bool; 6] =
            std::array::from_fn(|i| get(c, &format!("Curve Point {} Kind", i + 1), 0.0) >= 0.5);
        let tension = get(c, "Curve Tension", 0.0);
        let points: Vec<curve::CurvePoint> = (0..6)
            .map(|i| curve::CurvePoint {
                id: i as u64,
                time: CUSTOM_CURVE_POINT_TIMES[i],
                value: values[i],
                tension,
                kind: if kinds[i] {
                    curve::PointKind::Corner
                } else {
                    curve::PointKind::Smooth
                },
            })
            .collect();

        let steps = (rect.width().round() as usize).max(2);
        let curve_line: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let x_v = -1.0 + 2.0 * i as f32 / steps as f32;
                let y_v = curve::evaluate_curve(&points, x_v)
                    .unwrap_or(x_v)
                    .clamp(-1.0, 1.0);
                egui::pos2(to_x(x_v), to_y(y_v))
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            curve_line,
            egui::Stroke::new(2.0_f32, accent),
        ));

        let point_positions: Vec<(usize, egui::Pos2)> = (0..6)
            .map(|i| {
                (
                    i,
                    egui::pos2(to_x(CUSTOM_CURVE_POINT_TIMES[i]), to_y(values[i])),
                )
            })
            .collect();
        let grabbed = drag_point_2d(
            ui,
            id.with("points"),
            rect,
            10.0,
            point_positions.iter().copied(),
        );

        if let Some(point_index) = grabbed {
            if response.dragged() {
                if let Some(pointer_pos) = response.interact_pointer_pos() {
                    let new_value = y_to_v(pointer_pos.y).clamp(-1.0, 1.0);
                    if let Some(ctrl) = find(c, &format!("Curve Point {} Value", point_index + 1)) {
                        crate::parameters::apply_user_edit(ctrl, new_value);
                    }
                }
            } else if response.clicked() {
                // A plain click on a grabbed point flips Smooth/Corner.
                if let Some(ctrl) = find(c, &format!("Curve Point {} Kind", point_index + 1)) {
                    let was_corner = ctrl.value.get() >= 0.5;
                    crate::parameters::apply_user_edit(ctrl, if was_corner { 0.0 } else { 1.0 });
                }
            }
        }

        for i in 0..6 {
            let pos = egui::pos2(to_x(CUSTOM_CURVE_POINT_TIMES[i]), to_y(values[i]));
            if kinds[i] {
                // A square marks a Corner point, a circle a Smooth one.
                let half = 4.5;
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(pos, egui::Vec2::splat(half * 2.0)),
                    1.0,
                    accent,
                );
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(pos, egui::Vec2::splat(half * 2.0)),
                    1.0,
                    egui::Stroke::new(1.0_f32, strong_text_color),
                );
            } else {
                ui.painter().circle_filled(pos, 4.5, accent);
                ui.painter()
                    .circle_stroke(pos, 4.5, egui::Stroke::new(1.0_f32, strong_text_color));
            }
        }
    } else {
        let character_index = get(c, "Character", 1.0).round() as i32;
        let drive_db = get(c, "Drive", 0.0);
        let steps = (rect.width().round() as usize).max(2);
        let curve_line: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let x_v = -1.0 + 2.0 * i as f32 / steps as f32;
                let y_v = character_preview_curve(character_index, drive_db, x_v).clamp(-1.0, 1.0);
                egui::pos2(to_x(x_v), to_y(y_v))
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            curve_line,
            egui::Stroke::new(2.0_f32, accent),
        ));
    }

    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
}

fn draw_character_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Character");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Drive") {
                    labeled_knob_control_sized(
                        ui,
                        "Drive",
                        (salt, "drive"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 1,
                            suffix: " dB",
                        },
                        2.4,
                    );
                }
                if let Some(ctrl) = find(c, "Tone") {
                    labeled_knob_control_sized(
                        ui,
                        "Tone",
                        (salt, "tone"),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Raw {
                            decimals: 0,
                            suffix: "",
                        },
                        2.0,
                    );
                }
            });
            if let Some(ctrl) = find(c, "Punish") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Punish", on)
                    .on_hover_text(
                        "A fixed extra chunk of drive, for when Drive alone isn't enough",
                    )
                    .clicked()
                {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Output");
            ui.horizontal(|ui| {
                if let Some(ctrl) = find(c, "Mix") {
                    labeled_knob_control_sized(ui, "Mix", (salt, "mix"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: "%" }, 2.0);
                }
                if let Some(ctrl) = find(c, "Output") {
                    labeled_knob_control_sized(ui, "Output", (salt, "output"), ctrl, KnobSize::M, KnobFormat::Raw { decimals: 1, suffix: " dB" }, 2.4);
                }
            });
            if let Some(ctrl) = find(c, "Auto-Gain") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Auto-Gain", on).on_hover_text("Compensate output level as Drive changes, so a louder setting doesn't just sound \"better\" from being louder").clicked() {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
            }
        });
    });
}

fn draw_advanced_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            pane_title(ui, "Advanced");
            ui.label("Oversampling");
            if let Some(ctrl) = find(c, "Oversampling") {
                pill_row(ui, ctrl, &OVERSAMPLING_LABELS);
            }
            if let Some(ctrl) = find(c, "Custom Curve") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Custom Curve", on).on_hover_text("Overrides the Character selector with a directly-editable curve — drag a point's height, click a point to toggle Smooth/Corner").clicked() {
                    crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
                }
                if on {
                    if let Some(tension_ctrl) = find(c, "Curve Tension") {
                        labeled_knob_control_sized(ui, "Tension", (salt, "curve_tension"), tension_ctrl, KnobSize::M, KnobFormat::Raw { decimals: 2, suffix: "" }, 2.0);
                    }
                }
            }
        });
    });
}

/// This panel's real measured content size.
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
        egui::vec2(size.x.max(GRAPH_SIZE.x), size.y + GRAPH_SIZE.y + ROW_GAP)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// Mirrors the plugin's `params_get_info` ranges/defaults, for the
/// layout probe only.
fn probe_controls() -> Vec<effects::EffectControl> {
    let mut controls = vec![
        ("Character", 0.0, 5.0, 1.0),
        ("Drive", 0.0, 24.0, 6.0),
        ("Tone", -100.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Output", -24.0, 24.0, 0.0),
        ("Auto-Gain", 0.0, 1.0, 0.0),
        ("Punish", 0.0, 1.0, 0.0),
        ("Oversampling", 0.0, 2.0, 1.0),
        ("Custom Curve", 0.0, 1.0, 0.0),
        ("Curve Tension", -1.0, 1.0, 0.0),
    ];
    for (i, &time) in CUSTOM_CURVE_POINT_TIMES.iter().enumerate() {
        controls.push((
            Box::leak(format!("Curve Point {} Value", i + 1).into_boxed_str()),
            -1.0,
            1.0,
            time,
        ));
        controls.push((
            Box::leak(format!("Curve Point {} Kind", i + 1).into_boxed_str()),
            0.0,
            1.0,
            0.0,
        ));
    }
    controls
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

/// A throwaway `EffectSlot` so the probe can call the real `draw_panel`.
fn probe_slot(controls: Vec<effects::EffectControl>) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Saturation".to_string(),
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
mod tests {
    use super::*;

    /// A headless smoke test catching startup panics; the default probe
    /// state has Custom Curve off, so a second pass exercises it on.
    #[test]
    fn measure_panel_size_does_not_panic_and_returns_a_sane_size() {
        let size = measure_panel_size();
        assert!(size.x > 0.0 && size.x.is_finite());
        assert!(size.y > 0.0 && size.y.is_finite());
    }

    #[test]
    fn draw_panel_does_not_panic_with_custom_curve_mode_enabled() {
        let controls = probe_controls();
        find(&controls, "Custom Curve").unwrap().value.set(1.0);
        // A non-flat shape with a Corner point, so the custom-curve branch
        // evaluates real data.
        find(&controls, "Curve Point 3 Value")
            .unwrap()
            .value
            .set(0.7);
        find(&controls, "Curve Point 3 Kind")
            .unwrap()
            .value
            .set(1.0);
        let slot = probe_slot(controls);
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel(ui, &slot);
            });
        });
        assert!(size.x > 0.0 && size.y > 0.0);
    }
}
