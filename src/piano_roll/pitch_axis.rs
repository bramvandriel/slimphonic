//! The note grid's pitch axis: which pitches are rows, where each row sits, and what a move by
//! rows means. Every rect, hit test and scroll position of the grid asks it, so the row height
//! lives here only. Two forms, one per piano roll tab: Piano (one row per semitone, 12..=127)
//! and Scale (one row per note of the song's scale in that range). A pitch outside the Scale
//! rows has no row of its own: it is a thin line on the boundary between its neighbours.

use super::{HIGH_NOTE, LOW_NOTE};
use crate::midi_clip::{NoteKey, PitchView};

pub(super) const ROW_H: f32 = 14.0;

/// How tall the line of a pitch with no row is drawn.
const LINE_H: f32 = 3.0;
/// How far apart two such lines in one gap sit (each 2 px from the boundary).
const LINE_PAIR_GAP: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PitchAxis {
    Piano,
    Scale(ScaleRows),
}

/// The Scale axis: the scale and where its rows start and end in 12..=127. Small and `Copy`,
/// so the frame builds it once and every per-note call is a few bit operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScaleRows {
    scale: scale_steps::Scale,
    /// The pitch class of the scale's root.
    root: u8,
    /// The highest and the lowest scale notes in 12..=127: the first and the last row.
    top_pitch: u8,
    bottom_pitch: u8,
    top_step: i32,
    bottom_step: i32,
}

impl PitchAxis {
    /// The axis a clip shows: its tab's, in the song's key. A scale with no note in the range
    /// cannot happen for the twelve scales; it shows the piano.
    pub(super) fn for_view(view: PitchView, key: NoteKey) -> Self {
        if view == PitchView::Piano {
            return Self::Piano;
        }
        let scale = key.1.steps(key.0);
        let notes = || (LOW_NOTE..=HIGH_NOTE).filter(|&p| scale.contains(p));
        match (notes().next_back(), notes().next()) {
            (Some(top_pitch), Some(bottom_pitch)) => Self::Scale(ScaleRows {
                scale,
                root: key.0 % 12,
                top_pitch,
                bottom_pitch,
                top_step: scale.step_of(top_pitch).0,
                bottom_step: scale.step_of(bottom_pitch).0,
            }),
            _ => Self::Piano,
        }
    }

    /// How many rows the grid has.
    pub(super) fn rows(self) -> usize {
        match self {
            Self::Piano => (HIGH_NOTE - LOW_NOTE) as usize + 1,
            Self::Scale(s) => (s.top_step - s.bottom_step) as usize + 1,
        }
    }

    pub(super) fn content_height(self) -> f32 {
        self.rows() as f32 * ROW_H
    }

    /// The row of `pitch`, 0 at the top (negative above the grid, past `rows()` below it). On
    /// Scale a pitch with no row sits between two: the row a full-height note centred on its
    /// line would start at.
    pub(super) fn row_of(self, pitch: u8) -> f32 {
        match self {
            Self::Piano => (HIGH_NOTE as i32 - pitch as i32) as f32,
            Self::Scale(s) => match s.row(pitch) {
                Some(row) => row as f32,
                None => s.line_centre(pitch) / ROW_H - 0.5,
            },
        }
    }

    /// The y extent of a note of `pitch`, from the grid's top: (top, bottom). A full row, or on
    /// Scale for a pitch with no row a [`LINE_H`] line on the boundary between two rows.
    pub(super) fn span(self, pitch: u8) -> (f32, f32) {
        match self {
            Self::Scale(s) if s.row(pitch).is_none() => {
                let centre = s.line_centre(pitch);
                (centre - LINE_H / 2.0, centre + LINE_H / 2.0)
            }
            _ => {
                let top = self.row_of(pitch) * ROW_H;
                (top, top + ROW_H)
            }
        }
    }

    /// Whether a note of `pitch` can be edited on this axis: on Scale only a scale note in
    /// the grid's range.
    pub(super) fn editable(self, pitch: u8) -> bool {
        match self {
            Self::Piano => true,
            Self::Scale(s) => s.row(pitch).is_some(),
        }
    }

    /// The pitch a click or paint on `row` places; a row off the grid counts as its nearest.
    pub(super) fn pitch_at_row(self, row: i32) -> u8 {
        match self {
            Self::Piano => (HIGH_NOTE as i32 - row).clamp(LOW_NOTE as i32, HIGH_NOTE as i32) as u8,
            Self::Scale(s) => {
                let row = row.clamp(0, self.rows() as i32 - 1);
                // Every step between the two end rows is a note of the scale.
                s.scale.pitch_of(s.top_step - row).unwrap_or(s.top_pitch)
            }
        }
    }

    /// The pitch of the row under `y`, measured from the grid's top, clamped onto the grid.
    pub(super) fn pitch_at_y(self, y: f32) -> u8 {
        self.pitch_at_row((y / ROW_H).floor() as i32)
    }

    /// The pitch of the row under `y`, `None` off the grid.
    pub(super) fn pitch_at_y_on_grid(self, y: f32) -> Option<u8> {
        let row = (y / ROW_H).floor() as i32;
        (0..self.rows() as i32)
            .contains(&row)
            .then(|| self.pitch_at_row(row))
    }

    /// Where the point `y` of this axis lies on `to`: the row of the pitch there, and the
    /// same way into it (a tab switch keeps what is at the viewport's centre).
    pub(super) fn y_on(self, y: f32, to: Self) -> f32 {
        // The nudge keeps float noise at a row's very edge on one side of it.
        let row = y / ROW_H + 1e-3;
        (to.row_of(self.pitch_at_row(row.floor() as i32)) + row.fract()) * ROW_H
    }

    /// The y, from the grid's top, of the top edge of row `row` (fractions allowed).
    pub(super) fn y_of_row(row: f32) -> f32 {
        row * ROW_H
    }

    /// How many rows a vertical pointer travel of `dy` points moves, to the nearest.
    pub(super) fn rows_in(self, dy: f32) -> i32 {
        (dy / ROW_H).round() as i32
    }

    /// The pitch after moving `by` steps up (semitones on Piano, scale steps on Scale), `None` when no note can hold it.
    /// A pitch already off the grid (an imported note) may move, so this is the note range, not
    /// the grid's; [`Self::cut_shift`] decides how far a selection may go.
    pub(super) fn shift(self, pitch: u8, by: i32) -> Option<u8> {
        match self {
            Self::Piano => u8::try_from(pitch as i32 + by).ok(),
            // Scale steps; a pitch with no row has no step to count from.
            Self::Scale(s) => s.scale.shift(pitch, by),
        }
    }

    /// The largest part of `by` steps the whole of `pitches` can take: no pitch leaves the grid
    /// further than it already is, so every note of a selection moves by the same amount and it
    /// keeps its shape. A pitch below the grid may rise but not sink. 0 for no pitches.
    pub(super) fn cut_shift(self, pitches: impl IntoIterator<Item = u8>, by: i32) -> i32 {
        let (mut most_down, mut most_up, mut any) = (i32::MIN, i32::MAX, false);
        for p in pitches {
            any = true;
            // The pitch's place and the grid's two ends, all in steps.
            let (at, bottom, top) = match self {
                Self::Piano => (p as i32, LOW_NOTE as i32, HIGH_NOTE as i32),
                Self::Scale(s) => (s.scale.step_of(p).0, s.bottom_step, s.top_step),
            };
            most_down = most_down.max(at.min(bottom) - at);
            most_up = most_up.min(at.max(top) - at);
        }
        if any {
            by.clamp(most_down, most_up)
        } else {
            0
        }
    }

    /// How many steps an octave is.
    pub(super) fn octave_rows(self) -> i32 {
        match self {
            Self::Piano => 12,
            Self::Scale(s) => s.scale.len() as i32,
        }
    }

    /// Whether the row of `pitch` carries a label: the C rows on Piano, every row on Scale.
    pub(super) fn labels(self, pitch: u8) -> bool {
        match self {
            Self::Piano => pitch.is_multiple_of(12),
            Self::Scale(_) => true,
        }
    }

    /// Whether a line is drawn above the row of `pitch`: the C rows on Piano, the root's on
    /// Scale.
    pub(super) fn marks_octave(self, pitch: u8) -> bool {
        match self {
            Self::Piano => pitch.is_multiple_of(12),
            Self::Scale(s) => pitch % 12 == s.root,
        }
    }
}

impl ScaleRows {
    /// The row of `pitch`, `None` unless it is a scale note inside the grid's range.
    fn row(&self, pitch: u8) -> Option<i32> {
        let inside = (self.bottom_pitch..=self.top_pitch).contains(&pitch);
        (inside && self.scale.contains(pitch)).then(|| self.top_step - self.scale.step_of(pitch).0)
    }

    /// The y of the middle of the line of a pitch with no row, from the grid's top. Between
    /// two rows it is on their boundary; two pitches in one gap (a gap of three semitones)
    /// sit 2 px either side, the lower below. Past either end it lies inside the grid, on
    /// the last row's outer edge.
    fn line_centre(&self, pitch: u8) -> f32 {
        if pitch > self.top_pitch {
            return LINE_H / 2.0;
        }
        if pitch < self.bottom_pitch {
            return (self.top_step - self.bottom_step + 1) as f32 * ROW_H - LINE_H / 2.0;
        }
        let (step, above_step) = self.scale.step_of(pitch);
        let below = pitch - above_step as u8;
        let next = self.scale.pitch_of(step + 1).unwrap_or(HIGH_NOTE);
        let between = (next - below - 1) as f32;
        // The lower neighbour's row starts at the boundary.
        (self.top_step - step) as f32 * ROW_H
            + ((between + 1.0) / 2.0 - above_step as f32) * LINE_PAIR_GAP
    }
}

#[cfg(test)]
#[path = "pitch_axis_tests.rs"]
mod tests;
