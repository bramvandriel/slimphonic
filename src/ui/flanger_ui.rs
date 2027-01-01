//! Slim Flanger's editor panel, laid out by `sweep_panel`: Flanger (the Style pills Clean / Bucket /
//! Tape, the live comb graph as wide as the pane with its one handle, Delay, Feedback and Low cut
//! under it) beside Sweep over Out. In Tape the Feedback knob's cell holds an Invert pill
//! (Feedback's sign) and the handle moves Delay only. The graph draws `flanger::response`, the
//! comb's own magnitude (the Style's low-pass in it), at the delay the plugin reports
//! (`PluginReadouts::sweep`, Delay without it), so the picture and the sound agree.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::chorus_ui::{rate_face_row, rate_look};
use super::effects_ui::face_with_knobs;
use super::panel_probe::{probe_controls_from, PerScale};
use super::parametric_eq_ui::freq_to_x;
use super::sweep_panel::{Placed, SweepHelp, SweepPanel, ENV_RELEASE_FORMAT};
use super::widgets::{
    blend, button_pill, heard_shown, large_param_knob_in, pill_width_tight, response_graph,
    sampled, GraphEdit, KnobFormat, KnobSize, Spread, PERCENT_FORMAT,
};
use crate::effects;
use crate::parameters::apply_user_edit;
use crate::texts;

const DELAY_HELP: &str = "flanger.delay";
const FEEDBACK_HELP: &str = "flanger.feedback";
const LOW_CUT_HELP: &str = "flanger.low_cut";
const INVERT_HELP: &str = "flanger.invert";
const GRAPH_HELP: &str = "flanger.graph";
/// What the shared layout is given: the Flanger's words and cells.
const PANEL: SweepPanel = SweepPanel {
    title: "Flanger",
    style: (&["Clean", "Bucket", "Tape"], "flanger.style"),
    graph: draw_graph,
    knobs: draw_knobs,
    // Env does not move Tape's sweep (`crates/flanger`'s `read_cell`).
    env_active: |c| !is_tape(c),
    help: SweepHelp {
        rate: "flanger.rate",
        depth: "flanger.depth",
        env: "flanger.env",
        env_release: "flanger.env_release",
        width: "flanger.width",
        mix: "flanger.mix",
    },
    probe_controls,
};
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

/// The picture's own rate (the Phaser's too): the notches stand at `500 / delay_ms` Hz whatever
/// the real rate is.
pub(super) const GRAPH_RATE: f32 = 48_000.0;

/// The comb's first notch for a delay of `delay_ms`, in Hz: (2n+1)fs/2D at n = 0, which is where
/// the handle sits: the first notch, a peak below zero Feedback.
fn first_notch_hz(delay_ms: f32) -> f32 {
    500.0 / delay_ms
}

/// |H| (linear) at a frequency for a delay of `delay_ms`: the graph samples it.
fn response_at(
    delay_ms: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    (mix, style): (f32, flanger::Style),
    tape: bool,
) -> impl Fn(f32) -> f32 {
    // The readout is signed in Tape (the wet ahead of the dry): Tape's response takes the sign,
    // since the Low cut's phase makes -D another curve; the other Styles its magnitude.
    let signed_samples = delay_ms * GRAPH_RATE / 1000.0;
    let delay_samples = signed_samples.abs();
    move |f| {
        // Tape has no loop: only Feedback's sign is heard, as the wet's polarity.
        if tape {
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
        }
    }
}

/// A column narrower than this many teeth is sampled: its teeth are resolved and the true curve
/// shows.
const RESOLVED_TEETH: f32 = 0.25;
/// From this many teeth per column on only the closed-form envelope is drawn: two columns per tooth
/// is the least that still draws one, and eight samples cannot hold a column of more.
const ENVELOPE_TEETH: f32 = 0.5;

/// The graph's `Spread` of the column from `lo` to `hi` Hz: sampled while its teeth are resolved,
/// the comb's exact envelope past `ENVELOPE_TEETH`, a blend (in dB) between.
fn column_at(
    delay_ms: f32,
    feedback: f32,
    low_cut_hz: Option<f32>,
    (mix, style): (f32, flanger::Style),
    tape: bool,
) -> impl Fn(f32, f32) -> Spread {
    let samples = sampled(response_at(
        delay_ms,
        feedback,
        low_cut_hz,
        (mix, style),
        tape,
    ));
    let delay_samples = delay_ms.abs() * GRAPH_RATE / 1000.0;
    let envelope = move |lo: f32, hi: f32| {
        let f = (lo * hi).sqrt();
        // Tape has no loop: only Feedback's sign is heard (its style is Clean).
        let sign = if feedback < 0.0 { -1.0 } else { 1.0 };
        let pair = if tape { (0.0, sign) } else { (feedback, sign) };
        let (mean, lowest, highest) =
            flanger::tooth_envelope(delay_samples, pair, low_cut_hz, GRAPH_RATE, f, mix, style);
        Spread {
            mean,
            lowest,
            highest,
        }
    };
    let spacing = 1000.0 / delay_ms.abs();
    move |lo, hi| {
        let t = ((hi - lo) / spacing - RESOLVED_TEETH) / (ENVELOPE_TEETH - RESOLVED_TEETH);
        if t <= 0.0 {
            samples(lo, hi)
        } else if t >= 1.0 {
            envelope(lo, hi)
        } else {
            blend(samples(lo, hi), envelope(lo, hi), t)
        }
    }
}

/// The handle: first notch of Delay across, Feedback up and down (0 at the middle).
pub(crate) fn handle_pos(
    delay_ms: f32,
    feedback: &effects::EffectControl,
    rect: egui::Rect,
) -> egui::Pos2 {
    egui::pos2(
        freq_to_x(first_notch_hz(delay_ms), rect),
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
    let low_cut = heard_shown(ui, low_cut);
    let low_cut_hz = (low_cut >= flanger::LOW_CUT_RANGE_HZ.0).then_some(low_cut);
    // Bucket's centre never sits under its floor: the handle and the resting curve stand there.
    let floored = |ms: f32| match style {
        flanger::Style::Bucket => ms.max(flanger::BUCKET_FLOOR_MS),
        flanger::Style::Clean => ms,
    };
    let delay_ms = floored(delay.value.get());
    // Tape has no Feedback amount to drag: the dot moves Delay only, and a reset resets only it.
    let mut edit = handle_edit(delay, |hz| 500.0 / hz, feedback);
    let edit = move |graph_edit| match (tape, graph_edit) {
        (true, GraphEdit::Drag { hz, .. }) => edit(GraphEdit::Drag { hz, height: None }),
        (true, GraphEdit::Reset) => apply_user_edit(delay, delay.default()),
        (false, graph_edit) => edit(graph_edit),
    };
    // The curve draws what is heard; the handle stays on the set values it drags.
    let curve = column_at(
        live_ms.unwrap_or_else(|| floored(heard_shown(ui, delay))),
        heard_shown(ui, feedback) / 100.0,
        low_cut_hz,
        (heard_shown(ui, mix) / 100.0, style),
        tape,
    );
    response_graph(
        ui,
        egui::Id::new((salt, "flanger_graph")),
        size,
        texts::text(GRAPH_HELP),
        |rect| handle_pos(delay_ms, feedback, rect),
        curve,
        edit,
    );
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

/// The three knob cells under the graph: Delay, Feedback (an Invert pill in Tape), Low cut, each
/// in a column `column` wide.
fn draw_knobs(ui: &mut egui::Ui, c: &[effects::EffectControl], (salt, column): (usize, f32)) {
    let (delay, low_cut) = ((salt, "delay"), (salt, "lowcut"));
    large_param_knob_in(ui, c, "Delay", delay, DELAY_FORMAT, DELAY_HELP, column);
    feedback_cell(ui, c, (salt, column));
    let format = LOW_CUT_FORMAT;
    large_param_knob_in(ui, c, "Low cut", low_cut, format, LOW_CUT_HELP, column);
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
        rate_face_row(ui, salt, &slot.controls),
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
/// where the parts went.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    live_ms: Option<f32>,
) -> (egui::Vec2, Placed) {
    PANEL.draw_contents(ui, c, salt, live_ms)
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
