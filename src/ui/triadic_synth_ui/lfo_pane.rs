//! The LFO -> Osc pane, left of the three Osc rows and as tall as they are
//! together, one narrow column (Bram's layout, 2026-11-03): the heading;
//! the shape matrix (SIN TRI SQR / SAW RND1 RND2, the Mod section's small
//! pills); a separator; rate, fade in and fade out as labelled knobs an
//! equal distance apart; phase and jitter under rate and fade in; Free /
//! Sync and Retrig on one row; a separator; "Targets", then one row per
//! oscillator: its name, the target dropdown and the depth knob. A rope
//! runs from each row that does something to the middle of its Osc pane,
//! under the panes ([`paint_ropes`]), display only.

use super::*;
use crate::ui::widgets::{
    commit_control_edit, declare_knob_taper, draw_link_marker, dropdown, rate_control, toggle_pill,
    DropdownOpts, RateSpec, RateState,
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
        "Scales the cross-mod amount this oscillator sends to the next",
    ),
];
pub(super) const UNISON_ROW_TARGETS: [(&str, &str); 7] = [
    NO_TARGET,
    CHAOS_TARGET,
    LEVEL_TARGET,
    PAN_TARGET,
    FINE_TARGET,
    (
        "Detune",
        "Adds to the Unison Detune, up to its whole range each way",
    ),
    (
        "Width",
        "Adds to the Unison Width, up to its whole range each way",
    ),
];
const NO_TARGET: (&str, &str) = ("None", "Not modulated");
const CHAOS_TARGET: (&str, &str) = (
    "Chaos",
    "Adds to the oscillator's Chaos (its Freedom on a chaos generator)",
);
const LEVEL_TARGET: (&str, &str) = (
    "Level",
    "Lowers the oscillator's level from where it is set",
);
const PAN_TARGET: (&str, &str) = ("Pan", "Moves the oscillator left and right");
const FINE_TARGET: (&str, &str) = (
    "Fine",
    "Bends the oscillator's pitch, up to 100 cents each way",
);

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
/// Room between this pane and the Osc rows: the ropes come out under it.
pub(super) const ROPE_GAP: f32 = 24.0;
/// The ropes' width.
const ROPE_WIDTH: f32 = 2.0;
/// One row per oscillator.
const NUM_ROWS: usize = 3;
/// The knob labels; the three columns are as wide as the widest.
const KNOB_LABELS: [&str; 5] = ["rate", "fade in", "fade out", "phase", "jitter"];

/// "LFO -> Osc" with the arrow glyph, the pane's heading.
fn lfo_heading() -> String {
    format!("LFO {} Osc", super::super::icons::LEADS_TO)
}
/// The row labels.
const ROW_LABELS: [&str; NUM_ROWS] = ["Osc 1", "Osc 2", "Osc 3"];

/// Where a target row's rope starts, for one that does something (a
/// target and a depth); none for one that doesn't.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RopeEnd {
    pub(super) at: egui::Pos2,
}

/// The pane, `height` tall (the three Osc rows and their gaps). Returns
/// each row's rope start, `None` for a row that does nothing.
pub(super) fn lfo_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    height: f32,
) -> [Option<RopeEnd>; NUM_ROWS] {
    let mut ends = [None; NUM_ROWS];
    let (pane, ()) = styled_pane(ui, height, None, |ui| {
        ui.vertical(|ui| {
            let width = column_width(ui);
            ui.set_width(width);
            pane_heading(ui, lfo_heading()).finish(ui, ui.max_rect().right());
            shape_matrix(ui, c);
            ui.separator();
            knob_rows(ui, c, salt, width);
            ui.separator();
            pane_heading(ui, "Targets").finish(ui, ui.max_rect().right());
            for (o, end) in ends.iter_mut().enumerate() {
                *end = target_row(ui, c, salt, o);
            }
        });
    });
    // Each rope comes out from under the pane at its right edge.
    for end in ends.iter_mut().flatten() {
        end.at.x = pane.right();
    }
    ends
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
fn knob_column(ui: &egui::Ui) -> f32 {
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
    let knobs = 3.0 * knob_column(ui) + 2.0 * gap;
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

/// Rate, fade in, fade out in three equal columns; under them phase and
/// jitter; then Free / Sync and Retrig on one row.
fn knob_rows(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize, width: f32) {
    let column = (width - 2.0 * ui.spacing().item_spacing.x) / 3.0;
    let centred = egui::Layout::top_down(egui::Align::Center);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(column, 0.0), centred, |ui| {
            rate_knob(ui, c, salt, column);
        });
        for (name, label, tag) in [
            ("Osc LFO Phase In", "fade in", "lfo_in"),
            ("Osc LFO Phase Out", "fade out", "lfo_out"),
        ] {
            ui.allocate_ui_with_layout(egui::vec2(column, 0.0), centred, |ui| {
                if let Some(ctrl) = find(c, name) {
                    labeled_knob_m(ui, label, (salt, tag), ctrl, KnobFormat::SecondsFromMs);
                }
            });
        }
    });
    ui.horizontal_top(|ui| {
        // Phase under rate, jitter under fade in.
        ui.allocate_ui_with_layout(egui::vec2(column, 0.0), centred, |ui| {
            if let Some(phase) = find(c, "Osc LFO Phase") {
                let format = KnobFormat::Raw {
                    decimals: 0,
                    suffix: " %",
                };
                ui.vertical(|ui| {
                    ui.label("phase");
                    let id = egui::Id::new((salt, "lfo_phase"));
                    pan_knob_control_ui(ui, id, phase, KnobSize::M, format).on_hover_text(
                        "Phase: where in its cycle the LFO starts, up to half a cycle either way",
                    );
                });
            }
        });
        ui.allocate_ui_with_layout(egui::vec2(column, 0.0), centred, |ui| {
            if let Some(jitter) = find(c, "Osc LFO Jitter") {
                ui.vertical(|ui| {
                    ui.label("jitter");
                    let id = egui::Id::new((salt, "lfo_jitter"));
                    knob_control_ui(ui, id, jitter, KnobSize::M, percent_of_control(jitter))
                        .on_hover_text(JITTER_HOVER);
                });
            }
        });
    });
    // Free / Sync and Retrig on one row, the Mod section's small pills.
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
        ui.add_space((column - 2.0 * pill).max(0.0));
        if let Some(retrig) = find(c, "Osc LFO Retrig") {
            let width = pill_width_padded(ui, &["Retrig"], &font, 2.0 * MOD_PILL_PAD, 0.0).ceil();
            toggle_pill(ui, retrig, "Retrig", width).on_hover_text(
                "On: each note starts the LFO from its beginning. Off: every note joins one \
                 running LFO",
            );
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
    let out = rate_control(ui, egui::Id::new((salt, "lfo_rate")), "rate", before, &spec);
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

/// One target row: the oscillator's name left, the target dropdown (its
/// label lit while the row does something) and the bipolar depth knob
/// right. Returns its rope start while it does something.
fn target_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    o: usize,
) -> Option<RopeEnd> {
    let target = find(c, &format!("Osc {} LFO Target", o + 1))?;
    let depth = find(c, &format!("Osc {} LFO Depth", o + 1))?;
    let targets = row_targets(o);
    let entries = (target.max().round() as usize + 1).min(targets.len());
    let current = (target.value.get().round().max(0.0) as usize).min(entries - 1);
    let heard = current != 0 && depth.value.get() != 0.0;
    let width = target_dropdown_width(ui);
    let row = ui
        .horizontal(|ui| {
            ui.label(ROW_LABELS[o]);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let id = egui::Id::new((salt, "lfo_row", o, "depth"));
                pan_knob_control_ui(ui, id, depth, KnobSize::M, percent_of_control(depth))
                    .on_hover_text("Depth: right moves with the LFO, left against it");
                let opts = DropdownOpts::new(targets[current].0)
                    .width(width)
                    .lit(heard);
                dropdown(ui, (salt, "lfo_row", o), opts, |ui| {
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
                .on_hover_text("Where the LFO goes on this oscillator");
            });
        })
        .response
        .rect;
    heard.then_some(RopeEnd {
        at: egui::pos2(row.right(), row.center().y),
    })
}

/// The shapes for each rope from its row (at the pane's right edge, under
/// it) to the middle of its Osc row (which starts at `top`, each
/// `row_height` tall and `ROW_GAP` apart, its left edge at `osc_left`):
/// an S in the synth's accent, level at both ends. The caller puts them
/// in a painter slot added before the panes, so they run under them.
pub(super) fn ropes(
    ui: &egui::Ui,
    ends: &[Option<RopeEnd>; NUM_ROWS],
    top: f32,
    row_height: f32,
    osc_left: f32,
) -> Vec<egui::Shape> {
    let accent = ui.visuals().selection.bg_fill;
    ends.iter()
        .enumerate()
        .filter_map(|(o, end)| {
            let from = end.as_ref()?.at;
            let to = egui::pos2(
                osc_left,
                top + o as f32 * (row_height + ROW_GAP) + row_height / 2.0,
            );
            let bend = (to.x - from.x) / 2.0;
            Some(egui::Shape::CubicBezier(
                egui::epaint::CubicBezierShape::from_points_stroke(
                    [
                        from,
                        egui::pos2(from.x + bend, from.y),
                        egui::pos2(to.x - bend, to.y),
                        to,
                    ],
                    false,
                    egui::Color32::TRANSPARENT,
                    egui::Stroke::new(ROPE_WIDTH, accent),
                ),
            ))
        })
        .collect()
}
