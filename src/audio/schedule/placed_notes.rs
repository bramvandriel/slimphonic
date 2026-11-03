//! A track's placed notes with their mid-note expression curves, as the GUI
//! builds them (`CurvedNote`) and the audio thread reads them (`PlacedNotes`).

use super::*;
use crate::midi_clip::{
    ExpressionPoint, NoteExpression, NoteExpressionKind, MAX_EXPRESSION_POINTS,
};
use crate::time::frame_at_beat;

/// The kinds that can have points after the note-on, in curve-slot order. Pan
/// rides on the note-on only.
pub const CURVE_KINDS: [NoteExpressionKind; 3] = [
    NoteExpressionKind::Tuning,
    NoteExpressionKind::Pressure,
    NoteExpressionKind::Brightness,
];

/// A placed note with its curves, GUI side: every step that builds placed notes
/// (`expand_notes`, the per-destination merge, `Swing::apply`) carries the points
/// with their note. A curve is empty or sorted by offset with its first point at
/// offset 0; offsets are beats from the note's start.
#[derive(Clone, Debug, PartialEq)]
pub struct CurvedNote {
    pub note: PlacedMidiNote,
    pub curves: [Vec<ExpressionPoint>; 3],
}

impl CurvedNote {
    /// A note whose expressions are only the values at its start.
    pub fn plain(note: PlacedMidiNote) -> Self {
        Self {
            note,
            curves: Default::default(),
        }
    }

    /// `note` with the curves of `expressions`, uncut.
    pub fn with_expressions(note: PlacedMidiNote, expressions: &[NoteExpression]) -> Self {
        let mut curved = Self::plain(note);
        for e in expressions {
            if let Some(slot) = CURVE_KINDS.iter().position(|k| *k == e.kind) {
                curved.curves[slot] = e.points.clone();
            }
        }
        curved
    }
}

/// One mid-note expression value, at an absolute song beat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedPoint {
    pub beat: f64,
    pub kind: NoteExpressionKind,
    pub value: f32,
    /// The note's index in `PlacedNotes::notes`.
    pub note_idx: u32,
}

/// A track's placed notes and their curves as published to the audio thread.
/// `curves[i]` locates note `i`'s points in `points`: per curve slot, (start,
/// count), the note's points sorted by (kind, offset). `order` lists the points
/// that are not a curve's first (that one rides on the note-on, or is the chase's
/// fallback) by beat, so a block binary-searches the few points it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedNotes {
    pub(super) notes: SortedNotes<PlacedMidiNote>,
    pub(super) curves: Vec<[(u32, u16); 3]>,
    pub(super) points: Vec<PlacedPoint>,
    pub(super) order: Vec<u32>,
}

impl PlacedNotes {
    pub fn new(mut notes: Vec<CurvedNote>) -> Self {
        // The same stable sort `SortedNotes::new` does, so indices agree.
        notes.sort_by(|a, b| a.note.start_beat.total_cmp(&b.note.start_beat));
        let mut curves = Vec::with_capacity(notes.len());
        let mut points: Vec<PlacedPoint> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        for (note_idx, n) in notes.iter().enumerate() {
            let start = f64::from(n.note.start_beat);
            let mut slots = [(0u32, 0u16); 3];
            for (slot, kind) in CURVE_KINDS.iter().enumerate() {
                let curve = &n.curves[slot];
                let count = curve.len().min(MAX_EXPRESSION_POINTS);
                slots[slot] = (points.len() as u32, count as u16);
                for (i, p) in curve.iter().take(count).enumerate() {
                    if i > 0 {
                        order.push(points.len() as u32);
                    }
                    points.push(PlacedPoint {
                        beat: start + f64::from(p.offset_beats),
                        kind: *kind,
                        value: p.value,
                        note_idx: note_idx as u32,
                    });
                }
            }
            curves.push(slots);
        }
        order.sort_by(|&a, &b| points[a as usize].beat.total_cmp(&points[b as usize].beat));
        Self {
            notes: SortedNotes::new(notes.into_iter().map(|n| n.note).collect()),
            curves,
            points,
            order,
        }
    }

    #[cfg(test)]
    pub fn point_count(&self) -> usize {
        self.points.len()
    }

    #[cfg(test)]
    pub fn notes(&self) -> &[PlacedMidiNote] {
        self.notes.notes()
    }

    /// The `order` entries whose point falls in `[seg_start, seg_end)` samples.
    pub(super) fn points_in(&self, seg_start: i64, seg_end: i64, tempo: f64, sr: f64) -> &[u32] {
        let sample = |&i: &u32| frame_at_beat(self.points[i as usize].beat, tempo, sr);
        let lo = self.order.partition_point(|i| sample(i) < seg_start);
        let hi = self.order.partition_point(|i| sample(i) < seg_end);
        self.order.get(lo..hi).unwrap_or(&[])
    }

    /// Note `idx`'s value of curve `slot` at sample `at`: the last point before
    /// it. `None` where the note has no such curve.
    pub(super) fn value_at_sample(
        &self,
        idx: usize,
        slot: usize,
        at: i64,
        tempo: f64,
        sr: f64,
    ) -> Option<f32> {
        let (first, count) = self.curves.get(idx)?[slot];
        let pts = self
            .points
            .get(first as usize..first as usize + count as usize)?;
        let n = pts.partition_point(|p| frame_at_beat(p.beat, tempo, sr) < at);
        pts.get(n.saturating_sub(1)).map(|p| p.value)
    }
}

/// `values` with `kind`'s start value replaced.
pub(super) fn set_start_value(
    values: &mut crate::midi_clip::ExpressionValues,
    kind: NoteExpressionKind,
    value: f32,
) {
    match kind {
        NoteExpressionKind::Pan => values.pan = Some(value),
        NoteExpressionKind::Tuning => values.tuning = Some(value),
        NoteExpressionKind::Pressure => values.pressure = Some(value),
        NoteExpressionKind::Brightness => values.brightness = Some(value),
    }
}
