//! Slim Chorus's editor panel: one row of three panes in signal order, Chorus (the Type pills, the
//! Rate knob with its Free/Sync pills, Depth, Width), Tone (High cut, Low cut and Colour as label-and-small-knob rows)
//! and Out (Mix). Like the Delay's it reads and writes the slot's controls through the shared
//! knob and pill calls (no view and no actions of its own: every edit is a parameter edit), looks
//! its controls up by name and shares the tallest pane's height, found with probe passes drawn
//! against `probe_controls` so a measurement never writes a real control. The window sizes off
//! `measure_panel_size`.

use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control as find;

use super::panel_probe::{
    invisible_probe, probe_controls_from, PerScale, MEASURED_SIZE_SAFETY_MARGIN, PROBE_SALT,
};
use super::widgets::{
    control_pill_row, l_knob_column_width, label_knob_row_width, label_knob_row_with,
    labeled_knob_control_sized, pane_horizontal_margins, panel_scroll_area, param_rate_control,
    pill_width_tight, sync_pills, titled_pane, titled_pane_inner_width, KnobFormat, KnobSize,
    LabelKnobRow, ParamRateLook, PillSpec, L_KNOB_COLUMN_FACTOR, PANEL_ROW_GAP, PERCENT_FORMAT,
    PILL_SPACING,
};
use crate::effects;

const TYPE_LABELS: [&str; 3] = ["Classic", "Ensemble", "Wide"];
const TYPE_HELP: [&str; 3] = [
    "Classic: a slow, Juno-style chorus.",
    "Ensemble: three voices with a string-machine shimmer.",
    "Wide: widens with little audible wobble.",
];
const RATE_HELP: &str =
    "Rate: how fast the chorus sweeps; with Sync on, the length of one sweep in note values.";
const DEPTH_HELP: &str = "Depth: how far the sweep bends the pitch.";
const WIDTH_HELP: &str = "Width: stereo width of the chorused signal.";
const LOW_CUT_HELP: &str = "Low cut: keeps the bass out of the chorus so it stays tight.";
const HIGH_CUT_HELP: &str = "High cut: softens the top of the chorused signal.";
const COLOUR_HELP: &str = "Colour: soft saturation and darkening of the chorused signal only.";
const MIX_HELP: &str =
    "Mix: 50 % is the full chorus; 100 % is the chorused signal alone, for a send.";

const RATE_FORMAT: KnobFormat = KnobFormat::LogRaw {
    decimals: 2,
    suffix: " Hz",
};

/// The panes left to right: the order the plugin processes the signal.
#[derive(Clone, Copy)]
enum Pane {
    Chorus,
    Tone,
    Out,
}
const PANE_ORDER: [Pane; 3] = [Pane::Chorus, Pane::Tone, Pane::Out];

/// Draws `pane` at `min_height`; returns its rect.
fn draw_pane(
    ui: &mut egui::Ui,
    pane: Pane,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    match pane {
        Pane::Chorus => draw_chorus_pane(ui, c, salt, min_height),
        Pane::Tone => draw_tone_pane(ui, c, salt, min_height),
        Pane::Out => draw_out_pane(ui, c, salt, min_height),
    }
}

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize)
}

/// Split out so `measure_panel_size` can lay it out against `probe_controls`.
fn draw_panel_contents(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let probe_c = probe_controls();
    let height = PANE_ORDER
        .into_iter()
        .map(|pane| {
            let mut probe = invisible_probe(ui, "chorus_probe");
            draw_pane(
                &mut probe,
                pane,
                &probe_c,
                salt.wrapping_add(PROBE_SALT),
                0.0,
            )
            .height()
        })
        .fold(0.0, f32::max);
    panel_scroll_area()
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            ui.horizontal(|ui| {
                for pane in PANE_ORDER {
                    draw_pane(ui, pane, c, salt, height);
                }
            });
        })
        .content_size
}

/// A large percent knob under its label, hover `help`.
fn percent_knob(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (param, salt, help): (&str, (usize, &str), &str),
) {
    if let Some(ctrl) = find(c, param) {
        labeled_knob_control_sized(
            ui,
            param,
            salt,
            ctrl,
            KnobSize::L,
            PERCENT_FORMAT,
            L_KNOB_COLUMN_FACTOR,
        )
        .on_hover_text(help);
    }
}

/// The Type pills spanning the three knob columns below, then Free/Sync over the Rate knob, then
/// Rate (Hz free, a note division synced), Depth and Width.
fn draw_chorus_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Chorus", min_height, None, |ui| {
        let columns = 3.0 * l_knob_column_width() + 2.0 * ui.spacing().item_spacing.x;
        if let Some(kind) = find(c, "Type") {
            let width =
                ((columns - 2.0 * PILL_SPACING) / 3.0).max(pill_width_tight(ui, &TYPE_LABELS));
            let pills: Vec<PillSpec> = TYPE_LABELS
                .iter()
                .zip(TYPE_HELP)
                .enumerate()
                .map(|(value, (label, help))| PillSpec::new(value, label).with_hover(help))
                .collect();
            control_pill_row(ui, kind, &pills, width, PILL_SPACING);
        }
        let (Some(sync), Some(rate), Some(division)) =
            (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
        else {
            return;
        };
        sync_pills(ui, sync, l_knob_column_width());
        let synced = sync.value.get() >= 0.5;
        ui.horizontal(|ui| {
            let look = ParamRateLook {
                labels: note_values::CHORUS_LABELS,
                free_format: RATE_FORMAT,
                free_readout: |hz| format!("{hz:.2} Hz"),
                size: KnobSize::L,
                column_width: l_knob_column_width(),
            };
            param_rate_control(ui, (salt, "rate"), "Rate", rate, division, synced, &look)
                .on_hover_text(RATE_HELP);
            percent_knob(ui, c, ("Depth", (salt, "depth"), DEPTH_HELP));
            percent_knob(ui, c, ("Width", (salt, "width"), WIDTH_HELP));
        });
    })
    .0
}

/// The Tone pane's rows, small knobs: param, label, id key and format.
const TONE_ROWS: [(&str, &str, &str, KnobFormat); 3] = [
    ("High cut", "High cut", "highcut", KnobFormat::Frequency),
    ("Low cut", "Low cut", "lowcut", KnobFormat::Frequency),
    ("Colour", "Colour", "colour", PERCENT_FORMAT),
];

/// High cut, Low cut and Colour as label-left, small-knob-right rows.
fn draw_tone_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    draw_tone_rows(ui, c, salt, min_height).0
}

/// [`draw_tone_pane`] that also returns where each row went (for the tests).
fn draw_tone_rows(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> (egui::Rect, Vec<LabelKnobRow>) {
    let labels = TONE_ROWS.map(|(_, label, ..)| label);
    let row = titled_pane_inner_width(ui, "Tone", label_knob_row_width(ui, &labels, KnobSize::S));
    let width = Some(row + pane_horizontal_margins());
    titled_pane(ui, "Tone", min_height, width, |ui| {
        TONE_ROWS
            .into_iter()
            .zip([HIGH_CUT_HELP, LOW_CUT_HELP, COLOUR_HELP])
            .filter_map(|((param, label, key, format), help)| {
                let ctrl = find(c, param)?;
                let (rect, response) = label_knob_row_with(
                    ui,
                    label,
                    (salt, key),
                    ctrl,
                    KnobSize::S,
                    format,
                    row,
                    false,
                );
                response.on_hover_text(help);
                Some(rect)
            })
            .collect()
    })
}

fn draw_out_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    min_height: f32,
) -> egui::Rect {
    titled_pane(ui, "Out", min_height, None, |ui| {
        percent_knob(ui, c, ("Mix", (salt, "mix"), MIX_HELP));
    })
    .0
}

/// One control per name this panel looks up, with the plugin's ranges and defaults; the fixture
/// for `measure_panel_size` and the tests.
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Type", 0.0, 2.0, 0.0),
        ("Rate", 0.05, 10.0, 0.5),
        ("Sync", 0.0, 1.0, 0.0),
        ("Rate Division", 0.0, 14.0, 2.0),
        ("Depth", 0.0, 100.0, 50.0),
        ("Width", 0.0, 100.0, 100.0),
        ("Low cut", 20.0, 1000.0, 150.0),
        ("High cut", 1000.0, 20_000.0, 10_000.0),
        ("Colour", 0.0, 100.0, 0.0),
        ("Mix", 0.0, 100.0, 50.0),
    ])
}

/// The panel's non-linear knobs by param name, for `effects_ui::panel_knob_formats`; must match
/// the knobs drawn above (`tapered_knobs_match_the_panel` checks it).
pub(crate) fn tapered_knob_format(name: &str) -> Option<KnobFormat> {
    match name {
        "Rate" => Some(RATE_FORMAT),
        "Low cut" | "High cut" => Some(KnobFormat::Frequency),
        _ => None,
    }
}

/// This panel's real content size, laid out once headlessly against `probe_controls` and cached;
/// the effect editor's default size.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        draw_panel_contents(ui, &probe_controls(), 1)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

#[cfg(test)]
mod tests;
