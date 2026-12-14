//! The layout Slim Flanger and Slim Phaser share, so the two siblings are one shape at one width:
//! two columns. At the left a pane of the effect's name (the Style pills, the live graph as wide as
//! the pane, a row of three large knobs under it) and, beside it, Sweep (Free/Sync, Rate with its
//! value in the knob's centre, Depth, Envelope, Env release) over Out (Width, Mix), together as
//! tall as the left pane. What differs between the effects (title, Style labels, graph, knob cells, which texts) is
//! what a `SweepPanel` is given.

use eframe::egui;

use crate::effects;
use crate::effects::find_control as find;
use crate::fonts::text_breathing_room;
use crate::texts;

use super::chorus_ui::rate_look;
use super::panel_probe::{invisible_probe, PROBE_SALT};
use super::widgets::{
    control_pill_row, indexed_pills, l_knob_column_width, label_knob_row_width,
    label_knob_row_with, large_param_knob, ms_time_format, pane_horizontal_margins,
    panel_scroll_area, param_rate_control, pill_width_padded, sync_pills, titled_pane,
    titled_pane_inner_width, widget_state_scope, KnobFormat, KnobSize, ParamRateLook, PillSpec,
    RateReadout, WidgetState, PANEL_ROW_GAP, PERCENT_FORMAT, PILL_SPACING,
};

/// Env release's travel: a time in ms from 20, like the other time knobs.
pub(super) const ENV_RELEASE_FORMAT: KnobFormat = ms_time_format(0, 20.0);

/// The hover texts (keys) of the right column's controls.
pub(super) struct SweepHelp {
    pub rate: &'static str,
    pub depth: &'static str,
    pub env: &'static str,
    pub env_release: &'static str,
    pub width: &'static str,
    pub mix: &'static str,
}

/// Where the panel drew its panes: the measuring pass reads the heights, the tests the places.
#[derive(Debug)]
pub(super) struct Placed {
    pub left: egui::Rect,
    pub sweep: egui::Rect,
    pub out: egui::Rect,
}

/// What one effect's panel is, the rest being shared.
pub(super) struct SweepPanel {
    /// The left pane's heading.
    pub title: &'static str,
    /// The Style pills' labels in the plugin's order, and their hover key.
    pub style: (&'static [&'static str], &'static str),
    /// Draws the graph: controls, salt, the live reading, the size.
    pub graph: fn(&mut egui::Ui, &[effects::EffectControl], usize, Option<f32>, egui::Vec2),
    /// Draws the three knob cells in a row: controls, (salt, column width).
    pub knobs: fn(&mut egui::Ui, &[effects::EffectControl], (usize, f32)),
    /// Whether the Envelope rows act (the Flanger's Tape ignores them).
    pub env_active: fn(&[effects::EffectControl]) -> bool,
    pub help: SweepHelp,
    /// One control per name the panel looks up: what the measuring pass lays out.
    pub probe_controls: fn() -> Vec<effects::EffectControl>,
}

/// The graph's height; its width is the three knob columns.
pub(super) const GRAPH_HEIGHT: f32 = 90.0;

/// The knob cells' labels of the Flanger and the Phaser: one column width for both panels.
const KNOB_LABELS: [&str; 5] = ["Delay", "Feedback", "Low cut", "Centre", "Stages"];

/// The Style choice as one row of equal pills `row` wide: `labels` in the plugin's order, each
/// with the hover text `help`.
fn style_pills(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    (labels, help): (&[&str], &str),
    row: f32,
) {
    let Some(style) = find(c, "Style") else {
        return;
    };
    let count = labels.len() as f32;
    let width = (row - (count - 1.0) * PILL_SPACING) / count;
    let help = texts::text(help);
    let pills: Vec<PillSpec> = indexed_pills(labels)
        .into_iter()
        .map(|pill| pill.with_hover(help))
        .collect();
    control_pill_row(ui, style, &pills, width, PILL_SPACING);
}

/// A pane of label-left small-knob rows, as wide as its widest label needs (or `min_row`, for a
/// row of pills); `add` draws the contents given the row width.
fn draw_row_pane(
    ui: &mut egui::Ui,
    title: &str,
    (labels, min_row): (&[&str], f32),
    min_height: f32,
    add: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Rect {
    let wanted = label_knob_row_width(ui, labels, KnobSize::S).max(min_row);
    let row = titled_pane_inner_width(ui, title, wanted);
    let width = Some(row + pane_horizontal_margins());
    titled_pane(ui, title, min_height, width, |ui| add(ui, row)).0
}

/// One label-left small-knob row for `param`, labelled `label`: `(param, salt, format, help)`.
fn knob_row(
    ui: &mut egui::Ui,
    c: &[effects::EffectControl],
    row: f32,
    label: &str,
    (param, salt, format, help): (&str, (usize, &str), KnobFormat, &str),
) {
    if let Some(ctrl) = find(c, param) {
        let (_, response) =
            label_knob_row_with(ui, label, salt, ctrl, KnobSize::S, format, row, false);
        response.on_hover_text(texts::text(help));
    }
}

/// The Rate knob's look with its value in the knob's centre, no line under it: the free rate as
/// the number alone (Bram: no "Hz" there), on `rate_look`'s travel.
fn rate_look_in_centre() -> ParamRateLook {
    ParamRateLook {
        readout: RateReadout::Centre,
        free_format: KnobFormat::LogRaw {
            decimals: 2,
            suffix: "",
        },
        ..rate_look()
    }
}

impl SweepPanel {
    /// The left pane: the Style pills, the graph as wide as the pane (three knob columns), the
    /// knob row under it.
    fn draw_left_pane(
        &self,
        ui: &mut egui::Ui,
        c: &[effects::EffectControl],
        (salt, live): (usize, Option<f32>),
        min_height: f32,
    ) -> egui::Rect {
        // The knob columns are as wide as the widest label of BOTH effects needs, so "Feedback"
        // stays on one line and the two panels are one width whatever a label becomes.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let breathing = text_breathing_room(ui.ctx(), &font);
        let column = pill_width_padded(ui, &KNOB_LABELS, &font, breathing, l_knob_column_width());
        let inner = 3.0 * column + 2.0 * ui.spacing().item_spacing.x;
        let width = Some(inner + pane_horizontal_margins());
        titled_pane(ui, self.title, min_height, width, |ui| {
            style_pills(ui, c, self.style, inner);
            (self.graph)(ui, c, salt, live, egui::vec2(inner, GRAPH_HEIGHT));
            ui.horizontal(|ui| (self.knobs)(ui, c, (salt, column)));
        })
        .0
    }

    /// The right column: Sweep over Out, both as wide as their rows need; `out_min` the Out pane's
    /// least height.
    fn draw_sweep_over_out(
        &self,
        ui: &mut egui::Ui,
        c: &[effects::EffectControl],
        salt: usize,
        out_min: f32,
    ) -> (egui::Rect, egui::Rect) {
        let help = &self.help;
        let column = l_knob_column_width();
        let rows = ["Envelope", "Env release", "Width", "Mix"];
        let wanted = (2.0 * column + ui.spacing().item_spacing.x).max(label_knob_row_width(
            ui,
            &rows,
            KnobSize::S,
        ));
        let inner = titled_pane_inner_width(ui, "Sweep", wanted);
        let (Some(sync), Some(rate), Some(division)) =
            (find(c, "Sync"), find(c, "Rate"), find(c, "Rate Division"))
        else {
            return (egui::Rect::NOTHING, egui::Rect::NOTHING);
        };
        let width = Some(inner + pane_horizontal_margins());
        let (sweep, ()) = titled_pane(ui, "Sweep", 0.0, width, |ui| {
            sync_pills(ui, sync, inner);
            ui.horizontal(|ui| {
                let synced = sync.value.get() >= 0.5;
                let look = rate_look_in_centre();
                param_rate_control(ui, (salt, "rate"), "Rate", rate, division, synced, &look)
                    .on_hover_text(texts::text(help.rate));
                large_param_knob(ui, c, "Depth", (salt, "depth"), PERCENT_FORMAT, help.depth);
            });
            let state = WidgetState::active_if((self.env_active)(c));
            widget_state_scope(ui, state, |ui| {
                let env = ("Env", (salt, "env"), PERCENT_FORMAT, help.env);
                knob_row(ui, c, inner, "Envelope", env);
                let release = (
                    "Env release",
                    (salt, "env_release"),
                    ENV_RELEASE_FORMAT,
                    help.env_release,
                );
                knob_row(ui, c, inner, "Env release", release);
            });
        });
        let out = draw_row_pane(ui, "Out", (&["Width", "Mix"], inner), out_min, |ui, row| {
            let width = ("Width", (salt, "width"), PERCENT_FORMAT, help.width);
            knob_row(ui, c, row, "Width", width);
            let mix = ("Mix", (salt, "mix"), PERCENT_FORMAT, help.mix);
            knob_row(ui, c, row, "Mix", mix);
        });
        (sweep, out)
    }

    /// Both columns: the left pane at `min_height`, Sweep over Out beside it, Out at least
    /// `out_min`.
    fn draw_columns(
        &self,
        ui: &mut egui::Ui,
        c: &[effects::EffectControl],
        state: (usize, Option<f32>),
        (min_height, out_min): (f32, f32),
    ) -> Placed {
        ui.horizontal_top(|ui| {
            let left = self.draw_left_pane(ui, c, state, min_height);
            let (sweep, out) = ui
                .vertical(|ui| self.draw_sweep_over_out(ui, c, state.0, out_min))
                .inner;
            Placed { left, sweep, out }
        })
        .inner
    }

    /// The whole panel: the content size and where the parts went. An invisible pass finds the
    /// natural heights, then the columns are drawn at one height, Out taking what Sweep leaves.
    pub(super) fn draw_contents(
        &self,
        ui: &mut egui::Ui,
        c: &[effects::EffectControl],
        salt: usize,
        live: Option<f32>,
    ) -> (egui::Vec2, Placed) {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        let mut probe = invisible_probe(ui, "sweep_probe");
        let probe_state = (salt.wrapping_add(PROBE_SALT), None);
        let natural = self.draw_columns(
            &mut probe,
            &(self.probe_controls)(),
            probe_state,
            (0.0, 0.0),
        );
        let right = natural.sweep.height() + PANEL_ROW_GAP + natural.out.height();
        let height = natural.left.height().max(right);
        let out_min = height - PANEL_ROW_GAP - natural.sweep.height();
        let mut placed = None;
        let area = panel_scroll_area().show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            placed = Some(self.draw_columns(ui, c, (salt, live), (height, out_min)));
        });
        (area.content_size, placed.expect("the scroll area draws"))
    }
}
