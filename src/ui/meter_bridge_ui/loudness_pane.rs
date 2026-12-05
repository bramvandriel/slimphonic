//! The Loudness and dynamics pane: two columns of numbers (song, reference), the line that says
//! how much louder or quieter the reference is, a Reset pill, and beside them two vertical
//! bars (-36 to 0 LUFS) moving with the short-term value, the integrated value as a tick.

use eframe::egui;

use super::{MeterBridgeAction, MeterBridgeView};
use crate::meter_bridge::{LoudnessReadings, SideReadings};
use crate::ui::widgets::{button_pill, level_bar, BarColour};

const ROW_HEIGHT: f32 = 13.0;
const LABEL_WIDTH: f32 = 78.0;
const VALUE_WIDTH: f32 = 62.0;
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

pub(super) fn draw(ui: &mut egui::Ui, view: &MeterBridgeView) -> Option<MeterBridgeAction> {
    let mut action = None;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(LABEL_WIDTH + 2.0 * VALUE_WIDTH);
            draw_numbers(ui, view);
            for line in difference_lines(&view.loudness) {
                ui.add(egui::Label::new(egui::RichText::new(line).small()).truncate());
            }
            if view.loudness.incomplete {
                ui.label(egui::RichText::new(INCOMPLETE).small());
            }
        });
        ui.vertical(|ui| {
            draw_bars(ui, view);
            if button_pill(ui, "Reset", false, PILL_WIDTH).clicked() {
                action = Some(MeterBridgeAction::Reset);
            }
        });
    });
    action
}

fn draw_numbers(ui: &mut egui::Ui, view: &MeterBridgeView) {
    let reference = view.reference.as_ref();
    let columns = [
        (view.song_colour, "Song".to_string(), &view.loudness.song),
        (
            reference.map_or(ui.visuals().weak_text_color(), |r| r.colour),
            reference.map_or("Reference".to_string(), |r| r.name.clone()),
            &view.loudness.reference,
        ),
    ];
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(
            LABEL_WIDTH + 2.0 * VALUE_WIDTH,
            ROW_HEIGHT * (ROWS.len() + 1) as f32,
        ),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let weak = ui.visuals().weak_text_color();
    for (c, (colour, title, side)) in columns.iter().enumerate() {
        let right = rect.left() + LABEL_WIDTH + (c + 1) as f32 * VALUE_WIDTH;
        painter.text(
            egui::pos2(right, rect.top() + ROW_HEIGHT / 2.0),
            egui::Align2::RIGHT_CENTER,
            title,
            font.clone(),
            *colour,
        );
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

fn draw_bars(ui: &mut egui::Ui, view: &MeterBridgeView) {
    ui.horizontal(|ui| {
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
