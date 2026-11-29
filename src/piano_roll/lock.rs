//! The lock on the Scale tab: a note with no row of its own (outside the scale) is drawn but
//! cannot be selected, moved, copied, cut, painted over or reached by the lower lane. Two rules
//! keep it whole:
//! 1. The selection never holds a locked note (`retain_editable`, run twice a frame before
//!    anything reads the selection).
//! 2. Every path that picks notes without the selection asks `editable_notes`, never the raw
//!    list; `source_audit` flags a picking line that iterates the raw notes.
//!
//! On the Piano tab every note is editable and all of it is a no-op.

use super::pitch_axis::PitchAxis;
use crate::midi_clip::MidiNote;
use eframe::egui;
use std::collections::HashSet;

/// How far outside a locked note's rect a press still counts as on it: its line is thin.
const PRESS_SLOP: f32 = 1.0;

/// The notes of a clip the axis lets the user edit: the one source of every picking path. A
/// borrowed view, nothing copied.
#[derive(Clone, Copy)]
pub(super) struct EditableNotes<'a> {
    notes: &'a [MidiNote],
    axis: PitchAxis,
}

pub(super) fn editable_notes(notes: &[MidiNote], axis: PitchAxis) -> EditableNotes<'_> {
    EditableNotes { notes, axis }
}

impl EditableNotes<'_> {
    /// The index in the clip's list of the first editable note `matches` accepts (the grid
    /// draws later notes over earlier ones, but picks the first, as it always has).
    pub(super) fn position(self, matches: impl Fn(&MidiNote) -> bool) -> Option<usize> {
        self.notes
            .iter() // reads every note: the filter is `editable` itself
            .position(|n| self.axis.editable(n.note) && matches(n))
    }
}

/// The iterator over an [`EditableNotes`].
pub(super) struct EditableIter<'a> {
    rest: std::slice::Iter<'a, MidiNote>,
    axis: PitchAxis,
}

impl<'a> Iterator for EditableIter<'a> {
    type Item = &'a MidiNote;

    fn next(&mut self) -> Option<&'a MidiNote> {
        let axis = self.axis;
        self.rest.find(|n| axis.editable(n.note))
    }
}

impl<'a> IntoIterator for EditableNotes<'a> {
    type Item = &'a MidiNote;
    type IntoIter = EditableIter<'a>;

    fn into_iter(self) -> EditableIter<'a> {
        EditableIter {
            rest: self.notes.iter(), // reads every note: the iterator filters
            axis: self.axis,
        }
    }
}

/// Drops every locked note from the selection (rule 1). Nothing happens on the Piano tab.
pub(super) fn retain_editable(selected: &mut HashSet<u64>, notes: &[MidiNote], axis: PitchAxis) {
    if selected.is_empty() || axis == PitchAxis::Piano {
        return;
    }
    // reads every note: it looks for the locked ones
    for n in notes.iter().filter(|n| !axis.editable(n.note)) {
        selected.remove(&n.id);
    }
}

/// Whether `pos` lies on a locked note's line (its rect from `rect_of`, plus a pixel of slop).
/// A press there, where it hit no editable note, is swallowed.
pub(super) fn on_locked_note(
    notes: &[MidiNote],
    axis: PitchAxis,
    pos: egui::Pos2,
    rect_of: impl Fn(&MidiNote) -> egui::Rect,
) -> bool {
    // reads every note: it looks for the locked ones
    notes
        .iter()
        .filter(|n| !axis.editable(n.note))
        .any(|n| rect_of(n).expand(PRESS_SLOP).contains(pos))
}
