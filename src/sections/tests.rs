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
fn a_new_section_takes_the_first_free_run_of_its_span() {
    let list = two();
    // (span start and end, the run it gets)
    let table = [
        ((0.0, 3.0), Some((0.0, 3.0))),
        ((0.0, 20.0), Some((0.0, 4.0))),
        ((5.0, 20.0), Some((8.0, 12.0))),
        ((9.0, 14.0), Some((9.0, 12.0))),
        ((2.0, 20.0), Some((2.0, 4.0))),
        ((4.0, 8.0), None),
        ((8.0, 8.1), None),
        ((16.0, 48.0), Some((16.0, 48.0))),
    ];
    for ((start, end), expected) in table {
        assert_eq!(
            create_span(&list, start, end, 0.25),
            expected,
            "{start}..{end}"
        );
    }
}

#[test]
fn an_edit_stays_between_the_neighbours_and_beat_zero_and_above_the_minimum() {
    use InstanceDragKind::{ResizeLeft as Left, ResizeRight as Right};
    // Beside A and B: the short C = [40, 40.25) between P = [36, 40) and D = [40.25, 44).
    let (p, c, d) = (3, 4, 5);
    let mut list = two();
    for (id, start, end) in [(p, 36.0, 40.0), (c, 40.0, 40.25), (d, 40.25, 44.0)] {
        list.push(Section::new(id, start, end - start, String::new()));
    }
    // (section, wanted start and end, grabbed edge, start and end it gets, minimum length)
    let table = [
        (B, (6.0, 10.0), None, (8.0, 12.0), 0.25),
        (B, (30.0, 34.0), None, (30.0, 34.0), 0.25),
        (A, (10.0, 14.0), None, (8.0, 12.0), 0.25),
        (A, (-3.0, 1.0), None, (0.0, 4.0), 0.25),
        (B, (2.0, 16.0), Some(Left), (8.0, 16.0), 0.25),
        (A, (-2.0, 8.0), Some(Left), (0.0, 8.0), 0.25),
        (A, (4.0, 20.0), Some(Right), (4.0, 12.0), 0.25),
        (B, (15.99, 16.0), Some(Left), (15.75, 16.0), 0.25),
        (A, (4.0, 4.01), Some(Right), (4.0, 4.25), 0.25),
        (c, (40.0, 40.25), None, (40.0, 40.25), 4.0),
        (c, (39.0, 40.25), Some(Left), (40.0, 40.25), 4.0),
        (c, (40.0, 41.0), Some(Right), (40.0, 40.25), 4.0),
    ];
    for (id, (start, end), grab, (from, to), min) in table {
        let got = clamp_edit(&list, id, span(start, end), grab, min);
        assert_eq!(got, span(from, to), "{id} {start}..{end} {grab:?}");
    }
}
