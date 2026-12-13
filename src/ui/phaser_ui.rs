//! Slim Phaser's editor panel, the Flanger's way: one row of three panes in signal order, Sweep
//! (the response graph with one handle, Centre and Feedback, and the Stages bar under it, over
//! Depth and Rate with Free/Sync, then Env and Env release), Notches (Centre, Feedback, the
//! Clean / Vintage Style pills) and Out (Width, Mix). The graph
//! draws `phaser::response` at the frequency the plugin reports (`PluginReadouts::sweep`, Hz
//! here; Centre without it), so the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::effects::find_control as find;

use super::chorus_ui::{rate_face_row, rate_look};
use super::effects_ui::face_with_knobs;
use super::flanger_ui::{
    curve_point, draw_row_pane, draw_sweep_pane, feedback_y, handle_edit, knob_row, live_sweep,
    style_pills, style_pills_width, ENV_RELEASE_FORMAT, GRAPH_HEIGHT, GRAPH_RATE, PIXELS_PER_POINT,
};
use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::parametric_eq_ui::{freq_to_x, x_to_freq};
use super::widgets::{
    control_pill_scrollbar, panel_scroll_area, response_graph, KnobFormat, ScrollAxis, ScrollSteps,
    PANEL_ROW_GAP, PERCENT_FORMAT, SCROLLBAR_THICKNESS,
};
use crate::texts;

const CENTRE_HELP: &str = "phaser.centre";
const DEPTH_HELP: &str = "phaser.depth";
const RATE_HELP: &str = "phaser.rate";
const STAGES_HELP: &str = "phaser.stages";
const FEEDBACK_HELP: &str = "phaser.feedback";
const WIDTH_HELP: &str = "phaser.width";
const MIX_HELP: &str = "phaser.mix";
const GRAPH_HELP: &str = "phaser.graph";
const ENV_HELP: &str = "phaser.env";
const ENV_RELEASE_HELP: &str = "phaser.env_release";
const STYLE_HELP: &str = "phaser.style";
/// The Style pills, in the plugin's order.
const STYLE_LABELS: [&str; 2] = ["Clean", "Vintage"];

const CENTRE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " Hz",
};
/// The Stages bar's steps: index `i` is `2 (i + 1)` stages.
const STAGE_LABELS: [&str; 6] = ["2", "4", "6", "8", "10", "12"];

/// The panes left to right: the order the plugin processes the signal.
#[derive(Clone, Copy)]
enum Pane {
    Sweep,
    Notches,
    Out,
}
const PANE_ORDER: [Pane; 3] = [Pane::Sweep, Pane::Notches, Pane::Out];

/// The curve of |H| at `live_hz`: a point per `PIXELS_PER_POINT` in log frequency.
fn graph_points(
    live_hz: f32,
    stages: usize,
    feedback: f32,
    (mix, style): (f32, phaser::Style),
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    let steps = (rect.width() / PIXELS_PER_POINT).max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let f = x_to_freq(rect.left() + rect.width() * i as f32 / steps as f32, rect);
            curve_point(
                rect,
                f,
                phaser::response(live_hz, stages, feedback, GRAPH_RATE, f, mix, style),
            )
        })
        .collect()
}

/// The handle: Centre across, Feedback up and down (0 at the middle).
fn handle_pos(
    centre: &effects::EffectControl,
    feedback: &effects::EffectControl,
    rect: egui::Rect,
) -> egui::Pos2 {
    egui::pos2(
        freq_to_x(centre.value.get(), rect),
        feedback_y(feedback, rect),
    )
}

/// Draws the graph, moves Centre and Feedback by the handle's drag, resets both on a right-click,
/// and the Stages bar under it. `live_hz` is the frequency the plugin reports now; the curve
/// follows it, the handle stays on Centre.
fn draw_graph(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
    size: egui::Vec2,
) {
    let (Some(centre), Some(feedback), Some(stages), Some(mix), Some(style)) = (
        find(c, "Centre"),
        find(c, "Feedback"),
        find(c, "Stages"),
        find(c, "Mix"),
        find(c, "Style"),
    ) else {
        return;
    };
    let style = if style.value.get() >= 0.5 {
        phaser::Style::Vintage
    } else {
        phaser::Style::Clean
    };
    response_graph(
        ui,
        egui::Id::new((salt, "phaser_graph")),
        size,
        texts::text(GRAPH_HELP),
        |rect| handle_pos(centre, feedback, rect),
        |rect| {
            graph_points(
                live_hz.unwrap_or(centre.value.get()),
                2 * (stages.value.get().round() as usize + 1),
                feedback.value.get() / 100.0,
                (mix.value.get() / 100.0, style),
                rect,
            )
        },
        handle_edit(centre, |hz| hz, feedback),
    );
}

/// The Stages bar under the graph (the panel only); its gap to the graph is the pane's item
/// spacing.
fn draw_stages_bar(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, width: f32) {
    let Some(stages) = find(c, "Stages") else {
        return;
    };
    let size = egui::vec2(width, SCROLLBAR_THICKNESS);
    let (bar, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let id = egui::Id::new((salt, "stages"));
    let steps = ScrollSteps::Stepped(&STAGE_LABELS);
    control_pill_scrollbar(ui, id, bar, stages, ScrollAxis::Horizontal, steps, |_| {
        String::new()
    })
    .on_hover_text(texts::text(STAGES_HELP));
}

fn draw_notches_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    let labels = (
        &["Centre", "Feedback"][..],
        style_pills_width(ui, &STYLE_LABELS),
    );
    draw_row_pane(ui, "Notches", labels, min_height, |ui, row| {
        let centre = ("Centre", (salt, "centre"), CENTRE_FORMAT, CENTRE_HELP);
        knob_row(ui, c, row, centre);
        let feedback = (
            "Feedback",
            (salt, "feedback"),
            PERCENT_FORMAT,
            FEEDBACK_HELP,
        );
        knob_row(ui, c, row, feedback);
        style_pills(ui, c, (&STYLE_LABELS, STYLE_HELP), row);
    })
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    let labels = (&["Width", "Mix"][..], 0.0);
    draw_row_pane(ui, "Out", labels, min_height, |ui, row| {
        let width = ("Width", (salt, "width"), PERCENT_FORMAT, WIDTH_HELP);
        knob_row(ui, c, row, width);
        knob_row(ui, c, row, ("Mix", (salt, "mix"), PERCENT_FORMAT, MIX_HELP));
    })
}

/// Draws `pane` at `min_height`; returns its rect.
fn draw_pane(
    ui: &mut egui::Ui,
    pane: Pane,
    c: &[effects::EffectControl],
    (salt, live_hz): (usize, Option<f32>),
    min_height: f32,
) -> egui::Rect {
    match pane {
        Pane::Sweep => {
            let first = [("Depth", "depth", PERCENT_FORMAT, DEPTH_HELP)];
            let second = [
                ("Env", "env", PERCENT_FORMAT, ENV_HELP),
                (
                    "Env release",
                    "env_release",
                    ENV_RELEASE_FORMAT,
                    ENV_RELEASE_HELP,
                ),
            ];
            let rows = (&first[..], &second[..]);
            draw_sweep_pane(ui, c, salt, min_height, rows, RATE_HELP, |ui, width| {
                draw_graph(ui, c, salt, live_hz, egui::vec2(width, GRAPH_HEIGHT));
                draw_stages_bar(ui, c, salt, width);
            })
        }
        Pane::Notches => draw_notches_pane(ui, c, salt, min_height),
        Pane::Out => draw_out_pane(ui, c, salt, min_height),
    }
}

/// The face's knobs: param, label, format (the panel's own).
fn face_knobs(c: &[effects::EffectControl]) -> [(&'static str, &'static str, KnobFormat); 4] {
    [
        rate_face_row(c),
        ("Depth", "DEP", PERCENT_FORMAT),
        ("Stages", "STG", KnobFormat::StepLabels(&STAGE_LABELS)),
        ("Width", "WID", PERCENT_FORMAT),
    ]
}

/// The slot's embedded face: the live response graph at the left, four of the panel's knobs at
/// the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let salt = Arc::as_ptr(slot) as usize;
    let square =
        |ui: &mut egui::Ui, side| draw_graph(ui, &slot.controls, salt, live_sweep(ui, slot), side);
    let knobs = face_knobs(&slot.controls);
    face_with_knobs(ui, salt, &slot.controls, square, knobs, |_| false);
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let live_hz = live_sweep(ui, slot);
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize, live_hz)
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let probe_c = probe_controls();
    let height = PANE_ORDER
        .into_iter()
        .map(|pane| {
            let mut probe = invisible_probe(ui, "phaser_probe");
            let probe_state = (salt.wrapping_add(PROBE_SALT), None);
            draw_pane(&mut probe, pane, &probe_c, probe_state, 0.0).height()
        })
        .fold(0.0, f32::max);
    panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                for pane in PANE_ORDER {
                    draw_pane(ui, pane, c, (salt, live_hz), height);
                }
            });
        })
        .content_size
}

/// One control per name this panel looks up, with the plugin's ranges and defaults; the fixture
/// for `measure_panel_size` and the tests.
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Centre", 50.0, 8000.0, 700.0),
        ("Depth", 0.0, 100.0, 60.0),
        ("Rate", 0.02, 10.0, 0.5),
        ("Sync", 0.0, 1.0, 0.0),
        ("Rate Division", 0.0, 14.0, 2.0),
        ("Stages", 0.0, 5.0, 1.0),
        ("Feedback", -90.0, 90.0, 35.0),
        ("Width", 0.0, 100.0, 50.0),
        ("Mix", 0.0, 100.0, 100.0),
        ("Env", -100.0, 100.0, 0.0),
        ("Env release", 20.0, 2000.0, 250.0),
        ("Style", 0.0, 1.0, 0.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Centre" => Some(CENTRE_FORMAT),
        "Rate" => Some(rate_look().free_format),
        "Env release" => Some(ENV_RELEASE_FORMAT),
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
