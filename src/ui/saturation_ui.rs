//! The Saturation's dedicated editor panel; params are looked up by
//! name. Top: the Character band, one equal-width pill per curve type
//! spanning the panel, Custom last. Middle: the curve view and the
//! waveform, side by side at one height. Bottom: the Character and
//! Output panes, one height, their knobs on one line.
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

use crate::effects::find_control as find;
use waveshaping::{Waveshaper, CUSTOM_CURVE_MAX_POINTS, CUSTOM_CURVE_MIN_POINTS};

use super::automation_ui::{paint_curve, CurveEditRules, CurveMapping, EndPointTimes};
use super::panel_probe::{
    invisible_probe, probe_controls_from, probe_effect_slot, probe_frame, PerScale, PROBE_SALT,
};
use super::widgets::{control_pills, indexed_pills, BLOCK_GAP, PANEL_ROW_GAP};
use super::widgets::{db_format, io_graph_frame, PERCENT_FORMAT};
use super::widgets::{
    dynamics_waveform_overlay_ui, edit_param_curve, labeled_knob_control_sized, pill_width_for,
    titled_pane, KnobFormat, KnobSize, ParamCurve, WaveformOverlay, PILL_SPACING,
};
use crate::{effects, theme};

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
/// The one toggle on the panel. Auto-Gain is a param (default off) with
/// no button here; it stays reachable from the Generic tab.
const TOGGLE_LABELS: [&str; 1] = ["Punish"];

fn get(c: &[effects::EffectControl], name: &str, default: f32) -> f32 {
    find(c, name)
        .map(effects::EffectControl::shown_value)
        .unwrap_or(default)
}

/// The selected Character's real curve at `x`, mirroring the plugin's
/// Character-to-`Waveshaper` table. Crush (5) has no per-sample curve
/// (hold/downsample are time-domain); approximated as bit-depth
/// quantization, enough to read as a staircase. Custom is drawn by
/// `draw_custom_curve` instead.
fn character_preview_curve(character_index: i32, drive_db: f32) -> Box<dyn Fn(f32) -> f32> {
    // Built once per draw, not per point: the Tube's constructor works out its series.
    match character_index {
        0 => {
            let shaper = waveshaping::AsymmetricTube::default();
            Box::new(move |x| shaper.eval(x))
        }
        1 => {
            let shaper = waveshaping::TanhSaturate::default();
            Box::new(move |x| shaper.eval(x))
        }
        2 => Box::new(|x| waveshaping::SoftClipCubic.eval(x)),
        3 => {
            let shaper = waveshaping::DiodeClip::default();
            Box::new(move |x| shaper.eval(x))
        }
        4 => Box::new(|x| waveshaping::HardClip.eval(x)),
        _ => {
            let drive_norm = (drive_db / 24.0).clamp(0.0, 1.0);
            let bit_depth = 16.0 - drive_norm * 13.0;
            let levels = 2f32.powf(bit_depth);
            Box::new(move |x| (x * levels).round() / levels)
        }
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    // The band and the views are one block; the pane row under them sits `PANEL_ROW_GAP`
    // away, as its panes do from each other (`draw_controls_row`).
    ui.spacing_mut().item_spacing = egui::vec2(BLOCK_GAP, BLOCK_GAP);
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
            let waveform_size = egui::vec2(width - GRAPH_WIDTH - BLOCK_GAP, VIEW_HEIGHT);
            match &slot.spectrum_tap {
                Some(tap) => {
                    ui.allocate_ui_with_layout(
                        waveform_size,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            dynamics_waveform_overlay_ui(
                                ui,
                                VIEW_HEIGHT,
                                slot,
                                tap,
                                WaveformOverlay::PLAIN,
                            )
                        },
                    );
                }
                None => {
                    ui.allocate_exact_size(waveform_size, egui::Sense::hover());
                }
            }
        })
        .response
        .rect;
    ui.add_space(PANEL_ROW_GAP - BLOCK_GAP);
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
    let pill_width = band_pill_width(width, CHARACTER_LABELS.len());
    let mut pills = indexed_pills(&CHARACTER_LABELS);
    pills[CUSTOM_CHARACTER as usize] =
        pills[CUSTOM_CHARACTER as usize].with_hover("A curve you draw yourself, in the view below");
    ui.spacing_mut().item_spacing.x = PILL_SPACING;
    control_pills(ui, ctrl, &pills, pill_width);
}

/// The panel's width: the controls row's natural width, or the Character
/// band's narrowest, whichever is wider, measured once on a throwaway
/// context, since `available_width()` is unbounded while the panel's
/// own size is measured (`StyleGuideAndTips.md` section 1). Measured: the
/// controls row is 231 pt, the curve view plus the minimum waveform 323,
/// the band 348 ("Custom" 44 pt + 2 * 2, seven equal pills and six gaps;
/// 362 with the old 3 pt padding): the band sets the width.
fn panel_width() -> f32 {
    /// Room either side of a Character band label inside its pill.
    const BAND_PILL_TEXT_PADDING: f32 = 2.0;
    static WIDTH: PerScale<f32> = PerScale::new();
    WIDTH.get_or_make(|| {
        probe_frame(|ui| {
            let controls = probe_controls();
            ui.spacing_mut().item_spacing = egui::vec2(BLOCK_GAP, BLOCK_GAP);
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
            row.max(band)
                .ceil()
                .max(GRAPH_WIDTH + BLOCK_GAP + MIN_WAVEFORM_WIDTH)
        })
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
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let plot = rect.shrink(PLOT_INSET);
    let to_x = |v: f32| plot.left() + (v + 1.0) * 0.5 * plot.width();
    // not a waveform height: the transfer curve maps -1..1 to the whole plot
    let to_y = |v: f32| plot.bottom() - (v + 1.0) * 0.5 * plot.height();
    io_graph_frame(ui, rect, plot, -1.0..=1.0, [-1.0, -0.5, 0.0, 0.5, 1.0]);

    let character_index = get(c, "Character", 1.0).round() as i32;
    match custom_curve_controls(c) {
        Some(curve) if character_index == CUSTOM_CHARACTER => {
            draw_custom_curve(ui, id, rect, plot, &curve);
        }
        _ => {
            let drive_db = get(c, "Drive", 0.0);
            let steps = (plot.width().round() as usize).max(2);
            let curve = character_preview_curve(character_index, drive_db);
            let curve_line: Vec<egui::Pos2> = (0..=steps)
                .map(|i| {
                    let x_v = -1.0 + 2.0 * i as f32 / steps as f32;
                    let y_v = curve(x_v).clamp(-1.0, 1.0);
                    egui::pos2(to_x(x_v), to_y(y_v))
                })
                .collect();
            ui.painter().add(egui::Shape::line(
                curve_line,
                egui::Stroke::new(2.0_f32, theme::palette().selection_stroke), // line, not a border: the transfer curve
            ));
        }
    }

    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(theme::BORDER_WIDTH, border_color),
        egui::StrokeKind::Inside,
    );
}

/// The plugin's Custom curve params: "Curve Points" plus one In/Out/
/// Tension triple per slot, in slot order, read through the plugin's own
/// `sanitize_custom_curve`.
fn custom_curve_controls(
    c: &[effects::EffectControl],
) -> Option<ParamCurve<'_, CUSTOM_CURVE_MAX_POINTS>> {
    ParamCurve::find(
        c,
        "Curve Points",
        "Curve Point",
        ["In", "Out", "Tension"],
        CUSTOM_CURVE_MIN_POINTS,
        waveshaping::sanitize_custom_curve,
    )
}

/// The Custom curve, edited with the automation clip editor's gestures
/// (`edit_param_curve`): x is the input level, y the output, both
/// `-1..1`; both ends keep their input.
fn draw_custom_curve(
    ui: &mut egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    plot: egui::Rect,
    curve: &ParamCurve<'_, CUSTOM_CURVE_MAX_POINTS>,
) {
    let time_to_x = |t: f32| plot.left() + (t + 1.0) * 0.5 * plot.width();
    let x_to_time =
        |x: f32| ((x - plot.left()) / plot.width().max(1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    // not a waveform height: the transfer curve maps -1..1 to the whole plot
    let value_to_y = |v: f32| plot.bottom() - (v + 1.0) * 0.5 * plot.height();
    let y_to_value =
        |y: f32| ((plot.bottom() - y) / plot.height().max(1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let mapping = CurveMapping {
        time_to_x: &time_to_x,
        x_to_time: &x_to_time,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let rules = CurveEditRules {
        time_range: (-1.0, 1.0),
        end_times: EndPointTimes::Pinned,
        max_points: Some(CUSTOM_CURVE_MAX_POINTS),
        snap: None,
        min_time_gap: MIN_POINT_GAP,
        linked_end_values: false,
        wrap_period: None,
        // Ids are slots, `0..len`.
        new_point_id: curve.read().len() as u64,
        value_axis: crate::ui::point_menu::ValueAxis::percent(-1.0, 1.0, 1.0),
    };
    let (response, points) = edit_param_curve(ui, id, rect, curve, &mapping, &rules);
    paint_curve(ui.painter(), &points, &time_to_x, &value_to_y);
    response.on_hover_text(CUSTOM_HINT);
}

/// The standard toggle pill for a 0/1 param, `width` wide but never
/// narrower than the widest toggle label, with its hint.
fn toggle_pill(
    ui: &mut egui::Ui,
    ctrl: &effects::EffectControl,
    label: &str,
    hint: &str,
    width: f32,
) -> egui::Rect {
    let width = width.max(pill_width_for(ui, &TOGGLE_LABELS));
    super::widgets::toggle_pill(ui, ctrl, label, width)
        .on_hover_text(hint)
        .rect
}

/// How one pane of the controls row is drawn: `height` tall (`0.0`
/// sizes to content) and `width` wide (`None` sizes to content).
#[derive(Clone, Copy, Default)]
struct PaneSize {
    height: f32,
    width: Option<f32>,
}

type PaneFn = fn(&mut egui::Ui, &[effects::EffectControl], usize, PaneSize) -> egui::Rect;

/// The controls row's panes, left to right.
const PANES: [PaneFn; 2] = [draw_character_pane, draw_output_pane];

/// Character and Output, both as tall as the tallest, their knobs on
/// one line under the headings; every pane's natural size comes from an
/// invisible probe. Given `row_width`, the last pane widens to
/// end the row there, flush with the band and the views above.
fn draw_controls_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    row_width: Option<f32>,
) {
    ui.spacing_mut().item_spacing.x = PANEL_ROW_GAP;
    let natural = PANES.map(|draw| {
        let mut probe = invisible_probe(ui, ("saturation_pane_probe", draw as usize));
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
        draw(ui, c, salt, PaneSize { height, width });
    }
}

fn draw_character_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Character", size.height, size.width, |ui| {
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Drive") {
                labeled_knob_control_sized(
                    ui,
                    "Drive",
                    (salt, "drive"),
                    ctrl,
                    KnobSize::M,
                    db_format(1),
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
        ui.horizontal(|ui| {
            if let Some(ctrl) = find(c, "Mix") {
                labeled_knob_control_sized(
                    ui,
                    "Mix",
                    (salt, "mix"),
                    ctrl,
                    KnobSize::M,
                    PERCENT_FORMAT,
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
                    db_format(1),
                    2.4,
                );
            }
        });
    })
    .0
}

/// This panel's real measured content size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let slot = probe_effect_slot("Saturation", probe_controls());
        draw_panel(ui, &slot)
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
    probe_controls_from(specs)
}

#[cfg(test)]
mod tests {
    use super::super::widgets::PILL_HEIGHT;
    use super::*;

    /// The panel's content height (pills, 190 px curve view, the Character
    /// and Output panes), measured; the layout must not grow past it.
    const OLD_CONTENT_HEIGHT: f32 = 319.0;

    fn run_panel(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
        let mut size = egui::Vec2::ZERO;
        let _ = crate::headless_frame::run_frame(ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                size = draw_panel(ui, slot);
            });
        });
        size
    }

    fn label_width(text: &str) -> f32 {
        let ctx = crate::fonts::context();
        let mut width = 0.0;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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

    /// Measured 354 x 319 of content (351 before egui 0.34's font renderer, 350 before 0.33's even
    /// kerning; the pills snap to 1/32 pt, so up to 354.1); must not grow back.
    #[test]
    fn the_saturation_panel_is_no_wider_than_354() {
        let content = measure_panel_size()
            - egui::Vec2::splat(crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN);
        assert!(content.x <= 354.1, "{content:?}");
    }

    #[test]
    fn measure_panel_size_is_sane_and_no_taller_than_before() {
        let size = measure_panel_size();
        assert!(
            size.x > 0.0 && size.x.is_finite() && size.x < 1000.0,
            "{size:?}"
        );
        let content = size - egui::Vec2::splat(crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN);
        assert!(content.y <= OLD_CONTENT_HEIGHT, "{content:?}");
        // Every row is drawn at the panel's width, the band included.
        assert!((content.x - panel_width()).abs() < 0.1, "{content:?}");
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
    fn every_pill_is_borderless() {
        let slot = probe_effect_slot("Saturation", probe_controls());
        crate::ui::panel_probe::assert_pills_are_borderless(CHARACTER_LABELS.len() + 1, |ui| {
            draw_panel(ui, &slot);
        });
    }

    #[test]
    fn toggle_pills_fit_their_labels() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let toggle = pill_width_for(ui, &TOGGLE_LABELS);
                assert!(toggle >= label_width("Punish") + 8.0);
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
            let slot = probe_effect_slot("Saturation", probe_controls());
            let ctx = crate::fonts::context();
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_panel(ui, &slot);
                });
            });
            let accent = ctx.global_style().visuals.selection.bg_fill;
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
                .filter(|(text, _)| ["CHARACTER", "OUTPUT"].contains(&text.as_str()))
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
        use super::super::widgets::{PANE_LEFT_MARGIN, PANE_RIGHT_MARGIN};
        pane.left() + PANE_LEFT_MARGIN..=pane.right() - PANE_RIGHT_MARGIN
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let painted = Painted::of_the_panel();
        assert_eq!(
            super::super::widgets::assert_heading_rules_fit_their_panes(
                &painted.shapes,
                painted.accent
            ),
            2
        );
    }

    /// Character, Output; one height, `PANEL_ROW_GAP` apart. No
    /// Oversampling pane: the factor is fixed.
    #[test]
    fn the_panes_run_character_output_at_one_height() {
        let painted = Painted::of_the_panel();
        let titles: Vec<&str> = painted.headings.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["CHARACTER", "OUTPUT"]);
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
            assert!((gap - PANEL_ROW_GAP).abs() < 0.5, "gap {gap}: {panes:?}");
        }
    }

    /// Punish spans its pane's content width (the heading rule's) and ends
    /// at the pane's bottom margin; the Oversampling pills are gone.
    #[test]
    fn the_punish_button_spans_its_pane() {
        let painted = Painted::of_the_panel();
        let pill = painted.pill("Punish");
        let pane = painted.pane_of(pill);
        let inner = inner(pane);
        assert!((pill.left() - inner.start()).abs() < 0.5, "{pill:?}");
        assert!((pill.right() - inner.end()).abs() < 0.5, "{pill:?}");
        assert!(pane.bottom() - pill.bottom() <= super::super::widgets::PANE_MARGIN + 1.0);
        for gone in ["Off", "Light", "Heavy", "Oversampling"] {
            assert!(
                !painted.pills.iter().any(|(t, _)| t == gone),
                "the Oversampling pane is gone: {gone}"
            );
        }
    }

    /// Auto-Gain has no button in the panel, but the param stays in the
    /// plugin (and the probe that mirrors it), default off, so the Generic
    /// tab still offers it.
    #[test]
    fn the_saturation_panel_has_no_auto_gain_button_but_the_param_stays() {
        let painted = Painted::of_the_panel();
        assert!(
            !painted.pills.iter().any(|(t, _)| t.contains("Auto")),
            "{:?}",
            painted.pills
        );
        assert_eq!(TOGGLE_LABELS, ["Punish"]);
        let controls = probe_controls();
        let auto_gain = find(&controls, "Auto-Gain").expect("the param stays");
        assert_eq!(auto_gain.default(), 0.0);
        assert!(auto_gain.max() > auto_gain.min());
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
        let slot = probe_effect_slot("Saturation", controls);
        let size = run_panel(&crate::fonts::context(), &slot);
        assert!(size.x > 0.0 && size.y > 0.0);
    }

    #[test]
    fn custom_curve_controls_read_the_sanitized_default() {
        let controls = probe_controls();
        let curve = custom_curve_controls(&controls).unwrap();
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
                ctx: crate::fonts::context(),
                slot: probe_effect_slot("Saturation", controls),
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
            let _ = crate::headless_frame::run_frame(&self.ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let top = ui.min_rect().top() + PILL_HEIGHT + BLOCK_GAP;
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
            let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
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
        assert!(custom_curve_controls(&h.slot.controls)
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
        let points = custom_curve_controls(&h.slot.controls).unwrap().read();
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

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Saturation",
            &super::probe_controls(),
        );
    }
}
