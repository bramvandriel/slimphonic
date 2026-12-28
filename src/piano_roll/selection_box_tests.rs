use super::edit_ops::tests::note;
use super::paint_mode_tests::at;
use super::pointer_and_key_tests::{
    button, holding, key, press_move_release, two_clicked_notes, undo_depth, Harness,
};
use super::selection_box::{rows, span, FILL_ALPHA};
use super::tools_menu_tests::chord;
use super::*;

#[test]
fn the_box_spans_the_selected_notes_tight_or_rounded_out_to_bars() {
    // Note 2 ends exactly on a bar line, note 3 a rounding error past one.
    let notes = [
        note(1, 60, 1.25, 1.0),
        note(2, 62, 2.0, 2.0),
        note(3, 60, 0.0, 4.00001),
    ];
    let ids = |ids: &[u64]| ids.iter().copied().collect::<HashSet<u64>>();
    // (selected, tight, bar_beats, expected); 99 is a stale id.
    let table = [
        (&[1, 2][..], true, 4.0, Some((1.25, 4.0))),
        (&[1, 2], false, 4.0, Some((0.0, 4.0))),
        (&[1, 3], false, 4.0, Some((0.0, 4.0))),
        (&[1, 2], false, 3.5, Some((0.0, 7.0))),
        (&[1, 99], false, 4.0, None),
    ];
    for (selected, tight, bar, expected) in table {
        let got = span(&notes, &ids(selected), tight, bar);
        assert_eq!(got, expected, "{selected:?} {tight} {bar}");
    }
}

#[test]
fn the_box_is_at_least_three_rows_high_and_shifts_inward_at_the_edges() {
    // One row in the middle, at the top and at the bottom of a view of 20 rows.
    let got = [(5.0, 6.0), (0.0, 1.0), (19.0, 20.0)].map(|(lo, hi)| rows(lo, hi, 20.0));
    assert_eq!(got, [(4.0, 7.0), (0.0, 3.0), (17.0, 20.0)]);
}

#[test]
fn the_box_fill_is_painted_for_two_selected_notes_and_not_for_one() {
    let fill = crate::theme::palette()
        .selection_fill
        .gamma_multiply(FILL_ALPHA);
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let ids: Vec<u64> = clip.notes.iter().map(|n| n.id).collect();
    for (selected, boxes) in [(&ids[..], 1), (&ids[..1], 0)] {
        clip.selected_notes = selected.iter().copied().collect();
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, Vec::new());
        let painted = h
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == fill));
        assert_eq!(painted.count(), boxes, "{selected:?}");
    }
}

#[test]
fn only_a_box_released_with_the_grid_key_is_tight_and_new_ids_round_it_again() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let (from, to) = (egui::pos2(450.0, 180.0), egui::pos2(600.0, 280.0));
    press_move_release(&mut h, &mut clip, from, to);
    assert_eq!(clip.tight_box, None, "a plain box is bar-rounded");
    h.modifiers = holding(crate::controls::current().grid());
    press_move_release(&mut h, &mut clip, from, to);
    h.modifiers = egui::Modifiers::NONE;
    assert_eq!(clip.selected_notes.len(), 2, "the box caught both notes");
    assert_eq!(clip.tight_box.as_ref(), Some(&clip.selected_notes));
    // Duplicate selects the copies: other ids, so a bar-rounded box.
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::D);
    assert_eq!(clip.selected_notes.len(), 2, "the copies are selected");
    assert_ne!(clip.tight_box.as_ref(), Some(&clip.selected_notes));
}

/// Two selected notes `len` long at beats 0 and 0.5, in the bar-rounded box 0..4, drawn.
fn boxed_pair(h: &mut Harness, len: f32) -> MidiClip {
    let mut clip = MidiClip::new(1, String::new());
    *clip.notes = vec![note(1, 60, 0.0, len), note(2, 64, 0.5, len)];
    clip.selected_notes = [1, 2].into();
    h.frame(&mut clip, Vec::new());
    h.frame(&mut clip, Vec::new());
    clip
}

/// `dx` px right of `beat`, on a row inside the box.
fn p(h: &Harness, beat: f32, dx: f32) -> egui::Pos2 {
    at(h, &MidiClip::new(1, String::new()), beat, 62) + egui::vec2(dx, 0.0)
}

/// A press at `from`, moves to `to`, release, each pointer position taken in the same call.
fn stretch_drag(h: &mut Harness, clip: &mut MidiClip, (from, dx): (f32, f32), to: f32) {
    let (press, release) = (p(h, from, dx), p(h, to, 0.0));
    press_move_release(h, clip, press, release);
}

fn spans(clip: &MidiClip) -> Vec<(f32, f32)> {
    clip.notes
        .iter()
        .map(|n| (n.start_beat, n.length_beats))
        .collect()
}

#[test]
fn in_every_tool_but_listen_a_border_strip_stretches_the_selection_and_a_click_does_not() {
    let mut h = Harness::new();
    let none = egui::Modifiers::NONE;
    let fine = holding(crate::controls::current().grid());
    // (held, note length, press beat, px right of it, release beat, (start, length) after,
    // notes still selected)
    let table = [
        // the ask's example: two 2-step notes, the right border from 1 bar to 2
        (none, 0.5, 4.0, 3.0, 8.0, [(0.0, 1.0), (1.0, 1.0)], 2),
        // a border at beat 0 has its strip inside; dragged to 2, about the right border
        (none, 0.5, 0.0, 3.0, 2.0, [(2.0, 0.25), (2.25, 0.25)], 2),
        // beat 6.08 snaps to 6, or stays with the grid key held
        (none, 0.5, 4.0, 3.0, 6.08, [(0.0, 0.75), (0.75, 0.75)], 2),
        (fine, 0.5, 4.0, 3.0, 6.08, [(0.0, 0.76), (0.76, 0.76)], 2),
        // notes already shorter than the smallest length do not jump at the press
        (none, 0.01, 4.0, 3.0, 2.0, [(0.0, 0.01), (0.5, 0.01)], 2),
        // a click on the strip keeps the selection; a press 7 px out is the tool's own, in Edit
        // a rubber band
        (none, 0.5, 4.0, 3.0, 4.0, [(0.0, 0.5), (0.5, 0.5)], 2),
        (none, 0.5, 4.0, 7.0, 6.0, [(0.0, 0.5), (0.5, 0.5)], 0),
    ];
    for (mode, row) in EditTool::ALL
        .into_iter()
        .flat_map(|m| table.map(|row| (m, row)))
    {
        let (held, len, from, dx, to, expected, selected) = row;
        if selected == 0 && mode != EditTool::Edit {
            continue;
        }
        h.mode = mode;
        h.modifiers = held;
        let mut clip = boxed_pair(&mut h, len);
        let before = spans(&clip);
        let hover = egui::Event::PointerMoved(p(&h, from, dx));
        h.frame(&mut clip, vec![hover]);
        let line = crate::theme::palette().selection_stroke;
        let border = h.shapes.iter().any(
            |s| matches!(&s.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == line),
        );
        assert_eq!(border, mode.edits() && selected > 0, "{mode:?} {from} {dx}");
        stretch_drag(&mut h, &mut clip, (from, dx), to);
        let got = spans(&clip);
        let expected = if mode.edits() { &expected[..] } else { &before };
        let off: f32 = got
            .iter()
            .zip(expected)
            .map(|(a, b)| (a.0 - b.0).abs() + (a.1 - b.1).abs())
            .sum();
        assert!(off < 0.005, "{mode:?} {from} {dx} {to}: {got:?}");
        assert_eq!(undo_depth(&clip), (got != before) as usize, "{mode:?} {to}");
        assert_eq!(clip.selected_notes.len(), selected, "{mode:?} {from} {to}");
    }
    h.modifiers = none;
}

#[test]
fn a_note_under_the_pointer_wins_over_the_strip() {
    let mut h = Harness::new();
    let mut clip = boxed_pair(&mut h, 0.5);
    clip.notes.push(note(3, 62, 3.9, 1.0));
    stretch_drag(&mut h, &mut clip, (4.0, 3.0), 6.0);
    assert_eq!(spans(&clip)[..2], [(0.0, 0.5), (0.5, 0.5)]);
    assert!(clip.notes[2].start_beat > 3.9, "the note moved instead");
}

#[test]
fn escape_mid_stretch_restores_the_notes_with_no_undo_step() {
    let mut h = Harness::new();
    let mut clip = boxed_pair(&mut h, 0.5);
    let (from, to, before) = (p(&h, 4.0, 3.0), p(&h, 6.0, 0.0), spans(&clip));
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    h.frame(&mut clip, vec![egui::Event::PointerMoved(to)]);
    assert_ne!(spans(&clip), before);
    h.frame(&mut clip, vec![key(egui::Key::Escape)]);
    h.frame(&mut clip, vec![button(false, to)]);
    assert_eq!((spans(&clip), undo_depth(&clip)), (before, 0));
}
