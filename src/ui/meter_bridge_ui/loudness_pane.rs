//! The Loudness and dynamics pane, four columns spread over the pane's inner width with even
//! gaps: the labels, the song's numbers, the reference's numbers, and the "Short-term" meters
//! (two vertical bars, -36 to 0 LUFS, moving with the short-term value, the integrated value
//! as a tick) with the Reset pill under them. The line that says how much louder or quieter
//! the reference is sits under the numbers.

use eframe::egui;

use super::{MeterBridgeAction, MeterBridgeView};
use crate::meter_bridge::{LoudnessReadings, SideReadings};
use crate::ui::widgets::{button_pill, level_bar, text_width_in_font, BarColour};

const ROW_HEIGHT: f32 = 13.0;
/// The widest a value is written, for the value columns' width.
const WIDEST_VALUE: &str = "-100.0 LUFS";
const METERS_HEADING: &str = "Short-term";
const BAR_WIDTH: f32 = 16.0;
const BAR_HEIGHT: f32 = 88.0;
const BAR_RANGE_LUFS: (f32, f32) = (-36.0, 0.0);
const PILL_WIDTH: f32 = 72.0;
/// Under half a tenth of a LU the two read the same.
const LEVEL_LU: f32 = 0.05;
const INCOMPLETE: &str = "incomplete since Reset";

/// A row's name, its unit and the reading it takes from a side.
type Row = (&'static str, &'static str, fn(&SideReadings) -> Option<f32>);

const ROWS: [Row; 8] = [
    ("Momentary", "LUFS", |s| s.momentary),
    ("Short-term", "LUFS", |s| s.short_term),
    ("Integrated", "LUFS", |s| s.integrated),
    ("Range (LRA)", "LU", |s| s.lra),
    ("True peak", "dBTP", |s| s.true_peak),
    ("PLR", "dB", |s| s.plr),
    ("PSR", "dB", |s| s.psr),
    ("Low-end crest", "dB", |s| s.low_crest),
];

/// A reading as shown: one decimal and its unit, or a dash.
pub(super) fn reading_text(value: Option<f32>, unit: &str) -> String {
    value.map_or("–".to_string(), |v| format!("{v:.1} {unit}"))
}

/// The "reference is x.x LU louder / quieter" lines, short-term then integrated; a line is
/// left out while either side lacks that reading.
pub(super) fn difference_lines(loudness: &LoudnessReadings) -> Vec<String> {
    let line = |song: Option<f32>, reference: Option<f32>, name: &str| {
        let diff = reference? - song?;
        Some(if diff.abs() < LEVEL_LU {
            format!("reference is level with the song, 0.0 LU ({name})")
        } else {
            let how = if diff > 0.0 { "louder" } else { "quieter" };
            format!("reference is {:.1} LU {how} ({name})", diff.abs())
        })
    };
    let (song, reference) = (&loudness.song, &loudness.reference);
    [
        line(song.short_term, reference.short_term, "short-term"),
        line(song.integrated, reference.integrated, "integrated"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The columns' measured widths, and the gap that spreads them over `width`.
struct Columns {
    label: f32,
    value: f32,
    meters: f32,
    gap: f32,
}

impl Columns {
    fn new(ui: &egui::Ui, width: f32) -> Self {
        let font = egui::TextStyle::Small.resolve(ui.style());
        let text = |t: &str| text_width_in_font(ui, t, &font);
        let label = ROWS.iter().map(|r| text(r.0)).fold(0.0, f32::max);
        let value = [WIDEST_VALUE, "Song", "Reference"]
            .into_iter()
            .map(text)
            .fold(0.0, f32::max);
        let bars = 2.0 * BAR_WIDTH + ui.spacing().item_spacing.x;
        let meters = [PILL_WIDTH, bars, text(METERS_HEADING)]
            .into_iter()
            .fold(0.0, f32::max);
        let gap = ((width - label - 2.0 * value - meters) / 3.0).max(ui.spacing().item_spacing.x);
        Columns {
            label,
            value,
            meters,
            gap,
        }
    }

    /// The right edge of value column `c` (0 song, 1 reference), from the pane's left.
    fn value_right(&self, c: usize) -> f32 {
        self.label + (c + 1) as f32 * (self.gap + self.value)
    }
}

pub(super) fn draw(ui: &mut egui::Ui, view: &MeterBridgeView) -> Option<MeterBridgeAction> {
    let mut action = None;
    let columns = Columns::new(ui, ui.available_width());
    let numbers_width = ui.available_width() - columns.meters - ui.spacing().item_spacing.x;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(numbers_width);
            draw_numbers(ui, view, &columns, numbers_width);
            for line in difference_lines(&view.loudness) {
                ui.add(egui::Label::new(egui::RichText::new(line).small()).truncate());
            }
            if view.loudness.incomplete {
                ui.label(egui::RichText::new(INCOMPLETE).small());
            }
        });
        ui.vertical(|ui| {
            ui.set_width(columns.meters);
            draw_meters_heading(ui, columns.meters);
            draw_bars(ui, view, columns.meters);
            if button_pill(ui, "Reset", false, PILL_WIDTH).clicked() {
                action = Some(MeterBridgeAction::Reset);
            }
        });
    });
    action
}

/// The numbers' header line and rows, painted at the columns' offsets.
fn draw_numbers(ui: &mut egui::Ui, view: &MeterBridgeView, columns: &Columns, width: f32) {
    let reference = view.reference.as_ref();
    let sides = [
        (view.song_colour, "Song".to_string(), &view.loudness.song),
        (
            reference.map_or(ui.visuals().weak_text_color(), |r| r.colour),
            reference.map_or("Reference".to_string(), |r| r.name.clone()),
            &view.loudness.reference,
        ),
    ];
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, ROW_HEIGHT * (ROWS.len() + 1) as f32),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let weak = ui.visuals().weak_text_color();
    for (c, (colour, title, side)) in sides.iter().enumerate() {
        let right = rect.left() + columns.value_right(c);
        // A long reference name is cut to its own column, never into the Song's.
        let mut job =
            egui::text::LayoutJob::simple_singleline(title.clone(), font.clone(), *colour);
        job.wrap.max_width = columns.value;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        let top = rect.top() + (ROW_HEIGHT - galley.size().y) / 2.0;
        painter.galley(egui::pos2(right - galley.size().x, top), galley, *colour);
        // With no reference its column is dashes, whatever the second input carried.
        let shown = c == 0 || reference.is_some();
        for (r, (name, unit, read)) in ROWS.iter().enumerate() {
            let y = rect.top() + (r as f32 + 1.5) * ROW_HEIGHT;
            if c == 0 {
                painter.text(
                    egui::pos2(rect.left(), y),
                    egui::Align2::LEFT_CENTER,
                    name,
                    font.clone(),
                    weak,
                );
            }
            let value = if shown { read(side) } else { None };
            painter.text(
                egui::pos2(right, y),
                egui::Align2::RIGHT_CENTER,
                reading_text(value, unit),
                font.clone(),
                ui.visuals().text_color(),
            );
        }
    }
}

/// "Short-term", centred over the bars on the numbers' header line.
fn draw_meters_heading(ui: &mut egui::Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ROW_HEIGHT), egui::Sense::hover());
    ui.painter_at(rect).text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        METERS_HEADING,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().text_color(),
    );
}

/// The two bars, centred in the meters column.
fn draw_bars(ui: &mut egui::Ui, view: &MeterBridgeView, width: f32) {
    ui.horizontal(|ui| {
        let bars_width = 2.0 * BAR_WIDTH + ui.spacing().item_spacing.x;
        ui.add_space((width - bars_width) / 2.0);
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
                egui::vec2(BAR_WIDTH, BAR_HEIGHT),
                BAR_RANGE_LUFS,
                value,
                tick,
                BarColour::Solid(colour),
            )
            .on_hover_text("Short-term loudness, -36 to 0 LUFS; the line is the integrated value");
        }
    });
}
