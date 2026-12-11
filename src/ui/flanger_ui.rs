//! Slim Flanger's editor panel: one row of three panes in signal order, Sweep (the live comb graph
//! with one handle, Manual, Depth and Rate over its Free/Sync pills), Feedback (Feedback and Low
//! cut) and Out (Width, the Tape pill, Mix). Built from the Chorus panel's own calls; the graph
//! draws `flanger::response`, the comb's own magnitude, at the delay the plugin reports
//! (`PluginReadouts::sweep_ms`, Manual without it), so the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::chorus_ui::RATE_FORMAT;
use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::parametric_eq_ui::{draw_freq_grid, freq_to_x, x_to_freq};
use super::widgets::{
    drag_axis_value, drag_point_2d, fine_scale, l_knob_column_width, label_knob_row_width,
    label_knob_row_with, labeled_knob_control_sized, mark_right_click_taken,
    pane_horizontal_margins, panel_scroll_area, param_rate_control, pill_width_tight, sync_pills,
    titled_pane, titled_pane_inner_width, toggle_pill, KnobFormat, KnobSize, ParamRateLook,
    L_KNOB_COLUMN_FACTOR, PANEL_ROW_GAP, PERCENT_FORMAT,
};
use crate::effects;
use crate::parameters::apply_user_edit;
use crate::{texts, theme};

const MANUAL_HELP: &str = "flanger.manual";
const DEPTH_HELP: &str = "flanger.depth";
const FEEDBACK_HELP: &str = "flanger.feedback";
const LOW_CUT_HELP: &str = "flanger.low_cut";
const WIDTH_HELP: &str = "flanger.width";
const TAPE_HELP: &str = "flanger.tape";
const GRAPH_HELP: &str = "flanger.graph";
const RATE_HELP: &str = "chorus.rate";
const MIX_HELP: &str = "chorus.mix";

const MANUAL_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 2,
    suffix: " ms",
};
/// The Low cut's lowest position (19) is Off: anything under its 20 Hz floor.
const LOW_CUT_FORMAT: KnobFormat = KnobFormat::FrequencyOff {
    off_below: flanger::LOW_CUT_RANGE_HZ.0,
};

/// The graph: fixed vertical range in dB, its height, and the handle's grab radius.
const GRAPH_DB: f32 = 36.0;
const GRAPH_HEIGHT: f32 = 90.0;
const HANDLE_RADIUS: f32 = 4.0;
const HANDLE_GRAB: f32 = 14.0;
/// The picture's own rate: the notches stand at `500 / delay_ms` Hz whatever the real rate is.
const GRAPH_RATE: f32 = 48_000.0;
/// One curve point per this many pixels, and the most notch points added to them.
const PIXELS_PER_POINT: f32 = 2.0;
const MAX_NOTCH_POINTS: usize = 64;
const FEEDBACK_MAX_PERCENT: f32 = 95.0;

/// The panes left to right: the order the plugin processes the signal.
#[derive(Clone, Copy)]
enum Pane {
    Sweep,
    Feedback,
    Out,
}
const PANE_ORDER: [Pane; 3] = [Pane::Sweep, Pane::Feedback, Pane::Out];

/// What the graph draws and the handle sits on, from the controls.
struct Comb {
    manual_ms: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
}

impl Comb {
    fn of(c: &[effects::EffectControl]) -> Option<Self> {
        let value = |name| find(c, name).map(|ctrl| ctrl.value.get());
        let low_cut = value("Low cut")?;
        Some(Self {
            manual_ms: value("Manual")?,
            feedback: value("Feedback")? / 100.0,
            low_cut_hz: (low_cut >= flanger::LOW_CUT_RANGE_HZ.0).then_some(low_cut),
        })
    }
}

/// The comb's first notch for a delay of `delay_ms`, in Hz: (2n+1)fs/2D at n = 0, which is where
/// the handle sits whatever the sign of Feedback.
fn first_notch_hz(delay_ms: f32) -> f32 {
    500.0 / delay_ms
}

/// The curve of |H| in dB at `delay_ms`: a point per `PIXELS_PER_POINT` in log frequency plus the
/// exact notch frequencies (g >= 0 at (2n+1)fs/2D, g < 0 at n fs/D), so each notch is drawn at its
/// true depth.
fn graph_points(
    delay_ms: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    let (lo, hi) = (
        super::parametric_eq_ui::FREQ_MIN_HZ,
        super::parametric_eq_ui::FREQ_MAX_HZ,
    );
    let steps = (rect.width() / PIXELS_PER_POINT).max(2.0) as usize;
    let mut freqs: Vec<f32> = (0..=steps)
        .map(|i| x_to_freq(rect.left() + rect.width() * i as f32 / steps as f32, rect))
        .collect();
    let spacing = 1000.0 / delay_ms;
    let (first, step) = if feedback >= 0.0 {
        (spacing / 2.0, spacing)
    } else {
        (spacing, spacing)
    };
    freqs.extend(
        (0..)
            .map(|n| first + n as f32 * step)
            .skip_while(|f| *f < lo)
            .take_while(|f| *f <= hi)
            .take(MAX_NOTCH_POINTS),
    );
    freqs.sort_by(f32::total_cmp);
    let delay_samples = delay_ms * GRAPH_RATE / 1000.0;
    freqs
        .into_iter()
        .map(|f| {
            let h = flanger::response(delay_samples, feedback, low_cut_hz, GRAPH_RATE, f);
            let db = 20.0 * h.max(1e-6).log10();
            let t = (db.clamp(-GRAPH_DB, GRAPH_DB) + GRAPH_DB) / (2.0 * GRAPH_DB);
            egui::pos2(freq_to_x(f, rect), rect.bottom() - t * rect.height())
        })
        .collect()
}

/// The handle: first notch of Manual across, Feedback up and down (0 at the middle).
fn handle_pos(manual_ms: f32, feedback_percent: f32, rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        freq_to_x(first_notch_hz(manual_ms), rect),
        // not a waveform height: the handle's Feedback position
        rect.center().y - feedback_percent / FEEDBACK_MAX_PERCENT * rect.height() / 2.0,
    )
}

/// Draws the graph, moves Manual and Feedback by the handle's drag, resets both on a right-click.
/// `live_ms` is the delay the plugin reports now; the curve follows it, the handle stays on Manual.
fn draw_graph(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
    width: f32,
) {
    let (Some(comb), Some(manual), Some(feedback)) =
        (Comb::of(c), find(c, "Manual"), find(c, "Feedback"))
    else {
        return;
    };
    let response = ui
        .allocate_response(
            egui::vec2(width, GRAPH_HEIGHT),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(texts::text(GRAPH_HELP));
    let rect = response.rect;
    let handle = handle_pos(comb.manual_ms, feedback.value.get(), rect);
    let grabbed = drag_point_2d(
        ui,
        egui::Id::new((salt, "flanger_graph")),
        rect,
        HANDLE_GRAB,
        std::iter::once(((), handle)),
    );
    if grabbed.is_some() && response.dragged_by(egui::PointerButton::Primary) {
        let delta = response.drag_delta() * fine_scale(ui);
        let x = drag_axis_value(handle.x, delta.x, rect.left()..=rect.right(), |sx| {
            x_to_freq(sx, rect)
        });
        let y = drag_axis_value(handle.y, delta.y, rect.top()..=rect.bottom(), |sy| sy);
        let (min, max) = (manual.min(), manual.max());
        apply_user_edit(manual, (500.0 / x).clamp(min, max));
        let fraction = (rect.center().y - y) / (rect.height() / 2.0);
        apply_user_edit(
            feedback,
            (fraction * FEEDBACK_MAX_PERCENT).clamp(feedback.min(), feedback.max()),
        );
    }
    if response.secondary_clicked() {
        mark_right_click_taken(ui.ctx());
        apply_user_edit(manual, manual.default());
        apply_user_edit(feedback, feedback.default());
    }

    let visuals = ui.visuals().clone();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    draw_freq_grid(&painter, rect, &visuals, false);
    let points = graph_points(
        live_ms.unwrap_or(comb.manual_ms),
        comb.feedback,
        comb.low_cut_hz,
        rect,
    );
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(2.0_f32, theme::palette().clip_fill), // line, not a border: the response curve
    ));
    let handle = handle_pos(comb.manual_ms, feedback.value.get(), rect);
    painter.circle_filled(handle, HANDLE_RADIUS, theme::palette().clip_fill);
    painter.circle_stroke(
        handle,
        HANDLE_RADIUS,
        egui::Stroke::new(theme::BORDER_WIDTH, visuals.strong_text_color()),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(
            theme::BORDER_WIDTH,
            visuals.weak_text_color().gamma_multiply(0.5),
        ),
        egui::StrokeKind::Inside,
    );
}

/// A large knob under its label, hover `help`.
fn large_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (param, salt, format, help): (&str, (usize, &str), KnobFormat, &str),
) {
    if let Some(ctrl) = find(c, param) {
        labeled_knob_control_sized(
            ui,
            param,
            salt,
            ctrl,
            KnobSize::L,
            format,
            L_KNOB_COLUMN_FACTOR,
        )
        .on_hover_text(texts::text(help));
    }
}

/// The graph over three columns: Manual, Depth and Rate, with Free/Sync over the Rate column.
fn draw_sweep_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Sweep", min_height, None, |ui| {
        let column = l_knob_column_width();
        let gap = ui.spacing().item_spacing.x;
        draw_graph(ui, c, salt, live_ms, 3.0 * column + 2.0 * gap);
        let (Some(sync), Some(rate), Some(division)) =
            (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
        else {
            return;
        };
        ui.horizontal(|ui| {
            ui.add_space(2.0 * (column + gap));
            sync_pills(ui, sync, column);
        });
        let synced = sync.value.get() >= 0.5;
        ui.horizontal(|ui| {
            large_knob(
                ui,
                c,
                ("Manual", (salt, "manual"), MANUAL_FORMAT, MANUAL_HELP),
            );
            large_knob(
                ui,
                c,
                ("Depth", (salt, "depth"), PERCENT_FORMAT, DEPTH_HELP),
            );
            let look = ParamRateLook {
                labels: note_values::CHORUS_LABELS,
                free_format: RATE_FORMAT,
                free_readout: |hz| format!("{hz:.2} Hz"),
                size: KnobSize::L,
                column_width: column,
            };
            param_rate_control(ui, (salt, "rate"), "Rate", rate, division, synced, &look)
                .on_hover_text(texts::text(RATE_HELP));
        });
    })
    .0
}

/// A pane of label-left small-knob rows, as wide as its widest label needs; `add` draws the
/// contents given the row width.
fn draw_row_pane(
    ui: &mut egui::Ui,
    title: &str,
    labels: &[&str],
    min_height: f32,
    add: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Rect {
    let row = titled_pane_inner_width(ui, title, label_knob_row_width(ui, labels, KnobSize::S));
    let width = Some(row + pane_horizontal_margins());
    titled_pane(ui, title, min_height, width, |ui| add(ui, row)).0
}

/// One label-left small-knob row for `param`.
fn knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    row: f32,
    (param, salt, format, help): (&str, (usize, &str), KnobFormat, &str),
) {
    if let Some(ctrl) = find(c, param) {
        let (_, response) =
            label_knob_row_with(ui, param, salt, ctrl, KnobSize::S, format, row, false);
        response.on_hover_text(texts::text(help));
    }
}

fn draw_feedback_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_row_pane(
        ui,
        "Feedback",
        &["Feedback", "Low cut"],
        min_height,
        |ui, row| {
            knob_row(
                ui,
                c,
                row,
                (
                    "Feedback",
                    (salt, "feedback"),
                    PERCENT_FORMAT,
                    FEEDBACK_HELP,
                ),
            );
            knob_row(
                ui,
                c,
                row,
                ("Low cut", (salt, "lowcut"), LOW_CUT_FORMAT, LOW_CUT_HELP),
            );
        },
    )
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_row_pane(ui, "Out", &["Width", "Mix"], min_height, |ui, row| {
        knob_row(
            ui,
            c,
            row,
            ("Width", (salt, "width"), PERCENT_FORMAT, WIDTH_HELP),
        );
        if let Some(tape) = find(c, "Tape") {
            toggle_pill(ui, tape, "Tape", pill_width_tight(ui, &["Tape"]))
                .on_hover_text(texts::text(TAPE_HELP));
        }
        knob_row(ui, c, row, ("Mix", (salt, "mix"), PERCENT_FORMAT, MIX_HELP));
    })
}

/// Draws `pane` at `min_height`; returns its rect.
fn draw_pane(
    ui: &mut egui::Ui,
    pane: Pane,
    c: &[effects::EffectControl],
    (salt, live_ms): (usize, Option<f32>),
    min_height: f32,
) -> egui::Rect {
    match pane {
        Pane::Sweep => draw_sweep_pane(ui, c, salt, live_ms, min_height),
        Pane::Feedback => draw_feedback_pane(ui, c, salt, min_height),
        Pane::Out => draw_out_pane(ui, c, salt, min_height),
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let live_ms = slot.readouts.sweep_ms();
    if live_ms.is_some() {
        // The comb moves with the sweep.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize, live_ms)
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let probe_c = probe_controls();
    let height = PANE_ORDER
        .into_iter()
        .map(|pane| {
            let mut probe = invisible_probe(ui, "flanger_probe");
            let probe_state = (salt.wrapping_add(PROBE_SALT), None);
            draw_pane(&mut probe, pane, &probe_c, probe_state, 0.0).height()
        })
        .fold(0.0, f32::max);
    panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                for pane in PANE_ORDER {
                    draw_pane(ui, pane, c, (salt, live_ms), height);
                }
            });
        })
        .content_size
}

/// One control per name this panel looks up, with the plugin's ranges and defaults; the fixture
/// for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Manual", 0.1, 15.0, 2.0),
        ("Depth", 0.0, 100.0, 60.0),
        ("Rate", 0.02, 10.0, 0.25),
        ("Sync", 0.0, 1.0, 0.0),
        ("Rate Division", 0.0, 14.0, 2.0),
        ("Feedback", -95.0, 95.0, 50.0),
        ("Low cut", 19.0, 1000.0, 100.0),
        ("Width", 0.0, 100.0, 50.0),
        ("Tape", 0.0, 1.0, 0.0),
        ("Mix", 0.0, 100.0, 50.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Manual" => Some(MANUAL_FORMAT),
        "Rate" => Some(RATE_FORMAT),
        "Low cut" => Some(LOW_CUT_FORMAT),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly against `probe_controls` and cached;
/// the effect editor's default size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| draw_panel_contents(ui, &probe_controls(), 1, None))
}

#[cfg(test)]
mod tests;
