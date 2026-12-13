//! Slim Phaser's editor panel, laid out by `sweep_panel` as the Flanger's is: Phaser (the Style
//! pills Clean / Vintage, the response graph with one handle, Centre, Feedback and Stages under
//! it, Stages with its stage count in the knob's centre) beside Sweep over Out. The graph draws
//! `phaser::response` at the frequency the plugin reports (`PluginReadouts::sweep`, Hz here;
//! Centre without it), so the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::effects::find_control as find;

use super::chorus_ui::{rate_face_row, rate_look};
use super::effects_ui::face_with_knobs;
use super::flanger_ui::{
    curve_point, feedback_y, handle_edit, live_sweep, GRAPH_RATE, PIXELS_PER_POINT,
};
use super::panel_probe::{probe_controls_from, PerScale};
use super::parametric_eq_ui::{freq_to_x, x_to_freq};
use super::sweep_panel::{Placed, SweepHelp, SweepPanel, ENV_RELEASE_FORMAT};
use super::widgets::{
    knob_column, knob_control_ui_value_in_centre, large_param_knob_in, response_graph, KnobFormat,
    KnobSize, PERCENT_FORMAT,
};
use crate::texts;

const CENTRE_HELP: &str = "phaser.centre";
const STAGES_HELP: &str = "phaser.stages";
const FEEDBACK_HELP: &str = "phaser.feedback";
const GRAPH_HELP: &str = "phaser.graph";
/// What the shared layout is given: the Phaser's words and cells.
const PANEL: SweepPanel = SweepPanel {
    title: "Phaser",
    style: (&["Clean", "Vintage"], "phaser.style"),
    labels: ["Centre", "Feedback", "Stages"],
    graph: draw_graph,
    knobs: draw_knobs,
    env_active: |_| true,
    help: SweepHelp {
        rate: "phaser.rate",
        depth: "phaser.depth",
        env: "phaser.env",
        env_release: "phaser.env_release",
        width: "phaser.width",
        mix: "phaser.mix",
    },
    probe_controls,
};

const CENTRE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " Hz",
};
/// The Stages knob's steps: index `i` is `2 (i + 1)` stages.
const STAGE_LABELS: [&str; 6] = ["2", "4", "6", "8", "10", "12"];

/// The curve of |H| at `live_hz`: a point per `PIXELS_PER_POINT` in log frequency.
fn graph_points(
    live_hz: f32,
    stages: usize,
    feedback: f32,
    mix: f32,
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    let steps = (rect.width() / PIXELS_PER_POINT).max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let f = x_to_freq(rect.left() + rect.width() * i as f32 / steps as f32, rect);
            curve_point(
                rect,
                f,
                phaser::response(live_hz, stages, feedback, GRAPH_RATE, f, mix),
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

/// Draws the graph, moves Centre and Feedback by the handle's drag, resets both on a right-click.
/// `live_hz` is the frequency the plugin reports now; the curve
/// follows it, the handle stays on Centre.
fn draw_graph(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
    size: egui::Vec2,
) {
    let (Some(centre), Some(feedback), Some(stages), Some(mix)) = (
        find(c, "Centre"),
        find(c, "Feedback"),
        find(c, "Stages"),
        find(c, "Mix"),
    ) else {
        return;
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
                mix.value.get() / 100.0,
                rect,
            )
        },
        handle_edit(centre, |hz| hz, feedback),
    );
}

/// The three knob cells under the graph: Centre, Feedback, and Stages with its stage count in
/// the knob's centre, each in a column `column` wide.
fn draw_knobs(ui: &mut egui::Ui, c: &[effects::EffectControl], (salt, column): (usize, f32)) {
    let (centre, feedback) = ((salt, "centre"), (salt, "feedback"));
    large_param_knob_in(ui, c, "Centre", centre, CENTRE_FORMAT, CENTRE_HELP, column);
    large_param_knob_in(
        ui,
        c,
        "Feedback",
        feedback,
        PERCENT_FORMAT,
        FEEDBACK_HELP,
        column,
    );
    if let Some(stages) = find(c, "Stages") {
        knob_column(ui, "Stages", column, |ui| {
            let id = egui::Id::new((salt, "stages"));
            let format = KnobFormat::StepLabels(&STAGE_LABELS);
            knob_control_ui_value_in_centre(ui, id, stages, KnobSize::L, format)
                .on_hover_text(texts::text(STAGES_HELP));
        });
    }
}

/// The slot's embedded face: the live response graph at the left, four of the panel's knobs at
/// the right.
pub(crate) fn draw_face(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) {
    let salt = Arc::as_ptr(slot) as usize;
    let square =
        |ui: &mut egui::Ui, side| draw_graph(ui, &slot.controls, salt, live_sweep(ui, slot), side);
    let knobs = [
        rate_face_row(&slot.controls),
        ("Depth", "DEP", PERCENT_FORMAT),
        ("Stages", "STG", KnobFormat::StepLabels(&STAGE_LABELS)),
        ("Width", "WID", PERCENT_FORMAT),
    ];
    face_with_knobs(ui, salt, &slot.controls, square, knobs, |_| false);
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    let live_hz = live_sweep(ui, slot);
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize, live_hz).0
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`: the content size
/// and where the parts went.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
) -> (egui::Vec2, Placed) {
    PANEL.draw_contents(ui, c, salt, live_hz)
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
    MEASURED.measure(|ui| draw_panel_contents(ui, &probe_controls(), 1, None).0)
}

#[cfg(test)]
mod tests;
