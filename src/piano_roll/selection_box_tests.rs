use super::edit_ops::tests::note;
use super::pointer_and_key_tests::{holding, press_move_release, two_clicked_notes, Harness};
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
