//! The Saturation's dedicated editor panel; params are looked up by
//! name. Top: the Character band, one equal-width pill per curve type
//! spanning the panel, Custom last. Middle: the curve view and the
//! waveform, side by side at one height. Bottom: the Character,
//! Oversampling and Output panes, one height, contents on one floor.
//!
//! The curve view draws the real curve: the app depends on
//! `crates/waveshaping`/`curve` directly, so the preview runs the same
//! `Waveshaper`s the plugin does. The Custom curve is edited with the
//! automation clip editor's own gestures (`automation_ui::
//! edit_curve_points`, like the Wummsgeber's shape) and stored as plain
//! params: "Curve Points" plus an In/Out/Tension triple per slot, read
//! back through `waveshaping::sanitize_custom_curve` so the editor shows
//! exactly what plays.

use std::sync::Arc;

use eframe::egui;
use waveshaping::{Waveshaper, CUSTOM_CURVE_MAX_POINTS, CUSTOM_CURVE_MIN_POINTS};

use super::automation_ui::{
    edit_curve_points, paint_curve, CurveEditRules, CurveMapping, EndPointTimes,
};
use super::widgets::{
    dynamics_waveform_overlay_ui, labeled_knob_control_sized, pill_button_sized, pill_width_for,
    titled_pane, KnobFormat, KnobSize, PILL_SPACING,
};
use crate::automation::AutomationPoint;
use crate::{effects, parameters, theme};

const ROW_GAP: f32 = 3.0;
/// Gap between the stacked Off/Light/Heavy pills (Bram: 4 px reads
/// better than the shared pill spacing).
const STACKED_PILL_GAP: f32 = 4.0;
/// Room between two panes of the controls row.
const PANE_GAP: f32 = ROW_GAP + 4.0;
/// The curve view's width; its height is `VIEW_HEIGHT`, shared with the
/// waveform beside it so the two line up.
const GRAPH_WIDTH: f32 = 220.0;
/// The old curve view's height, so the panel's content height is what it
/// was before the Character pills moved to their own band.
const VIEW_HEIGHT: f32 = 190.0;
/// The waveform never gets narrower than this, whatever the panes' width.
const MIN_WAVEFORM_WIDTH: f32 = 100.0;
/// How far the plotted curve sits inside the curve view's frame, so an
/// end point draws (and grabs) whole.
const PLOT_INSET: f32 = 6.0;
/// The closest two Custom points may be dragged together, in input units.
const MIN_POINT_GAP: f32 = 0.01;
const CUSTOM_HINT: &str =
    "Drag a point · double-click the line to add · right-click to remove · drag the line to bend";

/// The Character band, in param-value order. "Custom" (47 px measured)
/// is the widest label; `band_pill_width` must fit it.
const CHARACTER_LABELS: [&str; 7] = [
    "Tube", "Tape", "Trans.", "Diode", "Digital", "Crush", "Custom",
];
/// The Character param's value for the Custom curve (the last pill).
const CUSTOM_CHARACTER: i32 = 6;
const OVERSAMPLING_LABELS: [&str; 3] = ["Off", "Light", "Heavy"];
/// The two toggles share one width, fitting the longer label.
const TOGGLE_LABELS: [&str; 2] = ["Punish", "Auto-Gain"];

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
/// quantization, enough to read as a staircase. Custom is drawn by
/// `draw_custom_curve` instead.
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
    let width = panel_width();

    let band = ui
        .horizontal(|ui| {
            if let Some(ctrl) = find(c, "Character") {
                draw_character_band(ui, ctrl, width);
            }
        })
        .response
        .rect;
    let views = ui
        .horizontal(|ui| {
            let (graph_rect, _) =
                ui.allocate_exact_size(egui::vec2(GRAPH_WIDTH, VIEW_HEIGHT), egui::Sense::hover());
            saturation_curve_graph(ui, egui::Id::new((salt, "curve_graph")), graph_rect, c);
            let waveform_size = egui::vec2(width - GRAPH_WIDTH - ROW_GAP, VIEW_HEIGHT);
            match &slot.spectrum_tap {
                Some(tap) => {
                    ui.allocate_ui_with_layout(
                        waveform_size,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| dynamics_waveform_overlay_ui(ui, VIEW_HEIGHT, tap),
                    );
                }
                None => {
                    ui.allocate_exact_size(waveform_size, egui::Sense::hover());
                }
            }
        })
        .response
        .rect;
    let panes = ui
        .horizontal(|ui| draw_controls_row(ui, c, salt, Some(width)))
        .response
        .rect;
    band.union(views).union(panes).size()
}

/// One pill's width when `count` of them, `PILL_SPACING` apart, span
/// `row_width` exactly.
fn band_pill_width(row_width: f32, count: usize) -> f32 {
    (row_width - PILL_SPACING * count.saturating_sub(1) as f32) / count.max(1) as f32
}

/// The Character selector as one band of equal pills spanning `width`.
fn draw_character_band(ui: &mut egui::Ui, ctrl: &effects::EffectControl, width: f32) {
    let current = ctrl.value.get().round() as i32;
    let pill_width = band_pill_width(width, CHARACTER_LABELS.len());
    ui.spacing_mut().item_spacing.x = PILL_SPACING;
    for (value, label) in CHARACTER_LABELS.iter().enumerate() {
        let response = pill_button_sized(ui, label, current == value as i32, pill_width);
        let response = if value as i32 == CUSTOM_CHARACTER {
            response.on_hover_text("A curve you draw yourself, in the view below")
        } else {
            response
        };
        if response.clicked() {
            parameters::apply_user_edit(ctrl, value as f32);
        }
    }
}

/// The panel's width: the controls row's natural width, or the Character
/// band's narrowest, whichever is wider, measured once on a throwaway
/// context, since `available_width()` is unbounded while the panel's
/// own size is measured (`StyleGuideAndTips.md` section 1).
fn panel_width() -> f32 {
    /// Room either side of a Character band label inside its pill.
    const BAND_PILL_TEXT_PADDING: f32 = 3.0;
    static WIDTH: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *WIDTH.get_or_init(|| {
        let controls = probe_controls();
        let ctx = egui::Context::default();
        let mut width = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(ROW_GAP, ROW_GAP);
                let row = ui
                    .horizontal(|ui| draw_controls_row(ui, &controls, 0, None))
                    .response
                    .rect
                    .width();
                let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
                let widest_label = CHARACTER_LABELS
                    .iter()
                    .map(|label| {
                        ui.painter()
                            .layout_no_wrap(label.to_string(), font.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                    })
                    .fold(0.0, f32::max);
                let pill = widest_label + 2.0 * BAND_PILL_TEXT_PADDING;
                let band = pill * CHARACTER_LABELS.len() as f32
                    + PILL_SPACING * (CHARACTER_LABELS.len() - 1) as f32;
                width = row.max(band);
            });
        });
        width.ceil().max(GRAPH_WIDTH + ROW_GAP + MIN_WAVEFORM_WIDTH)
    })
}

/// The curve view: the Character's real curve, or the editable Custom
/// curve.
fn saturation_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    c: &[effects::EffectControl],
) {
    let weak_text_color = ui.visuals().weak_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    ui.painter()
        .rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);

    let plot = rect.shrink(PLOT_INSET);
    let to_x = |v: f32| plot.left() + (v + 1.0) * 0.5 * plot.width();
    let to_y = |v: f32| plot.bottom() - (v + 1.0) * 0.5 * plot.height();

    for &g in &[-1.0, -0.5, 0.0, 0.5, 1.0] {
        let stroke = egui::Stroke::new(1.0_f32, weak_text_color.gamma_multiply(0.25));
        ui.painter().line_segment(
            [
                egui::pos2(to_x(g), plot.top()),
                egui::pos2(to_x(g), plot.bottom()),
            ],
            stroke,
        );
        ui.painter().line_segment(
            [
                egui::pos2(plot.left(), to_y(g)),
                egui::pos2(plot.right(), to_y(g)),
            ],
            stroke,
        );
    }
    ui.painter().line_segment(
        [
            egui::pos2(to_x(-1.0), to_y(-1.0)),
            egui::pos2(to_x(1.0), to_y(1.0)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );

    let character_index = get(c, "Character", 1.0).round() as i32;
    match CustomCurveControls::find(c) {
        Some(curve) if character_index == CUSTOM_CHARACTER => {
            draw_custom_curve(ui, id, rect, plot, &curve);
        }
        _ => {
            let drive_db = get(c, "Drive", 0.0);
            let steps = (plot.width().round() as usize).max(2);
            let curve_line: Vec<egui::Pos2> = (0..=steps)
                .map(|i| {
                    let x_v = -1.0 + 2.0 * i as f32 / steps as f32;
                    let y_v =
                        character_preview_curve(character_index, drive_db, x_v).clamp(-1.0, 1.0);
                    egui::pos2(to_x(x_v), to_y(y_v))
                })
                .collect();
            ui.painter().add(egui::Shape::line(
                curve_line,
                egui::Stroke::new(2.0_f32, theme::palette().active_note),
            ));
        }
    }

    ui.painter()
        .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, border_color));
}

/// The plugin's Custom curve params: "Curve Points" plus one In/Out/
/// Tension triple per slot, in slot order.
struct CustomCurveControls<'a> {
    count: &'a effects::EffectControl,
    slots: Vec<[&'a effects::EffectControl; 3]>,
}

impl<'a> CustomCurveControls<'a> {
    fn find(c: &'a [effects::EffectControl]) -> Option<Self> {
        let count = find(c, "Curve Points")?;
        let slots = (1..=CUSTOM_CURVE_MAX_POINTS)
            .map(|n| {
                Some([
                    find(c, &format!("Curve Point {n} In"))?,
                    find(c, &format!("Curve Point {n} Out"))?,
                    find(c, &format!("Curve Point {n} Tension"))?,
                ])
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { count, slots })
    }

    fn all(&self) -> impl Iterator<Item = &'a effects::EffectControl> + '_ {
        std::iter::once(self.count).chain(self.slots.iter().flatten().copied())
    }

    /// The curve exactly as the plugin plays it (`sanitize_custom_curve`),
    /// as editable points whose ids are their slots.
    fn read(&self) -> Vec<AutomationPoint> {
        let count = (self.count.value.get().round() as usize)
            .clamp(CUSTOM_CURVE_MIN_POINTS, CUSTOM_CURVE_MAX_POINTS);
        let raw: Vec<(f32, f32, f32)> = self.slots[..count]
            .iter()
            .map(|[i, o, t]| (i.value.get(), o.value.get(), t.value.get()))
            .collect();
        let mut out = [curve::CurvePoint {
            id: 0,
            time: 0.0,
            value: 0.0,
            tension: 0.0,
            kind: curve::PointKind::Smooth,
        }; CUSTOM_CURVE_MAX_POINTS];
        let n = waveshaping::sanitize_custom_curve(&raw, &mut out);
        out[..n]
            .iter()
            .map(|p| AutomationPoint {
                id: p.id,
                time_beats: p.time,
                value: p.value,
                tension: p.tension,
            })
            .collect()
    }

    /// Hands every slot value that differs between `before` and `after`
    /// to `write`, slot by slot. The count goes last when the curve grows
    /// and first when it shrinks, so the plugin never plays a slot that
    /// isn't filled in yet.
    fn write_changes(
        &self,
        before: &[AutomationPoint],
        after: &[AutomationPoint],
        write: &mut impl FnMut(&effects::EffectControl, f32),
    ) {
        let count = after.len().min(self.slots.len());
        if count < before.len() {
            write(self.count, count as f32);
        }
        for (slot, point) in after.iter().take(count).enumerate() {
            let old = before.get(slot);
            let [input, output, tension] = self.slots[slot];
            for (ctrl, new, old) in [
                (input, point.time_beats, old.map(|p| p.time_beats)),
                (output, point.value, old.map(|p| p.value)),
                (tension, point.tension, old.map(|p| p.tension)),
            ] {
                if old != Some(new) {
                    write(ctrl, new);
                }
            }
        }
        if count > before.len() {
            write(self.count, count as f32);
        }
    }
}

/// The Custom curve, edited with the automation clip editor's gestures:
/// x is the input level, y the output, both `-1..1`; both ends keep
/// their input. Every edit lands on the plugin's params as a user edit,
/// and a drag holds the params it moves user-controlled until release,
/// like a knob.
fn draw_custom_curve(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    plot: egui::Rect,
    curve: &CustomCurveControls,
) {
    let time_to_x = |t: f32| plot.left() + (t + 1.0) * 0.5 * plot.width();
    let x_to_time =
        |x: f32| ((x - plot.left()) / plot.width().max(1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let value_to_y = |v: f32| plot.bottom() - (v + 1.0) * 0.5 * plot.height();
    let y_to_value =
        |y: f32| ((plot.bottom() - y) / plot.height().max(1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let mapping = CurveMapping {
        time_to_x: &time_to_x,
        x_to_time: &x_to_time,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let before = curve.read();
    let mut points = before.clone();
    let rules = CurveEditRules {
        time_range: (-1.0, 1.0),
        end_times: EndPointTimes::Pinned,
        max_points: Some(CUSTOM_CURVE_MAX_POINTS),
        snap_step: None,
        min_time_gap: MIN_POINT_GAP,
        linked_end_values: false,
        // Ids are slots, `0..len`.
        new_point_id: points.len() as u64,
    };
    let result = edit_curve_points(ui, id, rect, &mut points, &mapping, &rules, &mut |_| {});

    let held_key = id.with("user_controlled");
    let mut held: Vec<String> = ui.memory(|m| m.data.get_temp(held_key)).unwrap_or_default();
    let dragging = result.response.dragged_by(egui::PointerButton::Primary);
    curve.write_changes(&before, &points, &mut |ctrl, value| {
        if dragging && !held.contains(&ctrl.name) {
            ctrl.set_user_controlled(true);
            held.push(ctrl.name.clone());
        }
        parameters::apply_user_edit(ctrl, value);
    });
    if !ui.input(|i| i.pointer.primary_down()) {
        for ctrl in curve.all().filter(|c| held.contains(&c.name)) {
            ctrl.set_user_controlled(false);
        }
        held.clear();
    }
    ui.memory_mut(|m| m.data.insert_temp(held_key, held));

    paint_curve(ui.painter(), &points, &time_to_x, &value_to_y);
    result.response.on_hover_text(CUSTOM_HINT);
}

/// A pill toggle for a 0/1 param, `width` wide (never narrower than its
/// label needs).
fn toggle_pill(
    ui: &mut egui::Ui,
    ctrl: &effects::EffectControl,
    label: &str,
    hint: &str,
    width: f32,
) -> egui::Rect {
    let on = ctrl.value.get() >= 0.5;
    let width = width.max(pill_width_for(ui, &TOGGLE_LABELS));
    let response = pill_button_sized(ui, label, on, width).on_hover_text(hint);
    if response.clicked() {
        parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
    }
    response.rect
}

/// How one pane of the controls row is drawn: `height` tall (`0.0`
/// sizes to content), `floor_gap` left under its heading so its content
/// sits on the row's shared floor, and `width` wide (`None` sizes to
/// content).
#[derive(Clone, Copy, Default)]
struct PaneSize {
    height: f32,
    floor_gap: f32,
    width: Option<f32>,
}

type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize, PaneSize) -> egui::Rect;

/// The controls row's panes, left to right.
const PANES: [PaneFn; 3] = [
    draw_character_pane,
    draw_oversampling_pane,
    draw_output_pane,
];

/// Offsets the height probes' widget ids from the real draw's
/// (`StyleGuideAndTips.md` section 3).
const PROBE_SALT: usize = 0x5a7;

/// Character, Oversampling and Output, all as tall as the tallest, each
/// with its content on the shared floor; every pane's natural size comes
/// from an invisible probe. Given `row_width`, the last pane widens to
/// end the row there, flush with the band and the views above.
fn draw_controls_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    row_width: Option<f32>,
) {
    ui.spacing_mut().item_spacing.x = PANE_GAP;
    let natural = PANES.map(|draw| {
        let mut probe = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("saturation_pane_probe", draw as usize))
                .max_rect(ui.available_rect_before_wrap())
                .invisible(),
        );
        draw(
            &mut probe,
            c,
            salt.wrapping_add(PROBE_SALT),
            PaneSize::default(),
        )
        .size()
    });
    let height = natural.iter().map(|size| size.y).fold(0.0, f32::max);
    let row_right = row_width.map(|w| ui.cursor().left() + w);
    let last = PANES.len() - 1;
    for (i, (draw, own)) in PANES.into_iter().zip(natural).enumerate() {
        let width = match row_right {
            Some(right) if i == last => Some((right - ui.cursor().left()).max(own.x)),
            _ => None,
        };
        draw(
            ui,
            c,
            salt,
            PaneSize {
                height,
                floor_gap: height - own.y,
                width,
            },
        );
    }
}

fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Character", size.height, size.width, |ui| {
        ui.add_space(size.floor_gap);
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
            // As wide as the heading and the knobs above: the pane's
            // content width so far.
            let width = ui.min_rect().width();
            toggle_pill(
                ui,
                ctrl,
                "Punish",
                "A fixed extra chunk of drive, for when Drive alone isn't enough",
                width,
            );
        }
    })
    .0
}

fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Output", size.height, size.width, |ui| {
        ui.add_space(size.floor_gap);
        ui.horizontal(|ui| {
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
            if let Some(ctrl) = find(c, "Output") {
                labeled_knob_control_sized(
                    ui,
                    "Output",
                    (salt, "output"),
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
        if let Some(ctrl) = find(c, "Auto-Gain") {
            let width = ui.min_rect().width();
            toggle_pill(
                ui,
                ctrl,
                "Auto-Gain",
                "Compensate output level as Drive changes, so a louder setting doesn't \
                 just sound \"better\" from being louder",
                width,
            );
        }
    })
    .0
}

/// Off, Light and Heavy stacked, all as wide as the heading.
fn draw_oversampling_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    _salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Oversampling", size.height, size.width, |ui| {
        ui.add_space(size.floor_gap);
        if let Some(ctrl) = find(c, "Oversampling") {
            let current = ctrl.value.get().round() as i32;
            let width = ui
                .min_rect()
                .width()
                .max(pill_width_for(ui, &OVERSAMPLING_LABELS));
            ui.spacing_mut().item_spacing.y = STACKED_PILL_GAP;
            for (value, label) in OVERSAMPLING_LABELS.iter().enumerate() {
                if pill_button_sized(ui, label, current == value as i32, width).clicked() {
                    parameters::apply_user_edit(ctrl, value as f32);
                }
            }
        }
    })
    .0
}

/// This panel's real measured content size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    *MEASURED.get_or_init(|| {
        let slot = probe_slot(probe_controls());
        let ctx = egui::Context::default();
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel(ui, &slot);
            });
        });
        size + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// Mirrors the plugin's params (ranges/defaults), for the layout probe
/// and tests only.
fn probe_controls() -> Vec<effects::EffectControl> {
    let mut specs: Vec<(String, f32, f32, f32)> = [
        ("Character", 0.0, CUSTOM_CHARACTER as f32, 1.0),
        ("Drive", 0.0, 24.0, 6.0),
        ("Tone", -100.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Output", -24.0, 24.0, 0.0),
        ("Auto-Gain", 0.0, 1.0, 0.0),
        ("Punish", 0.0, 1.0, 0.0),
        ("Oversampling", 0.0, 2.0, 1.0),
        (
            "Curve Points",
            CUSTOM_CURVE_MIN_POINTS as f32,
            CUSTOM_CURVE_MAX_POINTS as f32,
            waveshaping::DEFAULT_CUSTOM_CURVE.len() as f32,
        ),
    ]
    .into_iter()
    .map(|(name, min, max, default)| (name.to_string(), min, max, default))
    .collect();
    for slot in 0..CUSTOM_CURVE_MAX_POINTS {
        let (input, output, tension) = waveshaping::default_custom_curve_slot(slot);
        let n = slot + 1;
        specs.push((format!("Curve Point {n} In"), -1.0, 1.0, input));
        specs.push((format!("Curve Point {n} Out"), -1.0, 1.0, output));
        specs.push((format!("Curve Point {n} Tension"), -1.0, 1.0, tension));
    }
    specs
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name,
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
    use super::super::widgets::PILL_HEIGHT;
    use super::*;

    /// The pre-band panel's content height (measured on the old layout:
    /// pills, 190 px curve view, panes), plus the 6 px the stacked
    /// Oversampling pills (4 px apart) add to the controls row; the
    /// layout must not grow past it.
    const OLD_CONTENT_HEIGHT: f32 = 318.0 + 6.0;

    fn run_panel(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                size = draw_panel(ui, slot);
            });
        });
        size
    }

    fn label_width(text: &str) -> f32 {
        let ctx = egui::Context::default();
        let mut width = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                width = ui
                    .painter()
                    .layout_no_wrap(
                        text.to_string(),
                        egui::FontId::proportional(crate::UI_FONT_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x;
            });
        });
        width
    }

    #[test]
    fn measure_panel_size_is_sane_and_no_taller_than_before() {
        let size = measure_panel_size();
        assert!(
            size.x > 0.0 && size.x.is_finite() && size.x < 1000.0,
            "{size:?}"
        );
        let content = size - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        assert!(content.y <= OLD_CONTENT_HEIGHT, "{content:?}");
        // Every row is drawn at the panel's width, the band included.
        assert_eq!(content.x, panel_width());
    }

    /// The controls row ends where the band and views do: the Output
    /// pane widens to the panel's width.
    #[test]
    fn the_controls_row_ends_flush_with_the_panel() {
        let painted = Painted::of_the_panel();
        let right = painted
            .panes
            .iter()
            .map(|p| p.right())
            .fold(f32::MIN, f32::max);
        let left = painted
            .panes
            .iter()
            .map(|p| p.left())
            .fold(f32::MAX, f32::min);
        assert!(
            (right - left - panel_width()).abs() < 0.5,
            "{left}..{right}"
        );
    }

    #[test]
    fn the_character_band_spans_the_panel_and_fits_every_label() {
        let width = panel_width();
        let pill = band_pill_width(width, CHARACTER_LABELS.len());
        let spanned = pill * CHARACTER_LABELS.len() as f32
            + PILL_SPACING * (CHARACTER_LABELS.len() - 1) as f32;
        assert!((spanned - width).abs() < 1e-3);
        for label in CHARACTER_LABELS {
            let text = label_width(label);
            assert!(text + 4.0 <= pill, "{label}: {text} px in a {pill} px pill");
        }
        assert_eq!(CHARACTER_LABELS[CUSTOM_CHARACTER as usize], "Custom");
    }

    #[test]
    fn toggle_and_oversampling_pills_fit_their_labels() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let toggle = pill_width_for(ui, &TOGGLE_LABELS);
                let over = pill_width_for(ui, &OVERSAMPLING_LABELS);
                assert!(toggle >= label_width("Auto-Gain") + 8.0);
                assert!(over >= label_width("Heavy") + 8.0);
            });
        });
    }

    /// What one frame of the real panel painted: the panes (accent
    /// plates), the pills (by label) and the pane headings (by text).
    struct Painted {
        shapes: Vec<egui::epaint::ClippedShape>,
        accent: egui::Color32,
        panes: Vec<egui::Rect>,
        pills: Vec<(String, egui::Rect)>,
        headings: Vec<(String, egui::Rect)>,
    }

    impl Painted {
        fn of_the_panel() -> Self {
            let slot = probe_slot(probe_controls());
            let ctx = egui::Context::default();
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_panel(ui, &slot);
                });
            });
            let accent = ctx.style().visuals.selection.bg_fill;
            let mut panes = Vec::new();
            let mut fills = Vec::new();
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                match &clipped.shape {
                    egui::Shape::Rect(r)
                        if r.fill == accent && r.rect.height() > PILL_HEIGHT + 1.0 =>
                    {
                        panes.push(r.rect)
                    }
                    egui::Shape::Rect(r)
                        if r.fill != egui::Color32::TRANSPARENT
                            && (r.rect.height() - PILL_HEIGHT).abs() < 0.01 =>
                    {
                        fills.push(r.rect)
                    }
                    egui::Shape::Text(t) => {
                        texts.push((t.galley.text().to_string(), t.visual_bounding_rect()))
                    }
                    _ => {}
                }
            }
            panes.sort_by(|a, b| a.left().total_cmp(&b.left()));
            let pills = texts
                .iter()
                .filter_map(|(text, rect)| {
                    let pill = fills.iter().find(|f| f.contains(rect.center()))?;
                    Some((text.clone(), *pill))
                })
                .collect();
            let mut headings: Vec<(String, egui::Rect)> = texts
                .into_iter()
                .filter(|(text, _)| {
                    ["CHARACTER", "OVERSAMPLING", "OUTPUT"].contains(&text.as_str())
                })
                .collect();
            headings.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
            Self {
                shapes: out.shapes,
                accent,
                panes,
                pills,
                headings,
            }
        }

        /// The pill labelled `label` (the Character band's pills sit
        /// above the panes, so the lowest match is the pane's).
        fn pill(&self, label: &str) -> egui::Rect {
            self.pills
                .iter()
                .filter(|(text, _)| text == label)
                .map(|(_, rect)| *rect)
                .max_by(|a, b| a.top().total_cmp(&b.top()))
                .unwrap_or_else(|| panic!("no {label} pill"))
        }

        /// The pane whose rect holds `rect`.
        fn pane_of(&self, rect: egui::Rect) -> egui::Rect {
            *self.panes.iter().find(|p| p.contains_rect(rect)).unwrap()
        }
    }

    /// A pane's content area: inside its margins.
    fn inner(pane: egui::Rect) -> std::ops::RangeInclusive<f32> {
        use super::super::widgets::{PANE_LEFT_MARGIN, PANE_MARGIN};
        pane.left() + PANE_LEFT_MARGIN..=pane.right() - PANE_MARGIN
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let painted = Painted::of_the_panel();
        assert_eq!(
            super::super::widgets::assert_heading_rules_fit_their_panes(
                &painted.shapes,
                painted.accent
            ),
            3
        );
    }

    /// Character, Oversampling, Output; one height, one floor, `PANE_GAP`
    /// apart.
    #[test]
    fn the_panes_run_character_oversampling_output_at_one_height() {
        let painted = Painted::of_the_panel();
        let titles: Vec<&str> = painted.headings.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["CHARACTER", "OVERSAMPLING", "OUTPUT"]);
        let panes: Vec<egui::Rect> = painted
            .headings
            .iter()
            .map(|(_, rect)| painted.pane_of(*rect))
            .collect();
        for pair in panes.windows(2) {
            assert!(
                (pair[0].height() - pair[1].height()).abs() < 0.01,
                "{panes:?}"
            );
            assert!(
                (pair[0].bottom() - pair[1].bottom()).abs() < 0.01,
                "{panes:?}"
            );
            let gap = pair[1].left() - pair[0].right();
            assert!((gap - PANE_GAP).abs() < 0.5, "gap {gap}: {panes:?}");
        }
    }

    /// Punish and Auto-Gain span their pane's content width (the heading
    /// rule's); the Oversampling pills are stacked, one width, the same
    /// span; all contents end on one floor.
    #[test]
    fn the_buttons_span_their_panes_and_share_one_floor() {
        let painted = Painted::of_the_panel();
        for label in ["Punish", "Auto-Gain", "Off", "Light", "Heavy"] {
            let pill = painted.pill(label);
            let inner = inner(painted.pane_of(pill));
            assert!(
                (pill.left() - inner.start()).abs() < 0.5,
                "{label}: {pill:?} in {inner:?}"
            );
            assert!(
                (pill.right() - inner.end()).abs() < 0.5,
                "{label}: {pill:?} in {inner:?}"
            );
        }
        let (off, light, heavy) = (
            painted.pill("Off"),
            painted.pill("Light"),
            painted.pill("Heavy"),
        );
        assert!((light.top() - off.bottom() - STACKED_PILL_GAP).abs() < 0.5);
        assert!((heavy.top() - light.bottom() - STACKED_PILL_GAP).abs() < 0.5);
        assert_eq!(off.width(), heavy.width());
        let floor = heavy.bottom();
        for label in ["Punish", "Auto-Gain"] {
            assert!(
                (painted.pill(label).bottom() - floor).abs() < 0.5,
                "{label}"
            );
        }
        // The floor is the panes' content floor.
        let pane = painted.pane_of(heavy);
        assert!(pane.bottom() - floor <= super::super::widgets::PANE_MARGIN + 1.0);
        assert!(
            !painted.pills.iter().any(|(t, _)| t == "Oversampling"),
            "the grey sub-heading is gone"
        );
    }

    #[test]
    fn draw_panel_does_not_panic_with_the_custom_curve_selected() {
        let controls = probe_controls();
        find(&controls, "Character")
            .unwrap()
            .value
            .set(CUSTOM_CHARACTER as f32);
        find(&controls, "Curve Point 2 Tension")
            .unwrap()
            .value
            .set(0.7);
        let slot = probe_slot(controls);
        let size = run_panel(&egui::Context::default(), &slot);
        assert!(size.x > 0.0 && size.y > 0.0);
    }

    #[test]
    fn custom_curve_controls_read_the_sanitized_default() {
        let controls = probe_controls();
        let curve = CustomCurveControls::find(&controls).unwrap();
        let points = curve.read();
        let expected: Vec<(f32, f32, f32)> = waveshaping::DEFAULT_CUSTOM_CURVE.to_vec();
        let got: Vec<(f32, f32, f32)> = points
            .iter()
            .map(|p| (p.time_beats, p.value, p.tension))
            .collect();
        assert_eq!(got, expected);
    }

    /// Frames of synthetic input over the Custom curve view, the way a
    /// user drives it.
    struct Harness {
        ctx: egui::Context,
        slot: Arc<effects::EffectSlot>,
    }

    impl Harness {
        fn new() -> Self {
            let controls = probe_controls();
            find(&controls, "Character")
                .unwrap()
                .value
                .set(CUSTOM_CHARACTER as f32);
            let h = Self {
                ctx: egui::Context::default(),
                slot: probe_slot(controls),
            };
            h.frame(vec![]);
            h
        }

        fn value(&self, name: &str) -> f32 {
            get(&self.slot.controls, name, f32::NAN)
        }

        /// The curve view's plot rect in the last frame's layout: the
        /// view sits right under the band.
        fn plot(&self) -> egui::Rect {
            let mut rect = egui::Rect::NOTHING;
            let _ = self.ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let top = ui.min_rect().top() + PILL_HEIGHT + ROW_GAP;
                    let left = ui.min_rect().left();
                    rect = egui::Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2(GRAPH_WIDTH, VIEW_HEIGHT),
                    )
                    .shrink(PLOT_INSET);
                });
            });
            rect
        }

        fn frame(&self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_panel(ui, &self.slot);
                });
            });
        }

        fn at(&self, input: f32, output: f32) -> egui::Pos2 {
            let plot = self.plot();
            egui::pos2(
                plot.left() + (input + 1.0) * 0.5 * plot.width(),
                plot.bottom() - (output + 1.0) * 0.5 * plot.height(),
            )
        }

        fn drag(&self, from: egui::Pos2, to: egui::Pos2) {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            let steps = 8;
            for i in 1..=steps {
                let p = from + (to - from) * (i as f32 / steps as f32);
                self.frame(vec![egui::Event::PointerMoved(p)]);
            }
            self.frame(vec![button(to, false)]);
            self.frame(vec![]);
        }
    }

    #[test]
    fn dragging_the_middle_point_writes_its_in_and_out_params() {
        let h = Harness::new();
        h.drag(h.at(0.0, 0.0), h.at(0.3, -0.4));
        assert!((h.value("Curve Point 2 In") - 0.3).abs() < 0.03);
        assert!((h.value("Curve Point 2 Out") + 0.4).abs() < 0.03);
        assert_eq!(h.value("Curve Points"), 3.0);
        assert!(CustomCurveControls::find(&h.slot.controls)
            .unwrap()
            .all()
            .all(|c| !c.is_user_controlled()));
    }

    #[test]
    fn dragging_a_segment_bends_its_tension() {
        let h = Harness::new();
        let before = h.value("Curve Point 2 Tension");
        // Grab the right-hand segment away from its points, drag down.
        let from = h.at(0.5, 0.35);
        h.drag(from, from + egui::vec2(0.0, 40.0));
        let after = h.value("Curve Point 2 Tension");
        assert!((after - before).abs() > 0.1, "{before} -> {after}");
        assert_eq!(h.value("Curve Point 1 Tension"), 0.35);
    }

    #[test]
    fn double_clicking_the_line_adds_a_point() {
        let h = Harness::new();
        let p = h.at(0.5, 0.0);
        // A point on the line: evaluate the default curve at 0.5.
        let points = CustomCurveControls::find(&h.slot.controls).unwrap().read();
        let y = crate::automation::evaluate_curve(&points, 0.5).unwrap();
        let p = egui::pos2(p.x, h.at(0.5, y).y);
        let button = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(vec![egui::Event::PointerMoved(p)]);
        for _ in 0..2 {
            h.frame(vec![button(true)]);
            h.frame(vec![button(false)]);
        }
        h.frame(vec![]);
        assert_eq!(h.value("Curve Points"), 4.0);
        assert!((h.value("Curve Point 3 In") - 0.5).abs() < 0.03);
        assert_eq!(h.value("Curve Point 4 In"), 1.0);
    }
}
