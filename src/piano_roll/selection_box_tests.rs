use super::edit_ops::tests::note;
use super::paint_mode_tests::{at, click};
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
fn only_a_box_released_with_precision_is_tight_and_new_ids_round_it_again() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let (from, to) = (egui::pos2(450.0, 180.0), egui::pos2(600.0, 280.0));
    press_move_release(&mut h, &mut clip, from, to);
    assert_eq!(clip.tight_box, None, "a plain box is bar-rounded");
    h.modifiers = holding(crate::controls::current().precision());
    press_move_release(&mut h, &mut clip, from, to);
    h.modifiers = egui::Modifiers::NONE;
    assert_eq!(clip.selected_notes.len(), 2, "the box caught both notes");
    assert_eq!(clip.tight_box.as_ref(), Some(&clip.selected_notes));
    // Duplicate selects the copies: other ids, so a bar-rounded box.
    chord(&mut h, &mut clip, egui::Modifiers::COMMAND, egui::Key::D);
    assert_eq!(clip.selected_notes.len(), 2, "the copies are selected");
    assert_ne!(clip.tight_box.as_ref(), Some(&clip.selected_notes));
}

/// Two selected notes (0.5 to 1.5 and 2 to 3) in the bar-rounded box from beat 0 to 4, drawn.
fn boxed_pair(h: &mut Harness) -> MidiClip {
    let mut clip = MidiClip::new(1, "Box".to_string());
    *clip.notes = vec![note(1, 60, 0.5, 1.0), note(2, 64, 2.0, 1.0)];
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
fn a_press_on_a_border_strip_stretches_the_notes_and_one_outside_it_still_boxes() {
    let mut h = Harness::new();
    // (press beat, px right of it, release beat, the notes' (start, length) after)
    let table = [
        // the right border to 6: about the left one
        (4.0, 3.0, 6.0, vec![(0.75, 1.5), (3.0, 1.5)]),
        // the left border at beat 0 has its strip inside it; to 2: about the right one
        (0.0, 3.0, 2.0, vec![(2.25, 0.5), (3.0, 0.5)]),
        // 7 px outside the right border: a rubber band, nothing moves
        (4.0, 7.0, 6.0, vec![(0.5, 1.0), (2.0, 1.0)]),
    ];
    for (from, dx, to, expected) in table {
        let mut clip = boxed_pair(&mut h);
        let original = spans(&clip);
        stretch_drag(&mut h, &mut clip, (from, dx), to);
        assert_eq!(spans(&clip), expected, "{from} {dx}");
        let stretched = expected != original;
        assert_eq!(undo_depth(&clip), stretched as usize, "{from} {dx}");
        assert_eq!(clip.selected_notes.len(), if stretched { 2 } else { 0 });
    }
}

#[test]
fn a_note_under_the_pointer_wins_over_the_strip_and_a_click_on_it_keeps_the_selection() {
    let mut h = Harness::new();
    let mut clip = boxed_pair(&mut h);
    clip.notes.push(note(3, 62, 3.9, 1.0));
    h.frame(&mut clip, Vec::new());
    let before = spans(&clip);
    stretch_drag(&mut h, &mut clip, (4.0, 3.0), 6.0);
    assert_eq!(
        spans(&clip)[..2],
        before[..2],
        "the note moved, the selected pair did not"
    );
    assert!(clip.notes[2].start_beat > 3.9);
    let mut clip = boxed_pair(&mut h);
    let strip = p(&h, 4.0, 3.0);
    click(&mut h, &mut clip, strip);
    assert_eq!(
        (
            clip.selected_notes.len(),
            clip.notes.len(),
            undo_depth(&clip)
        ),
        (2, 2, 0)
    );
}

#[test]
fn a_stretch_snaps_unless_precision_is_held_keeps_short_notes_still_and_escape_restores() {
    let mut h = Harness::new();
    let mut clip = boxed_pair(&mut h);
    let (from, original) = (p(&h, 4.0, 3.0), spans(&clip));
    // The handle at beat 5.1: on the grid (5), or exactly there with precision held.
    for (modifiers, end) in [
        (egui::Modifiers::NONE, 3.75),
        (holding(crate::controls::current().precision()), 3.825),
    ] {
        h.modifiers = modifiers;
        let mut clip = boxed_pair(&mut h);
        stretch_drag(&mut h, &mut clip, (4.0, 3.0), 5.1);
        let last = clip.notes[1].start_beat + clip.notes[1].length_beats;
        assert!((last - end).abs() < 0.01, "{last} for {end}");
    }
    h.modifiers = egui::Modifiers::NONE;
    // Escape in mid-drag: the notes are back and no undo step was taken.
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let to = p(&h, 6.0, 0.0);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(to)]);
    assert_ne!(spans(&clip), original);
    h.frame(&mut clip, vec![key(egui::Key::Escape)]);
    h.frame(&mut clip, vec![button(false, from)]);
    assert_eq!((spans(&clip), undo_depth(&clip)), (original, 0));
    // Notes already shorter than the smallest length do not jump when the handle moves in.
    let mut clip = boxed_pair(&mut h);
    clip.notes.iter_mut().for_each(|n| n.length_beats = 0.01);
    let tiny = spans(&clip);
    stretch_drag(&mut h, &mut clip, (4.0, 3.0), 2.0);
    assert_eq!(spans(&clip), tiny);
}
