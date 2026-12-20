//! The left pane, left of the three Osc rows, as tall as they are together
//! and as wide as the Output pane: the Pitch block (`pitch_contents`), then
//! LFO -> Osc (Bram's layout, 2026-11-03): the heading;
//! the shape row (TRI SAW SQR RND, four equal pills filling the width); a
//! separator; the clock block (Free / Sync / Retrig stacked beside rate / phase / jitter
//! rows, knobs flush right); a separator; a plain "Targets" label (no heading rule), then one row per
//! oscillator: its name, the target dropdown and the depth knob, evenly
//! apart. A level line across the gap joins each row that does something
//! to the middle of its Osc pane ([`ropes`]), display only.

use super::*;
use crate::ui::widgets::{
    commit_control_edit, declare_knob_taper, draw_link_marker, dropdown, heard_rate_state,
    rate_control_shown, toggle_pill, DropdownOpts, RateSpec, RateState,
};

/// The shape pills, by the plugin's Shape values (`lfo::LfoShape::OSC_ROW`:
/// Triangle, Saw, Square, smooth noise).
pub(super) fn shape_pills() -> [PillSpec<'static>; 4] {
    let pill = |value, label, key| PillSpec::new(value, label).with_hover(texts::text(key));
    [
        pill(0, "TRI", "triadic.lfo.shape.triangle"),
        pill(1, "SAW", "triadic.lfo.shape.saw"),
        pill(2, "SQR", "triadic.lfo.shape.square"),
        pill(3, "RND", "triadic.lfo.shape.random_smooth"),
    ]
}
/// The Target params' entries with their hover keys, by the plugin's values
/// (`lfo::OscTarget::MOD_ROW` for Osc 1 and 2, `UNISON_ROW` for Osc 3).
pub(super) const MOD_ROW_TARGETS: [(&str, &str); 6] = [
    NO_TARGET,
    CHAOS_TARGET,
    LEVEL_TARGET,
    PAN_TARGET,
    FINE_TARGET,
    ("Mod amt", "triadic.lfo.target.mod_amt"),
];
pub(super) const UNISON_ROW_TARGETS: [(&str, &str); 7] = [
    NO_TARGET,
    CHAOS_TARGET,
    LEVEL_TARGET,
    PAN_TARGET,
    FINE_TARGET,
    ("Detune", "triadic.lfo.target.detune"),
    ("Width", "triadic.lfo.target.width"),
];
const NO_TARGET: (&str, &str) = ("None", "triadic.lfo.target.none");
const CHAOS_TARGET: (&str, &str) = ("Chaos", "triadic.lfo.target.chaos");
const LEVEL_TARGET: (&str, &str) = ("Level", "triadic.lfo.target.level");
const PAN_TARGET: (&str, &str) = ("Pan", "triadic.lfo.target.pan");
const FINE_TARGET: (&str, &str) = ("Fine", "triadic.lfo.target.fine");

/// Oscillator `o`'s Target entries.
pub(super) fn row_targets(o: usize) -> &'static [(&'static str, &'static str)] {
    if o == ROW_LABELS.len() - 1 {
        &UNISON_ROW_TARGETS
    } else {
        &MOD_ROW_TARGETS
    }
}
/// Mirrors the plugin's `params::LFO_DIVISIONS` labels (a cdylib can't be
/// imported); `the_lfo_tables_follow_the_plugin` checks the count.
pub(super) const DIVISION_LABELS: [&str; 18] = [
    "4/1", "2/1", "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T",
    "1/16.", "1/16", "1/16T", "1/32.", "1/32", "1/32T",
];
/// The ropes' width.
const ROPE_WIDTH: f32 = 2.0;
/// One row per oscillator.
const NUM_ROWS: usize = 3;

/// "LFO→Osc" with the arrow glyph, the pane's heading.
fn lfo_heading() -> String {
    format!("LFO{}Osc", super::super::icons::LEADS_TO)
}
/// The row labels.
const ROW_LABELS: [&str; NUM_ROWS] = ["Osc 1", "Osc 2", "Osc 3"];

/// The left pane, `height` tall (the three Osc rows and their gaps) and `width` wide (the Output
/// pane's): the Pitch block, then LFO -> Osc. Returns which rows do something (a target and a
/// depth) and the pane's rect.
pub(super) fn left_column(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
    width: f32,
) -> ([bool; NUM_ROWS], egui::Rect) {
    let mut heard = [false; NUM_ROWS];
    let (pane, ()) = styled_pane(ui, height, Some(width), |ui| {
        ui.vertical(|ui| {
            let width = ui.available_width();
            pitch_contents(ui, c, salt);
            ui.separator();
            pane_heading(ui, lfo_heading()).finish(ui, ui.max_rect().right());
            shape_row(ui, c);
            ui.separator();
            clock_block(ui, c, salt);
            ui.separator();
            ui.label("Targets");
            for (o, heard) in heard.iter_mut().enumerate() {
                *heard = target_row(ui, c, salt, o, width);
            }
        });
    });
    (heard, pane)
}

/// Whether Osc `o`'s row (target `label`, signed `depth`) can move anything: the knob it moves
/// has room in the depth's direction, and a Mod amt route has a type, a Detune or Width row a
/// stack of 2 voices or more; a Pan row has room on the Pan knob (and, on Osc 3, a stack that
/// is one point); Fine has no limit to meet. The row's light and its line.
pub(super) fn row_moves(c: &[effects::EffectControl], o: usize, label: &str, depth: f32) -> bool {
    let value = |name: String| find(c, &name).map(|k| k.value.get());
    let osc = o + 1;
    let (knob, active) = match label {
        "Chaos" => (Some(format!("Osc {osc} Freedom")), true),
        "Level" => (Some(format!("Osc {osc} Level")), true),
        "Mod amt" => {
            let route = format!("Mod Osc {osc} -> Osc {}", osc + 1);
            let typed = value(format!("{route} Type")).is_some_and(|t| t != 0.0);
            // The mod wheel may move the Amount whatever the knob reads.
            let wheel = value(format!("{route} Mod Wheel")).is_some_and(|w| w >= 0.5);
            ((!wheel).then(|| format!("{route} Amount")), typed)
        }
        "Detune" | "Width" => {
            let voices = value(format!("Osc {osc} Unison Voices")).is_some_and(|v| v >= 2.0);
            (Some(format!("Osc {osc} Unison {label}")), voices)
        }
        // On a spread stack the row is a balance on top of the voices: it moves there whatever
        // Pan reads, so only the room check is skipped.
        "Pan" => {
            let spread = o == 2
                && value("Osc 3 Unison Voices".into()).is_some_and(|v| v >= 2.0)
                && value("Osc 3 Unison Width".into()).is_some_and(|w| w > 0.0);
            ((!spread).then(|| format!("Osc {osc} Pan")), true)
        }
        _ => (None, true),
    };
    let room = knob.and_then(|name| find(c, &name)).is_none_or(|k| {
        let (v, edge) = if depth > 0.0 {
            (k.value.get(), k.max())
        } else {
            (k.min(), k.value.get())
        };
        v < edge
    });
    depth != 0.0 && active && room
}

/// The target dropdown's width: its widest entry, the plugin panels'
/// padding and the arrow.
fn target_dropdown_width(ui: &egui::Ui) -> f32 {
    let widest = MOD_ROW_TARGETS
        .iter()
        .chain(&UNISON_ROW_TARGETS)
        .map(|(l, _)| text_width(ui, l, egui::TextStyle::Button))
        .fold(0.0, f32::max);
    widest + 2.0 * PLUGIN_DROPDOWN_PAD_X + ui.spacing().icon_width + ui.spacing().icon_spacing
}

/// `widgets::dropdown`'s horizontal padding inside a plugin panel.
const PLUGIN_DROPDOWN_PAD_X: f32 = 3.0;

/// TRI SAW SQR RND in one row, four equal pills filling the pane's content width.
fn shape_row(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    let Some(shape) = find(c, "Osc LFO Shape") else {
        return;
    };
    let pills = shape_pills();
    let cell =
        (ui.available_width() - (pills.len() - 1) as f32 * MOD_GRID_GAP) / pills.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = MOD_GRID_GAP;
        for pill in &pills {
            control_choice_pill(ui, shape, pill.value, pill.label, cell)
                .on_hover_text(pill.hover.unwrap_or(pill.label));
        }
    });
}

/// The clock block, two columns of three rows: Free, Sync and Retrig stacked at one width, each
/// centred on the line of its row to the right: a label with its knob flush right (rate, phase,
/// jitter).
fn clock_block(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    let pill = pill_width_padded(
        ui,
        &["Free", "Sync", "Retrig"],
        &font,
        2.0 * MOD_PILL_PAD,
        0.0,
    )
    .ceil();
    let row_height = KnobSize::M.px().max(ui.spacing().interact_size.y);
    let row = |ui: &mut egui::Ui,
               button: &mut dyn FnMut(&mut egui::Ui),
               label: &str,
               knob: &mut dyn FnMut(&mut egui::Ui)| {
        ui.horizontal(|ui| {
            let centred = egui::Layout::left_to_right(egui::Align::Center);
            let button_right = ui
                .allocate_ui_with_layout(egui::vec2(pill, row_height), centred, button)
                .response
                .rect
                .right();
            let size = egui::vec2(ui.available_width(), row_height);
            let knobs = ui.allocate_ui_with_layout(
                size,
                egui::Layout::right_to_left(egui::Align::Center),
                knob,
            );
            // The label centred between the button's right edge and the knob's left edge.
            let knob_left = knobs.response.rect.left();
            ui.painter().text(
                egui::pos2(
                    (button_right + knob_left) / 2.0,
                    knobs.response.rect.center().y,
                ),
                egui::Align2::CENTER_CENTER,
                label,
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
            );
        });
    };
    let sync = find(c, "Osc LFO Sync");
    let choice = |ui: &mut egui::Ui, value: usize, label: &str, hover: &str| {
        if let Some(sync) = sync {
            control_choice_pill(ui, sync, value, label, pill).on_hover_text(texts::text(hover));
        }
    };
    row(
        ui,
        &mut |ui| choice(ui, 0, "Free", "triadic.lfo.free"),
        "rate",
        &mut |ui| rate_knob(ui, c, salt),
    );
    row(
        ui,
        &mut |ui| choice(ui, 1, "Sync", "triadic.lfo.sync"),
        "phase",
        &mut |ui| {
            if let Some(phase) = find(c, "Osc LFO Phase") {
                let format = KnobFormat::Raw {
                    decimals: 0,
                    suffix: " %",
                };
                let id = egui::Id::new((salt, "lfo_phase"));
                pan_knob_control_ui(ui, id, phase, KnobSize::M, format)
                    .on_hover_text(texts::text("triadic.lfo.phase"));
            }
        },
    );
    row(
        ui,
        &mut |ui| {
            if let Some(retrig) = find(c, "Osc LFO Retrig") {
                toggle_pill(ui, retrig, "Retrig", pill)
                    .on_hover_text(texts::text("triadic.lfo.retrig"));
            }
        },
        "jitter",
        &mut |ui| {
            if let Some(jitter) = find(c, "Osc LFO Jitter") {
                let id = egui::Id::new((salt, "lfo_jitter"));
                knob_control_ui(ui, id, jitter, KnobSize::M, percent_of_control(jitter))
                    .on_hover_text(texts::text("triadic.lfo.jitter"));
            }
        },
    );
}

/// The rate knob without a value line: Hz while free, the division while synced, through the one
/// `rate_control` the Delay and the LFO-macher use (its value shows while dragged or hovered).
fn rate_knob(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    let (Some(rate), Some(division), Some(sync)) = (
        find(c, "Osc LFO Rate"),
        find(c, "Osc LFO Division"),
        find(c, "Osc LFO Sync"),
    ) else {
        return;
    };
    let synced = sync.value.get() >= 0.5;
    let hz = KnobFormat::Raw {
        decimals: 2,
        suffix: " Hz",
    };
    let spec = RateSpec {
        labels: &DIVISION_LABELS,
        division_default: division.default() as usize,
        free_min: rate.min(),
        free_max: rate.max(),
        free_default: rate.default(),
        free_format: hz,
        free_readout: |hz| format!("{hz:.2} Hz"),
        size: KnobSize::M,
        column_width: KnobSize::M.px(),
        readout: false,
        parameter: true,
    };
    let before = RateState {
        synced,
        division: division.value.get() as usize,
        free: rate.value.get(),
    };
    let active = if synced {
        (division, KnobFormat::StepLabels(&DIVISION_LABELS))
    } else {
        (rate, hz)
    };
    declare_knob_taper(active.0, active.1);
    let shown = heard_rate_state(ui, synced, division, rate);
    let out = rate_control_shown(
        ui,
        egui::Id::new((salt, "lfo_rate")),
        "",
        before,
        Some(shown),
        &spec,
    );
    let (control, was, now) = if synced {
        (division, division.value.get(), out.state.division as f32)
    } else {
        (rate, before.free, out.state.free)
    };
    commit_control_edit(control, &out.response, was, now);
    draw_link_marker(
        ui,
        &out.response,
        control,
        Some(ui.visuals().selection.bg_fill),
    );
}

/// One target row, `width` wide: the oscillator's name at the left, the
/// depth knob at the right and the target dropdown (its label lit while
/// the row does something) between them, as far from each. True while
/// the row does something (a target and a depth).
fn target_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    o: usize,
    width: f32,
) -> bool {
    let (Some(target), Some(depth)) = (
        find(c, &format!("Osc {} LFO Target", o + 1)),
        find(c, &format!("Osc {} LFO Depth", o + 1)),
    ) else {
        return false;
    };
    let targets = row_targets(o);
    let entries = (target.max().round() as usize + 1).min(targets.len());
    let current = (target.value.get().round().max(0.0) as usize).min(entries - 1);
    let heard = current != 0 && row_moves(c, o, targets[current].0, depth.value.get());
    let label = row_label_width(ui);
    let dropdown_width = target_dropdown_width(ui);
    let gap = ((width - label - dropdown_width - KnobSize::M.px()) / 2.0).max(0.0);
    // One line: every element sits in a cell as tall as the tallest, centred on the row's
    // middle (the design rule, `src/ui/CLAUDE.md` lesson 26).
    let row_height = KnobSize::M.px().max(ui.spacing().interact_size.y);
    let cell = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
        let centred = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(w, row_height), centred, |ui| {
            ui.set_min_size(egui::vec2(w, row_height));
            add(ui);
        })
        .response
        .rect
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut label_rect = egui::Rect::NOTHING;
        cell(ui, label, &mut |ui| {
            label_rect = ui.label(ROW_LABELS[o]).rect;
        });
        ui.add_space(gap);
        let mut dropdown_rect = egui::Rect::NOTHING;
        cell(ui, dropdown_width, &mut |ui| {
            let opts = DropdownOpts::new(targets[current].0)
                .width(dropdown_width)
                .lit(heard);
            dropdown_rect = dropdown(ui, (salt, "lfo_row", o), opts, |ui| {
                for (value, (label, hover)) in targets.iter().take(entries).enumerate() {
                    if ui
                        .selectable_label(current == value, *label)
                        .on_hover_text(texts::text(hover))
                        .clicked()
                    {
                        parameters::apply_user_edit(target, value as f32);
                    }
                }
            })
            .response
            .on_hover_text(texts::text("triadic.lfo.target.row"))
            .rect;
        });
        ui.add_space(gap);
        let mut knob_rect = egui::Rect::NOTHING;
        cell(ui, KnobSize::M.px(), &mut |ui| {
            let id = egui::Id::new((salt, "lfo_row", o, "depth"));
            knob_rect = pan_knob_control_ui(ui, id, depth, KnobSize::M, percent_of_control(depth))
                .on_hover_text(texts::text("triadic.lfo.depth"))
                .rect;
        });
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new(("lfo_target_row_probe", o)),
                [label_rect, dropdown_rect, knob_rect],
            )
        });
    });
    heard
}

/// The widest row label.
fn row_label_width(ui: &egui::Ui) -> f32 {
    ROW_LABELS
        .iter()
        .map(|l| text_width(ui, l, egui::TextStyle::Body))
        .fold(0.0, f32::max)
        .ceil()
}

/// A level line in the synth's accent across the gap, from the pane's
/// right edge to the Osc rows' left (`osc_left`), at the middle of each
/// heard row's Osc pane (the panes start at `top`, each `row_height` tall
/// and `PANEL_ROW_GAP` apart).
pub(super) fn ropes(
    ui: &egui::Ui,
    heard: &[bool; NUM_ROWS],
    pane_right: f32,
    top: f32,
    row_height: f32,
    osc_left: f32,
) -> Vec<egui::Shape> {
    let stroke = egui::Stroke::new(ROPE_WIDTH, ui.visuals().selection.bg_fill);
    heard
        .iter()
        .enumerate()
        .filter(|(_, heard)| **heard)
        .map(|(o, _)| {
            let y = top + o as f32 * (row_height + PANEL_ROW_GAP) + row_height / 2.0;
            egui::Shape::line_segment([egui::pos2(pane_right, y), egui::pos2(osc_left, y)], stroke)
        })
        .collect()
}
