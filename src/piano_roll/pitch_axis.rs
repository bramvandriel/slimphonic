//! The note grid's pitch axis: which pitches are rows, where each row sits, and what a move by
//! rows means. Every rect, hit test and scroll position of the grid asks it, so the row height
//! lives here only. Today only the piano axis exists (one row per semitone, 12..=127).

use super::{HIGH_NOTE, LOW_NOTE};

pub(super) const ROW_H: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PitchAxis {
    Piano,
}

impl PitchAxis {
    /// How many rows the grid has.
    pub(super) fn rows(self) -> usize {
        (HIGH_NOTE - LOW_NOTE) as usize + 1
    }

    pub(super) fn content_height(self) -> f32 {
        self.rows() as f32 * ROW_H
    }

    /// The row of `pitch`, 0 at the top (negative above the grid, past `rows()` below it).
    pub(super) fn row_of(self, pitch: u8) -> f32 {
        (HIGH_NOTE as i32 - pitch as i32) as f32
    }

    /// The y extent of a note of `pitch`, from the grid's top: (top, bottom).
    pub(super) fn span(self, pitch: u8) -> (f32, f32) {
        let top = self.row_of(pitch) * ROW_H;
        (top, top + ROW_H)
    }

    /// Whether a note of `pitch` can be edited on this axis.
    #[allow(dead_code)] // the Scale axis's locked notes ask it; every Piano pitch is editable
    pub(super) fn editable(self, _pitch: u8) -> bool {
        true
    }

    /// The pitch a click or paint on `row` places; a row off the grid counts as its nearest.
    pub(super) fn pitch_at_row(self, row: i32) -> u8 {
        (HIGH_NOTE as i32 - row).clamp(LOW_NOTE as i32, HIGH_NOTE as i32) as u8
    }

    /// The pitch of the row under `y`, measured from the grid's top, clamped onto the grid.
    pub(super) fn pitch_at_y(self, y: f32) -> u8 {
        self.pitch_at_row((y / ROW_H).floor() as i32)
    }

    /// The pitch of the row under `y`, `None` off the grid.
    pub(super) fn pitch_at_y_on_grid(self, y: f32) -> Option<u8> {
        let note = HIGH_NOTE as i32 - (y / ROW_H).floor() as i32;
        (LOW_NOTE as i32..=HIGH_NOTE as i32)
            .contains(&note)
            .then_some(note as u8)
    }

    /// How many rows a vertical pointer travel of `dy` points moves, to the nearest.
    pub(super) fn rows_in(self, dy: f32) -> i32 {
        (dy / ROW_H).round() as i32
    }

    /// The pitch after moving `by` steps up (semitones), `None` when no note can hold it.
    /// A pitch already off the grid (an imported note) may move, so this is the note range, not
    /// the grid's; [`Self::cut_shift`] decides how far a selection may go.
    pub(super) fn shift(self, pitch: u8, by: i32) -> Option<u8> {
        u8::try_from(pitch as i32 + by).ok()
    }

    /// The largest part of `by` steps the whole of `pitches` can take: no pitch leaves the grid
    /// further than it already is, so every note of a selection moves by the same amount and it
    /// keeps its shape. A pitch below the grid may rise but not sink. 0 for no pitches.
    pub(super) fn cut_shift(self, pitches: impl IntoIterator<Item = u8>, by: i32) -> i32 {
        let (mut most_down, mut most_up, mut any) = (i32::MIN, i32::MAX, false);
        for p in pitches {
            any = true;
            let p = p as i32;
            most_down = most_down.max(p.min(LOW_NOTE as i32) - p);
            most_up = most_up.min(p.max(HIGH_NOTE as i32) - p);
        }
        if any {
            by.clamp(most_down, most_up)
        } else {
            0
        }
    }

    /// How many steps an octave is.
    pub(super) fn octave_rows(self) -> i32 {
        12
    }

    /// Whether the row of `pitch` carries a label.
    pub(super) fn labels(self, pitch: u8) -> bool {
        pitch.is_multiple_of(12)
    }

    /// Whether a line is drawn above the row of `pitch`.
    pub(super) fn marks_octave(self, pitch: u8) -> bool {
        pitch.is_multiple_of(12)
    }
}

#[cfg(test)]
#[path = "pitch_axis_tests.rs"]
mod tests;
