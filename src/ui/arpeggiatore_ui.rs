//! Slim Arpeggiatore's panel: one Arp pane, one line of Pattern and Rate (dropdowns, in the
//! piano roll's clip Arp words), Range (whole octaves in the knob's centre) and Gate (percent
//! in the knob's centre). Every edit goes through the control (`parameters::apply_user_edit`
//! or the knob's own commit), so the wrapper's parameter undo, automation and links treat it
//! as any bundled panel's. The pane fills the window's width, the room past its natural
//! width shared equally by the four columns (lesson 23).

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_controls_from, PerScale, MEASURED_SIZE_SAFETY_MARGIN};
use super::widgets::{
    dropdown, dropdown_width_for, knob_column, knob_control_ui_value_in_centre,
    pane_horizontal_margins, titled_pane, DropdownOpts, KnobFormat, KnobSize, PANEL_ROW_GAP,
    PERCENT_FORMAT,
};
use crate::effects;
use crate::effects::find_control as find;
use crate::parameters;

/// Range's and Gate's knob, the clip Arp's size: the line is as tall as it.
const KNOB: KnobSize = KnobSize::L;
const RANGE_FORMAT: KnobFormat = KnobFormat::Steps { suffix: "" };
const PANE_HINT: &str =
    "Hold a chord: the steps follow the song's grid and its swing. Stopped, they run from the \
     key press.";
const PATTERN_HOVER: &str = "Pattern: the order each chord's tones are played in, one per step \
                             (Waltz plays the others together)";
const RATE_HOVER: &str = "Steps per beat, in the grid's words";
const RANGE_HOVER: &str = "Range: how many octaves the pattern climbs through";
const GATE_HOVER: &str = "How long each step sounds, as a share of the step";

/// The four columns, left to right: (param, label).
const COLUMNS: [(&str, &str); 4] = [
    ("Pattern", "Pattern"),
    ("Rate", "Rate"),
    ("Range", "Range"),
    ("Gate", "Gate"),
];

pub(crate) fn draw_panel(ui: &mut egui::Ui, slot: &Arc<effects::EffectSlot>) -> egui::Vec2 {
    // At least as wide as the window's content: the reduced head of a MIDI-chain slot leaves
    // the window at its narrowest wrapper width, wider than the line needs.
    let fill = ui.available_width();
    draw_panel_contents(ui, &slot.controls, Arc::as_ptr(slot) as usize, Some(fill))
}

/// The pane, `fill` wide when that is wider than it needs (`None`: its natural width).
/// Returns the pane's size.
fn draw_panel_contents(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    fill: Option<f32>,
) -> egui::Vec2 {
    ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
    let controls = control_widths(ui);
    let natural = natural_widths(ui, controls);
    let gaps = (COLUMNS.len() - 1) as f32 * PANEL_ROW_GAP;
    let natural_inner = natural.iter().sum::<f32>() + gaps;
    let inner = fill.map_or(natural_inner, |f| {
        (f - pane_horizontal_margins()).max(natural_inner)
    });
    // The room past the natural width is shared equally, so the controls, centred in their
    // columns, stand evenly apart.
    let extra = (inner - natural_inner) / COLUMNS.len() as f32;
    let widths = natural.map(|w| w + extra);
    titled_pane(
        ui,
        "Arp",
        0.0,
        Some(inner + pane_horizontal_margins()),
        |ui| {
            let line_bottom = draw_line(ui, c, salt, widths, controls);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(PANE_HINT)
                        .font(crate::fonts::small_font())
                        .color(ui.visuals().weak_text_color()),
                )
                .wrap(),
            );
            // A window is no taller than this pane, and a list opens only inside its window:
            // room for the Pattern list, all nine entries, under its box.
            let floor = line_bottom + open_list_height(ui, arp_patterns::Pattern::ALL.len());
            ui.add_space((floor - ui.min_rect().bottom()).max(0.0));
        },
    )
    .0
    .size()
}

/// Each control's width: the dropdowns at their widest entry (in the plugin panel's style,
/// which `ui` must have), the knobs at their size.
fn control_widths(ui: &egui::Ui) -> [f32; 4] {
    let rates: Vec<String> = rate_labels().collect();
    [
        dropdown_width_for(ui, pattern_names()),
        dropdown_width_for(ui, rates.iter().map(String::as_str)),
        KNOB.px(),
        KNOB.px(),
    ]
}

/// Each column's natural width: its label's or its control's, whichever is wider.
fn natural_widths(ui: &egui::Ui, controls: [f32; 4]) -> [f32; 4] {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let room = crate::fonts::text_breathing_room(ui.ctx(), &font);
    let label = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
            + room
    };
    std::array::from_fn(|i| label(COLUMNS[i].1).max(controls[i]).ceil())
}

/// The plugin's order, `arp_patterns::Pattern::ALL`, which the Pattern param indexes.
fn pattern_names() -> impl Iterator<Item = &'static str> {
    arp_patterns::Pattern::ALL.into_iter().map(|p| p.name())
}

/// The grid's divisions, which the Rate param indexes, as the grid names them.
fn rate_labels() -> impl Iterator<Item = String> {
    crate::GRID_OPTIONS
        .into_iter()
        .map(crate::grid_option_label)
}

/// Pattern, Rate, Range and Gate as label-over-control columns: the labels share one line,
/// and every control is centred on the knobs' line in a cell as tall as a knob (lesson 26).
/// Returns the line's bottom.
fn draw_line(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    salt: usize,
    widths: [f32; 4],
    controls: [f32; 4],
) -> f32 {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = PANEL_ROW_GAP;
        for (i, (name, label)) in COLUMNS.into_iter().enumerate() {
            let Some(ctrl) = find(c, name) else {
                continue;
            };
            knob_column(ui, label, widths[i], |ui| {
                let control_width = controls[i];
                line_cell(ui, widths[i], control_width, |ui| match i {
                    0 => index_dropdown(
                        ui,
                        ctrl,
                        (salt, "arp_pattern"),
                        control_width,
                        pattern_names().map(str::to_string).collect(),
                        PATTERN_HOVER,
                    ),
                    1 => index_dropdown(
                        ui,
                        ctrl,
                        (salt, "arp_rate"),
                        control_width,
                        rate_labels().collect(),
                        RATE_HOVER,
                    ),
                    2 => knob_control_ui_value_in_centre(
                        ui,
                        egui::Id::new((salt, "arp_range")),
                        ctrl,
                        KNOB,
                        RANGE_FORMAT,
                    )
                    .on_hover_text(RANGE_HOVER),
                    _ => knob_control_ui_value_in_centre(
                        ui,
                        egui::Id::new((salt, "arp_gate")),
                        ctrl,
                        KNOB,
                        PERCENT_FORMAT,
                    )
                    .on_hover_text(GATE_HOVER),
                });
            });
        }
    })
    .response
    .rect
    .bottom()
}

/// How far below its box a dropdown's open list of `entries` reaches: the gap, the menu's
/// margins and the rows, in the context's style, which the list is drawn in.
fn open_list_height(ui: &egui::Ui, entries: usize) -> f32 {
    let spacing = ui.ctx().global_style().spacing.clone();
    let rows = entries as f32 * spacing.interact_size.y
        + entries.saturating_sub(1) as f32 * spacing.item_spacing.y;
    spacing.menu_spacing + spacing.menu_margin.sum().y + rows
}

/// A cell `width` wide and a knob tall, `control_width` of it in the middle, centred on the line.
fn line_cell(
    ui: &mut egui::Ui,
    width: f32,
    control_width: f32,
    control: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let (cell, _) = ui.allocate_exact_size(egui::vec2(width, KNOB.px()), egui::Sense::hover());
    let at = egui::Rect::from_center_size(cell.center(), egui::vec2(control_width, KNOB.px()));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(at)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    control(&mut child)
}

/// The stepped `ctrl` as a dropdown of `labels` (value `i` is `labels[i]`); a pick is a user
/// edit, one undo step in the wrapper's history.
fn index_dropdown(
    ui: &mut egui::Ui,
    ctrl: &effects::EffectControl,
    id_salt: impl std::hash::Hash,
    width: f32,
    labels: Vec<String>,
    hover: &str,
) -> egui::Response {
    let current = (ctrl.value.get().round().max(0.0) as usize).min(labels.len() - 1);
    let opts = DropdownOpts::new(labels[current].clone()).width(width);
    let mut picked = None;
    let response = dropdown(ui, id_salt, opts, |ui| {
        for (value, label) in labels.iter().enumerate() {
            if ui.selectable_label(current == value, label).clicked() {
                picked = Some(value);
            }
        }
    })
    .response
    .on_hover_text(hover);
    if let Some(value) = picked.filter(|&v| v != current) {
        parameters::apply_user_edit(ctrl, value as f32);
    }
    response
}

/// The panel's natural size plus the measuring slack; the window adds its chrome and its
/// narrowest width (`effect_window::dedicated_effect_window_size`).
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        *ui.visuals_mut() = crate::theme::plugin_visuals(ui.visuals().selection.bg_fill);
        draw_panel_contents(ui, &probe_controls(), 1, None)
            + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// The plugin's four params, at their defaults (`the_probe_matches_the_bundled_plugin`).
pub(crate) fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        (
            "Pattern",
            0.0,
            (arp_patterns::Pattern::ALL.len() - 1) as f32,
            0.0,
        ),
        ("Rate", 0.0, (crate::GRID_OPTIONS.len() - 1) as f32, 3.0),
        ("Range", 1.0, f32::from(arp_patterns::MAX_RANGE), 1.0),
        ("Gate", 5.0, 100.0, 80.0),
    ])
}
