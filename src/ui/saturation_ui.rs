//! Slimphony Saturation's own dedicated editor panel — reached via
//! `effects_ui::draw_effect_editor_window`'s plugin-id dispatch, the
//! same pattern `gate_ui`/`delay_ui`/`wummsgeber_ui` already use for
//! their own bundled plugins. All 22 params (`plugins/
//! slimphony_saturation/src/lib.rs`'s own `PARAM_*` constants) looked
//! up by name, same reasoning `delay_ui`'s own top-of-file doc comment
//! gives for why that beats mirroring a positional index here.
//!
//! The curve preview graph is genuinely new widget code (`plans/
//! R.Saturation.md`'s own "transfer-curve widget" reuse note: `ui/
//! widgets.rs::transfer_curve_graph` is tightly coupled to `dynamics_
//! core::GainComputer`'s threshold/ratio model and isn't a general
//! curve editor), built in the same spirit — hand-painted via
//! `egui::Painter`, coordinate-mapping closures, `drag_point_2d` for
//! the custom curve's own draggable points — rather than by extending
//! that widget. It draws the *real* curve, not an approximation: this
//! app's own main `Cargo.toml` depends on `crates/waveshaping`/`curve`
//! directly (the same "GUI depends on the plugin's own shared DSP
//! crate for an exact preview" pattern `gate_ui`'s own `dynamics_core`
//! import already established), so [`character_preview_curve`]/the
//! custom-curve preview below call the exact same [`waveshaping::
//! Waveshaper`]/[`curve::evaluate_curve`] the plugin's own audio path
//! runs, not a second hand-derived approximation.

use std::sync::Arc;

use eframe::egui;

use super::widgets::{
    drag_point_2d, dynamics_waveform_overlay_ui, labeled_knob_control_sized, pill_button, pill_row,
    styled_pane, KnobFormat, KnobSize,
};
use crate::effects;
use crate::theme;
use waveshaping::Waveshaper;

const ROW_GAP: f32 = 3.0;
const GRAPH_SIZE: egui::Vec2 = egui::vec2(220.0, 190.0);
const WAVEFORM_HEIGHT: f32 = 150.0;

/// Mirrors `plugins/slimphony_saturation/src/dsp.rs`'s own
/// `CUSTOM_CURVE_POINT_TIMES` exactly — duplicated rather than shared
/// across the plugin/host crate boundary since it's six literal
/// numbers, not behavior (the actual curve math itself, `curve::
/// evaluate_curve`, *is* shared — see this file's own top-of-file doc
/// comment). Must stay in sync with the plugin's own copy, same
/// "duplicated identity constant, commented as must-match" pattern
/// `main.rs`'s own `BUNDLED_SATURATION_ID` already uses for `PLUGIN_ID`.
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

/// The selected Character's own real curve, evaluated at `x` — mirrors
/// `plugins/slimphony_saturation/src/dsp.rs`'s own `Character`-to-
/// `Waveshaper` mapping table exactly (see this file's own top-of-file
/// doc comment for why calling the *real* `waveshaping` types here,
/// not reimplemented formulas, is safe/correct to do from the host).
/// `character_index` 5 (Crush) has no single-sample transfer curve at
/// all (its own effect depends on time via hold/downsample, not just
/// the current sample) — approximated here as pure bit-depth
/// quantization (ignoring the hold/downsample time-domain behavior),
/// good enough to *read* as "digital staircase" in a small preview
/// graph without claiming to be the literal per-sample output.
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

/// The curve preview graph plus the Character selector directly above
/// it — grouped together since the graph is a direct, live reflection
/// of whichever Character (or Custom Curve) is currently picked.
fn draw_graph_and_character(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    ui.vertical(|ui| {
        if let Some(ctrl) = find(c, "Character") {
            pill_row(ui, ctrl, &CHARACTER_LABELS);
        }
        saturation_curve_graph(ui, egui::Id::new((salt, "curve_graph")), GRAPH_SIZE, c);
    });
}

/// The curve preview/editor — draws the selected Character's own real
/// transfer curve (`character_preview_curve`) when Custom Curve mode
/// is off, or the live, directly-editable custom curve (drag a point's
/// height, click a point to flip Smooth/Corner) when it's on. See this
/// file's own top-of-file doc comment for why this is new widget code
/// rather than an extension of `widgets::transfer_curve_graph`.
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
                        ctrl.value.set(new_value);
                    }
                }
            } else if response.clicked() {
                // A plain click (no drag) on a grabbed point flips its
                // own Smooth/Corner kind — the same "click a vector-
                // tool anchor point to toggle its own corner-ness"
                // interaction `plans/R.Saturation.md`'s own Custom
                // curve mode section calls for.
                if let Some(ctrl) = find(c, &format!("Curve Point {} Kind", point_index + 1)) {
                    let was_corner = ctrl.value.get() >= 0.5;
                    ctrl.value.set(if was_corner { 0.0 } else { 1.0 });
                }
            }
        }

        for i in 0..6 {
            let pos = egui::pos2(to_x(CUSTOM_CURVE_POINT_TIMES[i]), to_y(values[i]));
            if kinds[i] {
                // A small square marks a Corner point — a visibly
                // different shape from the circle every Smooth point
                // gets, so the distinction reads at a glance.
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
            ui.strong("Character");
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
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
        });
    });
}

fn draw_output_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Output");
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
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
                }
            }
        });
    });
}

fn draw_advanced_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    styled_pane(ui, 0.0, None, |ui| {
        ui.vertical(|ui| {
            ui.strong("Advanced");
            ui.label("Oversampling");
            if let Some(ctrl) = find(c, "Oversampling") {
                pill_row(ui, ctrl, &OVERSAMPLING_LABELS);
            }
            if let Some(ctrl) = find(c, "Custom Curve") {
                let on = ctrl.value.get() >= 0.5;
                if pill_button(ui, "Custom Curve", on).on_hover_text("Overrides the Character selector with a directly-editable curve — drag a point's height, click a point to toggle Smooth/Corner").clicked() {
                    ctrl.value.set(if on { 0.0 } else { 1.0 });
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

/// This panel's real content size, same "measured, not hand-typed"
/// technique `delay_ui::measure_panel_size`/`gate_ui::measure_panel_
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
        egui::vec2(size.x.max(GRAPH_SIZE.x), size.y + GRAPH_SIZE.y + ROW_GAP)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// Mirrors `plugins/slimphony_saturation/src/lib.rs`'s own
/// `params_get_info` ranges/defaults — used only for this probe pass's
/// layout measurement, per `gate_ui::probe_controls`'s own doc comment
/// ("layout only depends on which named params exist").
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

/// A throwaway `EffectSlot` wrapping `controls`, purely so `measure_
/// panel_size`'s probe pass can call the real `draw_panel` — same
/// reasoning `gate_ui::probe_slot`'s own doc comment gives.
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

    /// A headless smoke test for this panel's own drawing code —
    /// `measure_panel_size` already runs a real, full `draw_panel` pass
    /// (see its own doc comment), so this mainly exists to catch a
    /// startup panic (a divide-by-zero, an out-of-range index into
    /// `CUSTOM_CURVE_POINT_TIMES`, ...) before a user opens the real
    /// panel live, since this bundled effect's default state
    /// (`probe_controls`) has Custom Curve *off* — a second pass below
    /// exercises the Custom Curve *on* branch too, which the default
    /// probe state doesn't reach on its own.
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
        // Give the points a non-flat, non-default shape (including a
        // Corner point) so the custom-curve rendering branch actually
        // exercises `curve::evaluate_curve` on real data, not just the
        // flat default.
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
