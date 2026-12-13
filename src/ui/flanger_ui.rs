//! Slim Flanger's editor panel: two columns. Flanger (the Style pills Clean / Bucket / Tape, the
//! live comb graph as wide as the pane with its one handle, Delay, Feedback and Low cut under it)
//! and, beside it, Sweep (Free/Sync, Rate, Depth, Envelope, Env release) over Out (Width, Mix), the two
//! together as tall as Flanger. In Tape the Feedback knob's cell holds an Invert pill (Feedback's
//! sign) and the handle moves Delay only. Built from the Chorus panel's own calls; the graph draws
//! `flanger::response`, the comb's own magnitude (the Style's low-pass in it), at the delay the
//! plugin reports (`PluginReadouts::sweep`, Delay without it), so the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;
use crate::fonts::text_breathing_room;

use super::chorus_ui::{rate_face_row, rate_look};
use super::effects_ui::face_with_knobs;
use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::parametric_eq_ui::{freq_to_x, x_to_freq};
use super::widgets::{
    button_pill, control_pill_row, indexed_pills, l_knob_column_width, label_knob_row_width,
    label_knob_row_with, large_param_knob, large_param_knob_in, ms_time_format,
    pane_horizontal_margins, panel_scroll_area, param_rate_control, pill_width_padded,
    pill_width_tight, response_graph, sync_pills, titled_pane, titled_pane_inner_width,
    widget_state_scope, GraphEdit, KnobFormat, KnobSize, ParamRateLook, PillSpec, WidgetState,
    PANEL_ROW_GAP, PERCENT_FORMAT, PILL_SPACING,
};
use crate::effects;
use crate::parameters::apply_user_edit;
use crate::texts;

const DELAY_HELP: &str = "flanger.delay";
const DEPTH_HELP: &str = "flanger.depth";
const FEEDBACK_HELP: &str = "flanger.feedback";
const LOW_CUT_HELP: &str = "flanger.low_cut";
const WIDTH_HELP: &str = "flanger.width";
const INVERT_HELP: &str = "flanger.invert";
const GRAPH_HELP: &str = "flanger.graph";
const RATE_HELP: &str = "flanger.rate";
const MIX_HELP: &str = "flanger.mix";
const ENV_HELP: &str = "flanger.env";
const ENV_RELEASE_HELP: &str = "flanger.env_release";
const STYLE_HELP: &str = "flanger.style";
/// The Style pills, in the plugin's order.
const STYLE_LABELS: [&str; 3] = ["Clean", "Bucket", "Tape"];
/// Style's value for Tape (the plugin's `STYLE_TAPE`).
const STYLE_TAPE: f32 = 2.0;

const DELAY_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 2,
    suffix: " ms",
};
/// The Low cut's lowest position (19) is Off: anything under its 20 Hz floor.
const LOW_CUT_FORMAT: KnobFormat = KnobFormat::FrequencyOff {
    off_below: flanger::LOW_CUT_RANGE_HZ.0,
};

/// The graph: fixed vertical range in dB, and its height.
const GRAPH_DB: f32 = 36.0;
pub(super) const GRAPH_HEIGHT: f32 = 90.0;
/// The picture's own rate (the Phaser's too): the notches stand at `500 / delay_ms` Hz whatever
/// the real rate is.
pub(super) const GRAPH_RATE: f32 = 48_000.0;
/// One curve point per this many pixels, and the most notch points added to them.
pub(super) const PIXELS_PER_POINT: f32 = 2.0;
const MAX_NOTCH_POINTS: usize = 64;
/// The most notch candidates looked at (those under the axis are skipped): a bound, so a
/// delay that makes the series run away can never spin.
const NOTCH_SEARCH: usize = 1024;

/// The comb's first notch for a delay of `delay_ms`, in Hz: (2n+1)fs/2D at n = 0, which is where
/// the handle sits: the first notch, a peak below zero Feedback.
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
    (mix, style): (f32, flanger::Style),
    tape: bool,
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    // The readout is signed in Tape (the wet ahead of the dry): the notch spacing takes its
    // magnitude, Tape's response its sign, since the Low cut's phase makes -D another curve.
    let signed_samples = delay_ms * GRAPH_RATE / 1000.0;
    let delay_ms = delay_ms.abs();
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
        (0..NOTCH_SEARCH)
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
            // Tape has no loop: only Feedback's sign is heard, as the wet's polarity.
            let h = if tape {
                let negative = feedback < 0.0;
                flanger::tape_response(signed_samples, negative, low_cut_hz, GRAPH_RATE, f, mix)
            } else {
                flanger::response(
                    delay_samples,
                    feedback,
                    low_cut_hz,
                    GRAPH_RATE,
                    f,
                    mix,
                    style,
                )
            };
            curve_point(rect, f, h)
        })
        .collect()
}

/// The graph's point for magnitude `h` (linear) at `f` Hz, on the fixed -36..+36 dB axis; the
/// Phaser's graph draws through it too.
pub(super) fn curve_point(rect: egui::Rect, f: f32, h: f32) -> egui::Pos2 {
    let db = 20.0 * h.max(1e-6).log10();
    let t = (db.clamp(-GRAPH_DB, GRAPH_DB) + GRAPH_DB) / (2.0 * GRAPH_DB);
    egui::pos2(freq_to_x(f, rect), rect.bottom() - t * rect.height())
}

/// The handle: first notch of Delay across, Feedback up and down (0 at the middle).
pub(crate) fn handle_pos(
    delay: &effects::EffectControl,
    feedback: &effects::EffectControl,
    rect: egui::Rect,
) -> egui::Pos2 {
    egui::pos2(
        freq_to_x(first_notch_hz(delay.value.get()), rect),
        feedback_y(feedback, rect),
    )
}

/// The handle's height for `feedback` (0 at the middle); the Phaser's handle too.
pub(super) fn feedback_y(feedback: &effects::EffectControl, rect: egui::Rect) -> f32 {
    // not a waveform height: the handle's Feedback position
    rect.center().y - feedback.value.get() / feedback.max() * rect.height() / 2.0
}

/// What the graph's edits do: a drag sets `x` (through `x_value`, from Hz) and `feedback`, a reset
/// puts both back; the Phaser's graph too.
pub(super) fn handle_edit<'a>(
    x: &'a effects::EffectControl,
    x_value: impl Fn(f32) -> f32 + 'a,
    feedback: &'a effects::EffectControl,
) -> impl FnMut(GraphEdit) + 'a {
    move |edit| match edit {
        GraphEdit::Drag { hz, height } => {
            if let Some(hz) = hz {
                apply_user_edit(x, x_value(hz).clamp(x.min(), x.max()));
            }
            if let Some(height) = height {
                let value = (height * feedback.max()).clamp(feedback.min(), feedback.max());
                apply_user_edit(feedback, value);
            }
        }
        GraphEdit::Reset => {
            apply_user_edit(x, x.default());
            apply_user_edit(feedback, feedback.default());
        }
    }
}

/// Whether the Style control reads Tape.
fn is_tape(c: &[effects::EffectControl]) -> bool {
    find(c, "Style").is_some_and(|style| style.value.get() >= STYLE_TAPE)
}

/// Draws the graph, moves Delay and Feedback by the handle's drag, resets them on a right-click
/// (Delay alone in Tape). `live_ms` is the delay the plugin
/// reports now; the curve follows it, the handle stays on Delay.
fn draw_graph(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
    size: egui::Vec2,
) {
    let (Some(delay), Some(feedback), Some(low_cut), Some(mix), Some(style)) = (
        find(c, "Delay"),
        find(c, "Feedback"),
        find(c, "Low cut"),
        find(c, "Mix"),
        find(c, "Style"),
    ) else {
        return;
    };
    let tape = is_tape(c);
    let style = if style.value.get().round() == 1.0 {
        flanger::Style::Bucket
    } else {
        flanger::Style::Clean
    };
    let low_cut_hz =
        (low_cut.value.get() >= flanger::LOW_CUT_RANGE_HZ.0).then(|| low_cut.value.get());
    // Tape has no Feedback amount to drag: the dot moves Delay only, and a reset resets only it.
    let mut edit = handle_edit(delay, |hz| 500.0 / hz, feedback);
    let edit = move |graph_edit| match (tape, graph_edit) {
        (true, GraphEdit::Drag { hz, .. }) => edit(GraphEdit::Drag { hz, height: None }),
        (true, GraphEdit::Reset) => apply_user_edit(delay, delay.default()),
        (false, graph_edit) => edit(graph_edit),
    };
    response_graph(
        ui,
        egui::Id::new((salt, "flanger_graph")),
        size,
        texts::text(GRAPH_HELP),
        |rect| handle_pos(delay, feedback, rect),
        |rect| {
            graph_points(
                live_ms.unwrap_or(delay.value.get()),
                feedback.value.get() / 100.0,
                low_cut_hz,
                (mix.value.get() / 100.0, style),
                tape,
                rect,
            )
        },
        edit,
    );
}

/// One large knob of the Sweep pane: `(param, salt key, format, help)`.
pub(super) type SweepKnob<'a> = (&'a str, &'a str, KnobFormat, &'a str);

/// Env release's travel: a time in ms from 20, like the other time knobs (the Phaser's too).
pub(super) const ENV_RELEASE_FORMAT: KnobFormat = ms_time_format(0, 20.0);

/// The graph over three columns: a row of knobs, then Rate with Free/Sync over its column in the
/// same row, and a second row of knobs under them (the Phaser's pane too). `graph` draws the
/// graph at the width given.
pub(super) fn draw_sweep_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
    (first_row, second_row): (&[SweepKnob], &[SweepKnob]),
    rate_help: &str,
    graph: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Rect {
    titled_pane(ui, "Sweep", min_height, None, |ui| {
        let column = l_knob_column_width();
        let gap = ui.spacing().item_spacing.x;
        let cols = first_row.len() as f32 + 1.0;
        graph(ui, cols * column + (cols - 1.0) * gap);
        let (Some(sync), Some(rate), Some(division)) =
            (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
        else {
            return;
        };
        ui.horizontal(|ui| {
            ui.add_space(first_row.len() as f32 * (column + gap));
            sync_pills(ui, sync, column);
        });
        let synced = sync.value.get() >= 0.5;
        let knob_row = |ui: &mut egui::Ui, row: &[SweepKnob]| {
            for &(param, key, format, help) in row {
                large_param_knob(ui, c, param, (salt, key), format, help);
            }
        };
        ui.horizontal(|ui| {
            knob_row(ui, first_row);
            let rate_salt = (salt, "rate");
            param_rate_control(ui, rate_salt, "Rate", rate, division, synced, &rate_look())
                .on_hover_text(texts::text(rate_help));
        });
        ui.horizontal(|ui| knob_row(ui, second_row));
    })
    .0
}

/// A pane of label-left small-knob rows, as wide as its widest label needs (or `min_row`, for a
/// row of pills); `add` draws the contents given the row width.
pub(super) fn draw_row_pane(
    ui: &mut egui::Ui,
    title: &str,
    (labels, min_row): (&[&str], f32),
    min_height: f32,
    add: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Rect {
    let wanted = label_knob_row_width(ui, labels, KnobSize::S).max(min_row);
    let row = titled_pane_inner_width(ui, title, wanted);
    let width = Some(row + pane_horizontal_margins());
    titled_pane(ui, title, min_height, width, |ui| add(ui, row)).0
}

/// One label-left small-knob row for `param`, labelled with its name.
pub(super) fn knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    row: f32,
    spec: (&str, (usize, &str), KnobFormat, &str),
) {
    knob_row_labelled(ui, c, row, spec.0, spec);
}

/// `knob_row` with a `label` that is not the parameter's name.
fn knob_row_labelled(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    row: f32,
    label: &str,
    (param, salt, format, help): (&str, (usize, &str), KnobFormat, &str),
) {
    if let Some(ctrl) = find(c, param) {
        let (_, response) =
            label_knob_row_with(ui, label, salt, ctrl, KnobSize::S, format, row, false);
        response.on_hover_text(texts::text(help));
    }
}

/// Where the panel drew its panes: the measuring pass reads the heights, the tests the places.
#[derive(Debug)]
struct Placed {
    flanger: egui::Rect,
    sweep: egui::Rect,
    out: egui::Rect,
}

/// The Feedback knob's cell: the knob, or in Tape (no Feedback amount) an Invert pill on the same
/// cell, which flips Feedback's sign: its magnitude stays, and from 0 the sign alone cannot show,
/// so a 1 % magnitude is the least that takes the new sign.
fn feedback_cell(ui: &mut egui::Ui, c: &[effects::EffectControl], (salt, column): (usize, f32)) {
    let knob = |ui: &mut egui::Ui, salt: (usize, &str)| {
        large_param_knob_in(
            ui,
            c,
            "Feedback",
            salt,
            PERCENT_FORMAT,
            FEEDBACK_HELP,
            column,
        )
    };
    let feedback = find(c, "Feedback").filter(|_| is_tape(c));
    let Some(feedback) = feedback else {
        return knob(ui, (salt, "feedback"));
    };
    // The knob drawn unseen gives the cell its size, so the pane is one size in every Style.
    let mut unseen = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ui.available_rect_before_wrap())
            .layout(*ui.layout())
            .invisible(),
    );
    knob(&mut unseen, (salt, "feedback_cell"));
    let (cell, _) = ui.allocate_exact_size(unseen.min_rect().size(), egui::Sense::hover());
    let negative = feedback.value.get() < 0.0;
    let width = pill_width_tight(ui, &["Invert"]);
    let mut at = ui.new_child(
        egui::UiBuilder::new()
            // The knob is the cell's last element: the pill sits on the knobs' centre line.
            .max_rect(cell.with_min_y(cell.bottom() - KnobSize::L.px()))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    at.add_space((cell.width() - width) / 2.0);
    let pill = button_pill(&mut at, "Invert", negative, width);
    if pill.on_hover_text(texts::text(INVERT_HELP)).clicked() {
        let magnitude = feedback.value.get().abs();
        let flipped = if negative {
            magnitude
        } else {
            -magnitude.max(1.0)
        };
        apply_user_edit(feedback, flipped);
    }
}

/// The Flanger pane: the Style pills, the graph as wide as the pane (three large-knob columns),
/// Delay, Feedback and Low cut under it.
fn draw_flanger_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (salt, live_ms): (usize, Option<f32>),
    min_height: f32,
) -> egui::Rect {
    // The knob columns are as wide as the widest label needs, so "Feedback" stays on one line.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let column = pill_width_padded(
        ui,
        &["Delay", "Feedback", "Low cut"],
        &font,
        text_breathing_room(ui.ctx(), &font),
        l_knob_column_width(),
    );
    let inner = 3.0 * column + 2.0 * ui.spacing().item_spacing.x;
    titled_pane(
        ui,
        "Flanger",
        min_height,
        Some(inner + pane_horizontal_margins()),
        |ui| {
            style_pills(ui, c, (&STYLE_LABELS, STYLE_HELP), inner);
            draw_graph(ui, c, salt, live_ms, egui::vec2(inner, GRAPH_HEIGHT));
            ui.horizontal(|ui| {
                let (delay, low_cut) = ((salt, "delay"), (salt, "lowcut"));
                large_param_knob_in(ui, c, "Delay", delay, DELAY_FORMAT, DELAY_HELP, column);
                feedback_cell(ui, c, (salt, column));
                let format = LOW_CUT_FORMAT;
                large_param_knob_in(ui, c, "Low cut", low_cut, format, LOW_CUT_HELP, column);
            });
        },
    )
    .0
}

/// The right column: Sweep over Out, both `inner` wide; `out_min` the Out pane's least height.
fn draw_sweep_over_out(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    out_min: f32,
) -> (egui::Rect, egui::Rect) {
    let column = l_knob_column_width();
    let rows = ["Envelope", "Env release", "Width", "Mix"];
    let wanted = (2.0 * column + ui.spacing().item_spacing.x).max(label_knob_row_width(
        ui,
        &rows,
        KnobSize::S,
    ));
    let inner = titled_pane_inner_width(ui, "Sweep", wanted);
    let (Some(sync), Some(rate), Some(division)) =
        (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
    else {
        return (egui::Rect::NOTHING, egui::Rect::NOTHING);
    };
    let (sweep, ()) = titled_pane(
        ui,
        "Sweep",
        0.0,
        Some(inner + pane_horizontal_margins()),
        |ui| {
            sync_pills(ui, sync, inner);
            ui.horizontal(|ui| {
                let synced = sync.value.get() >= 0.5;
                let rate_salt = (salt, "rate");
                let look = ParamRateLook {
                    readout: false,
                    ..rate_look()
                };
                param_rate_control(ui, rate_salt, "Rate", rate, division, synced, &look)
                    .on_hover_text(texts::text(RATE_HELP));
                large_param_knob(ui, c, "Depth", (salt, "depth"), PERCENT_FORMAT, DEPTH_HELP);
            });
            // Env does not move Tape's sweep (`crates/flanger`'s `read_cell`).
            let state = WidgetState::active_if(!is_tape(c));
            widget_state_scope(ui, state, |ui| {
                let env = ("Env", (salt, "env"), PERCENT_FORMAT, ENV_HELP);
                knob_row_labelled(ui, c, inner, "Envelope", env);
                let release = (
                    "Env release",
                    (salt, "env_release"),
                    ENV_RELEASE_FORMAT,
                    ENV_RELEASE_HELP,
                );
                knob_row(ui, c, inner, release);
            });
        },
    );
    let out = draw_row_pane(ui, "Out", (&["Width", "Mix"], inner), out_min, |ui, row| {
        let width = ("Width", (salt, "width"), PERCENT_FORMAT, WIDTH_HELP);
        knob_row(ui, c, row, width);
        knob_row(ui, c, row, ("Mix", (salt, "mix"), PERCENT_FORMAT, MIX_HELP));
    });
    (sweep, out)
}

/// Both columns: Flanger at `min_height`, Sweep over Out beside it, Out at least `out_min`.
fn draw_columns(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    state: (usize, Option<f32>),
    (min_height, out_min): (f32, f32),
) -> Placed {
    ui.horizontal_top(|ui| {
        let flanger = draw_flanger_pane(ui, c, state, min_height);
        let (sweep, out) = ui
            .vertical(|ui| draw_sweep_over_out(ui, c, state.0, out_min))
            .inner;
        Placed {
            flanger,
            sweep,
            out,
        }
    })
    .inner
}

/// The Style choice as one row of equal pills `row` wide (the Flanger's and the Phaser's):
/// `labels` in the plugin's order, each with the hover text `help`.
pub(super) fn style_pills(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (labels, help): (&[&str], &str),
    row: f32,
) {
    let Some(style) = find(c, "Style") else {
        return;
    };
    let count = labels.len() as f32;
    let width = (row - (count - 1.0) * PILL_SPACING) / count;
    let help = texts::text(help);
    let pills: Vec<PillSpec> = indexed_pills(labels)
        .into_iter()
        .map(|pill| pill.with_hover(help))
        .collect();
    control_pill_row(ui, style, &pills, width, PILL_SPACING);
}

/// The width the Style pills need, equal and `PILL_SPACING` apart (`style_pills`'s row, at least).
pub(super) fn style_pills_width(ui: &egui::Ui, labels: &[&str]) -> f32 {
    let count = labels.len() as f32;
    count * pill_width_tight(ui, labels) + (count - 1.0) * PILL_SPACING
}

/// What the plugin reports now (the delay here, Hz for the Phaser). A sleeping or bypassed effect
/// reports a stale value: `None` then (draw at the knob, no repaints); while `Some`, the picture
/// moves with the sweep.
pub(super) fn live_sweep(ui: &egui::Ui, slot: &effects::EffectSlot) -> Option<f32> {
    let live = slot
        .readouts
        .sweep()
        .filter(|_| !slot.readouts.is_asleep() && !slot.passes_dry());
    if live.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    live
}

/// The slot's embedded face: the live comb graph at the left, four of the panel's knobs at the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let salt = Arc::as_ptr(slot) as usize;
    let square =
        |ui: &mut egui::Ui, side| draw_graph(ui, &slot.controls, salt, live_sweep(ui, slot), side);
    let knobs = [
        rate_face_row(&slot.controls),
        ("Depth", "DEP", PERCENT_FORMAT),
        ("Low cut", "LOW", LOW_CUT_FORMAT),
        ("Width", "WID", PERCENT_FORMAT),
    ];
    face_with_knobs(ui, salt, &slot.controls, square, knobs, |_| false);
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let live_ms = live_sweep(ui, slot);
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize, live_ms).0
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`: the content size and
/// where the parts went. An invisible pass finds the natural heights, then the columns are drawn
/// at one height, Out taking what Sweep leaves.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
) -> (egui::Vec2, Placed) {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let mut probe = invisible_probe(ui, "flanger_probe");
    let probe_state = (salt.wrapping_add(PROBE_SALT), None);
    let natural = draw_columns(&mut probe, &probe_controls(), probe_state, (0.0, 0.0));
    let right = natural.sweep.height() + PANEL_ROW_GAP + natural.out.height();
    let height = natural.flanger.height().max(right);
    let out_min = height - PANEL_ROW_GAP - natural.sweep.height();
    let mut placed = None;
    let area = panel_scroll_area().show(ui, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        placed = Some(draw_columns(ui, c, (salt, live_ms), (height, out_min)));
    });
    (area.content_size, placed.expect("the scroll area draws"))
}

/// One control per name this panel looks up, with the plugin's ranges and defaults; the fixture
/// for `measure_panel_size` and the tests.
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Delay", 0.1, 15.0, 2.0),
        ("Depth", 0.0, 100.0, 60.0),
        ("Rate", 0.02, 10.0, 0.25),
        ("Sync", 0.0, 1.0, 0.0),
        ("Rate Division", 0.0, 14.0, 2.0),
        ("Feedback", -95.0, 95.0, 50.0),
        ("Low cut", 19.0, 1000.0, 100.0),
        ("Width", 0.0, 100.0, 50.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Env", -100.0, 100.0, 0.0),
        ("Env release", 20.0, 2000.0, 250.0),
        ("Style", 0.0, 2.0, 0.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Delay" => Some(DELAY_FORMAT),
        "Rate" => Some(rate_look().free_format),
        "Low cut" => Some(LOW_CUT_FORMAT),
        "Env release" => Some(ENV_RELEASE_FORMAT),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly against `probe_controls` and cached;
/// the effect editor's default size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| draw_panel_contents(ui, &probe_controls(), 1, None).0)
}

#[cfg(test)]
mod tests;
