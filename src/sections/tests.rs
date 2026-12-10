use super::*;

const A: u64 = 1;
const B: u64 = 2;

/// A = [4, 8), B = [12, 16).
fn two() -> Vec<Section> {
    vec![
        Section::new(A, 4.0, 4.0, "A".into()),
        Section::new(B, 12.0, 4.0, "B".into()),
    ]
}

fn span(start: f32, end: f32) -> Placement {
    Section::new(0, start, end - start, String::new()).placement
}

#[test]
fn a_beat_is_in_the_section_that_starts_at_or_before_it_and_ends_after_it() {
    let list = two();
    let table = [
        (3.99, None),
        (4.0, Some(A)),
        (7.99, Some(A)),
        (8.0, None),
        (12.0, Some(B)),
        (16.0, None),
    ];
    for (beat, expected) in table {
        assert_eq!(section_at(&list, beat).map(|s| s.id), expected, "{beat}");
    }
}

#[test]
fn a_new_section_runs_to_the_next_one_or_eight_bars_and_never_starts_inside_one() {
    let list = two();
    // (start, bar length, the length it gets)
    let table = [
        (0.0, 4.0, Some(4.0)),
        (8.0, 4.0, Some(4.0)),
        (16.0, 4.0, Some(32.0)),
        (16.0, 3.0, Some(24.0)),
        (5.0, 4.0, None),
        (11.9, 4.0, None),
    ];
    for (start, bar, expected) in table {
        assert_eq!(create_span(&list, start, bar, 0.25), expected, "{start}");
    }
}

#[test]
fn an_edit_stays_between_the_neighbours_and_beat_zero_and_above_the_minimum() {
    use InstanceDragKind::{ResizeLeft as Left, ResizeRight as Right};
    let list = two();
    // (section, wanted start and end, grabbed edge, start and end it gets)
    let table = [
        (B, (6.0, 10.0), None, (8.0, 12.0)),
        (B, (30.0, 34.0), None, (30.0, 34.0)),
        (A, (10.0, 14.0), None, (8.0, 12.0)),
        (A, (-3.0, 1.0), None, (0.0, 4.0)),
        (B, (2.0, 16.0), Some(Left), (8.0, 16.0)),
        (A, (-2.0, 8.0), Some(Left), (0.0, 8.0)),
        (A, (4.0, 20.0), Some(Right), (4.0, 12.0)),
        (B, (15.99, 16.0), Some(Left), (15.75, 16.0)),
        (A, (4.0, 4.01), Some(Right), (4.0, 4.25)),
    ];
    for (id, (start, end), grab, (from, to)) in table {
        let got = clamp_edit(&list, id, span(start, end), grab, 0.25);
        assert_eq!(got, span(from, to), "{id} {start}..{end} {grab:?}");
    }
}
