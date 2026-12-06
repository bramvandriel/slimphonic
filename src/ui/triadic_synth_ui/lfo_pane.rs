//! The LFO -> Osc pane, left of the three Osc rows and as tall as they are
//! together, one narrow column (Bram's layout, 2026-11-03): the heading;
//! the shape matrix (SIN TRI SQR / SAW RND1 RND2, the Mod section's small
//! pills); a separator; Free / Sync left and Retrig right; rate, phase
//! and jitter as labelled knobs an equal distance apart, fade in and fade
//! out under rate and phase; a separator; "Targets", then one row per
//! oscillator: its name, the target dropdown and the depth knob, evenly
//! apart. A level line across the gap joins each row that does something
//! to the middle of its Osc pane ([`ropes`]), display only.

use super::*;
use crate::ui::widgets::{
    commit_control_edit, declare_knob_taper, draw_link_marker, dropdown, heard_rate_state,
    knob_column, rate_control_shown, toggle_pill, DropdownOpts, RateSpec, RateState,
};

/// The shape matrix, by the plugin's Shape values (`lfo::LfoShape::ALL`:
/// Sine, Triangle, Saw, Square, sample & hold, smooth noise), in Bram's
/// order.
const SHAPE_ROWS: [[PillSpec<'static>; 3]; 2] = [
    [
        PillSpec {
            value: 0,
            label: "SIN",
            hover: Some("Sine"),
        },
        PillSpec {
            value: 1,
            label: "TRI",
            hover: Some("Triangle"),
        },
        PillSpec {
            value: 3,
            label: "SQR",
            hover: Some("Square"),
        },
    ],
    [
        PillSpec {
            value: 2,
            label: "SAW",
            hover: Some("Saw: rises, then drops"),
        },
        PillSpec {
            value: 4,
            label: "RND1",
            hover: Some("Random, held: a new random value each cycle"),
        },
        PillSpec {
            value: 5,
            label: "RND2",
            hover: Some("Random, smooth: random values joined smoothly"),
        },
    ],
];
/// The Target params' entries with their hovers, by the plugin's values
/// (`lfo::OscTarget::MOD_ROW` for Osc 1 and 2, `UNISON_ROW` for Osc 3).
pub(super) const MOD_ROW_TARGETS: [(&str, &str); 6] = [
    NO_TARGET,
    CHAOS_TARGET,
    LEVEL_TARGET,
    PAN_TARGET,
    FINE_TARGET,
    (
        "Mod amt",
        "Moves the cross-mod amount this oscillator sends to the next",
    ),
];
pub(super) const UNISON_ROW_TARGETS: [(&str, &str); 7] = [
    NO_TARGET,
    CHAOS_TARGET,
    LEVEL_TARGET,
    PAN_TARGET,
    FINE_TARGET,
    ("Detune", "Moves the Unison Detune, up to its whole range"),
    ("Width", "Moves the Unison Width, up to its whole range"),
];
const NO_TARGET: (&str, &str) = ("None", "Not modulated");
/// The depth knob's hover: the LFO only moves a target to one side of
/// its setting, the knob's side.
pub(super) const DEPTH_HOVER: &str =
    "Depth: right raises the target from its setting, left lowers it";
const CHAOS_TARGET: (&str, &str) = (
    "Chaos",
    "Moves the oscillator's Chaos (its Freedom on a chaos generator)",
);
const LEVEL_TARGET: (&str, &str) = (
    "Level",
    "Moves the oscillator's level, up to its whole range",
);
const PAN_TARGET: (&str, &str) = (
    "Pan",
    "Moves the oscillator right (or left) from where it sits",
);
const FINE_TARGET: (&str, &str) = ("Fine", "Bends the oscillator's pitch, up to 100 cents");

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
/// The knob labels; the three columns are as wide as the widest.
const KNOB_LABELS: [&str; 5] = ["rate", "phase", "jitter", "fade in", "fade out"];

/// "LFO→Osc" with the arrow glyph, the pane's heading.
fn lfo_heading() -> String {
    format!("LFO{}Osc", super::super::icons::LEADS_TO)
}
/// The row labels.
const ROW_LABELS: [&str; NUM_ROWS] = ["Osc 1", "Osc 2", "Osc 3"];

/// The pane, `height` tall (the three Osc rows and their gaps). Returns
/// which rows do something (a target and a depth) and the pane's rect.
pub(super) fn lfo_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> ([bool; NUM_ROWS], egui::Rect) {
    let mut heard = [false; NUM_ROWS];
    let (pane, ()) = styled_pane(ui, height, None, |ui| {
        ui.vertical(|ui| {
            let width = column_width(ui);
            ui.set_width(width);
            pane_heading(ui, lfo_heading()).finish(ui, ui.max_rect().right());
            shape_matrix(ui, c);
            ui.separator();
            clock_row(ui, c);
            knob_rows(ui, c, salt, width);
            ui.separator();
            pane_heading(ui, "Targets").finish(ui, ui.max_rect().right());
            for (o, heard) in heard.iter_mut().enumerate() {
                *heard = target_row(ui, c, salt, o, width);
            }
        });
    });
    (heard, pane)
}

/// The shape matrix's cell: its widest label with the Mod pills' padding.
fn shape_cell(ui: &egui::Ui) -> f32 {
    let labels: Vec<&str> = SHAPE_ROWS.iter().flatten().map(|p| p.label).collect();
    pill_width_padded(
        ui,
        &labels,
        &egui::FontId::proportional(crate::UI_FONT_SIZE),
        2.0 * MOD_PILL_PAD,
        0.0,
    )
    .ceil()
}

/// One knob column: the widest label, never narrower than the knob.
fn knob_column_width(ui: &egui::Ui) -> f32 {
    KNOB_LABELS
        .iter()
        .map(|l| text_width(ui, l, egui::TextStyle::Body))
        .fold(KnobSize::M.px(), f32::max)
        .ceil()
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

/// The column's width: the widest of the heading, the shape matrix, the
/// three knob columns and a target row.
fn column_width(ui: &egui::Ui) -> f32 {
    let gap = ui.spacing().item_spacing.x;
    let matrix = 3.0 * shape_cell(ui) + 2.0 * MOD_GRID_GAP;
    let knobs = 3.0 * knob_column_width(ui) + 2.0 * gap;
    let row = ROW_LABELS
        .iter()
        .map(|l| text_width(ui, l, egui::TextStyle::Body))
        .fold(0.0, f32::max)
        + target_dropdown_width(ui)
        + KnobSize::M.px()
        + 2.0 * gap;
    pane_heading_width(ui, &lfo_heading())
        .max(matrix)
        .max(knobs)
        .max(row)
        .ceil()
}

/// SIN TRI SQR over SAW RND1 RND2, the Mod section's small pills close
/// together.
fn shape_matrix(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    let Some(shape) = find(c, "Osc LFO Shape") else {
        return;
    };
    let cell = shape_cell(ui);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(MOD_GRID_GAP, MOD_GRID_GAP);
        for row in &SHAPE_ROWS {
            ui.horizontal(|ui| {
                for pill in row {
                    control_choice_pill(ui, shape, pill.value, pill.label, cell)
                        .on_hover_text(pill.hover.unwrap_or(pill.label));
                }
            });
        }
    });
}

/// Free / Sync at the left, Retrig at the right, the Mod section's small
/// pills.
fn clock_row(ui: &mut egui::Ui, c: &[effects::EffectControl]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = MOD_GRID_GAP;
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let pill = pill_width_padded(ui, &["Free", "Sync"], &font, 2.0 * MOD_PILL_PAD, 0.0).ceil();
        if let Some(sync) = find(c, "Osc LFO Sync") {
            control_choice_pill(ui, sync, 0, "Free", pill)
                .on_hover_text("The rate in Hz, whatever the song's tempo");
            control_choice_pill(ui, sync, 1, "Sync", pill)
                .on_hover_text("The rate a note division of the song tempo");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(retrig) = find(c, "Osc LFO Retrig") {
                let width =
                    pill_width_padded(ui, &["Retrig"], &font, 2.0 * MOD_PILL_PAD, 0.0).ceil();
                toggle_pill(ui, retrig, "Retrig", width).on_hover_text(
                    "On: each note starts the LFO from its beginning. Off: every note joins \
                     one running LFO",
                );
            }
        });
    });
}

/// Rate, phase and jitter in three equal columns, fade in and fade out
/// under rate and phase; each label centred over its knob.
fn knob_rows(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, width: f32) {
    let column = (width - 2.0 * ui.spacing().item_spacing.x) / 3.0;
    ui.horizontal_top(|ui| {
        let centred = egui::Layout::top_down(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(column, 0.0), centred, |ui| {
            rate_knob(ui, c, salt, column);
        });
        if let Some(phase) = find(c, "Osc LFO Phase") {
            knob_column(ui, "phase", column, |ui| {
                let format = KnobFormat::Raw {
                    decimals: 0,
                    suffix: " %",
                };
                let id = egui::Id::new((salt, "lfo_phase"));
                pan_knob_control_ui(ui, id, phase, KnobSize::M, format).on_hover_text(
                    "Phase: where in its cycle the LFO starts, up to half a cycle either way",
                );
            });
        }
        if let Some(jitter) = find(c, "Osc LFO Jitter") {
            knob_column(ui, "jitter", column, |ui| {
                let id = egui::Id::new((salt, "lfo_jitter"));
                knob_control_ui(ui, id, jitter, KnobSize::M, percent_of_control(jitter))
                    .on_hover_text(JITTER_HOVER);
            });
        }
    });
    ui.horizontal_top(|ui| {
        for (name, label, tag) in [
            ("Osc LFO Phase In", "fade in", "lfo_in"),
            ("Osc LFO Phase Out", "fade out", "lfo_out"),
        ] {
            if let Some(ctrl) = find(c, name) {
                knob_column(ui, label, column, |ui| {
                    let id = egui::Id::new((salt, tag));
                    let knob =
                        knob_control_ui(ui, id, ctrl, KnobSize::M, KnobFormat::SecondsFromMs);
                    with_full_name(knob, label);
                });
            }
        }
    });
}

/// What Jitter does, on its knob's hover.
const JITTER_HOVER: &str = "Jitter: sets each voice's LFO apart, so a chord's notes move \
    differently. Up to 50 % each voice gets its own slight rate and phase; above that the \
    voices spread evenly around the cycle, and toward 100 % their rates also wobble slowly";

/// The rate knob, labelled above and without a value line: Hz while free,
/// the division while synced, through the one `rate_control` the Delay and
/// the LFO-macher use (its value shows while dragged or hovered).
fn rate_knob(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, column: f32) {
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
        column_width: column,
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
        "rate",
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
    let heard = current != 0 && depth.value.get() != 0.0;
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
                        .on_hover_text(*hover)
                        .clicked()
                    {
                        parameters::apply_user_edit(target, value as f32);
                    }
                }
            })
            .response
            .on_hover_text("Where the LFO goes on this oscillator")
            .rect;
        });
        ui.add_space(gap);
        let mut knob_rect = egui::Rect::NOTHING;
        cell(ui, KnobSize::M.px(), &mut |ui| {
            let id = egui::Id::new((salt, "lfo_row", o, "depth"));
            knob_rect = pan_knob_control_ui(ui, id, depth, KnobSize::M, percent_of_control(depth))
                .on_hover_text(DEPTH_HOVER)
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
