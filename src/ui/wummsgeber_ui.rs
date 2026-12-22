//! The Wummsgeber's dedicated editor panel. Top: the preset strip (ten
//! curated curves as thumbnails, `wummsgeber_core::PRESETS`). Middle: the
//! cycle view (the level curve over one Rate period of audio, drawn from
//! the left edge each cycle, and edited in place with the automation
//! clip editor's own gestures, over the main window's grid with its own
//! Snap toggle).
//! Bottom row: Trigger, Rate, Timing, Lows, Output.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::plugin_readouts::EnvelopeReading;
use wummsgeber_core::{ShapePreset, MAX_SHAPE_POINTS, MIN_SHAPE_POINTS, PRESETS};

use super::automation_ui::{segment_screen_points, CurveEditRules, CurveMapping, EndPointTimes};
use super::panel_probe::{probe_controls_from, probe_effect_slot, probe_frame, PerScale};
use super::timeline::paint_grid_line;
use super::widgets::db_format;
use super::widgets::{
    button_pill, control_pill_row, control_pills, toggle_pill, top_row_gap, widget_state_scope,
    PillSpec, WidgetState, PANEL_ROW_GAP,
};
use super::widgets::{callout, callout_size, CalloutKind};
use super::widgets::{
    edit_param_curve, knob_control_ui, pill_width_for, titled_pane, waveform_peaks_ui, KnobFormat,
    KnobSize, ParamCurve, PILL_HEIGHT, PILL_SPACING,
};
use crate::automation::AutomationPoint;
use crate::span_edit::SnapGrid;
use crate::texts;
use crate::time_signature::{grid_lines, GridLine, TimeSignature};
use crate::{effects, name_color, parameters, theme};

/// Taller than the controls row's panes, so the curve's points have room
/// to be placed precisely.
const CYCLE_VIEW_HEIGHT: f32 = 160.0;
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
/// The guard line yields to the curve within this many points of it (a handle is 4 wide).
const GUARD_YIELDS_WITHIN: f32 = 6.0;
const OFFSET_FORMAT: KnobFormat = KnobFormat::Raw {
    decimals: 1,
    suffix: "%",
};
/// Audio mode's cycle starts on a hit, not on the song's grid, so its grid
/// is the cycle's own: four beats of four steps.
const AUDIO_MODE_GRID: CycleGrid = CycleGrid {
    meter: TimeSignature::COMMON,
    division: 4,
    quarters: 4.0,
};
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
/// The preset strip's hover text keys, in `PRESETS` order.
const PRESET_KEYS: [&str; PRESETS.len()] = [
    "wummsgeber.preset.classic",
    "wummsgeber.preset.pump",
    "wummsgeber.preset.comp",
    "wummsgeber.preset.glue",
    "wummsgeber.preset.tight",
    "wummsgeber.preset.sub",
    "wummsgeber.preset.roll",
    "wummsgeber.preset.gate",
    "wummsgeber.preset.swell",
    "wummsgeber.preset.decay",
];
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

/// The panel; `grid` is the Tracks pane's grid division and meter, which
/// the cycle view draws (and snaps to) in Sync mode.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    grid: SnapGrid,
    tempo_bpm: f32,
) -> egui::Vec2 {
    let c = &slot.controls;
    let salt = Arc::as_ptr(slot) as usize;
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);

    // The preset strip and the cycle view span the controls row below
    // them.
    let top_width = controls_row_width().max(MIN_TOP_ROW_WIDTH);
    let (strip, _) = ui.allocate_exact_size(
        egui::vec2(top_width, PRESET_STRIP_HEIGHT),
        egui::Sense::hover(),
    );
    if let Some(shape) = shape_controls(c) {
        draw_preset_strip(ui, strip, &shape, salt);
    }
    top_row_gap(ui);
    let cycle_grid = CycleGrid::for_controls(c, grid);
    let top = ui
        .horizontal(|ui| {
            let size = egui::vec2(top_width, CYCLE_VIEW_HEIGHT);
            draw_cycle_view(ui, c, slot, salt, size, cycle_grid, "cycle_waveform", true);
        })
        .response
        .rect;
    let bottom = ui
        .horizontal(|ui| {
            draw_controls_row(ui, c, salt, cycle_ms(c, tempo_bpm));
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
    cycle_ms: Option<f32>,
) -> [egui::Rect; 5] {
    let layout = pane_layout();
    let fixed = |i: usize| PaneSize {
        min_height: layout.height,
        width: Some(layout.widths[i]),
    };
    [
        draw_trigger_pane(ui, c, salt, fixed(0)),
        draw_rate_pane(ui, c, fixed(1)),
        draw_timing_pane(ui, c, salt, cycle_ms, fixed(2)),
        draw_lows_pane(ui, c, salt, fixed(3)),
        draw_output_pane(ui, c, salt, fixed(4)),
    ]
}

/// How a pane is sized: `titled_pane`'s own two knobs.
#[derive(Clone, Copy, Default)]
struct PaneSize {
    min_height: f32,
    width: Option<f32>,
}

/// Every bottom pane's natural width and the row's common height.
#[derive(Clone)]
struct PaneLayout {
    widths: [f32; 5],
    height: f32,
}

/// Measured once on a throwaway context: each pane laid out at its
/// natural size, which is never narrower than its title (the title's
/// label is part of the content). Drawing each pane at that width then
/// bounds the title's accent rule, which otherwise runs on to whatever
/// width is left in the row; drawing every pane at the tallest one's
/// height lines the row up.
fn pane_layout() -> PaneLayout {
    static LAYOUT: PerScale<PaneLayout> = PerScale::new();
    LAYOUT.get_or_make(|| {
        let controls = probe_controls();
        let rects = probe_frame(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                let natural = PaneSize::default();
                [
                    draw_trigger_pane(ui, &controls, 0, natural),
                    draw_rate_pane(ui, &controls, natural),
                    draw_timing_pane(ui, &controls, 0, None, natural),
                    draw_lows_pane(ui, &controls, 0, natural),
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
    static WIDTH: PerScale<f32> = PerScale::new();
    WIDTH.get_or_make(|| {
        probe_frame(|ui| {
            let controls = probe_controls();
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                draw_controls_row(ui, &controls, 0, None);
            })
            .response
            .rect
            .width()
        })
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
            // not a text: the preset's name before its looked-up description
            .on_hover_text(format!("{}: {}", preset.name, texts::text(PRESET_KEYS[i])));
        if response.clicked() {
            apply_preset(shape, preset);
        }
        let selected = matches_preset(&current, preset);
        let box_rect =
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), PRESET_CURVE_HEIGHT));
        let border = if selected {
            egui::Stroke::new(theme::BORDER_WIDTH, visuals.selection.bg_fill)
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
                egui::Stroke::new(1.5_f32, curve_color), // line, not a border: the preset curve
            ));
        }
        for p in &points {
            painter.circle_filled(
                egui::pos2(time_to_x(p.time_beats), value_to_y(p.value)),
                1.5,
                curve_color,
            );
        }
        painter.rect_stroke(box_rect, 2.0, border, egui::StrokeKind::Inside);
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

/// The effects pane's box body: the cycle view over the whole body, the panel's curve and
/// edit state (`salt`), its own waveform memory.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>, grid: SnapGrid) {
    let salt = Arc::as_ptr(slot) as usize;
    let cycle_grid = CycleGrid::for_controls(&slot.controls, grid);
    let size = ui.available_size();
    draw_cycle_view(
        ui,
        &slot.controls,
        slot,
        salt,
        size,
        cycle_grid,
        "cycle_waveform_face",
        false,
    );
}

/// The colours the cycle view's grid is drawn in: the DAW's own, the
/// Tracks lanes' grey lines. The plugin panel's stroke colour is the
/// panes' near-black border, which vanished on the view's dark ground.
fn cycle_grid_visuals() -> egui::Visuals {
    crate::theme::daw_visuals()
}

/// One Rate period of the level curve over that cycle's audio: the
/// output light grey in front of a dark grey backdrop, which is the
/// sidechain signal whenever one is connected, in either trigger mode
/// (`CycleWaveform::backdrop`), and the input otherwise. The audio is
/// drawn like a scope: left to right as the cycle plays, each column
/// overwritten when the next cycle (a new beat in Sync mode, a new
/// detected transient in Audio mode) reaches it. The curve on top is the
/// shape editor (`draw_shape_editor`).
#[allow(clippy::too_many_arguments)]
fn draw_cycle_view(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    slot: &Arc<effects::EffectSlot>,
    salt: usize,
    size: egui::Vec2,
    grid: CycleGrid,
    view: &'static str,
    guard_line: bool,
) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let visuals = ui.visuals().clone();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let plot = rect.shrink(PLOT_INSET);
    let grid_visuals = cycle_grid_visuals();
    let offset = curve_offset(c);
    for (phase, kind) in grid.lines() {
        // The grid rides with the curve; with a shift, the cycle's two
        // edge lines meet at one place.
        if offset != 0.0 && phase >= 1.0 {
            continue;
        }
        let x = plot.left() + shifted_phase(phase, offset) * plot.width();
        paint_grid_line(ui.painter(), x, rect.y_range(), kind, &grid_visuals);
    }

    if let (Some(tap), Some(reading)) = (&slot.spectrum_tap, slot.readouts.envelope_phase()) {
        let phase = reading.phase;
        // Each size keeps its own memory: one shared by the panel and the box would rebuild
        // its buckets at every alternation and give the second reader of a frame no frames.
        let id = egui::Id::new((salt, view));
        let mut wave: CycleWaveform = ui.memory(|m| m.data.get_temp(id)).unwrap_or_default();
        let buckets = (plot.width().round() as usize).max(1);
        let slice = tap.read_since(wave.last_stamp(), effects::SPECTRUM_RING_CAPACITY);
        if slice.newest_stamp > wave.last_stamp() {
            crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
        }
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
    }

    let audio_mode = find(c, "Trigger Mode").is_some_and(|m| m.value.get() >= 0.5);
    if let Some(shape) = shape_controls(c) {
        draw_shape_editor(ui, rect, &shape, salt, grid, offset, audio_mode, view);
    }
    let has_source = slot.sidechain_source().is_some();
    paint_missing_source_mark(ui, plot, (salt, view), audio_mode && !has_source);
    if guard_line && audio_mode && has_source {
        if let Some(guard) = find(c, "Retrigger Guard") {
            let pointer = ui.input(|i| i.pointer.latest_pos());
            let on_curve = shape_controls(c)
                .zip(pointer)
                .is_some_and(|(shape, pos)| near_curve(&shape.read(), plot, offset, pos));
            draw_retrigger_guard_line(ui, plot, guard, (salt, view), on_curve);
        }
    }
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
}

/// Whether `pos` is within a handle's reach of the drawn curve (its points and the line to
/// bend), wrapped copies included.
fn near_curve(points: &[AutomationPoint], plot: egui::Rect, offset: f32, pos: egui::Pos2) -> bool {
    let x_of = |t: f32| plot.left() + (t + offset) * plot.width();
    let y_of = |v: f32| plot.bottom() - v / 100.0 * plot.height();
    points.windows(2).any(|pair| {
        let line = segment_screen_points(&pair[0], &pair[1], &x_of, &y_of);
        [-1.0, 0.0, 1.0].into_iter().any(|turn| {
            line.windows(2).any(|s| {
                let shift = egui::vec2(turn * plot.width(), 0.0);
                let (a, b) = (s[0] + shift, s[1] + shift);
                let ab = b - a;
                let t = ((pos - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
                (a + ab * t).distance(pos) < GUARD_YIELDS_WITHIN
            })
        })
    })
}

/// The retrigger guard in Audio mode: a dotted line at its share of the cycle, where a new hit
/// is let through again. A horizontal drag moves it (one undo step), a double-click puts Auto
/// back (the parameter's 0). The x axis is time since the hit, so Rate and Offset leave it put.
/// While the pointer is `on_curve` (a point or the line to bend) the curve's handles win: the
/// guard only hovers, unless its own drag is under way.
fn draw_retrigger_guard_line(
    ui: &mut egui::Ui,
    plot: egui::Rect,
    guard: &effects::EffectControl,
    salt: impl std::hash::Hash,
    on_curve: bool,
) {
    let share = wummsgeber_core::retrigger_guard_share(guard.value.get());
    let x = plot.left() + share * plot.width();
    let grab = egui::Rect::from_x_y_ranges(x - 4.0..=x + 4.0, plot.y_range());
    let id = egui::Id::new((salt, "retrigger_guard"));
    let sense = if on_curve && ui.ctx().dragged_id() != Some(id) {
        egui::Sense::hover()
    } else {
        egui::Sense::click_and_drag()
    };
    let response = ui
        .interact(grab, id, sense)
        .on_hover_text(texts::text("wummsgeber.retrigger_guard"));
    if response.drag_started() {
        guard.set_user_controlled(true);
    }
    if let (true, Some(pointer)) = (response.dragged(), response.interact_pointer_pos()) {
        // 0 is Auto, so the line never goes below 1 %.
        let share = ((pointer.x - plot.left()) / plot.width().max(1.0)).clamp(0.01, 1.0);
        parameters::apply_user_edit(guard, share * 100.0);
    }
    if response.drag_stopped() {
        guard.set_user_controlled(false);
    }
    if response.double_clicked() {
        parameters::apply_user_edit(guard, 0.0);
    }
    ui.painter().add(egui::Shape::dashed_line(
        &[egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
        egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()), // line, not a border: the retrigger guard
        2.0,
        3.0,
    ));
}

/// Audio mode hears only a Sidechain source, so without one the cycle view says so.
fn paint_missing_source_mark(
    ui: &mut egui::Ui,
    plot: egui::Rect,
    salt: impl std::hash::Hash,
    missing: bool,
) {
    if missing {
        let size = callout_size(ui, CalloutKind::Warning);
        let mark = egui::Rect::from_min_size(plot.left_top() + egui::vec2(4.0, 2.0), size);
        let mut mark_ui = ui.new_child(egui::UiBuilder::new().max_rect(mark));
        let line = texts::text("wummsgeber.needs_source");
        callout(&mut mark_ui, salt, CalloutKind::Warning, line);
    }
}

/// The curve's delay as a fraction of the cycle: the Offset param.
fn curve_offset(c: &[effects::EffectControl]) -> f32 {
    let offset = find(c, "Offset").map_or(0.0, |o| o.value.get() / 100.0);
    if offset.is_finite() {
        offset.clamp(0.0, 0.5)
    } else {
        0.0
    }
}

/// Where the cycle's phase `t` shows on the canvas, as a fraction of its
/// width: `offset` later, wrapping around the edges. A zero offset keeps
/// `0` and `1` on their own edges.
fn shifted_phase(t: f32, offset: f32) -> f32 {
    let shown = t + offset;
    if shown > 1.0 {
        shown - 1.0
    } else if shown < 0.0 {
        shown + 1.0
    } else {
        shown
    }
}

/// The cycle phase shown at `canvas` (a fraction of the canvas width),
/// the inverse of `shifted_phase`.
fn unshifted_phase(canvas: f32, offset: f32) -> f32 {
    let canvas = canvas.clamp(0.0, 1.0);
    if offset == 0.0 {
        canvas
    } else {
        (canvas - offset).rem_euclid(1.0)
    }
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
/// level, so dragging either moves both. With the panel's Snap on, a point
/// lands on `grid` (and its level on the editor's value grid, as in the
/// automation editor); Alt places it freely.
#[allow(clippy::too_many_arguments)]
fn draw_shape_editor(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    shape: &ShapeControls,
    salt: usize,
    grid: CycleGrid,
    offset: f32,
    audio: bool,
    view: &'static str,
) {
    let plot = rect.shrink(PLOT_INSET);
    let time_to_x = |t: f32| plot.left() + shifted_phase(t, offset) * plot.width();
    let x_to_time = |x: f32| unshifted_phase((x - plot.left()) / plot.width().max(1.0), offset);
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
        // `snap_enabled` reads the context's memory, so it stays outside the
        // `input` closure (egui's Context is one lock: a `ctx.*` call inside
        // `ui.input` deadlocks).
        snap: {
            let on = snap_enabled(ui.ctx(), salt);
            ui.input(|i| crate::controls::current().snap(on, &i.modifiers))
                .then(|| grid.snap_grid())
        },
        min_time_gap: MIN_POINT_GAP,
        linked_end_values: true,
        wrap_period: (offset != 0.0).then_some(1.0),
        // Ids are slots, `0..len`.
        new_point_id: shape.read().len() as u64,
        value_axis: crate::ui::point_menu::ValueAxis::percent(0.0, 100.0, 100.0),
    };
    let id = egui::Id::new((salt, "shape_editor", view));
    let (response, points) = edit_param_curve(ui, id, rect, shape, &mapping, &rules);
    paint_wrapped_curve(ui.painter(), plot, &points, offset, audio, &value_to_y);
    response.on_hover_text(texts::text("wummsgeber.shape"));
}

/// `line` (x never decreasing) cut to `lo..=hi`, with points exactly on
/// the cut; `None` when none of it is inside.
fn clip_line_to_x(line: &[egui::Pos2], lo: f32, hi: f32) -> Option<Vec<egui::Pos2>> {
    let mut out: Vec<egui::Pos2> = Vec::new();
    for pair in line.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.x < lo || a.x > hi {
            continue;
        }
        let span = b.x - a.x;
        let at = |f: f32| a + (b - a) * f;
        let (from, to) = if span > 0.0 {
            (
                at(((lo - a.x) / span).max(0.0)),
                at(((hi - a.x) / span).min(1.0)),
            )
        } else {
            (a, b)
        };
        if out.last() != Some(&from) {
            out.push(from);
        }
        out.push(to);
    }
    (!out.is_empty()).then_some(out)
}

/// The shape drawn `offset` of a cycle later in `plot`, the part pushed
/// past one edge continuing from the other, so the line runs on across
/// an edge with no point there. The points are drawn whole at their
/// wrapped place. In Audio mode the cycle plays the unwrapped curve up to its
/// last segment (`audio_triggered_reduction_db`); the rest is dimmed (the
/// wrapped part plays only after the cycle's end, if no new hit has come) and
/// the level held in its place is drawn: before the offset and after the last
/// segment's start.
fn paint_wrapped_curve(
    painter: &egui::Painter,
    plot: egui::Rect,
    points: &[AutomationPoint],
    offset: f32,
    audio: bool,
    value_to_y: &impl Fn(f32) -> f32,
) {
    let full = crate::theme::palette().waveform_selected;
    let dimmed = full.gamma_multiply(0.35);
    let width = plot.width();
    let unwrapped_x = |t: f32| plot.left() + (t + offset) * width;
    if let (true, [.., held, _]) = (audio, points) {
        let y = value_to_y(held.value);
        for (from, to) in [
            (plot.left(), unwrapped_x(0.0)),
            (unwrapped_x(held.time_beats), plot.right()),
        ] {
            let (from, to) = (from.max(plot.left()), to.min(plot.right()));
            if from < to {
                painter.add(egui::Shape::line(
                    vec![egui::pos2(from, y), egui::pos2(to, y)],
                    egui::Stroke::new(2.0_f32, full), // line, not a border: the held level
                ));
            }
        }
    }
    for (i, pair) in points.windows(2).enumerate() {
        let line = segment_screen_points(&pair[0], &pair[1], &unwrapped_x, value_to_y);
        for turn in [-1.0, 0.0, 1.0] {
            let played = !audio || (turn == 0.0 && i + 2 < points.len());
            let color = if played { full } else { dimmed };
            let moved: Vec<egui::Pos2> = line
                .iter()
                .map(|p| egui::pos2(p.x + turn * width, p.y))
                .collect();
            if let Some(visible) = clip_line_to_x(&moved, plot.left(), plot.right()) {
                painter.add(egui::Shape::line(
                    visible,
                    egui::Stroke::new(2.0_f32, color), // line, not a border: the envelope curve
                ));
            }
        }
    }
    for point in points {
        let x = plot.left() + shifted_phase(point.time_beats, offset) * width;
        let center = egui::pos2(x, value_to_y(point.value));
        painter.circle_filled(center, 4.0, full);
        painter.circle_stroke(
            center,
            4.0,
            egui::Stroke::new(1.0_f32, egui::Color32::WHITE),
        );
    }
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

/// Sync or Audio, plus the one detector setting worth exposing: how loud
/// a hit must be to trigger (Audio mode only; hidden in Sync mode, its
/// space kept so the pane doesn't change size). Smooth keeps its default
/// (`wummsgeber_core::DEFAULT_SMOOTH_MS`); it and Retrigger Guard (Auto, or
/// the line in the cycle view) are reachable from the Generic tab.
fn draw_trigger_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Trigger", size.min_height, size.width, |ui| {
        let width = shared_pill_width(ui);
        ui.spacing_mut().item_spacing.y = PILL_SPACING;
        let audio_mode = find(c, "Trigger Mode").is_some_and(|m| m.value.get() >= 0.5);
        let mode = find(c, "Trigger Mode");
        let pill = |ui: &mut egui::Ui, value: usize, hover: &str| {
            if let Some(ctrl) = mode {
                let spec = [PillSpec::new(value, TRIGGER_LABELS[value]).with_hover(hover)];
                control_pills(ui, ctrl, &spec, width);
            }
        };
        ui.horizontal(|ui| {
            pill(ui, 0, texts::text("wummsgeber.trigger.sync"));
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            pill(ui, 1, texts::text("wummsgeber.trigger.audio"));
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
                    .on_hover_text(texts::text("wummsgeber.sensitivity"));
                }
            }
        });
    })
    .0
}

/// The width of a Trigger pill and of a Rate pill alike, so the two panes'
/// pills line up in columns and rows.
fn shared_pill_width(ui: &egui::Ui) -> f32 {
    pill_width_for(ui, &TRIGGER_LABELS).max(RATE_PILL_WIDTH)
}

fn draw_rate_pane(ui: &mut egui::Ui, c: &[effects::EffectControl], size: PaneSize) -> egui::Rect {
    titled_pane(ui, "Rate", size.min_height, size.width, |ui| {
        if let Some(ctrl) = find(c, "Rate") {
            let width = shared_pill_width(ui);
            ui.spacing_mut().item_spacing.y = PILL_SPACING;
            let pills = RATE_PILLS.map(|(value, label)| PillSpec::new(value, label));
            for row in pills.chunks(3) {
                control_pill_row(ui, ctrl, row, width, PILL_SPACING);
            }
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
                .on_hover_text(texts::text("wummsgeber.mix"));
            });
        }
    })
    .0
}

/// The cycle's length in ms at `tempo_bpm`, if the tempo is known.
fn cycle_ms(c: &[effects::EffectControl], tempo_bpm: f32) -> Option<f32> {
    let rate = find(c, "Rate").map_or(2.0, |r| r.value.get());
    let beats = wummsgeber_core::cycle_beats_for_rate_index(rate.round().max(0.0) as u32);
    (tempo_bpm.is_finite() && tempo_bpm > 0.0)
        .then(|| crate::time::seconds_at_beat_f32(beats, tempo_bpm) * 1000.0)
}

/// The Offset knob's hover: what it does, then its value as a percentage
/// and, when the tempo is known, in ms.
fn offset_hover(percent: f32, cycle_ms: Option<f32>) -> String {
    let value = match cycle_ms {
        Some(ms) => format!("{percent:.1} % · {:.0} ms", percent / 100.0 * ms),
        None => format!("{percent:.1} %"),
    };
    texts::fill(
        "wummsgeber.offset_value",
        &[
            ("offset_hint", &texts::text("wummsgeber.offset")),
            ("value", &value),
        ],
    )
}

/// The curve's Offset knob (unlabelled; its value shows on hover and
/// drag) and the cycle view's own Snap toggle: lit while on (off by
/// default). Snap's state is the panel's, not the plugin's: nothing
/// plays differently.
fn draw_timing_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    cycle_ms: Option<f32>,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Timing", size.min_height, size.width, |ui| {
        ui.spacing_mut().item_spacing.y = PILL_SPACING;
        // The Snap pill spans the Offset row, so the knob's right edge is
        // the toggle's.
        let row = ui
            .horizontal(|ui| {
                ui.label("Offset");
                if let Some(ctrl) = find(c, "Offset") {
                    knob_control_ui(
                        ui,
                        egui::Id::new((salt, "offset")),
                        ctrl,
                        KnobSize::M,
                        OFFSET_FORMAT,
                    )
                    .on_hover_text(offset_hover(ctrl.value.get(), cycle_ms));
                }
            })
            .response
            .rect;
        let on = snap_enabled(ui.ctx(), salt);
        if button_pill(ui, "Snap", on, row.width())
            .on_hover_text(texts::text("wummsgeber.snap"))
            .clicked()
        {
            set_snap_enabled(ui.ctx(), salt, !on);
        }
    })
    .0
}

/// Lows only and its split frequency; the Freq knob is greyed while the
/// toggle is off.
fn draw_lows_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    size: PaneSize,
) -> egui::Rect {
    titled_pane(ui, "Lows", size.min_height, size.width, |ui| {
        ui.spacing_mut().item_spacing.y = PILL_SPACING;
        let on = find(c, "Lows Only").is_some_and(|t| t.value.get() >= 0.5);
        if let Some(ctrl) = find(c, "Lows Only") {
            let width = pill_width_for(ui, &[LOWS_LABEL]);
            toggle_pill(ui, ctrl, LOWS_LABEL, width)
                .on_hover_text(texts::text("wummsgeber.lows_only"));
        }
        widget_state_scope(ui, WidgetState::active_if(on), |ui| {
            ui.horizontal(|ui| {
                ui.label("Freq");
                if let Some(ctrl) = find(c, "Lows Freq") {
                    knob_control_ui(
                        ui,
                        egui::Id::new((salt, "lows_freq")),
                        ctrl,
                        KnobSize::M,
                        KnobFormat::Frequency,
                    )
                    .on_hover_text(texts::text("wummsgeber.lows_freq"));
                }
            });
        });
    })
    .0
}

const LOWS_LABEL: &str = "Lows only";

fn snap_id(salt: usize) -> egui::Id {
    egui::Id::new((salt, "wummsgeber_snap"))
}

/// Whether this panel's Snap is on: GUI state in the context's memory, per
/// slot, kept while the app runs.
fn snap_enabled(ctx: &egui::Context, salt: usize) -> bool {
    ctx.data(|d| d.get_temp(snap_id(salt))).unwrap_or(false)
}

fn set_snap_enabled(ctx: &egui::Context, salt: usize, on: bool) {
    ctx.data_mut(|d| d.insert_temp(snap_id(salt), on));
}

/// The grid the cycle view draws and the shape snaps to, in the cycle's
/// own frame: `meter` and `division` over `quarters`, the cycle's length.
/// Each cycle starts on a bar line of it, so its edges are the strong
/// lines.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CycleGrid {
    meter: TimeSignature,
    division: u32,
    quarters: f32,
}

impl CycleGrid {
    /// Sync mode: the Tracks pane's division and the song's beat unit
    /// over the Rate's cycle, whose bar is the cycle itself, so a 1/1
    /// cycle in 6/8 shows eight eighths, not a bar line at 3 quarters (a
    /// cycle starts on a multiple of its own length, not on the song's
    /// bars). A cycle shorter than one beat unit has no beat lines, only
    /// the grid's. Audio mode: `AUDIO_MODE_GRID`.
    fn for_controls(c: &[effects::EffectControl], song: SnapGrid) -> Self {
        if find(c, "Trigger Mode").is_some_and(|m| m.value.get() >= 0.5) {
            return AUDIO_MODE_GRID;
        }
        let rate = find(c, "Rate").map_or(2.0, |r| r.value.get());
        let quarters = wummsgeber_core::cycle_beats_for_rate_index(rate.round().max(0.0) as u32);
        let units = quarters * song.meter.den as f32 / 4.0;
        let meter = if units >= 1.0 && units.fract() == 0.0 {
            TimeSignature::new(units as u32, song.meter.den)
        } else {
            song.meter
        };
        Self {
            meter,
            division: song.division,
            quarters,
        }
    }

    /// What a point's time (a fraction of the cycle) snaps to.
    fn snap_grid(self) -> SnapGrid {
        SnapGrid::new(self.division, self.meter).with_scale(self.quarters)
    }

    /// Every line inside the cycle as (fraction of the cycle, kind), its
    /// two edges as bar lines.
    fn lines(self) -> impl Iterator<Item = (f32, GridLine)> {
        let quarters = self.quarters.max(f32::EPSILON);
        grid_lines(self.meter, self.division, 0..=1)
            .map(move |(beat, kind)| (beat / quarters, kind))
            .filter(|&(phase, _)| phase < 1.0 - 1e-4)
            .chain(std::iter::once((1.0, GridLine::Bar)))
    }
}

/// This panel's real measured content size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let slot = probe_effect_slot("Wummsgeber", probe_controls());
        let grid = SnapGrid::new(4, TimeSignature::COMMON);
        draw_panel(ui, &slot, grid, 120.0)
    })
}

/// The plugin's params with their defaults, the shape's taken from
/// `wummsgeber_core` like the plugin's own.
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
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
        ("Retrigger Guard", 0.0, 100.0, 0.0),
        ("Offset", 0.0, 50.0, 0.0),
        ("Lows Only", 0.0, 1.0, 0.0),
        ("Lows Freq", 40.0, 2000.0, 150.0),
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
            stereo: None,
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
            stereo: None,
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
            stereo: None,
            newest_stamp: 300,
        };
        wave.advance(BUCKETS, &slice, reading(0.3, 300));
        assert_eq!(filled(&wave), (0..30).collect::<Vec<_>>());
        // Three more blocks, one call.
        let slice = effects::SpectrumSlice {
            pre: vec![0.5; 300],
            post: vec![1.0; 300],
            sidechain: vec![0.0; 300],
            stereo: None,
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
            stereo: None,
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
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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

    fn row(controls: &[effects::EffectControl]) -> [egui::Rect; 5] {
        headless(|ui| draw_controls_row(ui, controls, 0, None))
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
            ["Trigger", "Rate", "Timing", "Lows", "Output"].map(|title| {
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
        let margins = super::super::widgets::pane_horizontal_margins();
        for (rect, title) in rects.iter().zip(title_widths) {
            assert!(rect.width() >= title + margins, "{rect:?} vs title {title}");
        }
    }

    /// The bottom row reads Trigger, Rate, Timing, Lows, Output, left to right.
    #[test]
    fn the_panes_read_trigger_rate_timing_lows_output() {
        let ctx = crate::fonts::context();
        let controls = probe_controls();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.horizontal(|ui| draw_controls_row(ui, &controls, 0, None));
            });
        });
        let mut titles: Vec<(f32, String)> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.pos.x, t.galley.text().to_string())),
                _ => None,
            })
            .filter(|(_, text)| {
                ["TRIGGER", "RATE", "TIMING", "LOWS", "OUTPUT", "GRID"]
                    .contains(&text.to_uppercase().as_str())
            })
            .collect();
        titles.sort_by(|a, b| a.0.total_cmp(&b.0));
        let names: Vec<String> = titles.into_iter().map(|t| t.1.to_uppercase()).collect();
        assert_eq!(names, ["TRIGGER", "RATE", "TIMING", "LOWS", "OUTPUT"]);
    }

    /// With no meter beside it, the cycle view takes the panel's whole
    /// width, and the panel is as wide as its rows.
    #[test]
    fn the_panel_is_as_wide_as_its_rows_with_no_meter() {
        let slot = probe_effect_slot("Wummsgeber", probe_controls());
        let size =
            probe_frame(|ui| draw_panel(ui, &slot, SnapGrid::new(4, TimeSignature::COMMON), 120.0));
        assert_eq!(size.x, controls_row_width().max(MIN_TOP_ROW_WIDTH));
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
            draw_panel(ui, &slot, SnapGrid::new(4, TimeSignature::COMMON), 120.0);
        });
        assert_eq!(rules, 5);
    }

    #[test]
    fn every_pill_is_borderless() {
        let slot = probe_effect_slot("Wummsgeber", probe_controls());
        crate::ui::panel_probe::assert_pills_are_borderless(2 + RATE_PILLS.len() + 1, |ui| {
            draw_panel(ui, &slot, SnapGrid::new(4, TimeSignature::COMMON), 120.0);
        });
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

    /// A 1/4 cycle in 4/4 on a sixteenth grid: four steps a cycle.
    const QUARTER_CYCLE: CycleGrid = CycleGrid {
        meter: TimeSignature::new(1, 4),
        division: 4,
        quarters: 1.0,
    };

    struct Harness {
        ctx: egui::Context,
        controls: Vec<effects::EffectControl>,
        time: f64,
        /// The keyboard modifiers held through every frame.
        modifiers: egui::Modifiers,
        /// What each frame draws: the shape editor at `RECT`, or the
        /// preset strip at `STRIP`.
        view: fn(&mut egui::Ui, &ShapeControls, f32),
        /// The curve's offset, a fraction of the cycle, as the Offset
        /// param says it.
        offset: f32,
        /// What the last frame painted.
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: crate::fonts::context(),
                controls: probe_controls(),
                time: 0.0,
                modifiers: egui::Modifiers::NONE,
                view: |ui, shape, offset| {
                    draw_shape_editor(
                        ui,
                        RECT,
                        shape,
                        0,
                        QUARTER_CYCLE,
                        offset,
                        false,
                        "cycle_waveform",
                    )
                },
                offset: 0.0,
                shapes: Vec::new(),
            }
        }

        fn presets() -> Self {
            Self {
                view: |ui, shape, _| draw_preset_strip(ui, STRIP, shape, 0),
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
                    modifiers: self.modifiers,
                    ..Default::default()
                };
                let controls = &self.controls;
                let (view, offset) = (self.view, self.offset);
                let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        let shape = shape_controls(controls).unwrap();
                        view(ui, &shape, offset);
                    });
                });
                self.shapes = out.shapes;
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

    pub(super) fn press(
        button: egui::PointerButton,
        pressed: bool,
        pos: egui::Pos2,
    ) -> egui::Event {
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

    /// With Snap on, a dragged point lands on the cycle grid (a quarter
    /// of the cycle here) and its level on the value grid; Alt places it
    /// where it was dropped. Snap off (the default) places it freely too.
    #[test]
    // Alt bypasses snap only where the desktop reserves it (`controls::ALT_MOUSE_RESERVED_HERE`).
    #[cfg(target_os = "linux")]
    fn a_dragged_point_snaps_to_the_grid_unless_alt_is_held() {
        // Classic's third point, (0.21, 72), between 0.06 and 0.40.
        let from = pos_of(0.21, 72.0);
        let to = pos_of(0.31, 53.0);
        let drag = |snap: bool, modifiers: egui::Modifiers| {
            let mut h = Harness::new();
            set_snap_enabled(&h.ctx, 0, snap);
            h.modifiers = modifiers;
            h.drag(from, to);
            let p = h.points()[2];
            (p.0, p.1)
        };
        let (time, level) = drag(true, egui::Modifiers::NONE);
        assert_eq!((time, level), (0.25, 50.0), "on the grid");
        for (snap, modifiers) in [(true, egui::Modifiers::ALT), (false, egui::Modifiers::NONE)] {
            let (time, level) = drag(snap, modifiers);
            assert_near(time, 0.31, "free time");
            assert_near(level, 53.0, "free level");
        }
    }

    /// The Timing pane's Snap pill flips the panel's Snap state.
    #[test]
    fn the_snap_pill_toggles_snap() {
        let ctx = crate::fonts::context();
        // One frame of the pane; where its "Snap" label was painted.
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    draw_timing_pane(ui, &probe_controls(), 7, None, PaneSize::default());
                });
            });
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Snap" => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .expect("the Snap pill")
        };
        let at = frame(vec![]);
        assert!(!snap_enabled(&ctx, 7), "off by default");
        frame(vec![
            egui::Event::PointerMoved(at),
            press(egui::PointerButton::Primary, true, at),
        ]);
        frame(vec![press(egui::PointerButton::Primary, false, at)]);
        assert!(snap_enabled(&ctx, 7));
        assert!(!snap_enabled(&ctx, 8), "per slot");
    }

    /// The editor and the grid at `offset` of a cycle.
    fn shifted(offset: f32) -> Harness {
        Harness {
            offset,
            ..Harness::new()
        }
    }

    /// The x of every point of every line the last frame painted.
    fn painted_xs(h: &Harness) -> Vec<f32> {
        h.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Path(path) => Some(path.points.iter().map(|p| p.x)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// With a shift, the curve runs on across the canvas edge: it has line
    /// points exactly on both edges though no stored point sits there.
    #[test]
    fn a_shifted_curve_is_drawn_across_both_edges() {
        let mut h = shifted(0.3);
        h.frames(vec![]);
        let plot = RECT.shrink(PLOT_INSET);
        let xs = painted_xs(&h);
        let (lo, hi) = xs
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
        assert!((lo - plot.left()).abs() < 1e-3, "left edge {lo}");
        assert!((hi - plot.right()).abs() < 1e-3, "right edge {hi}");
        // No stored point sits on a canvas edge.
        for p in h.points().iter().skip(1).take(4) {
            let shown = shifted_phase(p.0, 0.3);
            assert!(shown > 0.0 && shown < 1.0, "{shown}");
        }
    }

    /// The grid lines ride with the curve: each moves by the offset and
    /// wraps, the two edge lines meeting at the shift.
    #[test]
    fn the_grid_lines_move_by_the_offset() {
        let shown: Vec<f32> = QUARTER_CYCLE
            .lines()
            .map(|(phase, _)| shifted_phase(phase, 0.1))
            .collect();
        let expected = [0.1, 0.35, 0.6, 0.85, 0.1];
        assert_eq!(shown.len(), expected.len());
        for (a, b) in shown.iter().zip(expected) {
            assert!((a - b).abs() < 1e-5, "{shown:?}");
        }
        let unshifted: Vec<f32> = QUARTER_CYCLE
            .lines()
            .map(|(phase, _)| shifted_phase(phase, 0.0))
            .collect();
        assert_eq!(unshifted, [0.0, 0.25, 0.5, 0.75, 1.0]);
    }

    /// With Snap on, a point dropped near a drawn (shifted) grid line is
    /// stored at that line less the offset, and draws on the line.
    #[test]
    fn a_snapped_point_lands_on_a_drawn_grid_line_and_is_stored_unshifted() {
        let mut h = shifted(0.1);
        set_snap_enabled(&h.ctx, 0, true);
        // Classic's third point, stored at 0.21, shown at 0.31.
        h.drag(pos_of(0.31, 72.0), pos_of(0.37, 50.0));
        let (time, level, _) = h.points()[2];
        assert_near(time, 0.25, "stored time: the line at 0.35 less the offset");
        assert_eq!(level, 50.0);
        let plot = RECT.shrink(PLOT_INSET);
        let x = plot.left() + shifted_phase(time, 0.1) * plot.width();
        assert!((x - pos_of(0.35, 50.0).x).abs() < 0.5);
    }

    /// A double-click on the line where it has wrapped over the edge adds
    /// a point stored at the screen phase less the offset.
    #[test]
    fn a_point_can_be_created_on_the_wrapped_part_near_the_edge() {
        for (screen, stored) in [(0.02, 0.72), (0.98, 0.68)] {
            let mut h = shifted(0.3);
            // The flat top, stored 0.40..0.96, shows from 0.70 over the edge
            // to 0.26.
            h.click(pos_of(screen, 100.0), egui::PointerButton::Primary, 2);
            let points = h.points();
            assert_eq!(points.len(), 7, "at {screen}: {points:?}");
            assert_near(points[4].0, stored, "stored time");
            assert_near(points[4].1, 100.0, "level");
        }
    }

    /// Dragging a point past the canvas edge stops at it: the pointer is
    /// held inside the canvas, and the point never leaves its stored
    /// neighbors, so the stored order never changes.
    #[test]
    fn a_point_dragged_over_the_canvas_edge_stays_between_its_neighbours() {
        let mut h = shifted(0.3);
        // Stored 0.21 shows at 0.51; drag far past the right edge.
        h.drag(pos_of(0.51, 72.0), pos_of(1.5, 72.0));
        let times: Vec<f32> = h.points().iter().map(|p| p.0).collect();
        assert_eq!(times.len(), 6);
        assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");
        assert_near(times[2], 0.395, "held against the next neighbour");
        // And over the seam (the cycle's start, shown at 0.3): the point
        // does not jump to the far neighbour.
        let mut h = shifted(0.3);
        h.drag(pos_of(0.51, 72.0), pos_of(0.29, 72.0));
        let times: Vec<f32> = h.points().iter().map(|p| p.0).collect();
        assert!(times[2] > 0.06 && times[2] < 0.40, "{times:?}");
        assert!(times[2] < 0.1, "held at the near neighbour: {times:?}");
    }

    /// The Offset knob reads its percentage, and the milliseconds when the
    /// tempo is known.
    #[test]
    fn the_offset_hover_shows_percent_and_milliseconds() {
        let ms = cycle_ms(&probe_controls(), 120.0).unwrap();
        assert_eq!(ms, 500.0, "1/4 at 120 bpm");
        assert!(offset_hover(12.5, Some(ms)).contains("12.5 % · 62 ms"));
        assert!(offset_hover(12.5, None).contains("12.5 %"));
        assert_eq!(cycle_ms(&probe_controls(), 0.0), None);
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
    fn the_wummsgeber_curve_gets_set_value() {
        let mut h = Harness::new();
        let at = pos_of(0.21, 72.0);
        // Shift flips the default scheme's delete into the point menu.
        h.modifiers = egui::Modifiers {
            shift: true,
            ..egui::Modifiers::NONE
        };
        h.click(at, egui::PointerButton::Secondary, 1);
        h.modifiers = egui::Modifiers::NONE;
        h.frames(vec![egui::Event::PointerMoved(at + egui::vec2(12.0, 14.0))]);
        h.click(at + egui::vec2(12.0, 14.0), egui::PointerButton::Primary, 1);
        h.frames(Vec::new());
        let key = |pressed| egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: Some(egui::Key::Backspace),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        h.frames(vec![key(true), key(false), key(true), key(false)]);
        h.frames(vec![egui::Event::Text("55".to_string())]);
        h.frames(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let points = h.points();
        assert_eq!(points.len(), 6, "{points:?}");
        assert_eq!(
            points[2],
            (0.21, 55.0, -0.5),
            "only the level changed: {points:?}"
        );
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

    /// The Offset hover's `·` separator must be in egui's bundled font
    /// (`StyleGuideAndTips.md` section 2).
    #[test]
    fn the_hint_separator_has_a_glyph() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |_| {});
        assert!(ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::default(), '·')));
    }

    /// Each preset's hover text key is its name, and the crate's presets are all listed.
    #[test]
    fn every_preset_has_its_hover_text_under_its_name() {
        for (preset, key) in PRESETS.iter().zip(PRESET_KEYS) {
            assert_eq!(
                key,
                format!("wummsgeber.preset.{}", preset.name.to_lowercase())
            );
        }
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
        let tap = effects::SpectrumTap::new(effects::TapLayout::Sidechain);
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
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let size = egui::vec2(400.0, CYCLE_VIEW_HEIGHT);
                draw_cycle_view(
                    ui,
                    &slot.controls,
                    slot,
                    0,
                    size,
                    AUDIO_MODE_GRID,
                    "cycle_waveform",
                    false,
                );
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
        let visuals = crate::fonts::context().global_style().visuals.clone();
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
        let drawn = waveform_scale::height(0.8);
        assert!((tallest - drawn).abs() < 0.02, "the sidechain: {tallest}");
        let unrouted = tallest_in(&fed_slot(false), backdrop_color());
        let drawn = waveform_scale::height(0.1);
        assert!((unrouted - drawn).abs() < 0.02, "the input: {unrouted}");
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

#[cfg(test)]
mod cycle_grid_tests {
    use super::*;

    fn controls(rate: f32, audio: bool) -> Vec<effects::EffectControl> {
        let c = probe_controls();
        find(&c, "Rate").unwrap().value.set(rate);
        find(&c, "Trigger Mode")
            .unwrap()
            .value
            .set(if audio { 1.0 } else { 0.0 });
        c
    }

    fn song(division: u32, num: u32, den: u32) -> SnapGrid {
        SnapGrid::new(division, TimeSignature::new(num, den))
    }

    fn lines(grid: CycleGrid) -> Vec<(f32, GridLine)> {
        grid.lines().collect()
    }

    /// Sync mode, a 1/4 cycle in 4/4 on a sixteenth grid: the edges are
    /// bar lines, the three sixteenths between are grid lines.
    #[test]
    fn a_quarter_cycle_shows_its_sixteenths() {
        let grid = CycleGrid::for_controls(&controls(2.0, false), song(4, 4, 4));
        assert_eq!(
            lines(grid),
            vec![
                (0.0, GridLine::Bar),
                (0.25, GridLine::Sub),
                (0.5, GridLine::Sub),
                (0.75, GridLine::Sub),
                (1.0, GridLine::Bar),
            ]
        );
    }

    /// A 1/1 cycle (four quarters) in 6/8: eighths as beat lines, no bar
    /// line at three quarters, since a cycle starts on its own length.
    #[test]
    fn a_whole_cycle_in_six_eight_has_eight_eighths() {
        let grid = CycleGrid::for_controls(&controls(0.0, false), song(1, 6, 8));
        let all = lines(grid);
        let beats = all.iter().filter(|(_, k)| *k == GridLine::Beat).count();
        let bars: Vec<f32> = all
            .iter()
            .filter(|(_, k)| *k == GridLine::Bar)
            .map(|(p, _)| *p)
            .collect();
        assert_eq!(beats, 7);
        assert_eq!(bars, vec![0.0, 1.0]);
    }

    /// A 1/32 cycle is shorter than a sixteenth: only its edges.
    #[test]
    fn a_cycle_shorter_than_the_grid_has_only_its_edges() {
        let grid = CycleGrid::for_controls(&controls(5.0, false), song(4, 4, 4));
        assert_eq!(
            lines(grid),
            vec![(0.0, GridLine::Bar), (1.0, GridLine::Bar)]
        );
    }

    /// Audio mode ignores the song's grid: four beats of four steps.
    #[test]
    fn audio_mode_has_sixteen_steps() {
        let grid = CycleGrid::for_controls(&controls(2.0, true), song(3, 7, 8));
        assert_eq!(grid, AUDIO_MODE_GRID);
        let all = lines(grid);
        assert_eq!(all.len(), 17);
        assert_eq!(all.iter().filter(|(_, k)| *k == GridLine::Beat).count(), 3);
    }

    /// The grid shows on the cycle view's dark ground: its lines are the
    /// Tracks lanes' greys, clearly lighter than the ground (they were the
    /// panes' near-black border colour, invisible there).
    #[test]
    fn the_grid_lines_stand_out_from_the_ground() {
        let ground = crate::theme::plugin_visuals(egui::Color32::RED).extreme_bg_color;
        let lines = cycle_grid_visuals();
        let luma = |c: egui::Color32| (u16::from(c.r()) + u16::from(c.g()) + u16::from(c.b())) / 3;
        for color in [
            lines.widgets.noninteractive.bg_stroke.color,
            lines.weak_text_color(),
        ] {
            assert!(luma(color) >= luma(ground) + 30, "{color:?} on {ground:?}");
        }
    }

    /// The snap grid is the drawn one, by the Tracks pane's rule: every
    /// bar and grid line is a snap point (a beat-unit line only where it
    /// is a grid line too, as the 6/8 eighths on a triplet grid are not),
    /// and a time between two of them lands on the nearer.
    #[test]
    fn the_shape_snaps_to_the_drawn_lines() {
        for grid in [
            CycleGrid::for_controls(&controls(2.0, false), song(4, 4, 4)),
            CycleGrid::for_controls(&controls(0.0, false), song(3, 6, 8)),
            CycleGrid::for_controls(&controls(0.0, false), song(4, 6, 8)),
            AUDIO_MODE_GRID,
        ] {
            let snap = grid.snap_grid();
            let on_grid = |phase: f32| {
                let steps = phase * grid.quarters * grid.division as f32;
                (steps - steps.round()).abs() < 1e-3
            };
            let lines: Vec<f32> = grid
                .lines()
                .filter(|&(phase, kind)| kind != GridLine::Beat || on_grid(phase))
                .map(|(p, _)| p)
                .collect();
            assert!(lines.len() > 2, "{grid:?}");
            for &line in &lines {
                assert!((crate::span_edit::snap(line, snap, true) - line).abs() < 1e-5);
            }
            for pair in lines.windows(2) {
                let near_left = pair[0] + (pair[1] - pair[0]) * 0.3;
                let snapped = crate::span_edit::snap(near_left, snap, true);
                assert!((snapped - pair[0]).abs() < 1e-5, "{grid:?} {near_left}");
            }
        }
    }
}

#[cfg(test)]
mod bottom_row_tests {
    use super::*;

    /// Every painted shape, groups flattened.
    fn flat(shapes: Vec<egui::epaint::ClippedShape>) -> Vec<egui::Shape> {
        fn walk(shape: egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(v) => v.into_iter().for_each(|s| walk(s, out)),
                other => out.push(other),
            }
        }
        let mut out = Vec::new();
        shapes.into_iter().for_each(|c| walk(c.shape, &mut out));
        out
    }

    struct Row {
        panes: [egui::Rect; 5],
        shapes: Vec<egui::Shape>,
    }

    impl Row {
        /// The centre of the text shape reading `text`.
        fn text(&self, text: &str) -> egui::Pos2 {
            self.text_shape(text).0
        }

        fn text_shape(&self, text: &str) -> (egui::Pos2, String) {
            self.shapes
                .iter()
                .find_map(|s| match s {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some((t.pos + t.galley.rect.center().to_vec2(), format!("{t:?}")))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no text {text:?}"))
        }

        /// The smallest painted rect holding `at`.
        fn face_at(&self, at: egui::Pos2) -> egui::Rect {
            self.shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r) if r.rect.contains(at) => Some(r.rect),
                    _ => None,
                })
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("a face")
        }
    }

    fn draw_row(set: &[(&str, f32)]) -> Row {
        let controls = probe_controls();
        for (name, value) in set {
            find(&controls, name).expect(name).value.set(*value);
        }
        let ctx = crate::fonts::context();
        let mut panes = None;
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
                panes = Some(
                    ui.horizontal(|ui| draw_controls_row(ui, &controls, 0, None))
                        .inner,
                );
            });
        });
        Row {
            panes: panes.unwrap(),
            shapes: flat(out.shapes),
        }
    }

    #[test]
    fn every_bottom_pane_has_one_height() {
        let row = draw_row(&[]);
        let h = row.panes[0].height();
        for pane in row.panes {
            assert!((pane.height() - h).abs() < 0.5, "{:?}", row.panes);
        }
    }

    #[test]
    fn the_rate_grid_aligns_with_the_trigger_pills() {
        let row = draw_row(&[]);
        let (sync, audio) = (row.text("Sync"), row.text("Audio"));
        let grid = [
            ["1/32", "1/16", "1/8"].map(|t| row.text(t)),
            ["1/4", "1/2", "1/1"].map(|t| row.text(t)),
        ];
        // Pill rows share a y with the Trigger pills.
        assert!((grid[0][0].y - sync.y).abs() < 0.5);
        assert!((grid[1][0].y - audio.y).abs() < 0.5);
        // Equal widths: the grid's columns sit a trigger pill's width plus the gap apart.
        let ctx = crate::fonts::context();
        let mut width = 0.0;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| width = shared_pill_width(ui));
        });
        let sync_face = row.face_at(sync);
        assert!((sync_face.width() - width).abs() < 0.5);
        for r in &grid {
            assert!(
                (r[1].x - r[0].x - width - PILL_SPACING).abs() < 0.5,
                "{r:?}"
            );
            assert!(
                (r[2].x - r[1].x - width - PILL_SPACING).abs() < 0.5,
                "{r:?}"
            );
        }
        assert!((grid[0][0].x - grid[1][0].x).abs() < 0.5);
    }

    #[test]
    fn sync_sits_above_audio_and_sensitivity_beside_audio() {
        let (sync, audio) = {
            let row = draw_row(&[]);
            (row.text("Sync"), row.text("Audio"))
        };
        assert!((sync.x - audio.x).abs() < 0.5, "same column");
        assert!(sync.y < audio.y, "Sync above Audio");
        let beside = |row: &Row| {
            let face = row.face_at(row.text("Audio"));
            row.shapes
                .iter()
                .filter(|s| {
                    let r = s.visual_bounding_rect();
                    r.min.x >= face.max.x - 0.5
                        && r.max.x <= row.panes[0].max.x
                        && r.center().y > face.min.y - 1.0
                        && r.center().y < face.max.y + 1.0
                })
                .count()
        };
        let shown = beside(&draw_row(&[("Trigger Mode", 1.0)]));
        let hidden = beside(&draw_row(&[("Trigger Mode", 0.0)]));
        assert!(
            shown > hidden,
            "the knob shows in Audio mode: {shown} {hidden}"
        );
    }

    #[test]
    fn the_offset_label_is_left_of_its_knob_and_snap_below() {
        let row = draw_row(&[]);
        let (offset, snap) = (row.text("Offset"), row.text("Snap"));
        let pane = row.panes[2];
        assert!(snap.y > offset.y, "Snap below the Offset row");
        let snap_face = row.face_at(snap);
        let knob_right = row
            .shapes
            .iter()
            .map(|s| s.visual_bounding_rect())
            .filter(|r| {
                pane.contains_rect(*r) && r.center().y < snap_face.min.y && r.min.x > offset.x
            })
            .map(|r| r.max.x)
            .fold(f32::MIN, f32::max);
        assert!(knob_right > offset.x, "the knob is right of its label");
        assert!(
            (knob_right - snap_face.max.x).abs() < 1.5,
            "knob {knob_right} vs toggle {}",
            snap_face.max.x
        );
    }

    #[test]
    fn the_freq_knob_is_inactive_while_lows_only_is_off() {
        let off = draw_row(&[("Lows Only", 0.0)]).text_shape("Freq").1;
        let on = draw_row(&[("Lows Only", 1.0)]).text_shape("Freq").1;
        assert_ne!(off, on, "the Freq label looks different while inactive");
    }
}

#[cfg(test)]
mod audio_mode_tests {
    use super::*;
    use crate::ui::panel_probe::{painted_shapes, walk};
    use wummsgeber_core::WummsgeberEngine;

    #[test]
    fn the_warning_mark_is_drawn_with_the_condition_and_not_without() {
        let plot = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(400.0, 100.0));
        let drawn = |missing: bool| {
            painted_shapes(|ui| paint_missing_source_mark(ui, plot, "mark", missing))
                .iter()
                .any(|s| {
                    let mut found = false;
                    walk(s, &mut |s| {
                        found |= matches!(s, egui::Shape::Text(t) if t.galley.text() == crate::ui::icons::WARNING);
                    });
                    found
                })
        };
        assert!(drawn(true));
        assert!(!drawn(false));
    }

    /// The panel's cycle view paints the dotted guard line (vertical 1 px weak-grey segments
    /// beyond the grid's) only in Audio mode with a Sidechain source.
    #[test]
    fn the_guard_line_is_painted_only_in_audio_with_a_source() {
        let dash = crate::fonts::context()
            .global_style()
            .visuals
            .weak_text_color();
        let dashes = |audio: f32, source: bool| {
            let controls = probe_controls();
            find(&controls, "Trigger Mode").unwrap().value.set(audio);
            let slot = probe_effect_slot("Wummsgeber", controls);
            slot.publish_sources(source.then_some(1), None);
            let shapes = painted_shapes(|ui| {
                let size = egui::vec2(400.0, CYCLE_VIEW_HEIGHT);
                draw_cycle_view(
                    ui,
                    &slot.controls,
                    &slot,
                    0,
                    size,
                    AUDIO_MODE_GRID,
                    "g",
                    true,
                );
            });
            let mut count = 0;
            for shape in &shapes {
                walk(shape, &mut |s| {
                    if let egui::Shape::LineSegment { points, stroke } = s {
                        count += usize::from(
                            points[0].x == points[1].x
                                && stroke.color == dash
                                && stroke.width == 1.0,
                        );
                    }
                });
            }
            count
        };
        let shown = dashes(1.0, true);
        assert!(shown > dashes(0.0, true) && shown > dashes(1.0, false));
    }

    /// The guard line through the panel's cycle view, real frames and a `ParamUndo`: a point
    /// sitting on the Auto line (50 %) still drags as a point, while a drag of the line from
    /// beside the curve sets the share (25 %, one undo step) and a double-click on it puts
    /// Auto back (one more).
    #[test]
    fn the_guard_line_is_dragged_and_a_double_click_sets_auto() {
        use crate::param_undo::{GestureInput, ParamUndo};
        let ctx = crate::fonts::context();
        let mut time = 0.0;
        {
            let controls = probe_controls();
            find(&controls, "Trigger Mode").unwrap().value.set(1.0);
            let slot = probe_effect_slot("Wummsgeber", controls);
            slot.publish_sources(Some(1), None);
            let guard = find(&slot.controls, "Retrigger Guard").unwrap();
            let mut undo = ParamUndo::default();
            undo.bind(&slot.controls);
            let mut origin = egui::Pos2::ZERO;
            let mut frame = |events: Vec<egui::Event>| {
                time += 0.05;
                let input = egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                crate::headless_frame::run_frame(&ctx, input, |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        origin = ui.cursor().min;
                        let gesture = GestureInput::from_ctx(ui.ctx());
                        undo.frame(&slot.controls, gesture, || {
                            let size = egui::vec2(400.0, CYCLE_VIEW_HEIGHT);
                            let grid = AUDIO_MODE_GRID;
                            draw_cycle_view(ui, &slot.controls, &slot, 0, size, grid, "g", true);
                        });
                    });
                });
                origin
            };
            let at = |origin: egui::Pos2, share: f32, y: f32| {
                origin + egui::vec2(PLOT_INSET + share * (400.0 - 2.0 * PLOT_INSET), y)
            };
            let button = |pos, pressed| {
                shape_editor_tests::press(egui::PointerButton::Primary, pressed, pos)
            };
            let origin = frame(vec![]);
            // The third point on the Auto line: a drag of it moves the point, not the guard.
            find(&slot.controls, "Shape Point 3 Time")
                .unwrap()
                .value
                .set(0.5);
            let point = shape_controls(&slot.controls).unwrap().read()[2];
            assert!((point.time_beats - 0.5).abs() < 1e-3);
            let on_point = at(
                origin,
                0.5,
                CYCLE_VIEW_HEIGHT
                    - PLOT_INSET
                    - point.value / 100.0 * (CYCLE_VIEW_HEIGHT - 2.0 * PLOT_INSET),
            );
            let up = on_point - egui::vec2(0.0, 20.0);
            for event in [
                egui::Event::PointerMoved(on_point),
                button(on_point, true),
                egui::Event::PointerMoved(up),
                button(up, false),
            ] {
                frame(vec![event]);
            }
            assert_eq!(guard.value.get(), 0.0);
            assert!(shape_controls(&slot.controls).unwrap().read()[2].value > point.value + 5.0);
            // Low on the line, far from the curve there, the guard takes the drag.
            let (auto, target) = (at(origin, 0.5, 140.0), at(origin, 0.25, 140.0));
            for event in [
                egui::Event::PointerMoved(auto),
                button(auto, true),
                egui::Event::PointerMoved(target),
                button(target, false),
            ] {
                frame(vec![event]);
            }
            assert!(
                (guard.value.get() - 25.0).abs() < 1.0,
                "{}",
                guard.value.get()
            );
            // The curve is low at the line there, so the double-click goes to its top.
            let top = at(origin, 0.25, 8.0);
            frame(vec![egui::Event::PointerMoved(top)]);
            for pressed in [true, false, true, false] {
                frame(vec![button(top, pressed)]);
            }
            assert_eq!(guard.value.get(), 0.0);
            assert!(undo.undo(&slot.controls, None) && (guard.value.get() - 25.0).abs() < 1.0);
            assert!(undo.undo(&slot.controls, None) && guard.value.get() == 0.0);
        }
    }

    /// Every level the solid (played) lines draw at screen column `x`: one per line there.
    fn drawn_levels(lines: &[Vec<egui::Pos2>], plot: egui::Rect, x: f32) -> Vec<f32> {
        let ys: Vec<f32> = lines
            .iter()
            .flat_map(|l| l.windows(2))
            .filter(|p| p[0].x <= x && x <= p[1].x && p[1].x > p[0].x)
            .map(|p| p[0].y + (p[1].y - p[0].y) * (x - p[0].x) / (p[1].x - p[0].x))
            .collect();
        assert!(!ys.is_empty(), "no played line at x {x}");
        ys.iter()
            .map(|y| (plot.bottom() - y) / plot.height() * 100.0)
            .collect()
    }

    /// In Audio mode the line drawn in full colour is the level the engine plays.
    #[test]
    fn the_played_part_of_the_curve_is_what_the_engine_applies() {
        let plot = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(400.0, 100.0));
        let value_to_y = |v: f32| plot.bottom() - v / 100.0 * plot.height();
        let full = theme::palette().waveform_selected;
        for name in ["Pump", "Swell", "Decay"] {
            let preset = PRESETS.iter().find(|p| p.name == name).unwrap();
            for offset in [0.0, 0.25] {
                let points = preset_points(preset);
                let mut lines = Vec::new();
                for shape in painted_shapes(|ui| {
                    paint_wrapped_curve(ui.painter(), plot, &points, offset, true, &value_to_y)
                }) {
                    walk(&shape, &mut |s| {
                        if let egui::Shape::Path(l) = s {
                            if l.stroke.color == egui::epaint::ColorMode::Solid(full) {
                                lines.push(l.points.clone());
                            }
                        }
                    });
                }
                for phase in [0.02, 0.2, 0.5, 0.8, 0.98] {
                    let mut engine = WummsgeberEngine::new();
                    engine.cycle_beats = 1.0;
                    engine.offset_cycles = offset;
                    engine.set_points(preset.points);
                    engine.trigger.set_params(-6.0, 0.5, 20.0, 48_000.0);
                    while engine.audio_triggered_phase() >= 1.0 {
                        engine.feed_trigger_sample(0.9);
                    }
                    engine.advance_audio_triggered(f64::from(phase));
                    let played =
                        100.0 * (1.0 + engine.audio_triggered_reduction_db() / engine.mix_db);
                    // Every full-colour line there is the played level: the last segment and
                    // the wrapped part are not among them.
                    for drawn in drawn_levels(&lines, plot, plot.left() + phase * plot.width()) {
                        assert!(
                            (played - drawn).abs() < 0.5,
                            "{name}, offset {offset}, phase {phase}: played {played}, drawn {drawn}"
                        );
                    }
                }
            }
        }
    }
}
