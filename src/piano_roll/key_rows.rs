//! One row of the note grid's key column and the grid row beside it, drawn by pitch: the key's
//! colour, the row's background, the tints of a sounding pitch and of a held key, the separator,
//! the octave line and the label. The colours come from `widgets::piano_keys`; the pitch axis
//! only says which pitches are rows, whether one is labelled and whether one starts an octave.

use super::pitch_axis::PitchAxis;
use crate::midi_clip::{note_name_in_key, NoteKey};
use crate::ui::widgets::{key_colours, row_background};
use eframe::egui;

/// What a sounding pitch tints its row with, all from the colour the notes are drawn in: the
/// grid row and a black key take it muted as a track row's tint, a white key a little more of
/// it, so the two keys stay apart; a key held down with the mouse more of it (a white key
/// less than a black one, which is already dark), so a press reads as a press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SoundingTint {
    pub(super) row: egui::Color32,
    pub(super) black_key: egui::Color32,
    pub(super) white_key: egui::Color32,
    pub(super) pressed_white_key: egui::Color32,
    pub(super) pressed_black_key: egui::Color32,
}

/// How much of the note colour a mouse-held white / black key takes.
const PRESSED_WHITE_KEY_BLEND: f32 = 0.35;
const PRESSED_BLACK_KEY_BLEND: f32 = 0.7;

impl SoundingTint {
    pub(super) fn of(note_color: egui::Color32) -> Self {
        let row = crate::theme::muted_accent(note_color);
        Self {
            row,
            black_key: row,
            white_key: crate::blend_color(row, note_color, 0.2),
            pressed_white_key: crate::blend_color(row, note_color, PRESSED_WHITE_KEY_BLEND),
            pressed_black_key: crate::blend_color(row, note_color, PRESSED_BLACK_KEY_BLEND),
        }
    }
}

/// What the rows of one frame share.
pub(super) struct KeyRowLook<'a> {
    pub(super) axis: PitchAxis,
    pub(super) visuals: &'a egui::Visuals,
    pub(super) tint: SoundingTint,
    /// The key the labels are spelled in.
    pub(super) note_key: Option<NoteKey>,
}

/// Draws the row of `pitch`: its key in `key_rect`, its background in `grid_row_rect` (the two
/// side by side, one row tall). `sounding` tints both; `name` is a `clap.note-name` label that
/// replaces the row's own on every named row, whatever the pitch.
pub(super) fn draw_key_row(
    painter: &egui::Painter,
    key_rect: egui::Rect,
    grid_row_rect: egui::Rect,
    pitch: u8,
    look: &KeyRowLook,
    sounding: bool,
    name: Option<&str>,
) {
    let colours = key_colours(pitch);
    painter.rect_filled(key_rect, 0.0, colours.fill);
    painter.rect_filled(grid_row_rect, 0.0, row_background(pitch, look.visuals));
    if sounding {
        let key = if colours.black {
            look.tint.black_key
        } else {
            look.tint.white_key
        };
        painter.rect_filled(key_rect, 0.0, key);
        painter.rect_filled(grid_row_rect, 0.0, look.tint.row);
    }
    // A mid-gray separator under every key, so adjacent white keys don't fuse.
    painter.line_segment(
        [key_rect.left_bottom(), key_rect.right_bottom()],
        egui::Stroke::new(1.0_f32, egui::Color32::from_gray(140)),
    );
    if look.axis.marks_octave(pitch) {
        painter.line_segment(
            [
                key_rect.left_top(),
                egui::pos2(grid_row_rect.right(), key_rect.top()),
            ],
            egui::Stroke::new(1.0_f32, look.visuals.weak_text_color()),
        );
    }
    if look.axis.labels(pitch) || name.is_some() {
        // A name can land on a black key; keep it legible.
        painter.text(
            egui::pos2(key_rect.left() + 4.0, key_rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            name.map(str::to_string)
                .unwrap_or_else(|| note_name_in_key(pitch, look.note_key)),
            crate::fonts::small_font(),
            colours.label,
        );
    }
}

/// The key the mouse holds, over its row.
pub(super) fn draw_held_key(
    painter: &egui::Painter,
    key_rect: egui::Rect,
    pitch: u8,
    tint: &SoundingTint,
) {
    painter.rect_filled(
        key_rect,
        0.0,
        if key_colours(pitch).black {
            tint.pressed_black_key
        } else {
            tint.pressed_white_key
        },
    );
}

#[cfg(test)]
#[path = "key_rows_tests.rs"]
mod tests;
