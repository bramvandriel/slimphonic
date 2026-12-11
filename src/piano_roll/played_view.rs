//! The note grid's played view: with the performance panel changing a clip's notes, each
//! note's outline stays where it is written and its fill moves to where it plays
//! (`midi_performance::PlayedNote`, built by the caller); a note Chance skipped is its outline
//! alone; a note the panel added is a fill alone, half transparent. Hit-testing never reads
//! it.

use crate::midi_clip::{ExpressionValues, MidiNote};
use crate::midi_performance::PlayedNote;
use crate::texts;
use eframe::egui;

/// Where the fill of a note written at `outline` goes when it plays from x `played.0` to
/// `played.1` (`None`: as written, the fill is the outline).
pub(super) fn played_fill(outline: egui::Rect, played: Option<(f32, f32)>) -> egui::Rect {
    played.map_or(outline, |(left, right)| {
        egui::Rect::from_x_y_ranges(left..=right, outline.y_range())
    })
}

/// How much of a written note's fill an added note's keeps.
pub(super) const ADDED_OPACITY: f32 = 0.5;

/// An added note at `rect`: `fill` at [`ADDED_OPACITY`], no outline (it has no written note
/// to edit).
pub(super) fn added_note_shape(rect: egui::Rect, fill: egui::Color32) -> egui::Shape {
    egui::Shape::rect_filled(rect, 2.0, fill.gamma_multiply(ADDED_OPACITY))
}

/// The hover text of a note whose played pan or tuning differs from what is written.
pub(super) fn hover_text(written: &MidiNote, played: &PlayedNote) -> Option<String> {
    let at_start = ExpressionValues::of(written);
    let mut parts = Vec::new();
    let pan = played.pan.unwrap_or(0.0);
    if (pan - at_start.pan.unwrap_or(0.0)).abs() > 1e-4 {
        parts.push(texts::fill(
            "piano_roll.played_pan",
            &[("pan", &pan_text(pan))],
        ));
    }
    let tuning = played.tuning.unwrap_or(0.0);
    if (tuning - at_start.tuning.unwrap_or(0.0)).abs() > 1e-4 {
        // Tuning's expression is in semitones.
        let cents = format!("{:+.0}", tuning * 100.0);
        parts.push(texts::fill(
            "piano_roll.played_tuning",
            &[("cents", &cents)],
        ));
    }
    (!parts.is_empty())
        .then(|| texts::fill("piano_roll.played_note", &[("changes", &parts.join(", "))]))
}

/// Pan's -1..1 as "L 12%", "C" or "R 40%".
fn pan_text(pan: f32) -> String {
    let percent = (pan.abs() * 100.0).round();
    match pan {
        _ if percent == 0.0 => "C".to_string(),
        p if p < 0.0 => format!("L {percent:.0}%"),
        _ => format!("R {percent:.0}%"),
    }
}
