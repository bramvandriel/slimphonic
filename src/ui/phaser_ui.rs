//! Slim Phaser's editor panel, the Flanger's way: one row of three panes in signal order, Sweep
//! (the response graph with one handle, Centre and Feedback, over Depth and Rate with Free/Sync),
//! Notches (Centre, Stages, Feedback) and Out (Width, Mix). The graph draws `phaser::response`
//! at the frequency the plugin reports (`PluginReadouts::sweep`, Hz here; Centre without it), so
//! the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects;
use crate::effects::find_control as find;

use super::arpeggiatore_ui::index_dropdown;
use super::chorus_ui::rate_look;
use super::flanger_ui::{curve_point, draw_row_pane, knob_row, GRAPH_HEIGHT, PIXELS_PER_POINT};
use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::parametric_eq_ui::{freq_to_x, x_to_freq};
use super::widgets::{
    dropdown_width_for, l_knob_column_width, large_param_knob, panel_scroll_area,
    param_rate_control, response_graph, sync_pills, titled_pane, GraphEdit, KnobFormat,
    PANEL_ROW_GAP, PERCENT_FORMAT,
};
use crate::parameters::apply_user_edit;
use crate::texts;

const CENTRE_HELP: &str = "phaser.centre";
const DEPTH_HELP: &str = "phaser.depth";
const RATE_HELP: &str = "phaser.rate";
const STAGES_HELP: &str = "phaser.stages";
const FEEDBACK_HELP: &str = "phaser.feedback";
const WIDTH_HELP: &str = "phaser.width";
const MIX_HELP: &str = "phaser.mix";
const GRAPH_HELP: &str = "phaser.graph";

const CENTRE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 0,
    suffix: " Hz",
};
/// The picture's own sample rate, whatever the engine runs at.
const GRAPH_RATE: f32 = 48_000.0;

/// The panes left to right: the order the plugin processes the signal.
#[derive(Clone, Copy)]
enum Pane {
    Sweep,
    Notches,
    Out,
}
const PANE_ORDER: [Pane; 3] = [Pane::Sweep, Pane::Notches, Pane::Out];

/// The Stages choice's labels: index `i` is `2 (i + 1)` stages.
fn stage_labels() -> Vec<String> {
    (1..=6).map(|i| (2 * i).to_string()).collect()
}

/// The curve of |H| at `live_hz`: a point per `PIXELS_PER_POINT` in log frequency.
fn graph_points(live_hz: f32, stages: usize, feedback: f32, rect: egui::Rect) -> Vec<egui::Pos2> {
    let steps = (rect.width() / PIXELS_PER_POINT).max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let f = x_to_freq(rect.left() + rect.width() * i as f32 / steps as f32, rect);
            curve_point(
                rect,
                f,
                phaser::response(live_hz, stages, feedback, GRAPH_RATE, f),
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
        // not a waveform height: the handle's Feedback position
        rect.center().y - feedback.value.get() / feedback.max() * rect.height() / 2.0,
    )
}

/// Draws the graph, moves Centre and Feedback by the handle's drag, resets both on a right-click.
/// `live_hz` is the frequency the plugin reports now; the curve follows it, the handle stays on
/// Centre.
fn draw_graph(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
    width: f32,
) {
    let (Some(centre), Some(feedback), Some(stages)) =
        (find(c, "Centre"), find(c, "Feedback"), find(c, "Stages"))
    else {
        return;
    };
    response_graph(
        ui,
        egui::Id::new((salt, "phaser_graph")),
        egui::vec2(width, GRAPH_HEIGHT),
        texts::text(GRAPH_HELP),
        |rect| handle_pos(centre, feedback, rect),
        |rect| {
            graph_points(
                live_hz.unwrap_or(centre.value.get()),
                2 * (stages.value.get().round() as usize + 1),
                feedback.value.get() / 100.0,
                rect,
            )
        },
        |edit| match edit {
            GraphEdit::Drag { hz, height } => {
                if let Some(hz) = hz {
                    apply_user_edit(centre, hz.clamp(centre.min(), centre.max()));
                }
                if let Some(height) = height {
                    apply_user_edit(
                        feedback,
                        (height * feedback.max()).clamp(feedback.min(), feedback.max()),
                    );
                }
            }
            GraphEdit::Reset => {
                apply_user_edit(centre, centre.default());
                apply_user_edit(feedback, feedback.default());
            }
        },
    );
}

/// The graph over two columns, Depth and Rate, with Free/Sync over the Rate column.
fn draw_sweep_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_hz: Option<f32>,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Sweep", min_height, None, |ui| {
        let column = l_knob_column_width();
        let gap = ui.spacing().item_spacing.x;
        draw_graph(ui, c, salt, live_hz, 2.0 * column + gap);
        let (Some(sync), Some(rate), Some(division)) =
            (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
        else {
            return;
        };
        ui.horizontal(|ui| {
            ui.add_space(column + gap);
            sync_pills(ui, sync, column);
        });
        let synced = sync.value.get() >= 0.5;
        ui.horizontal(|ui| {
            large_param_knob(ui, c, "Depth", (salt, "depth"), PERCENT_FORMAT, DEPTH_HELP);
            let rate_salt = (salt, "rate");
            param_rate_control(ui, rate_salt, "Rate", rate, division, synced, &rate_look())
                .on_hover_text(texts::text(RATE_HELP));
        });
    })
    .0
}

fn draw_notches_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    // The Stages row is a label and its list: as wide as both, the label measured as a list entry
    // (a little over).
    let names = stage_labels();
    let stages_row = dropdown_width_for(ui, ["Stages"])
        + ui.spacing().item_spacing.x
        + dropdown_width_for(ui, names.iter().map(String::as_str));
    let pane = ("Notches", &["Centre", "Feedback"][..], stages_row);
    draw_row_pane(ui, pane, min_height, |ui, row| {
        knob_row(
            ui,
            c,
            row,
            ("Centre", (salt, "centre"), CENTRE_FORMAT, CENTRE_HELP),
        );
        if let Some(stages) = find(c, "Stages") {
            // Label left, the list filling what the row leaves.
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(egui::vec2(row, 0.0), layout, |ui| {
                ui.label("Stages");
                let width = ui.available_width();
                let help = texts::text(STAGES_HELP);
                index_dropdown(ui, stages, (salt, "stages"), width, names, help);
            });
        }
        let feedback = (
            "Feedback",
            (salt, "feedback"),
            PERCENT_FORMAT,
            FEEDBACK_HELP,
        );
        knob_row(ui, c, row, feedback);
    })
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_row_pane(
        ui,
        ("Out", &["Width", "Mix"], 0.0),
        min_height,
        |ui, row| {
            let width = ("Width", (salt, "width"), PERCENT_FORMAT, WIDTH_HELP);
            knob_row(ui, c, row, width);
            knob_row(ui, c, row, ("Mix", (salt, "mix"), PERCENT_FORMAT, MIX_HELP));
        },
    )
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
        Pane::Sweep => draw_sweep_pane(ui, c, salt, live_hz, min_height),
        Pane::Notches => draw_notches_pane(ui, c, salt, min_height),
        Pane::Out => draw_out_pane(ui, c, salt, min_height),
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    // A sleeping or bypassed phaser reports a stale frequency: draw at Centre, stop repainting.
    let live_hz = slot
        .readouts
        .sweep()
        .filter(|_| !slot.readouts.is_asleep() && !slot.passes_dry());
    if live_hz.is_some() {
        // The notches move with the sweep.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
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
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Centre", 50.0, 8000.0, 700.0),
        ("Depth", 0.0, 100.0, 60.0),
        ("Rate", 0.02, 10.0, 0.5),
        ("Sync", 0.0, 1.0, 0.0),
        ("Rate Division", 0.0, 14.0, 2.0),
        ("Stages", 0.0, 5.0, 1.0),
        ("Feedback", -90.0, 90.0, 35.0),
        ("Width", 0.0, 100.0, 50.0),
        ("Mix", 0.0, 100.0, 50.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Centre" => Some(CENTRE_FORMAT),
        "Rate" => Some(rate_look().free_format),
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
