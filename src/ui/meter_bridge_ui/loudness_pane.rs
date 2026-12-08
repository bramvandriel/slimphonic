//! The Loudness and dynamics pane: a label column (each row's unit in its label) and three
//! equally wide columns, Song, Ref and the meters, with one even gap between the four. The meters
//! column is the Reset pill, level with the headings, and under it two vertical bars (-36 to
//! 0 LUFS, moving with the short-term value, the integrated value as a tick) down to the pane's
//! floor. The pane ends under the last row: how much louder or quieter the reference is, and
//! that the readings are incomplete, are hovers on the values.

use eframe::egui;

use super::{MeterBridgeAction, MeterBridgeView};
use crate::meter_bridge::{LoudnessReadings, SideReadings};
use crate::texts;
use crate::ui::widgets::{button_pill, level_bar, text_width_in_font, BarColour};

const ROW_HEIGHT: f32 = 16.0;
/// The widest a value is written, for the columns' width.
const WIDEST_VALUE: &str = "-100.0";
const BAR_WIDTH: f32 = 16.0;
const BAR_RANGE_LUFS: (f32, f32) = (-36.0, 0.0);
/// The pill's side padding around "Reset".
const PILL_PADDING: f32 = 12.0;
/// Under half a tenth of a LU the two read the same.
const LEVEL_LU: f32 = 0.05;
/// The rows whose Ref value carries a difference sentence, with the name it ends in.
const SHORT_TERM_ROW: usize = 1;
const INTEGRATED_ROW: usize = 2;

/// A row's label (name and unit) and the reading it takes from a side.
type Row = (&'static str, fn(&SideReadings) -> Option<f32>);

const ROWS: [Row; 8] = [
    ("Momentary LUFS", |s| s.momentary),
    ("Short-term LUFS", |s| s.short_term),
    ("Integrated LUFS", |s| s.integrated),
    ("Range (LRA) LU", |s| s.lra),
    ("True peak dBTP", |s| s.true_peak),
    ("PLR dB", |s| s.plr),
    ("PSR dB", |s| s.psr),
    ("Low-end crest dB", |s| s.low_crest),
];

/// A reading as shown: one decimal, or a dash.
pub(super) fn reading_text(value: Option<f32>) -> String {
    value.map_or("–".to_string(), |v| format!("{v:.1}"))
}

/// The "reference is x.x LU louder / quieter" sentences, short-term then integrated; one is
/// `None` while either side lacks that reading.
pub(super) fn differences(loudness: &LoudnessReadings) -> [Option<String>; 2] {
    let line = |song: Option<f32>, reference: Option<f32>, name: &str| {
        let diff = reference? - song?;
        Some(if diff.abs() < LEVEL_LU {
            texts::fill("meter_bridge.level", &[("name", &name)])
        } else {
            let key = if diff > 0.0 {
                "meter_bridge.louder"
            } else {
                "meter_bridge.quieter"
            };
            texts::fill(
                key,
                &[("amount", &format!("{:.1}", diff.abs())), ("name", &name)],
            )
        })
    };
    let (song, reference) = (&loudness.song, &loudness.reference);
    [
        line(song.short_term, reference.short_term, "short-term"),
        line(song.integrated, reference.integrated, "integrated"),
    ]
}

/// What hovering the value of `row` on `side` (0 song, 1 reference) says, if anything.
pub(super) fn value_hover(loudness: &LoudnessReadings, row: usize, side: usize) -> Option<String> {
    let difference = match (row, side) {
        (SHORT_TERM_ROW, 1) => differences(loudness)[0].clone(),
        (INTEGRATED_ROW, 1) => differences(loudness)[1].clone(),
        _ => None,
    };
    let incomplete = (row == INTEGRATED_ROW && loudness.incomplete)
        .then(|| texts::text("meter_bridge.incomplete").to_string());
    let lines: Vec<String> = difference.into_iter().chain(incomplete).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The columns' measured widths: the label column, then three of `column` with `gap` between
/// each of the four.
struct Columns {
    label: f32,
    column: f32,
    gap: f32,
}

impl Columns {
    fn new(ui: &egui::Ui, width: f32) -> Self {
        let font = egui::TextStyle::Small.resolve(ui.style());
        let text = |t: &str| text_width_in_font(ui, t, &font);
        let label = ROWS.iter().map(|r| text(r.0)).fold(0.0, f32::max);
        let reset = text_width_in_font(
            ui,
            "Reset",
            &egui::FontId::proportional(crate::UI_FONT_SIZE),
        ) + PILL_PADDING;
        let bars = 2.0 * BAR_WIDTH + ui.spacing().item_spacing.x;
        let column = [WIDEST_VALUE, "Song", "Ref"]
            .into_iter()
            .map(text)
            .chain([reset, bars])
            .fold(0.0, f32::max);
        let gap = ((width - label - 3.0 * column) / 3.0).max(ui.spacing().item_spacing.x);
        Columns { label, column, gap }
    }

    /// The left edge of column `c` (0 song, 1 reference, 2 meters), from the pane's left.
    fn left(&self, c: usize) -> f32 {
        self.label + (c + 1) as f32 * self.gap + c as f32 * self.column
    }
}

pub(super) fn draw(ui: &mut egui::Ui, view: &MeterBridgeView) -> Option<MeterBridgeAction> {
    let floor = ui.max_rect().bottom();
    let columns = Columns::new(ui, ui.available_width());
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT * (ROWS.len() + 1) as f32),
        egui::Sense::hover(),
    );
    draw_numbers(ui, view, &columns, rect);
    // The meters column: the Reset pill level with the headings, the bars under it.
    let left = rect.left() + columns.left(2);
    let heading_y = rect.top() + ROW_HEIGHT / 2.0;
    let pill_height = crate::ui::widgets::PILL_HEIGHT;
    let pill_rect = egui::Rect::from_center_size(
        egui::pos2(left + columns.column / 2.0, heading_y),
        egui::vec2(columns.column, pill_height),
    );
    let mut action = None;
    if ui
        .put(pill_rect, |ui: &mut egui::Ui| {
            button_pill(ui, "Reset", false, columns.column)
        })
        .clicked()
    {
        action = Some(MeterBridgeAction::Reset);
    }
    // The bars end at the pane's floor; the height probe (floor above the rows) ends them at
    // the last row.
    let top = pill_rect.bottom() + ui.spacing().item_spacing.y;
    let bars = egui::Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(left + columns.column, floor.max(rect.bottom())),
    );
    draw_bars(ui, view, bars);
    action
}

/// The numbers' header line and rows, painted at the columns' offsets.
fn draw_numbers(ui: &mut egui::Ui, view: &MeterBridgeView, columns: &Columns, rect: egui::Rect) {
    let reference = view.reference.as_ref();
    let sides = [
        (view.song_colour, "Song", &view.loudness.song),
        (
            reference.map_or(ui.visuals().weak_text_color(), |r| r.colour),
            "Ref",
            &view.loudness.reference,
        ),
    ];
    let painter = ui.painter_at(rect.expand2(egui::vec2(0.0, 4.0)));
    let font = egui::TextStyle::Small.resolve(ui.style());
    let weak = ui.visuals().weak_text_color();
    for (r, (name, _)) in ROWS.iter().enumerate() {
        let y = rect.top() + (r as f32 + 1.5) * ROW_HEIGHT;
        painter.text(
            egui::pos2(rect.left(), y),
            egui::Align2::LEFT_CENTER,
            name,
            font.clone(),
            weak,
        );
    }
    for (c, (colour, title, side)) in sides.iter().enumerate() {
        let right = rect.left() + columns.left(c) + columns.column;
        painter.text(
            egui::pos2(right, rect.top() + ROW_HEIGHT / 2.0),
            egui::Align2::RIGHT_CENTER,
            title,
            font.clone(),
            *colour,
        );
        // With no reference its column is dashes, whatever the second input carried.
        let shown = c == 0 || reference.is_some();
        for (r, (_, read)) in ROWS.iter().enumerate() {
            let y = rect.top() + (r as f32 + 1.5) * ROW_HEIGHT;
            let value = if shown { read(side) } else { None };
            let text = painter.text(
                egui::pos2(right, y),
                egui::Align2::RIGHT_CENTER,
                reading_text(value),
                font.clone(),
                ui.visuals().text_color(),
            );
            let hover = shown.then(|| value_hover(&view.loudness, r, c)).flatten();
            if let Some(hover) = hover {
                let cell = egui::Rect::from_min_size(
                    egui::pos2(right - columns.column, y - ROW_HEIGHT / 2.0),
                    egui::vec2(columns.column, ROW_HEIGHT),
                )
                .union(text);
                ui.interact(
                    cell,
                    ui.id().with(("loudness_value", r, c)),
                    egui::Sense::hover(),
                )
                .on_hover_text(hover);
            }
        }
    }
}

/// The two bars side by side, centred in `rect`.
fn draw_bars(ui: &mut egui::Ui, view: &MeterBridgeView, rect: egui::Rect) {
    let mut bars_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    let ui = &mut bars_ui;
    let bars_width = 2.0 * BAR_WIDTH + ui.spacing().item_spacing.x;
    ui.add_space((rect.width() - bars_width) / 2.0);
    let bars = [
        (view.song_colour, &view.loudness.song, true),
        (
            view.reference
                .as_ref()
                .map_or(ui.visuals().weak_text_color(), |r| r.colour),
            &view.loudness.reference,
            view.reference.is_some(),
        ),
    ];
    for (colour, side, shown) in bars {
        let (value, tick) = if shown {
            (side.short_term, side.integrated)
        } else {
            (None, None)
        };
        level_bar(
            ui,
            egui::vec2(BAR_WIDTH, rect.height()),
            BAR_RANGE_LUFS,
            value,
            tick,
            BarColour::Solid(colour),
        )
        .on_hover_text(texts::text("meter_bridge.short_term"));
    }
}
