//! The piano roll's pure note operations (quantize, glue, legato, chop,
//! paste, duplicate, pitch shift, resize), testable without a pointer.

use std::collections::HashSet;

use super::lock::EditableNotes;
use super::PitchAxis;
#[cfg(test)]
use super::HIGH_NOTE;
use crate::grid_assist::{self, QuantizeSettings};
use crate::midi_clip::{ExpressionPoint, MidiNote, NoteExpression};
use crate::span_edit::{self, SnapGrid};

/// `beat` on the grid, never before the clip's start.
pub(super) fn snap(beat: f32, grid: SnapGrid) -> f32 {
    span_edit::snap(beat, grid, true).max(0.0)
}

/// Where a note clicked in at `beat` lands: the left-biased placement snap.
pub(super) fn snap_place(beat: f32, grid: SnapGrid) -> f32 {
    span_edit::snap_place(beat, grid, true).max(0.0)
}

/// New starts for notes being moved by `delta_beats` from their original
/// `(id, start)`. One note snaps its own start to the grid. A group moves
/// by one shared delta snapped to whole grid steps (from 0, so bar lines
/// count too), so notes off the grid stay off it by the same offset and
/// keep their formation. The delta stops where the earliest note reaches
/// clip start. `snap_enabled` false: the raw delta.
pub(super) fn move_starts(
    originals: &[(u64, f32)],
    delta_beats: f32,
    grid: SnapGrid,
    snap_enabled: bool,
) -> Vec<(u64, f32)> {
    if let [(id, start)] = originals {
        let target = (*start + delta_beats).max(0.0);
        let target = if snap_enabled {
            snap(target, grid)
        } else {
            target
        };
        return vec![(*id, target)];
    }
    let delta = if snap_enabled {
        span_edit::snap(delta_beats, grid, true)
    } else {
        delta_beats
    };
    let earliest = originals
        .iter()
        .map(|(_, s)| *s)
        .fold(f32::INFINITY, f32::min);
    let delta = if earliest.is_finite() {
        delta.max(-earliest)
    } else {
        delta
    };
    originals.iter().map(|(id, s)| (*id, *s + delta)).collect()
}

/// Pure resize math for a note's left edge: the start moves, the end
/// stays fixed. Floored at one grid division (or the nearer snap point,
/// `span_edit::min_length_to`) while snapped, else at
/// `span_edit::MIN_UNSNAPPED_SPAN` ("Alt should let me drag without
/// grid lock"). Returns `(start_beat, length_beats)`; testable without
/// a pointer.
pub(super) fn resize_note_left_result(
    orig_start_beat: f32,
    orig_length_beats: f32,
    delta_beats: f32,
    grid: SnapGrid,
    snap_enabled: bool,
) -> (f32, f32) {
    span_edit::resize_left(
        orig_start_beat,
        orig_length_beats,
        delta_beats,
        grid,
        snap_enabled,
    )
}

/// Multi-note resize: the anchor's own snapped delta is applied to every
/// note in `spans`, globally clamped so the shortest one never shrinks
/// below the active floor. Returns `(id, start_beat, length_beats)` per
/// note, in order.
pub(super) fn resize_selection_result(
    spans: &[(u64, f32, f32)],
    anchor_id: u64,
    edge: ResizeEdge,
    delta_beats: f32,
    grid: SnapGrid,
    snap_enabled: bool,
) -> Vec<(u64, f32, f32)> {
    let Some(&(_, anchor_start, anchor_length)) = spans.iter().find(|&&(id, _, _)| id == anchor_id)
    else {
        return spans.to_vec();
    };
    // One division, or less where the anchor's moving edge reaches a bar
    // line that falls between grid lines (7/8 on a quarter grid).
    let floor = match edge {
        ResizeEdge::Right => span_edit::min_length_from(anchor_start, grid, snap_enabled),
        ResizeEdge::Left => {
            span_edit::min_length_to(anchor_start + anchor_length, grid, snap_enabled)
        }
    };
    let min_orig_length = spans
        .iter()
        .map(|&(_, _, len)| len)
        .fold(f32::INFINITY, f32::min)
        .max(0.0);

    match edge {
        ResizeEdge::Right => {
            // Growing has no floor; shrinking is clamped by the shortest note.
            // The end snaps to the grid, as a clip's does.
            let anchor_end = anchor_start + anchor_length + delta_beats;
            let anchor_desired_length =
                span_edit::snap(anchor_end, grid, snap_enabled) - anchor_start;
            let resolved_delta =
                (anchor_desired_length - anchor_length).max(floor - min_orig_length);
            spans
                .iter()
                .map(|&(id, start, length)| (id, start, (length + resolved_delta).max(floor)))
                .collect()
        }
        ResizeEdge::Left => {
            // `resize_note_left_result`'s convention: positive delta shrinks.
            let (anchor_new_start, _) = resize_note_left_result(
                anchor_start,
                anchor_length,
                delta_beats,
                grid,
                snap_enabled,
            );
            let resolved_delta = (anchor_new_start - anchor_start).min(min_orig_length - floor);
            spans
                .iter()
                .map(|&(id, start, length)| {
                    let end = start + length;
                    let new_start = (start + resolved_delta).clamp(0.0, (end - floor).max(0.0));
                    (id, new_start, end - new_start)
                })
                .collect()
        }
    }
}

/// Which edge a `Resize` trims: the right edge changes only the length;
/// the left edge moves the start with the end fixed.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ResizeEdge {
    Left,
    Right,
}

/// Alt+Q / Ctrl+U and the dialog: moves the starts and / or the ends of `selected` towards
/// the nearest grid line by the settings' strength. A start moved alone keeps the length or
/// keeps the end (`keep_length`); an end never comes closer than `min_length_from` to its
/// start. Of two same-pitch notes a moved start leaves on one start, the shorter is removed
/// (and leaves `selected`).
pub(super) fn quantize_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    grid: SnapGrid,
    settings: QuantizeSettings,
) {
    let toward = |at: f32| {
        let target = snap(at, grid);
        grid_assist::blend(at as f64, target as f64, settings.strength as f64) as f32
    };
    let mut moved = HashSet::new();
    for n in notes.iter_mut().filter(|n| selected.contains(&n.id)) {
        let (start, end) = (n.start_beat, n.start_beat + n.length_beats);
        let new_start = if settings.starts {
            toward(start)
        } else {
            start
        };
        let new_end = match (settings.ends, settings.keep_length) {
            (true, _) => toward(end),
            (false, true) => new_start + n.length_beats,
            (false, false) => end,
        };
        if new_start != start {
            moved.insert(n.id);
            n.start_beat = new_start;
        }
        // The length is only re-derived when the end is not simply carried along.
        if settings.ends || !settings.keep_length {
            let floor = span_edit::min_length_from(new_start, grid, true);
            let length = (new_end - new_start).max(floor);
            if length != n.length_beats {
                n.set_length(length);
            }
        }
    }
    let mut lost = HashSet::new();
    // reads every note: quantize changes time only, a locked note counts as a collision too
    let all = notes.clone();
    for (i, a) in all
        .iter()
        .enumerate()
        .filter(|(_, a)| moved.contains(&a.id))
    {
        for (j, b) in all.iter().enumerate().filter(|&(j, _)| j != i) {
            let same_start = a.note == b.note && (a.start_beat - b.start_beat).abs() < 1e-4;
            if same_start {
                let a_loses =
                    a.length_beats < b.length_beats || (a.length_beats == b.length_beats && i > j);
                lost.insert(if a_loses { a.id } else { b.id });
            }
        }
    }
    // reads every note: removes the losers of the collisions above
    notes.retain(|n| !lost.contains(&n.id));
    selected.retain(|id| !lost.contains(id));
}

/// Ctrl+G: merges chains of touching/overlapping same-pitch notes within
/// the selection; chords are untouched. Keeps the earliest note's id.
pub(super) fn glue_notes(notes: &mut Vec<MidiNote>, selected: &mut HashSet<u64>) {
    let mut by_pitch: std::collections::BTreeMap<u8, Vec<MidiNote>> =
        std::collections::BTreeMap::new();
    let mut kept: Vec<MidiNote> = Vec::new();
    for n in notes.drain(..) {
        if selected.contains(&n.id) {
            by_pitch.entry(n.note).or_default().push(n);
        } else {
            kept.push(n);
        }
    }
    let mut new_selected = HashSet::new();
    for (_, mut group) in by_pitch {
        group.sort_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        let mut merged: Vec<MidiNote> = Vec::new();
        for n in group.drain(..) {
            if let Some(last) = merged.last_mut() {
                if n.start_beat <= last.start_beat + last.length_beats + 1e-4 {
                    let new_end =
                        (last.start_beat + last.length_beats).max(n.start_beat + n.length_beats);
                    last.set_length(new_end - last.start_beat);
                    continue;
                }
            }
            merged.push(n);
        }
        new_selected.extend(merged.iter().map(|n| n.id));
        kept.extend(merged);
    }
    *notes = kept;
    *selected = new_selected;
}

/// Ctrl+L: stretches each selected note to the next distinct start time
/// within the selection; the last ones are left alone.
pub(super) fn legato_notes(notes: &mut [MidiNote], selected: &HashSet<u64>) {
    let mut starts: Vec<f32> = notes
        .iter()
        .filter(|n| selected.contains(&n.id))
        .map(|n| n.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    starts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    for n in notes.iter_mut() {
        if !selected.contains(&n.id) {
            continue;
        }
        if let Some(&next_start) = starts.iter().find(|&&s| s > n.start_beat + 1e-4) {
            n.set_length((next_start - n.start_beat).max(1e-3));
        }
    }
}

/// The shortest part a cut leaves on either side of it.
pub(super) const MIN_CUT_PART: f32 = span_edit::MIN_UNSNAPPED_SPAN;

/// Whether a cut at `beat` falls inside `n`, at least `MIN_CUT_PART` from either end.
pub(super) fn cuts_inside(n: &MidiNote, beat: f32) -> bool {
    beat >= n.start_beat + MIN_CUT_PART && beat <= n.start_beat + n.length_beats - MIN_CUT_PART
}

/// `n` cut in two at `beat`, so both parts sound as the whole did: the left keeps the id, the
/// start, the velocity and the curve points before the cut, with the default release
/// velocity; the right (id `right_id`) starts at the cut with the same pitch, velocity and
/// release velocity, each curve opening with the value in force at the cut and going on with
/// the later points. `None` when the cut is not inside the note (`cuts_inside`).
pub(super) fn split_note(n: &MidiNote, beat: f32, right_id: u64) -> Option<(MidiNote, MidiNote)> {
    if !cuts_inside(n, beat) {
        return None;
    }
    let offset = beat - n.start_beat;
    let mut left = n.clone();
    left.set_length(offset);
    left.release_velocity = crate::midi_clip::DEFAULT_RELEASE_VELOCITY;
    let expressions = n
        .expressions
        .iter()
        .map(|e| {
            let at_cut = ExpressionPoint {
                offset_beats: 0.0,
                value: e.value_at(offset),
            };
            let later = e
                .points
                .iter()
                .filter(|p| p.offset_beats > offset)
                .map(|p| ExpressionPoint {
                    offset_beats: p.offset_beats - offset,
                    value: p.value,
                });
            NoteExpression {
                kind: e.kind,
                points: std::iter::once(at_cut).chain(later).collect(),
            }
        })
        .collect();
    let right = MidiNote {
        id: right_id,
        start_beat: beat,
        length_beats: n.length_beats - offset,
        expressions,
        ..n.clone()
    };
    Some((left, right))
}

/// Cuts each note of `cuts` at its beats (ascending), each cut splitting the part on its
/// right (`split_note`). With `drop_shorter` a note cut once loses its shorter part (of two
/// equal ones, the right). A cut note that was selected leaves every part it kept selected.
/// Whether any note was cut.
pub(super) fn cut_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    cuts: &[(u64, Vec<f32>)],
    drop_shorter: bool,
    next_note_id: &mut u64,
) -> bool {
    let mut changed = false;
    for (id, beats) in cuts {
        let Some(idx) = notes.iter().position(|n| n.id == *id) else {
            continue;
        };
        let mut parts = vec![notes[idx].clone()];
        for &beat in beats {
            let last = parts.last().expect("never empty");
            if let Some((left, right)) = split_note(last, beat, *next_note_id) {
                *next_note_id += 1;
                parts.pop();
                parts.push(left);
                parts.push(right);
            }
        }
        if parts.len() == 1 {
            continue;
        }
        changed = true;
        if drop_shorter && parts.len() == 2 {
            let left_shorter = parts[0].length_beats < parts[1].length_beats - 1e-6;
            parts.remove(if left_shorter { 0 } else { 1 });
        }
        if selected.remove(id) {
            selected.extend(parts.iter().map(|p| p.id));
        }
        notes.splice(idx..=idx, parts);
    }
    changed
}

/// The notes a Cut click on `hit` at `beat` cuts: every selected note the beat falls inside
/// when `hit` is selected, else `hit` alone (when the beat falls inside it).
pub(super) fn click_cut_targets(
    notes: &[MidiNote],
    selected: &HashSet<u64>,
    hit: u64,
    beat: f32,
) -> Vec<u64> {
    let reached = |n: &&MidiNote| cuts_inside(n, beat);
    if selected.contains(&hit) {
        notes
            .iter()
            .filter(|n| selected.contains(&n.id))
            .filter(reached)
            .map(|n| n.id)
            .collect()
    } else {
        notes
            .iter()
            .filter(|n| n.id == hit)
            .filter(reached)
            .map(|n| n.id)
            .collect()
    }
}

/// The notes a cut line at `beat` crosses: those on a row in `rows` the beat falls inside.
pub(super) fn line_cut_targets(
    notes: EditableNotes<'_>,
    beat: f32,
    rows: std::ops::RangeInclusive<u8>,
) -> Vec<u64> {
    notes
        .into_iter()
        .filter(|n| rows.contains(&n.note) && cuts_inside(n, beat))
        .map(|n| n.id)
        .collect()
}

/// Where a repeating cut at `beat` cuts `n`: there and on every grid line after it before the
/// note's end.
pub(super) fn repeat_cut_beats(n: &MidiNote, beat: f32, grid: SnapGrid) -> Vec<f32> {
    let end = n.start_beat + n.length_beats - MIN_CUT_PART;
    let mut beats = vec![beat];
    let mut at = grid.next_point_after(beat);
    while at <= end {
        beats.push(at);
        at = grid.next_point_after(at);
    }
    beats
}

/// Alt+U: splits each selected note into grid-length pieces (`split_note`, so each piece
/// carries its own part of the curves), the last absorbing the remainder. New pieces become
/// the selection.
pub(super) fn chop_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    grid_division: u32,
    next_note_id: &mut u64,
) {
    let step = 1.0 / grid_division as f32;
    let cuts: Vec<(u64, Vec<f32>)> = notes
        .iter()
        .filter(|n| selected.contains(&n.id))
        .map(|n| {
            let pieces = ((n.length_beats / step).round() as i32).max(1);
            let beats = (1..pieces)
                .map(|i| n.start_beat + i as f32 * step)
                .collect();
            (n.id, beats)
        })
        .collect();
    cut_notes(notes, selected, &cuts, false, next_note_id);
}

/// Ctrl+V: appends `clipboard` one grid step right of where it was
/// copied (pasting on top of the originals looked like nothing
/// happened) and selects only the pasted notes. No-op when empty.
pub(super) fn paste_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    clipboard: &[MidiNote],
    next_note_id: &mut u64,
    grid_division: u32,
) {
    if clipboard.is_empty() {
        return;
    }
    selected.clear();
    let offset = 1.0 / grid_division.max(1) as f32;
    for n in clipboard {
        let id = *next_note_id;
        *next_note_id += 1;
        selected.insert(id);
        notes.push(MidiNote {
            id,
            note: n.note,
            start_beat: n.start_beat + offset,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }
}

/// The part of `delta` steps the whole selection can take on `axis` (0 for an empty one).
pub(super) fn cut_pitch_shift(
    notes: &[MidiNote],
    selected: &HashSet<u64>,
    axis: PitchAxis,
    delta: i32,
) -> i32 {
    axis.cut_shift(
        notes
            .iter()
            .filter(|n| selected.contains(&n.id))
            .map(|n| n.note),
        delta,
    )
}

/// Shifts every selected note by `delta` steps (a `cut_pitch_shift` result); returns the moved
/// pitches, sorted and deduplicated, for previewing and scrolling to the leading edge.
pub(super) fn shift_selected_pitches(
    notes: &mut [MidiNote],
    selected: &HashSet<u64>,
    axis: PitchAxis,
    delta: i32,
) -> Vec<u8> {
    let mut pitches: Vec<u8> = notes
        .iter_mut()
        .filter(|n| selected.contains(&n.id))
        .map(|n| {
            n.note = axis.shift(n.note, delta).unwrap_or(n.note);
            n.note
        })
        .collect();
    pitches.sort_unstable();
    pitches.dedup();
    pitches
}

/// Ctrl+D: copies the selection to the next bar boundary after its end
/// and selects the copies.
pub(super) fn duplicate_notes(
    notes: &mut Vec<MidiNote>,
    selected: &mut HashSet<u64>,
    next_note_id: &mut u64,
    beats_per_bar: f32,
) {
    let sel: Vec<MidiNote> = notes
        .iter()
        .filter(|n| selected.contains(&n.id))
        .cloned()
        .collect();
    if sel.is_empty() {
        return;
    }
    let sel_start = sel
        .iter()
        .map(|n| n.start_beat)
        .fold(f32::INFINITY, f32::min);
    let sel_end = sel
        .iter()
        .map(|n| n.start_beat + n.length_beats)
        .fold(0.0f32, f32::max);
    let beats_per_bar = beats_per_bar.max(1.0);
    let target = ((sel_end - 1e-4) / beats_per_bar).ceil() * beats_per_bar;
    let offset = target - sel_start;
    let mut new_selected = HashSet::new();
    for n in sel {
        let id = *next_note_id;
        *next_note_id += 1;
        new_selected.insert(id);
        notes.push(MidiNote {
            id,
            note: n.note,
            start_beat: n.start_beat + offset,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
    }
    *selected = new_selected;
}

/// Adds a note the pointer placed (a click on empty space, a painted slot): the given
/// length and velocity, the default release velocity, no expressions. Returns its id.
pub(super) fn place_note(
    notes: &mut Vec<MidiNote>,
    next_note_id: &mut u64,
    pitch: u8,
    start_beat: f32,
    length_beats: f32,
    velocity: u8,
) -> u64 {
    let id = *next_note_id;
    *next_note_id += 1;
    notes.push(MidiNote {
        id,
        note: pitch,
        start_beat,
        length_beats,
        velocity,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    id
}

/// One slot a paint drag has just reached: slot `index` starts at
/// `first_start + index * length`; `paint` is false when a note of the row overlaps it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PaintSlot {
    pub(super) index: i32,
    pub(super) start: f32,
    pub(super) paint: bool,
}

/// The slots a paint drag reaches with the pointer at `pointer_beat`, notes `length` long laid
/// back to back from `first_start`: every slot from the first note's (index 0) to the one under
/// the pointer, on either side, in order outward, except those already `visited` and those
/// whose start lies outside `range` (the clip's beats, end excluded). `row` holds the
/// `(start, length)` of every note on the row the slots land on; a slot any of them overlaps,
/// even partly, is reached but not painted.
pub(super) fn paint_slots(
    first_start: f32,
    length: f32,
    pointer_beat: f32,
    range: (f32, f32),
    visited: &[i32],
    row: &[(f32, f32)],
) -> Vec<PaintSlot> {
    const EPS: f32 = 1e-4;
    if length <= EPS {
        return Vec::new();
    }
    let slot_start = |k: i32| first_start + k as f32 * length;
    // The pointer's slot, held to the slots whose start is inside the range, so a far pointer
    // never walks slots that cannot be painted.
    let lowest = ((range.0 - first_start - EPS) / length).ceil() as i32;
    let highest = ((range.1 - first_start - EPS) / length).ceil() as i32 - 1;
    let under = ((pointer_beat - first_start) / length).floor() as i32;
    let reach = under.clamp(lowest.min(0), highest.max(0));
    let indices: Vec<i32> = if reach >= 0 {
        (0..=reach).collect()
    } else {
        (reach..=0).rev().collect()
    };
    indices
        .into_iter()
        .filter(|k| !visited.contains(k) && (lowest..=highest).contains(k))
        .map(|index| {
            let start = slot_start(index);
            let end = start + length;
            let paint = row
                .iter()
                .all(|&(s, l)| s >= end - EPS || s + l <= start + EPS);
            PaintSlot {
                index,
                start,
                paint,
            }
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::time_signature::TimeSignature;

    /// A 4/4 grid of `division` steps per quarter.
    fn g(division: u32) -> SnapGrid {
        SnapGrid::new(division, TimeSignature::COMMON)
    }

    /// Notes snap in clip content beats with the clip's meter: in a 7/8
    /// clip on a quarter grid the 3.5 bar line catches a moved start, a
    /// quantize and both resize edges, unclamped by the one-division floor.
    #[test]
    fn notes_in_a_seven_eight_clip_snap_to_its_bars() {
        let grid = SnapGrid::new(1, TimeSignature::new(7, 8));
        assert_eq!(snap(3.4, grid), 3.5);
        assert_eq!(snap(6.8, grid), 7.0);
        assert_eq!(snap(10.4, grid), 10.5);
        let mut notes = vec![MidiNote {
            id: 1,
            note: 60,
            start_beat: 3.6,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        }];
        quantize_notes(
            &mut notes,
            &mut HashSet::from([1]),
            grid,
            QuantizeSettings::default(),
        );
        assert_eq!(notes[0].start_beat, 3.5);
        let right =
            resize_selection_result(&[(1, 3.0, 1.0)], 1, ResizeEdge::Right, -0.4, grid, true);
        assert_eq!(right, [(1, 3.0, 0.5)]);
        let left = resize_selection_result(&[(1, 3.0, 1.0)], 1, ResizeEdge::Left, 0.4, grid, true);
        assert_eq!(left, [(1, 3.5, 0.5)]);
    }

    /// A note's right edge snaps its end to the grid, like a clip's: an
    /// off-grid note dragged longer ends on a grid line, not a grid
    /// length past its off-grid start.
    #[test]
    fn a_note_right_edge_snaps_its_end_to_the_grid() {
        let notes = [(1, 0.1, 1.0)];
        let out = resize_selection_result(&notes, 1, ResizeEdge::Right, 0.5, g(4), true);
        let (_, start, length) = out[0];
        assert!(
            ((start + length) - 1.5).abs() < 1e-6,
            "end {}",
            start + length
        );
        // Snapping off, the end follows the pointer.
        let out = resize_selection_result(&notes, 1, ResizeEdge::Right, 0.53, g(4), false);
        assert!((out[0].2 - 1.53).abs() < 1e-6);
    }

    /// Starts on a 1/32 offset moved with a 1/4 grid keep every pairwise
    /// distance and move by a multiple of 1/4; Alt moves freely; a lone
    /// note lands on the grid; undo is the originals.
    #[test]
    fn a_group_moves_by_a_grid_delta_and_keeps_its_formation() {
        let orig = [(1, 1.03125), (2, 1.5), (3, 2.28125)];
        for raw in [0.4_f32, 0.9, 1.3, -0.6, 3.77] {
            let out = move_starts(&orig, raw, g(1), true);
            let d = out[0].1 - orig[0].1;
            assert!((d / 1.0 - (d / 1.0).round()).abs() < 1e-5, "step {d}");
            for i in 0..3 {
                for j in 0..3 {
                    let before = orig[i].1 - orig[j].1;
                    let after = out[i].1 - out[j].1;
                    assert!((before - after).abs() < 1e-5);
                }
            }
        }
        let g4 = move_starts(&orig, 0.4, g(4), true);
        assert!(((g4[0].1 - orig[0].1) * 4.0).fract().abs() < 1e-5);
        let free = move_starts(&orig, 0.43, g(4), false);
        assert!((free[1].1 - 1.93).abs() < 1e-5);
        assert!((free[0].1 - orig[0].1 - 0.43).abs() < 1e-5);
    }

    #[test]
    fn a_group_stops_at_clip_start_without_changing_formation() {
        let orig = [(1, 0.25), (2, 1.03125)];
        let out = move_starts(&orig, -5.0, g(4), true);
        assert_eq!(out[0].1, 0.0);
        assert!((out[1].1 - 0.78125).abs() < 1e-6);
    }

    #[test]
    fn a_lone_note_still_snaps_its_own_start() {
        let out = move_starts(&[(1, 1.03125)], 0.4, g(4), true);
        assert_eq!(out[0].1, 1.5);
        let free = move_starts(&[(1, 1.03125)], 0.4, g(4), false);
        assert!((free[0].1 - 1.43125).abs() < 1e-6);
    }

    pub(in crate::piano_roll) fn note(id: u64, note: u8, start: f32, len: f32) -> MidiNote {
        MidiNote {
            id,
            note,
            start_beat: start,
            length_beats: len,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        }
    }

    #[test]
    fn pitch_shift_moves_only_the_selection_and_reports_sorted_unique_pitches() {
        let mut notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 0.0, 1.0),
            note(3, 60, 1.0, 1.0),
        ];
        let selected: HashSet<u64> = [1, 3].into_iter().collect();
        assert_eq!(cut_pitch_shift(&notes, &selected, PitchAxis::Piano, 12), 12);
        let pitches = shift_selected_pitches(&mut notes, &selected, PitchAxis::Piano, 12);
        assert_eq!(
            pitches,
            vec![72],
            "two notes landing on one pitch report it once"
        );
        assert_eq!(
            notes.iter().map(|n| n.note).collect::<Vec<_>>(),
            vec![72, 64, 72]
        );
    }

    #[test]
    fn pitch_shift_past_the_keyboard_is_cut_and_with_nothing_selected_is_nothing() {
        let notes = vec![note(1, HIGH_NOTE, 0.0, 1.0), note(2, 60, 0.0, 1.0)];
        let top: HashSet<u64> = [1].into_iter().collect();
        let cut = |sel: &HashSet<u64>, d| cut_pitch_shift(&notes, sel, PitchAxis::Piano, d);
        assert_eq!(cut(&top, 1), 0);
        assert_eq!(cut(&top, -12), -12);
        assert_eq!(cut(&HashSet::new(), 1), 0);
        let both: HashSet<u64> = [1, 2].into_iter().collect();
        assert_eq!(
            cut(&both, 12),
            0,
            "the note on 127 holds the whole selection"
        );
    }

    // resize_note_left_result: the pure arithmetic.

    #[test]
    fn resize_left_moves_start_later_and_shrinks_length_keeping_the_end_fixed() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, 1.0, g(2), true);
        assert_eq!(new_start, 3.0, "dragging right should move the start later");
        assert_eq!(
            new_length, 3.0,
            "the end (2.0 + 4.0 = 6.0) must stay put: length shrinks by exactly the start's delta"
        );
    }

    #[test]
    fn resize_left_dragging_left_extends_the_note_earlier() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, -1.0, g(2), true);
        assert_eq!(new_start, 1.0);
        assert_eq!(new_length, 5.0);
    }

    #[test]
    fn resize_left_cannot_push_the_start_before_zero() {
        let (new_start, new_length) = resize_note_left_result(2.0, 4.0, -10.0, g(2), true);
        assert_eq!(
            new_start, 0.0,
            "a note can't start before the clip's own beat 0"
        );
        assert_eq!(
            new_length, 6.0,
            "the end stays fixed even when the start clamps"
        );
    }

    #[test]
    fn resize_left_cannot_shrink_the_note_below_one_grid_division() {
        // 1/2-beat grid (division 2) -> minimum length 0.5 beats.
        let (new_start, new_length) = resize_note_left_result(0.0, 4.0, 100.0, g(2), true);
        assert_eq!(new_length, 0.5);
        assert_eq!(new_start, 3.5);
    }

    #[test]
    fn resize_left_does_not_panic_when_orig_length_is_already_below_a_grid_division() {
        // `clamp` with max below min panics; a note has no ceiling on the
        // grow side, so just confirm no panic and a fixed end.
        let (new_start, new_length) = resize_note_left_result(2.0, 0.3, -5.0, g(2), true);
        assert_eq!(
            new_start + new_length,
            2.3,
            "the end must stay fixed regardless"
        );
    }

    #[test]
    fn resize_left_ignores_snapping_when_disabled() {
        let (new_start, _) = resize_note_left_result(2.0, 4.0, 1.13, g(2), false);
        assert_eq!(
            new_start, 3.13,
            "raw, unsnapped delta when snap_enabled is false (Alt held)"
        );
    }

    /// Alt while shortening must mean no grid lock all the way down: the
    /// floor used to stay at the grid division.
    #[test]
    fn resize_left_can_shrink_well_below_one_grid_division_when_snapping_is_disabled() {
        let (_, new_length) = resize_note_left_result(0.0, 4.0, 3.99, g(2), false);
        assert!(new_length < 0.02, "expected Alt-held resize to shrink far below the 0.5-beat grid floor, got length {new_length}");
        assert!(
            new_length >= span_edit::MIN_UNSNAPPED_SPAN,
            "must never shrink below the absolute floor, got {new_length}"
        );
    }

    // resize_selection_result: one edge drag resizes every selected note,
    // clamped by the shortest.

    #[test]
    fn resize_selection_right_edge_shortens_every_selected_note_by_the_same_amount() {
        // The anchor shortened by 1.0 shortens the other note by 1.0.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 6.0)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -1.0, g(1), true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, s, l)| (s, l))
                .unwrap()
        };
        assert_eq!(
            get(1),
            (0.0, 3.0),
            "the anchor itself shortens by the dragged amount"
        );
        assert_eq!(
            get(2),
            (10.0, 5.0),
            "the other selected note shortens by the same amount, start untouched"
        );
    }

    #[test]
    fn resize_selection_right_edge_clamps_the_shared_delta_to_the_shortest_notes_own_floor() {
        // The shortest note (0.5) already sits at the floor, so nothing
        // may shrink.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -3.9, g(2), true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert!(
            (get(2) - 0.5).abs() < 1e-4,
            "the shortest note must not shrink below its own grid floor, got {}",
            get(2)
        );
        assert!((get(1) - 4.0).abs() < 1e-4, "the shared delta was fully clamped to zero by the shortest note, so the anchor shouldn't shrink either, got {}", get(1));
    }

    #[test]
    fn resize_selection_right_edge_lengthening_is_never_clamped() {
        // Growing has no floor.
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, 2.0, g(1), true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert_eq!(get(1), 6.0);
        assert_eq!(get(2), 2.5);
    }

    #[test]
    fn resize_selection_left_edge_shifts_every_selected_notes_start_by_the_same_amount_keeping_each_ends_fixed(
    ) {
        let notes = [(1u64, 2.0f32, 4.0f32), (2u64, 10.0, 6.0)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Left, 1.0, g(1), true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, s, l)| (s, l))
                .unwrap()
        };
        assert_eq!(
            get(1),
            (3.0, 3.0),
            "anchor: start moves later by 1, end (6.0) stays fixed"
        );
        assert_eq!(
            get(2),
            (11.0, 5.0),
            "other note: same 1-beat shift, its own end (16.0) stays fixed"
        );
    }

    #[test]
    fn resize_selection_left_edge_clamps_the_shared_delta_to_the_shortest_notes_own_floor() {
        let notes = [(1u64, 0.0f32, 4.0f32), (2u64, 10.0, 0.5)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Left, 3.9, g(2), true);
        let get = |id: u64| {
            result
                .iter()
                .find(|&&(i, _, _)| i == id)
                .map(|&(_, _, l)| l)
                .unwrap()
        };
        assert!(
            (get(2) - 0.5).abs() < 1e-4,
            "the shortest note must not shrink below its own grid floor, got {}",
            get(2)
        );
    }

    #[test]
    fn resize_selection_a_lone_note_not_part_of_a_bigger_selection_behaves_exactly_as_before() {
        // A single note must match plain single-note resize.
        let notes = [(1u64, 0.0f32, 4.0f32)];
        let result = resize_selection_result(&notes, 1, ResizeEdge::Right, -1.0, g(1), true);
        assert_eq!(result, vec![(1, 0.0, 3.0)]);
    }

    #[test]
    fn quantize_snaps_only_selected_notes() {
        let mut notes = vec![note(1, 60, 0.37, 1.0), note(2, 62, 1.4, 1.0)];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        quantize_notes(&mut notes, &mut selected, g(2), QuantizeSettings::default()); // 1/2-beat grid
        assert_eq!(notes[0].start_beat, 0.5);
        assert_eq!(notes[1].start_beat, 1.4); // untouched — not selected
    }

    fn quantized(
        mut notes: Vec<MidiNote>,
        starts: bool,
        ends: bool,
        keep_length: bool,
        strength: f32,
    ) -> Vec<MidiNote> {
        let mut selected: HashSet<u64> = notes.iter().map(|n| n.id).collect();
        let settings = QuantizeSettings {
            strength,
            starts,
            ends,
            keep_length,
        };
        quantize_notes(&mut notes, &mut selected, g(1), settings);
        notes
    }

    fn span(n: &MidiNote) -> (f32, f32) {
        (n.start_beat, n.start_beat + n.length_beats)
    }

    #[test]
    fn quantize_at_half_strength_goes_half_way_and_twice_three_quarters() {
        let once = quantized(vec![note(1, 60, 0.4, 1.0)], true, false, true, 0.5);
        assert!((once[0].start_beat - 0.2).abs() < 1e-6);
        let twice = quantized(once, true, false, true, 0.5);
        assert!((twice[0].start_beat - 0.1).abs() < 1e-6);
    }

    #[test]
    fn quantize_at_full_strength_lands_and_at_zero_changes_nothing() {
        let loose = vec![note(1, 60, 0.4, 1.0)];
        assert_eq!(
            quantized(loose.clone(), true, false, true, 1.0)[0].start_beat,
            0.0
        );
        assert_eq!(quantized(loose.clone(), true, true, false, 0.0), loose);
    }

    #[test]
    fn quantize_ends_sends_the_end_to_the_grid_one_step_after_the_start_at_least() {
        let out = quantized(vec![note(1, 60, 0.2, 1.4)], false, true, true, 1.0);
        assert_eq!(span(&out[0]), (0.2, 2.0));
        let short = quantized(vec![note(1, 60, 2.0, 0.2)], false, true, true, 1.0);
        assert_eq!(
            span(&short[0]),
            (2.0, 3.0),
            "floored one step after the start"
        );
    }

    #[test]
    fn quantize_starts_keeps_the_length_or_the_end_as_asked() {
        let loose = vec![note(1, 60, 0.4, 1.3)];
        let kept = quantized(loose.clone(), true, false, true, 1.0);
        assert_eq!(kept[0].length_beats, 1.3);
        let end_stays = quantized(loose.clone(), true, false, false, 1.0);
        assert!((span(&end_stays[0]).1 - 1.7).abs() < 1e-6 && end_stays[0].start_beat == 0.0);
        let both = quantized(loose.clone(), true, true, true, 1.0);
        assert_eq!(
            span(&both[0]),
            (0.0, 2.0),
            "Keep length is ignored with Ends on"
        );
        assert_eq!(quantized(loose.clone(), false, false, true, 1.0), loose);
    }

    #[test]
    fn quantize_never_starts_before_zero_and_keeps_the_longer_of_two_landing_together() {
        let out = quantized(vec![note(1, 60, 0.3, 1.0)], true, false, true, 1.0);
        assert_eq!(out[0].start_beat, 0.0);
        let mut notes = vec![
            note(1, 60, 1.9, 0.5),
            note(2, 60, 2.1, 1.0),
            note(3, 62, 2.1, 0.5),
        ];
        let mut selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        quantize_notes(&mut notes, &mut selected, g(1), QuantizeSettings::default());
        let ids: Vec<u64> = notes.iter().map(|n| n.id).collect();
        assert_eq!(ids, [2, 3]);
        assert!(!selected.contains(&1));
    }

    #[test]
    fn glue_merges_touching_same_pitch_notes_but_not_a_chord() {
        // Notes 1,2 touch at pitch 60 -> one note; note 3 is a chord
        // member at 64 and must not merge.
        let mut notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 60, 1.0, 1.0),
            note(3, 64, 0.0, 1.0),
        ];
        let mut selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        glue_notes(&mut notes, &mut selected);
        assert_eq!(notes.len(), 2);
        let merged = notes.iter().find(|n| n.note == 60).unwrap();
        assert_eq!(merged.id, 1); // keeps the earliest note's id
        assert_eq!(merged.start_beat, 0.0);
        assert_eq!(merged.length_beats, 2.0);
        let chord = notes.iter().find(|n| n.note == 64).unwrap();
        assert_eq!(chord.length_beats, 1.0); // untouched
        assert_eq!(selected, notes.iter().map(|n| n.id).collect());
    }

    #[test]
    fn glue_leaves_non_touching_notes_of_the_same_pitch_separate() {
        let mut notes = vec![note(1, 60, 0.0, 1.0), note(2, 60, 5.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        glue_notes(&mut notes, &mut selected);
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn legato_stretches_to_the_next_selected_start_and_leaves_the_last_alone() {
        let mut notes = vec![
            note(1, 60, 0.0, 0.25),
            note(2, 62, 2.0, 0.25),
            note(3, 64, 4.0, 0.25),
        ];
        let selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        legato_notes(&mut notes, &selected);
        assert_eq!(notes[0].length_beats, 2.0);
        assert_eq!(notes[1].length_beats, 2.0);
        assert_eq!(notes[2].length_beats, 0.25); // last note: nothing after it
    }

    #[test]
    fn legato_stretches_a_chord_together_to_the_same_target() {
        let mut notes = vec![
            note(1, 60, 0.0, 0.25),
            note(2, 64, 0.0, 0.25),
            note(3, 67, 2.0, 0.25),
        ];
        let selected: HashSet<u64> = [1, 2, 3].into_iter().collect();
        legato_notes(&mut notes, &selected);
        assert_eq!(notes[0].length_beats, 2.0);
        assert_eq!(notes[1].length_beats, 2.0);
    }

    #[test]
    fn chop_splits_into_exact_grid_pieces_preserving_total_length() {
        let mut notes = vec![note(1, 60, 1.0, 1.5)]; // 3 grid steps at 1/2 division
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        chop_notes(&mut notes, &mut selected, 2, &mut next_id);
        assert_eq!(notes.len(), 3);
        let mut starts: Vec<f32> = notes.iter().map(|n| n.start_beat).collect();
        starts.sort_by(f32::total_cmp);
        assert_eq!(starts, vec![1.0, 1.5, 2.0]);
        let total: f32 = notes.iter().map(|n| n.length_beats).sum();
        assert!((total - 1.5).abs() < 1e-4);
        assert_eq!(selected, notes.iter().map(|n| n.id).collect());
    }

    #[test]
    fn chop_leaves_a_note_at_or_under_one_grid_step_alone() {
        let mut notes = vec![note(1, 60, 0.0, 0.5)];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        chop_notes(&mut notes, &mut selected, 2, &mut next_id);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, 1); // id preserved — nothing was actually split
    }

    /// A note from beat 1 to 3 with a pressure curve: 0.2 at its start, 0.6 at offset 0.5,
    /// 0.9 at offset 1.5, and a release velocity of 20.
    fn curved_note() -> MidiNote {
        use crate::midi_clip::NoteExpressionKind;
        let mut n = note(1, 60, 1.0, 2.0);
        n.velocity = 90;
        n.release_velocity = 20;
        n.expressions = vec![NoteExpression {
            kind: NoteExpressionKind::Pressure,
            points: [(0.0, 0.2), (0.5, 0.6), (1.5, 0.9)]
                .into_iter()
                .map(|(offset_beats, value)| ExpressionPoint {
                    offset_beats,
                    value,
                })
                .collect(),
        }];
        n
    }

    fn points(n: &MidiNote) -> Vec<(f32, f32)> {
        n.expressions[0]
            .points
            .iter()
            .map(|p| (p.offset_beats, p.value))
            .collect()
    }

    #[test]
    fn a_split_keeps_pitch_velocity_and_total_length() {
        let n = curved_note();
        let (left, right) = split_note(&n, 2.25, 7).unwrap();
        assert_eq!(
            (left.id, left.start_beat, left.length_beats),
            (1, 1.0, 1.25)
        );
        assert_eq!(
            (right.id, right.start_beat, right.length_beats),
            (7, 2.25, 0.75)
        );
        assert_eq!((left.note, right.note), (60, 60));
        assert_eq!((left.velocity, right.velocity), (90, 90));
        assert_eq!(
            (left.release_velocity, right.release_velocity),
            (crate::midi_clip::DEFAULT_RELEASE_VELOCITY, 20),
            "the right part ends the note"
        );
    }

    #[test]
    fn the_right_parts_curve_starts_with_the_value_in_force_at_the_cut_and_the_later_points_are_rebased(
    ) {
        let (_, right) = split_note(&curved_note(), 2.25, 7).unwrap();
        assert_eq!(points(&right), vec![(0.0, 0.6), (0.25, 0.9)]);
        let (_, on_a_point) = split_note(&curved_note(), 1.5, 7).unwrap();
        assert_eq!(
            points(&on_a_point),
            vec![(0.0, 0.6), (1.0, 0.9)],
            "a cut on a point opens with it, once"
        );
    }

    #[test]
    fn the_left_part_keeps_only_the_points_before_the_cut() {
        let (left, _) = split_note(&curved_note(), 2.25, 7).unwrap();
        assert_eq!(points(&left), vec![(0.0, 0.2), (0.5, 0.6)]);
        let (early, _) = split_note(&curved_note(), 1.25, 7).unwrap();
        assert_eq!(points(&early), vec![(0.0, 0.2)]);
    }

    #[test]
    fn a_cut_at_or_too_near_an_end_does_nothing() {
        let n = curved_note();
        for beat in [
            0.5,
            1.0,
            1.0 + MIN_CUT_PART / 2.0,
            3.0 - MIN_CUT_PART / 2.0,
            3.0,
            4.0,
        ] {
            assert!(split_note(&n, beat, 7).is_none(), "{beat}");
        }
        let mut notes = vec![n];
        let mut selected = HashSet::new();
        let mut next_id = 7;
        assert!(!cut_notes(
            &mut notes,
            &mut selected,
            &[(1, vec![3.0])],
            false,
            &mut next_id
        ));
        assert_eq!((notes.len(), next_id), (1, 7));
    }

    #[test]
    fn chops_pieces_carry_their_own_part_of_the_curve() {
        let mut notes = vec![curved_note()];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        chop_notes(&mut notes, &mut selected, 2, &mut next_id);
        assert_eq!(notes.len(), 4);
        let curves: Vec<Vec<(f32, f32)>> = notes.iter().map(points).collect();
        assert_eq!(
            curves,
            vec![
                vec![(0.0, 0.2)],
                vec![(0.0, 0.6)],
                vec![(0.0, 0.6)],
                vec![(0.0, 0.9)]
            ]
        );
        assert_eq!(notes[3].release_velocity, 20);
        assert_eq!(
            notes[0].release_velocity,
            crate::midi_clip::DEFAULT_RELEASE_VELOCITY
        );
    }

    #[test]
    fn dropping_the_shorter_part_keeps_the_longer_and_of_equal_halves_the_left() {
        for (beat, kept) in [(1.5, (1.5, 1.5)), (2.5, (1.0, 1.5)), (2.0, (1.0, 1.0))] {
            let mut notes = vec![curved_note()];
            let mut selected: HashSet<u64> = [1].into_iter().collect();
            let mut next_id = 7;
            assert!(cut_notes(
                &mut notes,
                &mut selected,
                &[(1, vec![beat])],
                true,
                &mut next_id
            ));
            assert_eq!(notes.len(), 1, "{beat}");
            assert_eq!((notes[0].start_beat, notes[0].length_beats), kept, "{beat}");
            assert_eq!(selected, [notes[0].id].into_iter().collect(), "{beat}");
        }
    }

    #[test]
    fn a_repeating_cut_falls_on_every_grid_line_before_the_notes_end() {
        let n = note(1, 60, 0.0, 2.0);
        assert_eq!(repeat_cut_beats(&n, 0.75, g(2)), vec![0.75, 1.0, 1.5]);
        assert_eq!(repeat_cut_beats(&n, 1.5, g(2)), vec![1.5]);
    }

    #[test]
    fn duplicate_copies_selection_to_the_next_bar_after_it() {
        // 4/4-style bar of 4 beats; selection ends at beat 5 (a chord at
        // beats 4-5) -> next bar boundary at or after 5.0 is 8.0.
        let mut notes = vec![note(1, 60, 3.0, 1.0), note(2, 64, 4.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let mut next_id = 3;
        duplicate_notes(&mut notes, &mut selected, &mut next_id, 4.0);
        assert_eq!(notes.len(), 4);
        // offset = 8.0 (target) - 3.0 (selection start) = 5.0
        let mut new_starts: Vec<f32> = notes
            .iter()
            .filter(|n| n.id >= 3)
            .map(|n| n.start_beat)
            .collect();
        new_starts.sort_by(f32::total_cmp);
        assert_eq!(new_starts, vec![8.0, 9.0]);
        assert_eq!(selected, [3, 4].into_iter().collect());
    }

    #[test]
    fn duplicate_on_a_note_already_ending_exactly_on_a_bar_starts_right_there() {
        let mut notes = vec![note(1, 60, 0.0, 4.0)]; // ends exactly at beat 4
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        duplicate_notes(&mut notes, &mut selected, &mut next_id, 4.0);
        assert_eq!(notes[1].start_beat, 4.0);
    }

    #[test]
    fn paste_lands_one_grid_step_right_of_the_copied_notes_and_selects_only_the_pasted_copies() {
        // Originals still in `notes` (Copy doesn't remove anything) and
        // still selected, the way they'd be right after Ctrl+C.
        let mut notes = vec![note(1, 60, 2.0, 1.0), note(2, 64, 2.0, 1.0)];
        let mut selected: HashSet<u64> = [1, 2].into_iter().collect();
        let clipboard = vec![note(1, 60, 2.0, 1.0), note(2, 64, 2.0, 1.0)];
        let mut next_id = 3;
        paste_notes(&mut notes, &mut selected, &clipboard, &mut next_id, 2); // 1/2-beat grid -> 0.5-beat step
        assert_eq!(
            notes.len(),
            4,
            "the originals stay; two pasted copies are appended"
        );
        let mut pasted_starts: Vec<f32> = notes
            .iter()
            .filter(|n| n.id >= 3)
            .map(|n| n.start_beat)
            .collect();
        pasted_starts.sort_by(f32::total_cmp);
        assert_eq!(
            pasted_starts,
            vec![2.5, 2.5],
            "one grid step (0.5 beats) right of the originals' own 2.0, not on top of them"
        );
        assert_eq!(
            selected,
            [3, 4].into_iter().collect(),
            "only the pasted copies end up selected — the originals (1, 2) are deselected"
        );
    }

    #[test]
    fn paste_on_an_empty_clipboard_is_a_no_op() {
        let mut notes = vec![note(1, 60, 0.0, 1.0)];
        let mut selected: HashSet<u64> = [1].into_iter().collect();
        let mut next_id = 2;
        paste_notes(&mut notes, &mut selected, &[], &mut next_id, 2);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            selected,
            [1].into_iter().collect(),
            "an empty paste must not clear an existing selection"
        );
        assert_eq!(next_id, 2);
    }

    fn starts(slots: &[PaintSlot]) -> Vec<(i32, f32, bool)> {
        slots.iter().map(|s| (s.index, s.start, s.paint)).collect()
    }

    #[test]
    fn paint_slots_to_the_right_reach_up_to_the_slot_under_the_pointer() {
        let slots = paint_slots(1.0, 0.5, 2.3, (0.0, 16.0), &[], &[]);
        assert_eq!(
            starts(&slots),
            [(0, 1.0, true), (1, 1.5, true), (2, 2.0, true)]
        );
        // The slots already visited are not reached again.
        let slots = paint_slots(1.0, 0.5, 2.6, (0.0, 16.0), &[0, 1, 2], &[]);
        assert_eq!(starts(&slots), [(3, 2.5, true)]);
    }

    #[test]
    fn paint_slots_to_the_left_of_the_first_note_run_leftwards() {
        let slots = paint_slots(2.0, 0.5, 1.2, (0.0, 16.0), &[0], &[]);
        assert_eq!(starts(&slots), [(-1, 1.5, true), (-2, 1.0, true)]);
    }

    #[test]
    fn a_paint_slot_overlapping_a_note_of_the_row_is_reached_but_skipped() {
        // A note from 1.25 to 1.75 overlaps slots 1.0..1.5 and 1.5..2.0; one ending exactly at
        // a slot's start does not.
        let row = [(1.25, 0.5), (2.0, 0.5)];
        let slots = paint_slots(0.0, 0.5, 2.9, (0.0, 16.0), &[], &row);
        assert_eq!(
            starts(&slots),
            [
                (0, 0.0, true),
                (1, 0.5, true),
                (2, 1.0, false),
                (3, 1.5, false),
                (4, 2.0, false),
                (5, 2.5, true)
            ]
        );
    }

    #[test]
    fn no_paint_slot_starts_outside_the_clip() {
        // Left of beat 0 and from the range's end on, nothing is reached however far the
        // pointer goes.
        let slots = paint_slots(1.0, 1.0, -5.0, (0.0, 4.0), &[0], &[]);
        assert_eq!(starts(&slots), [(-1, 0.0, true)]);
        let slots = paint_slots(1.0, 1.0, 50.0, (0.0, 4.0), &[0], &[]);
        assert_eq!(starts(&slots), [(1, 2.0, true), (2, 3.0, true)]);
        assert!(paint_slots(1.0, 0.0, 3.0, (0.0, 4.0), &[], &[]).is_empty());
    }
}
