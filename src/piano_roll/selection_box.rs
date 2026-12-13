//! The selection box: a faint rectangle behind two or more selected notes, rounded out to whole
//! bars unless the box drag that made the selection was released with the precision modifier
//! (`MidiClip::tight_box`), and at least `MIN_ROWS` rows high. A pure function of the notes and
//! the selection, recomputed every frame.

use super::edit_ops::ResizeEdge;
use super::pitch_axis::PitchAxis;
use crate::midi_clip::MidiNote;
use eframe::egui;
use std::collections::HashSet;

/// The box's fill alpha: enough to read as a group over the row stripes, not enough to hide the
/// notes' own selection outline.
pub(super) const FILL_ALPHA: f32 = 0.18;
/// The width of a border's handle strip, in px.
const HANDLE_WIDTH: f32 = 6.0;
/// The fewest rows the box covers, so a one-row selection is still a box.
const MIN_ROWS: f32 = 3.0;
/// How far past a bar line a note may end without adding a bar.
const BAR_TOLERANCE: f32 = 1e-4;

/// The beat span of the box: the selected notes' extent, rounded out to whole bars unless
/// `tight`. None with fewer than two selected notes.
pub(super) fn span(
    notes: &[MidiNote],
    selected: &HashSet<u64>,
    tight: bool,
    bar_beats: f32,
) -> Option<(f32, f32)> {
    let (mut from, mut to, mut count) = (f32::MAX, f32::MIN, 0);
    for n in notes.iter().filter(|n| selected.contains(&n.id)) {
        from = from.min(n.start_beat);
        to = to.max(n.start_beat + n.length_beats);
        count += 1;
    }
    if count < 2 {
        None
    } else if tight {
        Some((from, to))
    } else {
        Some((
            (from / bar_beats + BAR_TOLERANCE).floor() * bar_beats,
            (to / bar_beats - BAR_TOLERANCE).ceil() * bar_beats,
        ))
    }
}

/// The rows the box covers, as (top, bottom) in row units: `lo`..`hi` grown to `MIN_ROWS`
/// (one above and one below a single row), shifted inward at the grid's top or bottom.
pub(super) fn rows(lo: f32, hi: f32, total: f32) -> (f32, f32) {
    let (mut lo, mut hi) = (lo, hi);
    let extra = (MIN_ROWS - (hi - lo)).max(0.0);
    let above = (extra / 2.0).floor();
    lo -= above;
    hi += extra - above;
    if lo < 0.0 {
        hi -= lo;
        lo = 0.0;
    }
    if hi > total {
        lo = (lo - (hi - total)).max(0.0);
        hi = total;
    }
    (lo, hi)
}

/// The box's beat span for the clip's two sets `(selected, tight_box)`.
pub(super) fn current_span(
    notes: &[MidiNote],
    (selected, tight_box): (&HashSet<u64>, Option<&HashSet<u64>>),
    bar_beats: f32,
) -> Option<(f32, f32)> {
    span(notes, selected, tight_box == Some(selected), bar_beats)
}

/// The box's rect over the beats `from..to` and the rows of the `selected` notes; `grid_top` is
/// the y of the first row, `x_of` maps a beat to x.
pub(super) fn rect(
    (from, to): (f32, f32),
    notes: &[MidiNote],
    selected: &HashSet<u64>,
    axis: PitchAxis,
    x_of: impl Fn(f32) -> f32,
    grid_top: f32,
) -> egui::Rect {
    let picked = || notes.iter().filter(|n| selected.contains(&n.id));
    let lo = picked()
        .map(|n| axis.row_of(n.note))
        .fold(f32::MAX, f32::min);
    let hi = picked()
        .map(|n| axis.row_of(n.note) + 1.0)
        .fold(f32::MIN, f32::max);
    let (top, bottom) = rows(lo, hi, axis.rows() as f32);
    egui::Rect::from_min_max(
        egui::pos2(x_of(from), grid_top + PitchAxis::y_of_row(top)),
        egui::pos2(x_of(to), grid_top + PitchAxis::y_of_row(bottom)),
    )
}

/// Paints the box's fill, behind the notes.
pub(super) fn draw(painter: &egui::Painter, rect: egui::Rect) {
    let fill = crate::theme::palette()
        .selection_fill
        .gamma_multiply(FILL_ALPHA);
    painter.rect_filled(rect, 0.0, fill);
}

/// Paints the `edge` border as a 1 px line: the handle under the pointer or being dragged.
pub(super) fn draw_border(painter: &egui::Painter, rect: egui::Rect, edge: ResizeEdge) {
    let x = match edge {
        ResizeEdge::Left => rect.left(),
        ResizeEdge::Right => rect.right(),
    };
    let stroke = egui::Stroke::new(1.0_f32, crate::theme::palette().selection_stroke);
    painter.vline(x, rect.y_range(), stroke);
}

/// The border whose handle strip holds `pos`: `HANDLE_WIDTH` just outside it, or just inside
/// when that would leave the grid (`grid_left` is where beat 0 is drawn).
pub(super) fn handle_at(rect: egui::Rect, grid_left: f32, pos: egui::Pos2) -> Option<ResizeEdge> {
    let strip = |x: f32, outward: f32| {
        let outward = if x + outward * HANDLE_WIDTH < grid_left {
            -outward
        } else {
            outward
        };
        let (a, b) = (x, x + outward * HANDLE_WIDTH);
        egui::Rect::from_x_y_ranges(a.min(b)..=a.max(b), rect.y_range())
    };
    [
        (ResizeEdge::Left, rect.left(), -1.0),
        (ResizeEdge::Right, rect.right(), 1.0),
    ]
    .into_iter()
    .find(|&(_, x, outward)| strip(x, outward).contains(pos))
    .map(|(edge, ..)| edge)
}
