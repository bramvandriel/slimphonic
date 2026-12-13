use super::edit_ops::tests::note;
use super::pointer_and_key_tests::{
    click_at, holding, press_move_release, two_clicked_notes, Harness,
};
use super::selection_box::{rows, span, FILL_ALPHA};
use super::*;

#[test]
fn the_box_spans_the_selected_notes_tight_or_rounded_out_to_bars() {
    let notes = [
        note(1, 60, 1.25, 1.0),
        note(2, 62, 2.0, 2.0),
        note(3, 64, 9.0, 1.0),
    ];
    let ids = |ids: &[u64]| ids.iter().copied().collect::<HashSet<u64>>();
    // (selected, tight, bar_beats, expected)
    let table = [
        (&[1, 2][..], true, 4.0, Some((1.25, 4.0))),
        (&[1, 2], false, 4.0, Some((0.0, 4.0))),
        // Ends exactly on a bar line: no extra bar.
        (&[2, 1], false, 2.0, Some((0.0, 4.0))),
        (&[1, 2], false, 3.5, Some((0.0, 7.0))),
        (&[1], false, 4.0, None),
    ];
    for (selected, tight, bar, expected) in table {
        assert_eq!(
            span(&notes, &ids(selected), tight, bar),
            expected,
            "{selected:?} {tight}"
        );
    }
    // A rounding error past a bar line adds no bar.
    let past = [note(1, 60, 0.0, 4.00001), note(2, 60, 0.0, 1.0)];
    assert_eq!(span(&past, &ids(&[1, 2]), false, 4.0), Some((0.0, 4.0)));
}

#[test]
fn the_box_is_at_least_three_rows_high_and_shifts_inward_at_the_edges() {
    // (first row, one past the last, rows in the view, expected)
    let table = [
        (5.0, 6.0, 20.0, (4.0, 7.0)),
        (0.0, 1.0, 20.0, (0.0, 3.0)),
        (19.0, 20.0, 20.0, (17.0, 20.0)),
        (2.0, 7.0, 20.0, (2.0, 7.0)),
    ];
    for (lo, hi, total, expected) in table {
        assert_eq!(rows(lo, hi, total), expected, "{lo}..{hi} of {total}");
    }
}

#[test]
fn the_box_fill_is_painted_for_two_selected_notes_and_not_for_one() {
    let fill = crate::theme::palette()
        .selection_fill
        .gamma_multiply(FILL_ALPHA);
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let boxes = |h: &mut Harness, clip: &mut MidiClip| {
        h.frame(clip, Vec::new());
        h.frame(clip, Vec::new());
        h.shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == fill))
            .count()
    };
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    assert_eq!(boxes(&mut h, &mut clip), 1);
    clip.selected_notes = [clip.notes[0].id].into_iter().collect();
    assert_eq!(boxes(&mut h, &mut clip), 0);
}

#[test]
fn only_a_box_released_with_precision_is_tight_until_the_selection_changes() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let (from, to) = (egui::pos2(450.0, 180.0), egui::pos2(600.0, 280.0));
    press_move_release(&mut h, &mut clip, from, to);
    assert_eq!(clip.tight_box, None, "a plain box is bar-rounded");

    h.modifiers = holding(crate::controls::current().precision());
    press_move_release(&mut h, &mut clip, from, to);
    assert_eq!(clip.tight_box.as_ref(), Some(&clip.selected_notes));

    h.modifiers = egui::Modifiers::NONE;
    click_at(&mut h, &mut clip, egui::pos2(500.0, 200.0));
    assert_ne!(
        clip.tight_box.as_ref(),
        None,
        "the flag itself is left alone"
    );
    assert_ne!(
        clip.tight_box.as_ref(),
        Some(&clip.selected_notes),
        "a click rounds the box again"
    );
}
