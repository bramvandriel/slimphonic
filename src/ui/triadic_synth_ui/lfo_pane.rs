//! The LFO -> Osc pane, left of the three Osc rows and as tall as they are
//! together: the LFO itself in the left column (shape, rate with
//! Free/Sync, Retrig, phase in and out, and Jitter set apart under a
//! separator), and in the right column one destination row per
//! oscillator (target dropdown, depth knob), each centred on its Osc
//! pane's middle. A short rope runs from each row to its Osc pane
//! ([`paint_ropes`]), in the synth's accent, dimmed while the row does
//! nothing: display only, the dropdown is where routing is set.

use super::*;
use crate::ui::widgets::{
    commit_control_edit, declare_knob_taper, draw_link_marker, dropdown, pill_width_for,
    rate_control, toggle_pill, DropdownOpts, RateSpec, RateState,
};

/// The Shape param's pills, by the plugin's values (`lfo::LfoShape::ALL`).
const SHAPE_PILLS: [PillSpec<'static>; 6] = [
    PillSpec {
        value: 0,
        label: "Sin",
        hover: Some("Sine"),
    },
    PillSpec {
        value: 1,
        label: "Tri",
        hover: Some("Triangle"),
    },
    PillSpec {
        value: 2,
        label: "Saw",
        hover: Some("Saw: rises, then drops"),
    },
    PillSpec {
        value: 3,
        label: "Sqr",
        hover: Some("Square"),
    },
    PillSpec {
        value: 4,
        label: "S&H",
        hover: Some("Sample & hold: a random value held each cycle"),
    },
    PillSpec {
        value: 5,
        label: "Smth",
        hover: Some("Smooth noise: random values joined smoothly"),
    },
];
/// The Target params' entries, by the plugin's values
/// (`lfo::OscTarget::ALL`); Osc 3 stops before Mod amount.
pub(super) const TARGET_LABELS: [&str; 6] = ["None", "Chaos", "Level", "Pan", "Fine", "Mod amt"];
const TARGET_HOVERS: [&str; 6] = [
    "Not modulated",
    "Adds to the oscillator's Chaos (its Freedom on a chaos generator)",
    "Lowers the oscillator's level from where it is set",
    "Moves the oscillator left and right",
    "Bends the oscillator's pitch, up to 100 cents each way",
    "Scales the cross-mod amount this oscillator sends to the next",
];
/// Mirrors the plugin's `params::LFO_DIVISIONS` labels (a cdylib can't be
/// imported); `the_lfo_tables_follow_the_plugin` checks the count.
pub(super) const DIVISION_LABELS: [&str; 15] = [
    "4/1", "2/1", "1/1", "1/2.", "1/2", "1/2T", "1/4.", "1/4", "1/4T", "1/8.", "1/8", "1/8T",
    "1/16.", "1/16", "1/16T",
];
const SYNC_LABELS: [&str; 2] = ["Free", "Sync"];
/// Room between this pane and the Osc rows: the ropes run through it.
pub(super) const ROPE_GAP: f32 = 24.0;
/// The ropes' sag at their middle, and their width.
const ROPE_SAG: f32 = 5.0;
const ROPE_WIDTH: f32 = 2.0;
/// A rope whose row does nothing keeps this share of its colour.
const ROPE_DIM: f32 = 0.3;
/// Room between the LFO column and the destination column.
const COLUMN_GAP: f32 = 8.0;

/// Where a destination row's rope starts, and whether the row does
/// something (a target and a depth).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RopeEnd {
    pub(super) at: egui::Pos2,
    pub(super) heard: bool,
}

/// The pane, `height` tall, its rows centred on the Osc rows that start at
/// its own top, each `row_height` tall and `ROW_GAP` apart. Returns where
/// each oscillator's rope starts (nothing for a row its controls lack).
pub(super) fn lfo_pane(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    row_height: f32,
) -> [Option<RopeEnd>; NUM_ROWS] {
    let top = ui.cursor().top();
    let height = row_height * NUM_ROWS as f32 + ROW_GAP * (NUM_ROWS - 1) as f32;
    let mut ends = [None; NUM_ROWS];
    styled_pane(ui, height, None, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| lfo_column(ui, c, salt));
            ui.add_space(COLUMN_GAP);
            ends = destination_column(ui, c, salt, top, row_height);
        });
    });
    ends
}

/// One row per oscillator.
const NUM_ROWS: usize = 3;

/// The LFO's own controls.
fn lfo_column(ui: &mut egui::Ui, c: &[effects::EffectControl], salt: usize) {
    // As wide as a row of three shape pills (or the heading), so the
    // separator and the rows have a bound (lesson 1 of `docs/ui-lessons.md`).
    let pill = pill_width_for(ui, &SHAPE_PILLS.map(|p| p.label));
    let width = (3.0 * pill + 2.0 * PILL_SPACING).max(pane_heading_width(ui, "LFO -> Osc"));
    ui.set_width(width);
    pane_heading(ui, "LFO -> Osc");
    if let Some(shape) = find(c, "Osc LFO Shape") {
        let width = pill;
        for row in SHAPE_PILLS.chunks(3) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = PILL_SPACING;
                control_pills(ui, shape, row, width);
            });
        }
    }
    if let Some(sync) = find(c, "Osc LFO Sync") {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = PILL_SPACING;
            control_pills(
                ui,
                sync,
                &indexed_pills(&SYNC_LABELS),
                pill_width_for(ui, &SYNC_LABELS),
            );
        });
    }
    ui.horizontal_top(|ui| {
        rate_knob(ui, c, salt);
        if let Some(retrig) = find(c, "Osc LFO Retrig") {
            ui.vertical(|ui| {
                ui.add_space(PILL_HEIGHT);
                toggle_pill(ui, retrig, "Retrig", pill_width_for(ui, &["Retrig"])).on_hover_text(
                    "On: each note starts the LFO from its beginning. Off: every note joins one \
                     running LFO",
                );
            });
        }
    });
    ui.horizontal_top(|ui| {
        if let Some(phase_in) = find(c, "Osc LFO Phase In") {
            labeled_knob_m(
                ui,
                "in",
                (salt, "lfo_in"),
                phase_in,
                KnobFormat::SecondsFromMs,
            );
        }
        if let Some(phase_out) = find(c, "Osc LFO Phase Out") {
            labeled_knob_m(
                ui,
                "out",
                (salt, "lfo_out"),
                phase_out,
                KnobFormat::SecondsFromMs,
            );
        }
    });
    ui.separator();
    if let Some(jitter) = find(c, "Osc LFO Jitter") {
        labeled_knob_m(
            ui,
            "jitter",
            (salt, "lfo_jitter"),
            jitter,
            percent_of_control(jitter),
        );
    }
}

/// The Rate knob: Hz while free, the division while synced, through the
/// one `rate_control` the Delay and the LFO-macher use.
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
        column_width: text_width(ui, "8.88 Hz", egui::TextStyle::Small).max(KnobSize::M.px()) + 4.0,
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

/// The three destination rows, each centred on its Osc row (which starts
/// at `top`, `row_height` tall, `ROW_GAP` apart); the column is as tall as
/// the three.
fn destination_column(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    top: f32,
    row_height: f32,
) -> [Option<RopeEnd>; NUM_ROWS] {
    let dropdown_width = target_dropdown_width(ui);
    let row_size = egui::vec2(
        dropdown_width + ui.spacing().item_spacing.x + KnobSize::M.px(),
        KnobSize::M.px(),
    );
    // Down to the last row's bottom; the pane's own height comes from its
    // minimum, the three Osc rows'.
    let last_centre = top + (NUM_ROWS - 1) as f32 * (row_height + ROW_GAP) + row_height / 2.0;
    let bottom = last_centre + row_size.y / 2.0;
    let column = egui::Rect::from_min_max(
        egui::pos2(ui.cursor().left(), ui.min_rect().top()),
        egui::pos2(ui.cursor().left() + row_size.x, bottom),
    );
    ui.allocate_rect(column, egui::Sense::hover());
    std::array::from_fn(|o| {
        let (target, depth) = (find(c, &format!("Osc {} LFO Target", o + 1))?, {
            find(c, &format!("Osc {} LFO Depth", o + 1))?
        });
        let centre = top + o as f32 * (row_height + ROW_GAP) + row_height / 2.0;
        let rect = egui::Rect::from_center_size(egui::pos2(column.center().x, centre), row_size);
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        destination_row(
            &mut row,
            target,
            depth,
            (salt, "lfo_row", o),
            dropdown_width,
        );
        let heard = target.value.get() >= 0.5 && depth.value.get() != 0.0;
        Some(RopeEnd {
            at: egui::pos2(rect.right(), centre),
            heard,
        })
    })
}

/// The dropdown's width: its widest entry, the plugin panels' padding and
/// the arrow.
fn target_dropdown_width(ui: &egui::Ui) -> f32 {
    let widest = TARGET_LABELS
        .iter()
        .map(|l| text_width(ui, l, egui::TextStyle::Button))
        .fold(0.0, f32::max);
    widest + 2.0 * PLUGIN_DROPDOWN_PAD_X + ui.spacing().icon_width + ui.spacing().icon_spacing
}

/// `widgets::dropdown`'s horizontal padding inside a plugin panel.
const PLUGIN_DROPDOWN_PAD_X: f32 = 3.0;

/// One destination: the target dropdown, lit while the row does
/// something, and the bipolar depth knob (drawn like Pan).
fn destination_row(
    ui: &mut egui::Ui,
    target: &effects::EffectControl,
    depth: &effects::EffectControl,
    salt: impl std::hash::Hash + Copy,
    width: f32,
) {
    let entries = target.max().round() as usize + 1;
    let current = (target.value.get().round().max(0.0) as usize).min(entries - 1);
    let lit = current != 0 && depth.value.get() != 0.0;
    let opts = DropdownOpts::new(TARGET_LABELS[current])
        .width(width)
        .lit(lit);
    dropdown(ui, salt, opts, |ui| {
        for (value, (label, hover)) in TARGET_LABELS
            .iter()
            .zip(TARGET_HOVERS)
            .take(entries)
            .enumerate()
        {
            if ui
                .selectable_label(current == value, *label)
                .on_hover_text(hover)
                .clicked()
            {
                parameters::apply_user_edit(target, value as f32);
            }
        }
    })
    .response
    .on_hover_text("Where the LFO goes on this oscillator");
    let id = egui::Id::new((salt, "depth"));
    pan_knob_control_ui(ui, id, depth, KnobSize::M, percent_of_control(depth))
        .on_hover_text("Depth: right moves with the LFO, left against it");
}

/// The ropes from each row to the middle of its Osc pane, which starts at
/// `osc_left`: a short horizontal droop, the accent's colour, dimmed
/// while the row does nothing.
pub(super) fn paint_ropes(ui: &egui::Ui, ends: &[Option<RopeEnd>; NUM_ROWS], osc_left: f32) {
    let accent = ui.visuals().selection.bg_fill;
    for end in ends.iter().flatten() {
        let to = egui::pos2(osc_left, end.at.y);
        let mid = egui::pos2((end.at.x + to.x) / 2.0, end.at.y + 2.0 * ROPE_SAG);
        let colour = if end.heard {
            accent
        } else {
            accent.gamma_multiply(ROPE_DIM)
        };
        ui.painter()
            .add(egui::epaint::QuadraticBezierShape::from_points_stroke(
                [end.at, mid, to],
                false,
                egui::Color32::TRANSPARENT,
                egui::Stroke::new(ROPE_WIDTH, colour),
            ));
    }
}
