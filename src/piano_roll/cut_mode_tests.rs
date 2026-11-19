//! Cut mode through real frames: a click splits a note, a right-click drops the shorter part,
//! a selected note takes the selection along, the cut-repeat modifier cuts on every grid line,
//! a drag draws a cut line, and each gesture is one undo step that rings nothing.

use super::edit_ops::tests::note;
use super::paint_mode_tests::{at, click, drag_through, row};
use super::pointer_and_key_tests::{key, Harness};
use super::*;
use crate::controls::Modifier;
use crate::edit_history::UndoStep;

/// A clip with one note of pitch 64 from beat 0 to 2 (id 1), drawn once, in Cut.
fn cutting(h: &mut Harness) -> MidiClip {
    let mut clip = MidiClip::new(1, "Cut".to_string());
    *clip.notes = vec![note(1, 64, 0.0, 2.0)];
    clip.next_note_id = 100;
    h.mode = PianoRollMode::Cut;
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    clip
}

fn holding(m: Modifier) -> egui::Modifiers {
    egui::Modifiers {
        shift: m == Modifier::Shift,
        alt: m == Modifier::Alt,
        ctrl: m == Modifier::Ctrl,
        command: m == Modifier::Ctrl,
        ..Default::default()
    }
}

fn secondary(pressed: bool, pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn right_click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2) {
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(at), secondary(true, at)],
    );
    h.frame(clip, vec![secondary(false, at)]);
}

/// Presses the right button at the first point, moves through the rest, releases at the last.
fn right_drag_through(h: &mut Harness, clip: &mut MidiClip, path: &[egui::Pos2]) {
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(path[0]), secondary(true, path[0])],
    );
    for p in &path[1..] {
        h.frame(clip, vec![egui::Event::PointerMoved(*p)]);
    }
    let last = *path.last().unwrap();
    h.frame(clip, vec![secondary(false, last)]);
}

/// The notes of `pitch` as `(start, length)`, by start.
fn spans(clip: &MidiClip, pitch: u8) -> Vec<(f32, f32)> {
    row(clip, pitch)
        .into_iter()
        .map(|(s, l, _)| (s, l))
        .collect()
}

/// Undoes once and checks the notes are back and no other step is left.
fn undoes_in_one_step(clip: &mut MidiClip, before: &[MidiNote]) {
    clip.step_history(UndoStep::Undo);
    assert_eq!(*clip.notes, before);
    assert!(!clip.history.can_undo(), "one step for the whole gesture");
}

fn any_text(h: &Harness, text: &str) -> bool {
    fn painted(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Vec(v) => v.iter().any(|s| painted(s, text)),
            egui::Shape::Text(t) => t.galley.text() == text,
            _ => false,
        }
    }
    h.shapes.iter().any(|c| painted(&c.shape, text))
}

#[test]
fn in_cut_a_click_on_a_note_splits_it_at_the_snapped_beat_in_one_undo_step() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let before = Vec::clone(&clip.notes);
    let p = at(&h, &clip, 1.3, 64);
    click(&mut h, &mut clip, p);
    assert_eq!(spans(&clip, 64), vec![(0.0, 1.25), (1.25, 0.75)]);
    assert!(
        clip.notes.iter().any(|n| n.id == 1),
        "the left part keeps the id"
    );
    assert!(h.ons.borrow().is_empty(), "a cut rings nothing");
    undoes_in_one_step(&mut clip, &before);
}

#[test]
fn the_precision_modifier_unsnaps_a_cut() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    h.modifiers = holding(crate::controls::current().precision());
    let p = at(&h, &clip, 1.3, 64);
    click(&mut h, &mut clip, p);
    let cut = spans(&clip, 64)[1].0;
    assert!((cut - 1.3).abs() < 0.02 && cut != 1.25, "{cut}");
}

#[test]
fn a_right_click_in_cut_deletes_the_shorter_part() {
    for (beat, kept) in [(0.55, (0.5, 1.5)), (1.55, (0.0, 1.5)), (1.05, (0.0, 1.0))] {
        let mut h = Harness::new();
        let mut clip = cutting(&mut h);
        let before = Vec::clone(&clip.notes);
        let p = at(&h, &clip, beat, 64);
        right_click(&mut h, &mut clip, p);
        assert_eq!(spans(&clip, 64), vec![kept], "at {beat}");
        assert!(h.ons.borrow().is_empty());
        undoes_in_one_step(&mut clip, &before);
    }
}

#[test]
fn a_cut_on_a_selected_note_cuts_every_selected_note_spanning_the_beat_and_leaves_the_others() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    clip.notes.push(note(2, 60, 1.0, 2.0));
    clip.notes.push(note(3, 62, 0.0, 2.0));
    clip.notes.push(note(4, 67, 0.0, 1.0));
    clip.selected_notes = [1, 2, 4].into_iter().collect();
    let before = Vec::clone(&clip.notes);
    let p = at(&h, &clip, 1.5, 64);
    click(&mut h, &mut clip, p);
    assert_eq!(spans(&clip, 64), vec![(0.0, 1.5), (1.5, 0.5)]);
    assert_eq!(spans(&clip, 60), vec![(1.0, 0.5), (1.5, 1.5)]);
    assert_eq!(spans(&clip, 62), vec![(0.0, 2.0)], "not selected");
    assert_eq!(spans(&clip, 67), vec![(0.0, 1.0)], "ends before the beat");
    let mut selected: Vec<(u8, f32)> = clip
        .notes
        .iter()
        .filter(|n| clip.selected_notes.contains(&n.id))
        .map(|n| (n.note, n.start_beat))
        .collect();
    selected.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    assert_eq!(
        selected,
        vec![(60, 1.0), (60, 1.5), (64, 0.0), (64, 1.5), (67, 0.0)],
        "both halves of each selected note, and the uncut one"
    );
    undoes_in_one_step(&mut clip, &before);
}

#[test]
fn a_cut_on_an_unselected_note_cuts_it_alone_and_leaves_the_selection() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    clip.notes.push(note(2, 60, 0.0, 2.0));
    clip.selected_notes = [2].into_iter().collect();
    let p = at(&h, &clip, 1.0, 64);
    click(&mut h, &mut clip, p);
    assert_eq!(spans(&clip, 64).len(), 2);
    assert_eq!(spans(&clip, 60), vec![(0.0, 2.0)]);
    assert_eq!(clip.selected_notes, [2].into_iter().collect());
}

#[test]
fn the_cut_repeat_modifier_cuts_on_every_grid_line_to_the_notes_end_with_either_button() {
    for right in [false, true] {
        let mut h = Harness::new();
        let mut clip = cutting(&mut h);
        let before = Vec::clone(&clip.notes);
        h.modifiers = holding(crate::controls::current().cut_repeat());
        let p = at(&h, &clip, 1.05, 64);
        if right {
            right_click(&mut h, &mut clip, p);
        } else {
            click(&mut h, &mut clip, p);
        }
        let starts: Vec<f32> = spans(&clip, 64).into_iter().map(|(s, _)| s).collect();
        assert_eq!(
            starts,
            vec![0.0, 1.0, 1.25, 1.5, 1.75],
            "right {right}: nothing dropped"
        );
        undoes_in_one_step(&mut clip, &before);
    }
}

/// Notes around a cut line at beat 1.25 drawn from row 66 down to row 60.
fn clip_for_a_line(h: &mut Harness) -> MidiClip {
    let mut clip = cutting(h);
    clip.notes.push(note(2, 62, 1.0, 2.0));
    clip.notes.push(note(3, 60, 1.25, 1.0)); // starts on the line
    clip.notes.push(note(4, 58, 0.0, 2.0)); // below the line
    clip.notes.push(note(5, 66, 2.0, 1.0)); // after the line
    clip
}

fn line_path(h: &Harness, clip: &MidiClip) -> Vec<egui::Pos2> {
    vec![
        at(h, clip, 1.25, 66),
        at(h, clip, 1.3, 64),
        at(h, clip, 1.3, 60),
    ]
}

#[test]
fn a_vertical_drag_in_cut_cuts_every_note_it_crosses_and_no_other_in_one_undo_step() {
    let mut h = Harness::new();
    let mut clip = clip_for_a_line(&mut h);
    let before = Vec::clone(&clip.notes);
    let path = line_path(&h, &clip);
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(spans(&clip, 64), vec![(0.0, 1.25), (1.25, 0.75)]);
    assert_eq!(spans(&clip, 62), vec![(1.0, 0.25), (1.25, 1.75)]);
    assert_eq!(spans(&clip, 60), vec![(1.25, 1.0)]);
    assert_eq!(spans(&clip, 58), vec![(0.0, 2.0)]);
    assert_eq!(spans(&clip, 66), vec![(2.0, 1.0)]);
    assert!(h.ons.borrow().is_empty(), "a cut line rings nothing");
    undoes_in_one_step(&mut clip, &before);
}

/// Three long notes in rows 64, 63 and 62 for a line that moves sideways.
fn clip_for_a_slanted_line(h: &mut Harness) -> MidiClip {
    let mut clip = cutting(h);
    clip.notes.clear();
    clip.notes.push(note(1, 64, 0.0, 4.0));
    clip.notes.push(note(2, 63, 0.0, 4.0));
    clip.notes.push(note(3, 62, 0.0, 4.0));
    clip
}

#[test]
fn the_cut_line_follows_the_pointer_sideways_and_cuts_where_it_was_released() {
    let mut h = Harness::new();
    let mut clip = clip_for_a_slanted_line(&mut h);
    let path = [
        at(&h, &clip, 1.0, 64),
        at(&h, &clip, 1.5, 63),
        at(&h, &clip, 2.0, 62),
    ];
    drag_through(&mut h, &mut clip, &path);
    for pitch in [64, 63, 62] {
        assert_eq!(spans(&clip, pitch), vec![(0.0, 2.0), (2.0, 2.0)], "{pitch}");
    }
}

#[test]
fn a_purely_vertical_cut_drag_cuts_at_the_press_beat() {
    let mut h = Harness::new();
    let mut clip = clip_for_a_slanted_line(&mut h);
    let path = [at(&h, &clip, 1.0, 64), at(&h, &clip, 1.0, 62)];
    drag_through(&mut h, &mut clip, &path);
    for pitch in [64, 63, 62] {
        assert_eq!(spans(&clip, pitch), vec![(0.0, 1.0), (1.0, 3.0)], "{pitch}");
    }
}

#[test]
fn a_cut_line_moved_sideways_lands_on_a_grid_beat_with_snap_on() {
    let mut h = Harness::new();
    let mut clip = clip_for_a_slanted_line(&mut h);
    let path = [at(&h, &clip, 1.0, 64), at(&h, &clip, 1.9, 62)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(spans(&clip, 63), vec![(0.0, 2.0), (2.0, 2.0)]);
}

#[test]
fn a_right_button_cut_line_drops_each_shorter_part() {
    let mut h = Harness::new();
    let mut clip = clip_for_a_line(&mut h);
    let before = Vec::clone(&clip.notes);
    let path = line_path(&h, &clip);
    right_drag_through(&mut h, &mut clip, &path);
    assert_eq!(spans(&clip, 64), vec![(0.0, 1.25)]);
    assert_eq!(spans(&clip, 62), vec![(1.25, 1.75)]);
    assert_eq!(spans(&clip, 58), vec![(0.0, 2.0)]);
    undoes_in_one_step(&mut clip, &before);
}

#[test]
fn a_cut_line_crossing_nothing_leaves_the_undo_history_alone() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let before = Vec::clone(&clip.notes);
    let path = [at(&h, &clip, 3.0, 66), at(&h, &clip, 3.0, 60)];
    drag_through(&mut h, &mut clip, &path);
    assert_eq!(*clip.notes, before);
    assert!(!clip.history.can_undo());
}

#[test]
fn a_drag_on_a_note_in_cut_does_not_move_it() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let path = [
        at(&h, &clip, 0.5, 64),
        at(&h, &clip, 0.75, 64),
        at(&h, &clip, 1.0, 64),
    ];
    drag_through(&mut h, &mut clip, &path);
    let first = clip.notes.iter().find(|n| n.id == 1).expect("still there");
    assert_eq!((first.note, first.start_beat), (64, 0.0), "not moved");
    assert_eq!(
        spans(&clip, 64),
        vec![(0.0, 1.0), (1.0, 1.0)],
        "cut where the drag ended"
    );
}

#[test]
fn a_click_on_empty_space_in_cut_does_nothing() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let before = Vec::clone(&clip.notes);
    let p = at(&h, &clip, 3.0, 66);
    click(&mut h, &mut clip, p);
    assert_eq!(*clip.notes, before);
    assert!(!clip.history.can_undo());
}

#[test]
fn a_click_on_empty_space_in_cut_keeps_the_selection() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let selected = clip.selected_notes.clone();
    let before = Vec::clone(&clip.notes);
    let p = at(&h, &clip, 3.0, 66);
    click(&mut h, &mut clip, p);
    assert_eq!(*clip.notes, before);
    assert_eq!(clip.selected_notes, selected);
}

#[test]
fn a_right_click_in_cut_opens_no_menu_where_right_click_opens_one() {
    let scheme = crate::controls::Controls::preset(crate::controls::Preset::Bitwig);
    crate::controls::with_scheme(scheme, || {
        let mut h = Harness::new();
        let mut clip = cutting(&mut h);
        h.mode = PianoRollMode::Edit;
        let p = at(&h, &clip, 1.55, 64);
        right_click(&mut h, &mut clip, p);
        assert!(any_text(&h, "Delete note"), "Edit's menu, for contrast");
        h.frame(&mut clip, vec![key(egui::Key::Escape)]);
        // The closed menu's area still takes the pointer for a frame.
        h.frame(&mut clip, Vec::new());
        assert!(!any_text(&h, "Delete note"), "Escape closed it");
        h.mode = PianoRollMode::Cut;
        right_click(&mut h, &mut clip, p);
        h.frame(&mut clip, Vec::new());
        assert!(!any_text(&h, "Delete note"));
        assert_eq!(spans(&clip, 64), vec![(0.0, 1.5)], "cut instead");
    });
}

#[test]
fn a_right_drag_in_cut_erases_nothing() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let before = Vec::clone(&clip.notes);
    let path = [
        at(&h, &clip, 2.5, 64),
        at(&h, &clip, 1.0, 64),
        at(&h, &clip, 0.1, 64),
    ];
    right_drag_through(&mut h, &mut clip, &path);
    assert_eq!(*clip.notes, before, "the line at 2.5 crosses nothing");
    assert!(!clip.history.can_undo());
}

/// The vertical strokes in the selection colour the last frame painted.
fn cut_lines(h: &Harness) -> Vec<(f32, f32, f32)> {
    let color = crate::theme::palette().selection_stroke;
    let mut out = Vec::new();
    for c in &h.shapes {
        if let egui::Shape::LineSegment { points, stroke } = &c.shape {
            if stroke.color == color && points[0].x == points[1].x {
                out.push((points[0].x, points[0].y, points[1].y));
            }
        }
    }
    out
}

#[test]
fn hovering_a_note_in_cut_shows_where_the_cut_would_fall() {
    let mut h = Harness::new();
    let mut clip = cutting(&mut h);
    let over = at(&h, &clip, 1.3, 64);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(over)]);
    let x = at(&h, &clip, 1.25, 64).x - 0.5;
    let lines = cut_lines(&h);
    assert!(
        lines
            .iter()
            .any(|(lx, top, bottom)| (lx - x).abs() < 0.01 && (bottom - top - ROW_H).abs() < 0.01),
        "{lines:?} at {x}"
    );
    h.mode = PianoRollMode::Edit;
    h.frame(&mut clip, vec![egui::Event::PointerMoved(over)]);
    assert!(cut_lines(&h).is_empty(), "only in Cut");
}
