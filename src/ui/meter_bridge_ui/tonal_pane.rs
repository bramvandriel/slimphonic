//! The Tonal balance pane: the song's and the reference's average spectrum over a log
//! frequency axis, as measured (no level matching), on the EQ analyser's dB range and tilt;
//! or, with Difference, one curve of song minus reference around a 0 line.

use eframe::egui;

use super::{MeterBridgeAction, MeterBridgeView, TonalMode};
use crate::meter_bridge::Resolution;
use crate::ui::parametric_eq_ui::{
    analyzer_db_to_y, analyzer_display_db, draw_freq_grid, freq_to_x, ANALYZER_BOTTOM_DB,
    ANALYZER_TOP_DB,
};
use crate::ui::widgets::{button_pill, smooth_through};

/// The canvas' height; its width is the pane's.
pub(super) const CANVAS_HEIGHT: f32 = 190.0;
const PILL_WIDTH: f32 = 72.0;
/// The Difference curve's range either side of 0 dB.
const DIFFERENCE_RANGE_DB: f32 = 12.0;
const LEVEL_GRID_STEP_DB: f32 = 12.0;
const DIFFERENCE_GRID_DB: [f32; 5] = [-12.0, -6.0, 0.0, 6.0, 12.0];
const CURVE_WIDTH: f32 = 1.5;
/// The curves' sampling distance between two band points, px.
const SMOOTH_STEP: f32 = 2.0;

/// The pane's controls (Coarse, Fine, Difference, the legend, Reset) over the canvas.
pub(super) fn draw(ui: &mut egui::Ui, view: &MeterBridgeView) -> Option<MeterBridgeAction> {
    let mut action = None;
    let mode = view.mode;
    ui.horizontal(|ui| {
        for (label, resolution) in [("Coarse", Resolution::Coarse), ("Fine", Resolution::Fine)] {
            if button_pill(ui, label, mode.resolution == resolution, PILL_WIDTH).clicked() {
                action = Some(MeterBridgeAction::SetMode(TonalMode { resolution, ..mode }));
            }
        }
        if view.reference.is_some()
            && button_pill(ui, "Difference", mode.difference, PILL_WIDTH).clicked()
        {
            action = Some(MeterBridgeAction::SetMode(TonalMode {
                difference: !mode.difference,
                ..mode
            }));
        }
        draw_legend(ui, view);
        if button_pill(ui, "Reset", false, PILL_WIDTH).clicked() {
            action = Some(MeterBridgeAction::Reset);
        }
    });
    draw_canvas(ui, view);
    action
}

/// "Song" and the reference's name as one group centred in the space left of Reset (which
/// the caller draws next); a long name is elided so it never pushes Reset.
fn draw_legend(ui: &mut egui::Ui, view: &MeterBridgeView) {
    let spacing = ui.spacing().item_spacing.x;
    let width = (ui.available_width() - spacing - PILL_WIDTH).max(0.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, ui.spacing().interact_size.y),
        egui::Sense::hover(),
    );
    let font = egui::TextStyle::Body.resolve(ui.style());
    let painter = ui.painter_at(rect);
    let galley = |text: &str, colour, max_width: f32| {
        let mut job =
            egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), colour);
        job.wrap.max_width = max_width;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        painter.layout_job(job)
    };
    let song = galley("Song", view.song_colour, width);
    let reference = view.reference.as_ref().map(|r| {
        galley(
            &r.name,
            r.colour,
            (width - song.size().x - spacing).max(0.0),
        )
    });
    let total = song.size().x + reference.as_ref().map_or(0.0, |g| spacing + g.size().x);
    let mut x = rect.center().x - total / 2.0;
    for g in std::iter::once(song).chain(reference) {
        let top = rect.center().y - g.size().y / 2.0;
        let next = x + g.size().x + spacing;
        painter.galley(egui::pos2(x, top), g, egui::Color32::PLACEHOLDER);
        x = next;
    }
}

fn draw_canvas(ui: &mut egui::Ui, view: &MeterBridgeView) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), CANVAS_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let difference = view.mode.difference && view.reference.is_some();
    draw_grid(&painter, rect, difference, visuals);
    let Some(curves) = &view.tonal else {
        return;
    };
    let resolution = view.mode.resolution;
    let line = |levels: &[f32], colour: egui::Color32| {
        let points = levels
            .iter()
            .enumerate()
            .map(|(i, &db)| {
                let hz = resolution.centre_hz(i);
                let y = if difference {
                    difference_y(db, rect)
                } else {
                    analyzer_db_to_y(analyzer_display_db(db, hz), rect)
                };
                egui::pos2(freq_to_x(hz, rect), y)
            })
            .collect::<Vec<_>>();
        painter.add(egui::Shape::line(
            smooth_through(&points, SMOOTH_STEP),
            egui::Stroke::new(CURVE_WIDTH, colour),
        ));
    };
    if difference {
        line(&curves.difference(), visuals.strong_text_color());
    } else {
        if let Some(reference) = &view.reference {
            line(&curves.reference, reference.colour);
        }
        line(&curves.song, view.song_colour);
    }
}

fn difference_y(db: f32, rect: egui::Rect) -> f32 {
    let t = (db / DIFFERENCE_RANGE_DB).clamp(-1.0, 1.0);
    // not a waveform height: a dB axis
    rect.center().y - t * rect.height() / 2.0
}

/// The EQ's frequency grid, then level lines every 12 dB on the analyser's scale, or the
/// Difference's +/- 6 and 12 dB.
fn draw_grid(painter: &egui::Painter, rect: egui::Rect, difference: bool, visuals: &egui::Visuals) {
    draw_freq_grid(painter, rect, visuals, true);
    let weak = visuals.weak_text_color();
    let levels: Vec<f32> = if difference {
        DIFFERENCE_GRID_DB.to_vec()
    } else {
        let steps = ((ANALYZER_TOP_DB - ANALYZER_BOTTOM_DB) / LEVEL_GRID_STEP_DB) as usize;
        (0..=steps)
            .map(|i| ANALYZER_TOP_DB - i as f32 * LEVEL_GRID_STEP_DB)
            .collect()
    };
    for (i, &db) in levels.iter().enumerate() {
        let y = if difference {
            difference_y(db, rect)
        } else {
            analyzer_db_to_y(db, rect)
        };
        // The 0 dB line of the Difference is its horizon.
        let strength = if difference && db == 0.0 { 1.0 } else { 0.35 };
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, weak.gamma_multiply(strength)),
        );
        // The outer lines are the canvas' edges: their labels would sit outside it or on
        // the frequency row.
        if i != 0 && i + 1 != levels.len() {
            let text = if difference {
                format!("{db:+.0}")
            } else {
                format!("{db:.0}")
            };
            painter.text(
                egui::pos2(rect.left() + 2.0, y),
                egui::Align2::LEFT_BOTTOM,
                text,
                crate::fonts::small_font(),
                weak,
            );
        }
    }
}
