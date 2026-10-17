//! The Wummsgeber's dedicated editor panel. Top: the preset strip (ten
//! curated curves as thumbnails, `wummsgeber_core::PRESETS`). Middle: the
//! cycle view (the level curve over one Rate period of audio, drawn from
//! the left edge each cycle, and edited in place with the automation
//! clip editor's own gestures) and the shared gain-reduction meter.
//! Bottom row: Trigger, Rate, Output.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::plugin_readouts::EnvelopeReading;
use wummsgeber_core::{ShapePreset, MAX_SHAPE_POINTS, MIN_SHAPE_POINTS, PRESETS};

use super::automation_ui::{
    paint_curve, segment_screen_points, CurveEditRules, CurveMapping, EndPointTimes,
};
use super::panel_probe::{
    measure_once, probe_controls_from, probe_effect_slot, probe_frame, MEASURED_SIZE_SAFETY_MARGIN,
};
use super::widgets::db_format;
use super::widgets::{control_pill_row, control_pills, PillLook, PillSpec, PANEL_ROW_GAP};
use super::widgets::{
    edit_param_curve, gain_reduction_meter, knob_control_ui, pill_width_for, titled_pane,
    waveform_peaks_ui, KnobFormat, KnobSize, ParamCurve, PILL_HEIGHT, PILL_SPACING,
};
use crate::automation::AutomationPoint;
use crate::{effects, name_color, parameters, theme};

/// Taller than the controls row's panes, so the curve's points have room
/// to be placed precisely.
const CYCLE_VIEW_HEIGHT: f32 = 160.0;
const METER_SIZE: egui::Vec2 = egui::vec2(28.0, CYCLE_VIEW_HEIGHT);
/// The top rows' least width: the controls row's width back when the
/// Shape pane held four knobs (509 px measured), so the curve editor
/// keeps that room now the controls row is narrower.
const MIN_TOP_ROW_WIDTH: f32 = 509.0;
/// How far the plotted curve and audio sit inside the cycle view's frame,
/// so a point at either end or at 0/100 % draws (and grabs) whole.
const PLOT_INSET: f32 = 6.0;
/// The closest two points may be dragged together, as a fraction of the
/// cycle.
const MIN_POINT_GAP: f32 = 0.005;
const SHAPE_HINT: &str =
    "Drag a point · double-click the line to add · right-click to remove · drag the line to bend";
/// Rate pills shortest to longest, as `(param value, label)`: the param
/// itself counts from the longest (`0` = 1/1).
const RATE_PILLS: [(usize, &str); 6] = [
    (5, "1/32"),
    (4, "1/16"),
    (3, "1/8"),
    (2, "1/4"),
    (1, "1/2"),
    (0, "1/1"),
];
/// A Rate pill's width: "1/32" and "1/16", the widest labels, measure
/// ~29 px at the pill font, wider than the shared 26 px `PILL_WIDTH`.
const RATE_PILL_WIDTH: f32 = 36.0;
/// How far the backdrop waveform (the sidechain, or the input) is lifted
/// from the panel color: kept dark so the output waveform in front of it
/// stands out.
const BACKDROP_LIGHTEN: f32 = 0.08;
const TRIGGER_LABELS: [&str; 2] = ["Sync", "Audio"];
const SENSITIVITY_HINT: &str =
    "Sensitivity: how loud a hit must be to trigger (the level it must cross)";
/// A preset thumbnail's curve box; its name sits below it.
const PRESET_CURVE_HEIGHT: f32 = 30.0;
/// The preset names' font size: "Classic", the widest name, measures
/// ~33 px at this size, inside the ~48 px thumbnail.
const PRESET_NAME_SIZE: f32 = 11.0;
const PRESET_NAME_GAP: f32 = 2.0;
const PRESET_NAME_HEIGHT: f32 = 13.0;
const PRESET_STRIP_HEIGHT: f32 = PRESET_CURVE_HEIGHT + PRESET_NAME_GAP + PRESET_NAME_HEIGHT;
/// How far a preset's curve sits inside its thumbnail box.
const PRESET_INSET: f32 = 3.0;
/// Within this of every preset value, the current shape is that preset.
const PRESET_MATCH_EPSILON: f32 = 1e-3;

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    // The preset strip and the cycle view span the controls row below
    // them (the cycle view less the meter).
    let top_width = controls_row_width().max(MIN_TOP_ROW_WIDTH);
    let (strip, _) = ui.allocate_exact_size(
        egui::vec2(top_width, PRESET_STRIP_HEIGHT),
        egui::Sense::hover(),
    );
    if let Some(shape) = shape_controls(c) {
        draw_preset_strip(ui, strip, &shape, salt);
    }
    let cycle_width = top_width - METER_SIZE.x - PANEL_ROW_GAP;
    let top = ui
        .horizontal(|ui| {
            draw_cycle_view(ui, c, slot, salt, cycle_width);
            draw_meter(ui, c, slot, salt);
        })
        .response
        .rect;
    let bottom = ui
        .horizontal(|ui| {
            draw_controls_row(ui, c, salt);
        })
        .response
        .rect;
    strip.union(top).union(bottom).size()
}

/// The bottom row's panes, each at its measured width and all at the
/// tallest one's height (`pane_layout`); returns their rects.
fn draw_controls_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
) -> [egui::Rect; 3] {
    let layout = pane_layout();
    let fixed = |i: usize| PaneSize {
        min_height: layout.height,
        width: Some(layout.widths[i]),
    };
    [
        draw_trigger_pane(ui, c, salt, fixed(0)),
        draw_rate_pane(ui, c, fixed(1)),
        draw_output_pane(ui, c, salt, fixed(2)),
    ]
}

/// How a pane is sized: `titled_pane`'s own two knobs.
#[derive(Clone, Copy, Default)]
struct PaneSize {
    min_height: f32,
    width: Option<f32>,
}

/// Every bottom pane's natural width and the row's common height.
struct PaneLayout {
    widths: [f32; 3],
    height: f32,
}

/// Measured once on a throwaway context: each pane laid out at its
/// natural size, which is never narrower than its title (the title's
/// label is part of the content). Drawing each pane at that width then
/// bounds the title's accent rule, which otherwise runs on to whatever
/// width is left in the row; drawing every pane at the tallest one's
/// height lines the row up.
fn pane_layout() -> &'static PaneLayout {
    static LAYOUT: std::sync::OnceLock<PaneLayout> = std::sync::OnceLock::new();
    LAYOUT.get_or_init(|| {
        let controls = probe_controls();
        let rects = probe_frame(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                let natural = PaneSize::default();
                [
                    draw_trigger_pane(ui, &controls, 0, natural),
                    draw_rate_pane(ui, &controls, natural),
                    draw_output_pane(ui, &controls, 0, natural),
                ]
            })
            .inner
        });
        PaneLayout {
            widths: rects.map(|r| r.width().ceil()),
            height: rects.iter().map(|r| r.height()).fold(0.0, f32::max).ceil(),
        }
    })
}

/// The controls row's width, measured once on a throwaway context: the
/// rows above it take that width rather than `available_width()`, which
/// is unbounded while the panel's own size is being measured
/// (`StyleGuideAndTips.md` section 1).
fn controls_row_width() -> f32 {
    static WIDTH: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    measure_once(&WIDTH, |ui| {
        let controls = probe_controls();
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        ui.horizontal(|ui| {
            draw_controls_row(ui, &controls, 0);
        })
        .response
        .rect
        .width()
    })
}

/// A preset's points as editable points whose ids are their slots.
fn preset_points(preset: &ShapePreset) -> Vec<AutomationPoint> {
    preset
        .points
        .iter()
        .enumerate()
        .map(|(slot, &(time, level, tension))| AutomationPoint {
            id: slot as u64,
            time_beats: time,
            value: level,
            tension,
        })
        .collect()
}

/// Whether `points` is `preset`, point for point.
fn matches_preset(points: &[AutomationPoint], preset: &ShapePreset) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() <= PRESET_MATCH_EPSILON;
    points.len() == preset.points.len()
        && points
            .iter()
            .zip(preset.points)
            .all(|(p, &(t, l, k))| near(p.time_beats, t) && near(p.value, l) && near(p.tension, k))
}

/// The ten thumbnails' boxes (curve plus name) across `strip`, left to
/// right, `PANEL_ROW_GAP` apart.
fn preset_thumb_rects(strip: egui::Rect) -> [egui::Rect; PRESETS.len()] {
    let n = PRESETS.len() as f32;
    let width = (strip.width() - PANEL_ROW_GAP * (n - 1.0)) / n;
    std::array::from_fn(|i| {
        egui::Rect::from_min_size(
            egui::pos2(
                strip.left() + i as f32 * (width + PANEL_ROW_GAP),
                strip.top(),
            ),
            egui::vec2(width, strip.height()),
        )
    })
}

/// The preset strip in `strip`: each preset's curve drawn like the
/// editor's, smaller, over its name. Clicking one writes its points as a
/// user edit, like the editor does; the one matching the current shape
/// is outlined in the accent color. Hover gives the description.
fn draw_preset_strip(ui: &mut egui::Ui, strip: egui::Rect, shape: &ShapeControls, salt: usize) {
    let current = shape.read();
    let visuals = ui.visuals().clone();
    let curve_color = theme::palette().waveform_selected;
    for (i, (preset, rect)) in PRESETS.iter().zip(preset_thumb_rects(strip)).enumerate() {
        let response = ui
            .interact(
                rect,
                egui::Id::new((salt, "preset", i)),
                egui::Sense::click(),
            )
            .on_hover_text(format!("{}: {}", preset.name, preset.description));
        if response.clicked() {
            apply_preset(shape, preset);
        }
        let selected = matches_preset(&current, preset);
        let box_rect =
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), PRESET_CURVE_HEIGHT));
        let border = if selected {
            egui::Stroke::new(1.5_f32, visuals.selection.bg_fill)
        } else if response.hovered() {
            egui::Stroke::new(1.0_f32, visuals.widgets.hovered.bg_stroke.color)
        } else {
            egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color)
        };
        let painter = ui.painter();
        painter.rect_filled(box_rect, 2.0, visuals.extreme_bg_color);
        let plot = box_rect.shrink(PRESET_INSET);
        let time_to_x = |t: f32| plot.left() + t * plot.width();
        let value_to_y = |v: f32| plot.bottom() - v / 100.0 * plot.height();
        let points = preset_points(preset);
        for w in points.windows(2) {
            let line = segment_screen_points(&w[0], &w[1], &time_to_x, &value_to_y);
            painter.add(egui::Shape::line(
                line,
                egui::Stroke::new(1.5_f32, curve_color),
            ));
        }
        for p in &points {
            painter.circle_filled(
                egui::pos2(time_to_x(p.time_beats), value_to_y(p.value)),
                1.5,
                curve_color,
            );
        }
        painter.rect_stroke(box_rect, 2.0, border);
        let name_color = if selected {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        painter.text(
            egui::pos2(rect.center().x, box_rect.bottom() + PRESET_NAME_GAP),
            egui::Align2::CENTER_TOP,
            preset.name,
            egui::FontId::proportional(PRESET_NAME_SIZE),
            name_color,
        );
    }
}

/// Writes `preset` into the shape params as a user edit, only the values
/// that differ (`ParamCurve::write_changes`).
fn apply_preset(shape: &ShapeControls, preset: &ShapePreset) {
    shape.write_changes(&shape.read(), &preset_points(preset), &mut |ctrl, value| {
        parameters::apply_user_edit(ctrl, value)
    });
}

/// One Rate period of the level curve over that cycle's audio: the
/// output light grey in front of a dark grey backdrop, which is the
/// sidechain signal whenever one is connected, in either trigger mode
/// (`CycleWaveform::backdrop`), and the input otherwise. The audio is
/// drawn like a scope: left to right as the cycle plays, each column
/// overwritten when the next cycle (a new beat in Sync mode, a new
/// detected transient in Audio mode) reaches it. The curve on top is the
/// shape editor (`draw_shape_editor`).
fn draw_cycle_view(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    width: f32,
) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, CYCLE_VIEW_HEIGHT), egui::Sense::hover());
    let visuals = ui.visuals().clone();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let plot = rect.shrink(PLOT_INSET);

    if let (Some(tap), Some(reading)) = (&slot.spectrum_tap, slot.readouts.envelope_phase()) {
        let phase = reading.phase;
        let id = egui::Id::new((salt, "cycle_waveform"));
        let mut wave: CycleWaveform = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
        let buckets = (plot.width().round() as usize).max(1);
        let slice = tap.read_since(wave.last_stamp(), effects::SPECTRUM_RING_CAPACITY);
        wave.advance(buckets, &slice, reading);
        waveform_peaks_ui(
            ui,
            plot,
            wave.backdrop(tap.sidechain_connected()),
            name_color::lighten_toward_white(visuals.panel_fill, BACKDROP_LIGHTEN),
        );
        waveform_peaks_ui(
            ui,
            plot,
            &wave.post[..],
            visuals.widgets.noninteractive.fg_stroke.color,
        );
        ui.memory_mut(|m| m.data.insert_temp(id, wave));
        if phase < 1.0 {
            let x = plot.left() + phase.clamp(0.0, 1.0) * plot.width();
            ui.painter().vline(
                x,
                rect.y_range(),
                egui::Stroke::new(1.0_f32, visuals.weak_text_color()),
            );
        }
        ui.ctx().request_repaint();
    }

    if let Some(shape) = shape_controls(c) {
        draw_shape_editor(ui, rect, &shape, salt);
    }
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
    );
}

/// The plugin's shape params: "Shape Points" plus one Time/Level/Tension
/// triple per slot, in slot order.
type ShapeControls<'a> = ParamCurve<'a, MAX_SHAPE_POINTS>;

/// The shape params, read through the plugin's own `sanitize_shape`.
fn shape_controls(c: &[effects::EffectControl]) -> Option<ShapeControls<'_>> {
    ParamCurve::find(
        c,
        "Shape Points",
        "Shape Point",
        ["Time", "Level", "Tension"],
        MIN_SHAPE_POINTS,
        wummsgeber_core::sanitize_shape,
    )
}

/// The shape as a free-draw curve over the cycle view, edited with the
/// automation clip editor's own gestures (`edit_param_curve`): x is the
/// phase, y the level (100 % at the top). The two end points share one
/// level, so dragging either moves both.
fn draw_shape_editor(ui: &mut egui::Ui, rect: egui::Rect, shape: &ShapeControls, salt: usize) {
    let plot = rect.shrink(PLOT_INSET);
    let time_to_x = |t: f32| plot.left() + t * plot.width();
    let x_to_time = |x: f32| ((x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
    let value_to_y = |v: f32| plot.bottom() - v / 100.0 * plot.height();
    let y_to_value =
        |y: f32| ((plot.bottom() - y) / plot.height().max(1.0) * 100.0).clamp(0.0, 100.0);
    let mapping = CurveMapping {
        time_to_x: &time_to_x,
        x_to_time: &x_to_time,
        value_to_y: &value_to_y,
        y_to_value: &y_to_value,
    };
    let rules = CurveEditRules {
        time_range: (0.0, 1.0),
        end_times: EndPointTimes::Pinned,
        max_points: Some(MAX_SHAPE_POINTS),
        snap: None,
        min_time_gap: MIN_POINT_GAP,
        linked_end_values: true,
        // Ids are slots, `0..len`.
        new_point_id: shape.read().len() as u64,
    };
    let id = egui::Id::new((salt, "shape_editor"));
    let (response, points) = edit_param_curve(ui, id, rect, shape, &mapping, &rules);
    paint_curve(ui.painter(), &points, &time_to_x, &value_to_y);
    response.on_hover_text(SHAPE_HINT);
}

/// One cycle's min/max waveform per pixel column, for input (`pre`),
/// output (`post`) and the sidechain, drawn like an oscilloscope: every
/// tap frame lands on the column its place in the cycle names, and a
/// column is overwritten only when the next cycle's audio reaches it, so
/// the previous cycle's tail stays up until then. Kept in `ui.memory()`
/// between frames.
#[derive(Clone, Default)]
struct CycleWaveform {
    pre: Vec<(f32, f32)>,
    post: Vec<(f32, f32)>,
    sidechain: Vec<(f32, f32)>,
    /// The tap stamp of the last frame each column took, to tell a
    /// column's own cycle from the next one's.
    stamps: Vec<Option<u64>>,
    /// Every tap frame up to this stamp has been placed.
    last_stamp: u64,
}

impl CycleWaveform {
    /// What the cycle view draws behind the output: the sidechain whenever
    /// one is connected, whichever trigger mode (in Sync mode it shows the
    /// kick the duck is lined up with), else the input.
    fn backdrop(&self, sidechain_connected: bool) -> &[(f32, f32)] {
        if sidechain_connected {
            &self.sidechain
        } else {
            &self.pre
        }
    }

    /// The stamp to read the tap's new frames after.
    fn last_stamp(&self) -> u64 {
        self.last_stamp
    }

    /// Places `slice`'s frames on the cycle. The reading gives the phase
    /// at the end of the block whose last frame has stamp
    /// `reading.frames`, so frame `s` sits at `phase - (frames - s + 0.5)
    /// / cycle_samples` (mod 1): exact whichever of the two the GUI read
    /// first, and a batch spanning a wrap splits across the two cycles.
    /// Frames newer than the reading wait for the next one. A held phase
    /// (1.0, Audio mode between hits) places nothing.
    fn advance(
        &mut self,
        buckets: usize,
        slice: &effects::SpectrumSlice,
        reading: EnvelopeReading,
    ) {
        if self.pre.len() != buckets {
            *self = Self {
                pre: vec![(0.0, 0.0); buckets],
                post: vec![(0.0, 0.0); buckets],
                sidechain: vec![(0.0, 0.0); buckets],
                stamps: vec![None; buckets],
                last_stamp: self.last_stamp,
            };
        }
        if reading.cycle_samples < 1.0 {
            return;
        }
        let placeable = slice.newest_stamp.min(reading.frames);
        let held = reading.phase >= 1.0;
        let count = slice.pre.len();
        let first = slice.newest_stamp + 1 - count as u64;
        for j in 0..count {
            let stamp = first + j as u64;
            if stamp <= self.last_stamp || stamp > placeable || held {
                continue;
            }
            let behind = (reading.frames - stamp) as f32 + 0.5;
            let phase = (reading.phase - behind / reading.cycle_samples).rem_euclid(1.0);
            let b = ((phase * buckets as f32) as usize).min(buckets - 1);
            // A column last written about a cycle ago belongs to the
            // previous cycle: start it afresh.
            let same_cycle = self.stamps[b]
                .is_some_and(|last| (stamp - last) as f32 <= reading.cycle_samples * 0.5);
            if !same_cycle {
                self.pre[b] = (0.0, 0.0);
                self.post[b] = (0.0, 0.0);
                self.sidechain[b] = (0.0, 0.0);
            }
            self.stamps[b] = Some(stamp);
            for (columns, sample) in [
                (&mut self.pre, slice.pre[j]),
                (&mut self.post, slice.post[j]),
                (&mut self.sidechain, slice.sidechain[j]),
            ] {
                let (lo, hi) = &mut columns[b];
                *lo = lo.min(sample);
                *hi = hi.max(sample);
            }
        }
        self.last_stamp = self.last_stamp.max(placeable);
    }
}

fn draw_meter(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
) {
    let mix = find(c, "Mix")
        .map(|m| m.value.get())
        .unwrap_or(wummsgeber_core::DEFAULT_MIX_DB);
    let dt = ui.input(|i| i.stable_dt);
    let reduction_db = slot.readouts.gain_reduction_db().unwrap_or(0.0);
    gain_reduction_meter(
        ui,
        egui::Id::new((salt, "meter")),
        METER_SIZE,
        reduction_db,
        mix.abs().max(1.0),
        dt,
    );
}

/// Sync or Audio, plus the one detector setting worth exposing: how loud
/// a hit must be to trigger (Audio mode only; hidden in Sync mode, its
/// space kept so the pane doesn't change size). Smooth and Retrigger
/// Guard keep their defaults (`wummsgeber_core::DEFAULT_SMOOTH_MS`,
/// `DEFAULT_RETRIGGER_GUARD_MS`), still reachable from the Generic tab.
fn draw_trigger_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Trigger", size.min_height, size.width, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let mut audio_mode = false;
            if let Some(ctrl) = find(c, "Trigger Mode") {
                audio_mode = ctrl.value.get() >= 0.5;
                let width = pill_width_for(ui, &TRIGGER_LABELS);
                let pills = [
                    PillSpec::new(0, TRIGGER_LABELS[0])
                        .with_hover("Duck on every Rate period, locked to the song"),
                    PillSpec::new(1, TRIGGER_LABELS[1]).with_hover(
                        "Duck on each hit in the Sidechain source picked in the bar above (or \
                         this track's own input, if none is set)",
                    ),
                ];
                control_pills(ui, ctrl, &pills, width, PillLook::Accent);
            }
            if let Some(ctrl) = find(c, "Sensitivity") {
                let knob = KnobSize::M.px();
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(knob, PILL_HEIGHT.max(knob)),
                    egui::Sense::hover(),
                );
                if audio_mode {
                    let mut knob_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect)
                            .layout(egui::Layout::top_down(egui::Align::Center)),
                    );
                    knob_control_ui(
                        &mut knob_ui,
                        egui::Id::new((salt, "sensitivity")),
                        ctrl,
                        KnobSize::M,
                        db_format(1),
                    )
                    .on_hover_text(SENSITIVITY_HINT);
                }
            }
        });
    })
    .0
}

fn draw_rate_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], size: PaneSize) -> egui::Rect {
    titled_pane(ui, "Rate", size.min_height, size.width, |ui| {
        if let Some(ctrl) = find(c, "Rate") {
            let pills = RATE_PILLS.map(|(value, label)| PillSpec::new(value, label));
            control_pill_row(
                ui,
                ctrl,
                &pills,
                RATE_PILL_WIDTH,
                PILL_SPACING,
                PillLook::Accent,
            );
        }
    })
    .0
}

/// Mix as the reduction it gives: "-12.0 dB" for the stored amount 12.
const MIX_FORMAT: KnobFormat = KnobFormat::Mapped {
    show: wummsgeber_core::mix_text,
    number: |amount| format!("-{:.1}", amount.abs()),
    from_number: f32::abs,
};

fn draw_output_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Output", size.min_height, size.width, |ui| {
        if let Some(ctrl) = find(c, "Mix") {
            ui.horizontal(|ui| {
                ui.label("Mix");
                knob_control_ui(
                    ui,
                    egui::Id::new((salt, "mix")),
                    ctrl,
                    KnobSize::M,
                    MIX_FORMAT,
                )
                .on_hover_text("How deep the curve's lowest level ducks");
            });
        }
    })
    .0
}

/// This panel's real measured content size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: std::sync::OnceLock<egui::Vec2> = std::sync::OnceLock::new();
    measure_once(&MEASURED, |ui| {
        let slot = probe_effect_slot("Wummsgeber", probe_controls());
        draw_panel(ui, &slot) + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The plugin's params with their defaults, the shape's taken from
/// `wummsgeber_core` like the plugin's own.
fn probe_controls() -> Vec<effects::EffectControl> {
    let mut specs: Vec<(String, f32, f32, f32)> = [
        ("Rate", 0.0, 5.0, 2.0),
        (
            "Mix",
            0.0,
            wummsgeber_core::MAX_MIX_DB,
            wummsgeber_core::DEFAULT_MIX_DB,
        ),
        ("Trigger Mode", 0.0, 1.0, 0.0),
        ("Sensitivity", -40.0, 0.0, -20.0),
        ("Smooth", 0.1, 50.0, wummsgeber_core::DEFAULT_SMOOTH_MS),
        (
            "Retrigger Guard",
            0.0,
            200.0,
            wummsgeber_core::DEFAULT_RETRIGGER_GUARD_MS,
        ),
        (
            "Shape Points",
            MIN_SHAPE_POINTS as f32,
            MAX_SHAPE_POINTS as f32,
            wummsgeber_core::DEFAULT_SHAPE.len() as f32,
        ),
    ]
    .into_iter()
    .map(|(name, min, max, default)| (name.to_string(), min, max, default))
    .collect();
    for slot in 0..MAX_SHAPE_POINTS {
        let (time, level, tension) = wummsgeber_core::default_shape_slot(slot);
        let n = slot + 1;
        specs.push((format!("Shape Point {n} Time"), 0.0, 1.0, time));
        specs.push((format!("Shape Point {n} Level"), 0.0, 100.0, level));
        specs.push((format!("Shape Point {n} Tension"), -1.0, 1.0, tension));
    }
    probe_controls_from(specs)
}

#[cfg(test)]
mod cycle_waveform_tests {
    use super::*;

    const BUCKETS: usize = 100;
    const CYCLE: f32 = 1000.0;
    const BLOCK: u64 = 100;

    /// The block ending at stamp `end`, its samples all `value` (post), a
    /// quarter of it in pre and three quarters in the sidechain.
    fn block(end: u64, value: f32) -> effects::SpectrumSlice {
        effects::SpectrumSlice {
            pre: vec![value * 0.5; BLOCK as usize],
            post: vec![value; BLOCK as usize],
            sidechain: vec![value * 1.5; BLOCK as usize],
            newest_stamp: end,
        }
    }

    fn reading(phase: f32, frames: u64) -> EnvelopeReading {
        EnvelopeReading {
            phase,
            cycle_samples: CYCLE,
            frames,
        }
    }

    fn filled(wave: &CycleWaveform) -> Vec<usize> {
        (0..BUCKETS)
            .filter(|&b| wave.post[b] != (0.0, 0.0))
            .collect()
    }

    /// The sidechain and input fill exactly the columns the output does.
    #[test]
    fn all_three_signals_fill_the_same_columns() {
        let mut wave = CycleWaveform::default();
        wave.advance(BUCKETS, &block(BLOCK, 1.0), reading(0.1, BLOCK));
        assert_eq!(filled(&wave), (0..10).collect::<Vec<_>>());
        for b in 0..BUCKETS {
            assert_eq!(wave.post[b] == (0.0, 0.0), wave.sidechain[b] == (0.0, 0.0));
            assert_eq!(wave.post[b] == (0.0, 0.0), wave.pre[b] == (0.0, 0.0));
        }
        assert_eq!(wave.sidechain[5], (0.0, 1.5));
    }

    /// Blocks straddling a wrap, the phase read before the newest block
    /// arrived: the old cycle's tail lands in its last columns, the head
    /// of the new cycle in the first, nothing in between.
    #[test]
    fn a_wrap_splits_the_block_between_the_old_and_the_new_cycle() {
        let mut wave = CycleWaveform::default();
        // Frames 1..=900 fill phase 0.0..0.9; the block ending at 1000
        // ends the cycle exactly at 1.0 -> phase 0.0.
        for end in (BLOCK..=900).step_by(BLOCK as usize) {
            wave.advance(BUCKETS, &block(end, 1.0), reading(end as f32 / CYCLE, end));
        }
        assert_eq!(filled(&wave), (0..90).collect::<Vec<_>>());
        // The block ending at 1050 straddles the wrap (50 old, 50 new);
        // its reading is the one for 1050 (phase 0.05) though the slice
        // handed in is read after the block ending at 1150 arrived.
        let mut slice = effects::SpectrumSlice {
            pre: vec![1.0; 250],
            post: vec![2.0; 250],
            sidechain: vec![3.0; 250],
            newest_stamp: 1150,
        };
        slice.post[..100].fill(1.0); // frames 901..=1000: the old tail
        wave.advance(BUCKETS, &slice, reading(0.05, 1050));
        // Frames 901..=1000 -> columns 90..=99; 1001..=1050 -> 0..=4.
        assert_eq!(wave.post[95], (0.0, 1.0), "the old cycle's last columns");
        assert_eq!(wave.post[99], (0.0, 1.0));
        assert_eq!(wave.post[0], (0.0, 2.0), "the new cycle's first columns");
        assert_eq!(wave.post[4], (0.0, 2.0));
        assert_eq!(wave.post[5], (0.0, 1.0), "not reached: the old cycle stays");
        assert_eq!(wave.last_stamp(), 1050, "newer frames wait for a reading");
        // Their reading arrives: they fill on from column 5.
        wave.advance(BUCKETS, &block(1150, 2.0), reading(0.15, 1150));
        assert_eq!(wave.post[5], (0.0, 2.0));
        assert_eq!(wave.post[14], (0.0, 2.0));
        assert_eq!(wave.post[15], (0.0, 1.0));
        assert_eq!(wave.last_stamp(), 1150);
    }

    /// A GUI frame three blocks late places every column once.
    #[test]
    fn a_late_gui_frame_paints_every_column_once() {
        let mut wave = CycleWaveform::default();
        let slice = effects::SpectrumSlice {
            pre: vec![0.5; 300],
            post: vec![1.0; 300],
            sidechain: vec![0.0; 300],
            newest_stamp: 300,
        };
        wave.advance(BUCKETS, &slice, reading(0.3, 300));
        assert_eq!(filled(&wave), (0..30).collect::<Vec<_>>());
        // Three more blocks, one call.
        let slice = effects::SpectrumSlice {
            pre: vec![0.5; 300],
            post: vec![1.0; 300],
            sidechain: vec![0.0; 300],
            newest_stamp: 600,
        };
        wave.advance(BUCKETS, &slice, reading(0.6, 600));
        assert_eq!(filled(&wave), (0..60).collect::<Vec<_>>());
        assert_eq!(wave.last_stamp(), 600);
    }

    /// The previous cycle stays on screen until the new cycle's audio
    /// overwrites its columns, then the new samples replace it.
    #[test]
    fn the_next_cycle_overwrites_left_to_right() {
        let mut wave = CycleWaveform::default();
        let first = effects::SpectrumSlice {
            pre: vec![0.0; 1000],
            post: vec![1.0; 1000],
            sidechain: vec![0.0; 1000],
            newest_stamp: 1000,
        };
        wave.advance(BUCKETS, &first, reading(0.0, 1000));
        assert_eq!(filled(&wave).len(), 100);
        wave.advance(BUCKETS, &block(1100, 0.5), reading(0.1, 1100));
        assert_eq!(wave.post[3], (0.0, 0.5), "overwritten, not merged");
        assert_eq!(wave.post[50], (0.0, 1.0), "the old tail still shows");
    }

    /// Audio mode holds the phase at 1.0 until the next hit: the finished
    /// cycle stays on screen instead of being overwritten.
    #[test]
    fn a_held_phase_keeps_the_finished_cycle() {
        let mut wave = CycleWaveform::default();
        wave.advance(BUCKETS, &block(BLOCK, 1.0), reading(0.1, BLOCK));
        let before = wave.post.clone();
        wave.advance(BUCKETS, &block(2 * BLOCK, 1.0), reading(1.0, 2 * BLOCK));
        assert_eq!(wave.post, before);
        assert_eq!(wave.last_stamp(), 2 * BLOCK);
    }

    #[test]
    fn measured_size_is_finite_and_sane() {
        let size = measure_panel_size();
        assert!(size.x.is_finite() && size.y.is_finite(), "{size:?}");
        assert!(size.x > 200.0 && size.x < 1000.0, "{size:?}");
        assert!(
            size.y > CYCLE_VIEW_HEIGHT + PRESET_STRIP_HEIGHT && size.y < 600.0,
            "{size:?}"
        );
        assert!(size.x >= MIN_TOP_ROW_WIDTH, "{size:?}");
    }
}

/// The bottom row's panes, laid out headlessly.
#[cfg(test)]
mod pane_layout_tests {
    use super::*;

    /// Runs `draw` once in a fresh headless context.
    fn headless<R>(draw: impl FnOnce(&mut egui::Ui) -> R) -> R {
        let ctx = crate::fonts::context();
        let mut out = None;
        let mut draw = Some(draw);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                ui.horizontal(|ui| {
                    if let Some(draw) = draw.take() {
                        out = Some(draw(ui));
                    }
                });
            });
        });
        out.expect("one pass draws once")
    }

    fn row(controls: &[effects::EffectControl]) -> [egui::Rect; 3] {
        headless(|ui| draw_controls_row(ui, controls, 0))
    }

    #[test]
    fn every_pane_has_the_tallest_ones_height() {
        let rects = row(&probe_controls());
        let tallest = rects.iter().map(|r| r.height()).fold(0.0, f32::max);
        for r in rects {
            assert!((r.height() - tallest).abs() < 0.5, "{rects:?}");
        }
    }

    /// Switching Sync/Audio shows or hides the sensitivity knob, but the
    /// pane (and so the panel) keeps its size.
    #[test]
    fn the_trigger_pane_keeps_its_size_across_modes() {
        let controls = probe_controls();
        let mode = find(&controls, "Trigger Mode").unwrap();
        let natural = PaneSize::default();
        mode.value.set(0.0);
        let sync = headless(|ui| draw_trigger_pane(ui, &controls, 0, natural));
        let sync_row = row(&controls);
        mode.value.set(1.0);
        let audio = headless(|ui| draw_trigger_pane(ui, &controls, 0, natural));
        let audio_row = row(&controls);
        assert_eq!(sync.size(), audio.size());
        assert_eq!(sync_row, audio_row);
    }

    /// No pane is narrower than its title, so the title's accent rule
    /// (drawn across the pane's inner width) always fits the pane.
    #[test]
    fn every_pane_fits_its_title() {
        let rects = row(&probe_controls());
        let title_widths = headless(|ui| {
            ["Trigger", "Rate", "Output"].map(|title| {
                ui.painter()
                    .layout_no_wrap(
                        title.to_uppercase(),
                        egui::FontId::proportional(crate::UI_FONT_SIZE),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
            })
        });
        let margins = super::super::widgets::PANE_LEFT_MARGIN + super::super::widgets::PANE_MARGIN;
        for (rect, title) in rects.iter().zip(title_widths) {
            assert!(rect.width() >= title + margins, "{rect:?} vs title {title}");
        }
    }

    /// Every preset's name fits under its thumbnail.
    #[test]
    fn preset_names_fit_their_thumbnails() {
        let strip = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(
                controls_row_width().max(MIN_TOP_ROW_WIDTH),
                PRESET_STRIP_HEIGHT,
            ),
        );
        let thumb = preset_thumb_rects(strip)[0].width();
        let widths: Vec<f32> = headless(|ui| {
            PRESETS
                .iter()
                .map(|p| {
                    ui.painter()
                        .layout_no_wrap(
                            p.name.to_string(),
                            egui::FontId::proportional(PRESET_NAME_SIZE),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                })
                .collect()
        });
        for (preset, width) in PRESETS.iter().zip(widths) {
            assert!(
                width < thumb,
                "{}: {width} px in a {thumb} px thumbnail",
                preset.name
            );
        }
    }

    #[test]
    fn every_heading_rule_fits_inside_its_pane() {
        let slot = probe_effect_slot("Wummsgeber", probe_controls());
        let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
            draw_panel(ui, &slot);
        });
        assert_eq!(rules, 3);
    }
}

/// The shape editor driven through real synthetic input, the way a user
/// edits it: every gesture must land on the plugin's params.
#[cfg(test)]
mod shape_editor_tests {
    use super::*;

    const RECT: egui::Rect = egui::Rect {
        min: egui::pos2(0.0, 0.0),
        max: egui::pos2(400.0, CYCLE_VIEW_HEIGHT),
    };

    /// Screen position of `(time, level)` on the editor's plot.
    fn pos_of(time: f32, level: f32) -> egui::Pos2 {
        let plot = RECT.shrink(PLOT_INSET);
        egui::pos2(
            plot.left() + time * plot.width(),
            plot.bottom() - level / 100.0 * plot.height(),
        )
    }

    /// Where the preset strip sits in the preset tests.
    const STRIP: egui::Rect = egui::Rect {
        min: egui::pos2(0.0, 0.0),
        max: egui::pos2(520.0, PRESET_STRIP_HEIGHT),
    };

    struct Harness {
        ctx: egui::Context,
        controls: Vec<effects::EffectControl>,
        time: f64,
        /// What each frame draws: the shape editor at `RECT`, or the
        /// preset strip at `STRIP`.
        view: fn(&mut egui::Ui, &ShapeControls),
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: crate::fonts::context(),
                controls: probe_controls(),
                time: 0.0,
                view: |ui, shape| draw_shape_editor(ui, RECT, shape, 0),
            }
        }

        fn presets() -> Self {
            Self {
                view: |ui, shape| draw_preset_strip(ui, STRIP, shape, 0),
                ..Self::new()
            }
        }

        fn shape(&self) -> ShapeControls<'_> {
            shape_controls(&self.controls).expect("every shape param")
        }

        fn points(&self) -> Vec<(f32, f32, f32)> {
            self.shape()
                .read()
                .iter()
                .map(|p| (p.time_beats, p.value, p.tension))
                .collect()
        }

        fn value(&self, name: &str) -> f32 {
            find(&self.controls, name).unwrap().value.get()
        }

        /// One frame per event, like real input arrives.
        fn frames(&mut self, events: Vec<egui::Event>) {
            for event in std::iter::once(None).chain(events.into_iter().map(Some)) {
                self.time += 0.05;
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    time: Some(self.time),
                    events: event.into_iter().collect(),
                    ..Default::default()
                };
                let controls = &self.controls;
                let view = self.view;
                let _ = self.ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let shape = shape_controls(controls).unwrap();
                        view(ui, &shape);
                    });
                });
            }
        }

        fn click(&mut self, pos: egui::Pos2, button: egui::PointerButton, times: usize) {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            for _ in 0..times {
                events.push(press(button, true, pos));
                events.push(press(button, false, pos));
            }
            self.frames(events);
        }

        fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
            let mid = from + (to - from) * 0.5;
            self.frames(vec![
                egui::Event::PointerMoved(from),
                press(egui::PointerButton::Primary, true, from),
                egui::Event::PointerMoved(mid),
                egui::Event::PointerMoved(to),
                press(egui::PointerButton::Primary, false, to),
            ]);
        }
    }

    fn press(button: egui::PointerButton, pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn assert_near(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 0.02 * expected.abs().max(1.0),
            "{what}: {actual}, expected {expected}"
        );
    }

    #[test]
    fn double_click_on_the_line_adds_a_point() {
        let mut h = Harness::new();
        // The flat top between 0.40 and 0.96.
        h.click(pos_of(0.6, 100.0), egui::PointerButton::Primary, 2);
        let points = h.points();
        assert_eq!(points.len(), 7, "{points:?}");
        assert_eq!(h.value("Shape Points"), 7.0);
        assert_near(points[4].0, 0.6, "the new point's time");
        assert_near(points[4].1, 100.0, "the new point's level");
        // The later points shifted up a slot.
        assert_eq!(h.value("Shape Point 6 Time"), 0.96);
        assert_eq!(h.value("Shape Point 7 Time"), 1.0);
        assert_eq!(h.value("Shape Point 7 Level"), 20.0);
    }

    #[test]
    fn a_double_click_is_refused_at_the_point_limit() {
        let mut h = Harness::new();
        find(&h.controls, "Shape Points")
            .unwrap()
            .value
            .set(MAX_SHAPE_POINTS as f32);
        let before = h.points();
        // Slots 7.. default to unity at the cycle end: the flat top is
        // still a line to double-click on.
        h.click(pos_of(0.6, 100.0), egui::PointerButton::Primary, 2);
        assert_eq!(h.points(), before);
        assert_eq!(h.value("Shape Points"), MAX_SHAPE_POINTS as f32);
    }

    #[test]
    fn right_click_on_an_interior_point_removes_it() {
        let mut h = Harness::new();
        h.click(pos_of(0.21, 72.0), egui::PointerButton::Secondary, 1);
        let points = h.points();
        assert_eq!(points.len(), 5, "{points:?}");
        assert_eq!(h.value("Shape Points"), 5.0);
        assert!(points.iter().all(|p| p.0 != 0.21), "{points:?}");
        assert_eq!(points[2], (0.40, 100.0, 0.0), "slots shifted down");
        assert_eq!(*points.last().unwrap(), (1.0, 20.0, 0.0));
    }

    #[test]
    fn dragging_a_point_writes_its_time_and_level() {
        let mut h = Harness::new();
        h.drag(pos_of(0.21, 72.0), pos_of(0.30, 50.0));
        assert_near(h.value("Shape Point 3 Time"), 0.30, "time");
        assert_near(h.value("Shape Point 3 Level"), 50.0, "level");
        assert_eq!(h.value("Shape Points"), 6.0);
        assert!(
            h.shape().all().all(|c| !c.is_user_controlled()),
            "released with the mouse button"
        );
    }

    /// Dragging the line between two points bends that segment only.
    #[test]
    fn dragging_the_line_bends_its_segment() {
        let mut h = Harness::new();
        h.drag(pos_of(0.6, 100.0), pos_of(0.6, 80.0));
        assert_ne!(h.value("Shape Point 4 Tension"), 0.0);
        let points = h.points();
        assert_eq!(
            (points[3].0, points[3].1),
            (0.40, 100.0),
            "the point stays put"
        );
        assert_eq!(points[4].2, 0.4, "the next segment is untouched");
    }

    #[test]
    fn end_points_keep_their_times_and_move_only_in_level() {
        let mut h = Harness::new();
        h.drag(pos_of(1.0, 20.0), pos_of(0.8, 70.0));
        let points = h.points();
        assert_eq!(points[5].0, 1.0);
        assert_near(points[5].1, 70.0, "last level");
        h.drag(pos_of(0.0, 70.0), pos_of(0.1, 20.0));
        let points = h.points();
        assert_eq!(points[0].0, 0.0);
        assert_near(points[0].1, 20.0, "first level");
        assert_eq!(h.value("Shape Point 1 Time"), 0.0);
        assert_eq!(h.value("Shape Point 6 Time"), 1.0);
    }

    /// The two ends share one level: dragging either moves the other's
    /// param too, so the cycle wraps without a jump.
    #[test]
    fn dragging_an_end_point_moves_the_other_end_too() {
        let mut h = Harness::new();
        h.drag(pos_of(0.0, 20.0), pos_of(0.0, 10.0));
        assert_near(h.value("Shape Point 1 Level"), 10.0, "first level");
        assert_eq!(
            h.value("Shape Point 6 Level"),
            h.value("Shape Point 1 Level"),
            "the last point's param follows"
        );
        h.drag(pos_of(1.0, 10.0), pos_of(1.0, 80.0));
        assert_near(h.value("Shape Point 6 Level"), 80.0, "last level");
        assert_eq!(
            h.value("Shape Point 1 Level"),
            h.value("Shape Point 6 Level")
        );
        // An interior point leaves the ends alone.
        h.drag(pos_of(0.21, 72.0), pos_of(0.22, 50.0));
        assert_near(h.value("Shape Point 1 Level"), 80.0, "ends unchanged");
        assert_eq!(
            h.value("Shape Point 1 Level"),
            h.value("Shape Point 6 Level")
        );
    }

    /// Clicking a thumbnail writes that preset's points into the params,
    /// growing or shrinking the count, and the strip then shows it as the
    /// current one.
    #[test]
    fn clicking_a_preset_writes_its_points() {
        let mut h = Harness::presets();
        let rects = preset_thumb_rects(STRIP);
        for i in [3, 5, 8, 0] {
            let preset = &PRESETS[i];
            h.click(rects[i].center(), egui::PointerButton::Primary, 1);
            assert_eq!(h.points(), preset.points.to_vec(), "{}", preset.name);
            assert_eq!(h.value("Shape Points"), preset.points.len() as f32);
            let current = h.shape().read();
            let matching: Vec<&str> = PRESETS
                .iter()
                .filter(|p| matches_preset(&current, p))
                .map(|p| p.name)
                .collect();
            assert_eq!(matching, vec![preset.name]);
        }
    }

    /// `SHAPE_HINT`'s separator must be in egui's bundled font
    /// (`StyleGuideAndTips.md` section 2).
    #[test]
    fn the_hint_separator_has_a_glyph() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |_| {});
        assert!(ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), '·')));
    }
}

#[cfg(test)]
mod probe_vs_plugin_tests {
    /// `probe_controls` mirrors the real plugin's params.
    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        super::super::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Wummsgeber",
            &super::probe_controls(),
        );
    }
}

#[cfg(test)]
mod backdrop_tests {
    use super::*;

    const FRAMES: usize = 256;

    /// A slot with a sidechain tap that has had one block: the input at
    /// 0.1, the sidechain (when `connected`) at 0.8, the output at 0.3,
    /// published with the envelope halfway through a 1000-frame cycle.
    fn fed_slot(connected: bool) -> Arc<effects::EffectSlot> {
        let tap = effects::SpectrumTap::with_sidechain();
        let slot = effects::EffectSlot::new(
            "Wummsgeber".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            probe_controls(),
            Box::new(effects::NoopEffect),
            Some(tap.clone()),
        );
        let block = |value: f32| vec![value; FRAMES * 2];
        tap.capture_pre(&block(0.1), 2);
        let sidechain = block(0.8);
        tap.capture_sidechain(connected.then_some(&sidechain[..]), FRAMES, 2);
        tap.push_post(&block(0.3), 2);
        slot.readouts.set_envelope_phase(Some((0.5, 1000.0)));
        slot.readouts.publish_envelope_stamp(tap.frames_pushed());
        slot
    }

    /// The tallest bar the cycle view paints in `color`, as a share of
    /// the plot's half height.
    fn tallest_in(slot: &Arc<effects::EffectSlot>, color: egui::Color32) -> f32 {
        let ctx = crate::fonts::context();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_cycle_view(ui, &slot.controls, slot, 0, 400.0);
            });
        });
        let half_height = (CYCLE_VIEW_HEIGHT - 2.0 * PLOT_INSET) * 0.5 - 1.0;
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == color => Some(r.rect.height()),
                _ => None,
            })
            .fold(0.0, f32::max)
            / half_height
    }

    fn backdrop_color() -> egui::Color32 {
        let visuals = crate::fonts::context().style().visuals.clone();
        name_color::lighten_toward_white(visuals.panel_fill, BACKDROP_LIGHTEN)
    }

    /// In Sync mode (the default), a connected sidechain is drawn behind
    /// the output in the darker colour; without one, the input is.
    #[test]
    fn a_connected_sidechain_is_the_backdrop_in_sync_mode() {
        let sync = fed_slot(true);
        let mode = find(&sync.controls, "Trigger Mode").expect("Trigger Mode");
        assert!(mode.value.get() < 0.5, "Sync");
        let tallest = tallest_in(&sync, backdrop_color());
        assert!((tallest - 0.8).abs() < 0.02, "the sidechain: {tallest}");
        let unrouted = tallest_in(&fed_slot(false), backdrop_color());
        assert!((unrouted - 0.1).abs() < 0.02, "the input: {unrouted}");
    }

    /// The choice itself never asks the trigger mode.
    #[test]
    fn the_backdrop_is_the_sidechain_whenever_connected() {
        let wave = CycleWaveform {
            pre: vec![(-0.1, 0.1)],
            sidechain: vec![(-0.8, 0.8)],
            ..Default::default()
        };
        assert_eq!(wave.backdrop(true), &[(-0.8, 0.8)]);
        assert_eq!(wave.backdrop(false), &[(-0.1, 0.1)]);
    }
}
