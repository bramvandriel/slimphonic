use super::*;
use crate::midi_clip::PitchView;
use crate::ui::widgets::{is_black_key, key_colours, row_background, BLACK_KEY, WHITE_KEY};
use eframe::egui;

const AXIS: PitchAxis = PitchAxis::Piano;

#[test]
fn a_row_and_its_pitch_round_trip_for_every_row_and_every_pitch() {
    for row in 0..AXIS.rows() as i32 {
        assert_eq!(AXIS.row_of(AXIS.pitch_at_row(row)), row as f32, "row {row}");
    }
    for pitch in LOW_NOTE..=HIGH_NOTE {
        assert_eq!(AXIS.pitch_at_row(AXIS.row_of(pitch) as i32), pitch);
    }
    assert_eq!(AXIS.rows(), 116);
}

#[test]
fn a_span_is_what_the_inline_row_arithmetic_gave() {
    for pitch in LOW_NOTE..=HIGH_NOTE {
        let top = (HIGH_NOTE as i32 - pitch as i32) as f32 * ROW_H;
        assert_eq!(AXIS.span(pitch), (top, top + ROW_H), "pitch {pitch}");
        let y = top + ROW_H / 2.0;
        assert_eq!(AXIS.pitch_at_y(y), pitch);
        assert_eq!(AXIS.pitch_at_y_on_grid(y), Some(pitch));
    }
    assert_eq!(AXIS.content_height(), 116.0 * ROW_H);
    assert_eq!(
        AXIS.pitch_at_y(-100.0),
        HIGH_NOTE,
        "above the grid is the top row"
    );
    assert_eq!(AXIS.pitch_at_y(1.0e6), LOW_NOTE, "below it the bottom row");
    assert_eq!(AXIS.pitch_at_y_on_grid(-1.0), None);
    assert_eq!(AXIS.pitch_at_y_on_grid(AXIS.content_height()), None);
    assert_eq!(AXIS.rows_in(ROW_H * 1.4), 1);
    assert_eq!(AXIS.rows_in(-ROW_H * 1.6), -2);
}

#[test]
fn a_shift_is_in_semitones_and_none_past_the_note_range() {
    for pitch in LOW_NOTE..=HIGH_NOTE {
        for by in [-130, -12, -1, 0, 1, 12, 130] {
            let moved = pitch as i32 + by;
            assert_eq!(
                AXIS.shift(pitch, by),
                (0..=255).contains(&moved).then_some(moved as u8)
            );
        }
    }
    assert_eq!(
        AXIS.shift(5, 1),
        Some(6),
        "a stray low note may rise through the shift"
    );
    assert_eq!(AXIS.octave_rows(), 12);
}

#[test]
fn a_cut_shift_stops_the_whole_set_where_its_first_note_reaches_the_edge() {
    assert_eq!(AXIS.cut_shift([60, 64], 5), 5);
    assert_eq!(
        AXIS.cut_shift([120, 126], 12),
        1,
        "the top note ends on 127"
    );
    assert_eq!(
        AXIS.cut_shift([14, 40], -12),
        -2,
        "the bottom note ends on 12"
    );
    assert_eq!(AXIS.cut_shift([127, 60], 1), 0);
    assert_eq!(
        AXIS.cut_shift([5, 60], -3),
        0,
        "a note below the grid never sinks"
    );
    assert_eq!(AXIS.cut_shift([5, 60], 4), 4, "but rises, the set as one");
    assert_eq!(AXIS.cut_shift([5, 20], -9), 0);
    assert_eq!(
        AXIS.cut_shift([130, 60], 3),
        0,
        "symmetrically above the grid"
    );
    assert_eq!(AXIS.cut_shift([130, 60], -3), -3);
    assert_eq!(
        AXIS.cut_shift([], 3),
        0,
        "nothing selected, nothing to move"
    );
}

#[test]
fn only_c_rows_are_labelled_and_start_an_octave_and_every_pitch_is_editable() {
    for pitch in LOW_NOTE..=HIGH_NOTE {
        assert_eq!(AXIS.labels(pitch), pitch.is_multiple_of(12));
        assert_eq!(AXIS.marks_octave(pitch), pitch.is_multiple_of(12));
        assert!(AXIS.editable(pitch));
    }
}

#[test]
fn the_key_colours_and_row_shades_are_the_ones_the_painters_always_used() {
    let visuals = egui::Visuals::dark();
    for pitch in 0..=127u8 {
        let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
        let colours = key_colours(pitch);
        assert_eq!(colours.black, black);
        assert_eq!(is_black_key(pitch), black);
        assert_eq!(colours.fill, if black { BLACK_KEY } else { WHITE_KEY });
        assert_eq!(
            colours.label,
            egui::Color32::from_gray(if black { 180 } else { 25 })
        );
        assert_eq!(
            row_background(pitch, &visuals),
            if black {
                visuals.extreme_bg_color
            } else {
                visuals.faint_bg_color
            }
        );
    }
}

fn scale_axis(root: u8, scale: crate::computer_keyboard::KeyboardScale) -> PitchAxis {
    PitchAxis::for_view(PitchView::Scale, (root, scale))
}

fn every_scale_and_root() -> impl Iterator<Item = (u8, crate::computer_keyboard::KeyboardScale)> {
    crate::computer_keyboard::KeyboardScale::ALL
        .into_iter()
        .flat_map(|scale| (0..12).map(move |root| (root, scale)))
}

#[test]
fn on_the_scale_axis_a_row_and_its_pitch_round_trip_in_all_twelve_scales_and_roots() {
    for (root, scale) in every_scale_and_root() {
        let axis = scale_axis(root, scale);
        let steps = scale.steps(root);
        let in_range = (LOW_NOTE..=HIGH_NOTE)
            .filter(|&p| steps.contains(p))
            .count();
        assert_eq!(axis.rows(), in_range, "{scale:?} on {root}");
        for row in 0..axis.rows() as i32 {
            let pitch = axis.pitch_at_row(row);
            assert!(steps.contains(pitch), "{scale:?} on {root}: row {row}");
            assert_eq!(axis.row_of(pitch), row as f32, "{scale:?} on {root}");
            assert!(axis.editable(pitch));
        }
        // The top row is the highest scale note, the next one down a lower one.
        assert!(axis.pitch_at_row(0) > axis.pitch_at_row(1));
        assert_eq!(axis.octave_rows(), steps.len() as i32);
    }
}

#[test]
fn on_the_scale_axis_a_scale_pitch_has_a_whole_row_and_any_other_a_line_between_rows() {
    for (root, scale) in every_scale_and_root() {
        let axis = scale_axis(root, scale);
        let steps = scale.steps(root);
        for pitch in 0..=HIGH_NOTE {
            let (top, bottom) = axis.span(pitch);
            let row = axis.row_of(pitch);
            let what = format!("{scale:?} on {root}, pitch {pitch}");
            if axis.editable(pitch) {
                assert!(steps.contains(pitch) && (LOW_NOTE..=HIGH_NOTE).contains(&pitch));
                assert_eq!((top, bottom), (row * ROW_H, row * ROW_H + ROW_H), "{what}");
            } else {
                assert_eq!(bottom - top, 3.0, "{what}");
                assert!(top >= 0.0 && bottom <= axis.content_height(), "{what}");
                assert_ne!(row, row.round(), "{what}: between two rows, not on one");
            }
        }
    }
}

#[test]
fn off_scale_pitches_in_a_three_semitone_gap_sit_two_pixels_either_side_of_the_boundary() {
    use crate::computer_keyboard::KeyboardScale::MinorPentatonic;
    // A minor pentatonic: A C D E G. Bb and B lie between A(69) and C(72).
    let axis = scale_axis(9, MinorPentatonic);
    let centre = |p: u8| {
        let (top, bottom) = axis.span(p);
        (top + bottom) / 2.0
    };
    // The boundary is the top of the lower neighbour's row.
    let boundary = axis.span(69).0;
    assert_eq!(axis.span(72).1, boundary, "the rows touch there");
    assert_eq!(centre(70), boundary + 2.0, "the lower pitch below");
    assert_eq!(centre(71), boundary - 2.0, "the higher above");
    // A gap of two semitones holds one: on the boundary itself (D, E: D#).
    assert_eq!(centre(63), axis.span(62).0);
}

#[test]
fn off_scale_pitches_past_either_end_sit_on_the_outer_edge_of_the_last_row() {
    use crate::computer_keyboard::KeyboardScale::Major;
    // B major: its lowest row is C#0 (13), so C0 (12) and every pitch below 12 has no row.
    let axis = scale_axis(11, Major);
    assert_eq!(axis.pitch_at_row(axis.rows() as i32 - 1), 13);
    for pitch in [12, 5, 0] {
        assert_eq!(axis.span(pitch).1, axis.content_height(), "pitch {pitch}");
    }
    // A scale note below the grid has no row either (the grid starts at C0).
    assert!(!axis.editable(11));
    assert_eq!(axis.span(11).1, axis.content_height());
    // B major's top row is F#9 (126), so G9 (127) has none: it sits on the top edge.
    assert_eq!(axis.pitch_at_row(0), 126);
    assert!(!axis.editable(127));
    assert_eq!(axis.span(127).0, 0.0);
}

#[test]
fn a_scale_shift_counts_scale_steps_and_a_cut_shift_cuts_them_at_the_ends() {
    use crate::computer_keyboard::KeyboardScale::{Major, MinorPentatonic};
    let axis = scale_axis(0, Major);
    assert_eq!(axis.shift(60, 1), Some(62));
    assert_eq!(axis.shift(60, -1), Some(59));
    assert_eq!(
        axis.shift(60, 7),
        Some(72),
        "an octave is the scale's length"
    );
    assert_eq!(axis.shift(61, 1), None, "an off-scale pitch has no step");
    let pent = scale_axis(9, MinorPentatonic);
    assert_eq!(pent.shift(69, 1), Some(72));
    assert_eq!(pent.shift(69, 5), Some(81));
    assert_eq!(pent.octave_rows(), 5);
    // The top two scale notes of C major in range are F9 and G9: the set stops with the top one.
    assert_eq!(axis.cut_shift([125, 127], 3), 0);
    assert_eq!(
        axis.cut_shift([123, 125], 3),
        1,
        "G9 is the top, F9 one step down"
    );
    assert_eq!(axis.cut_shift([60], 3), 3);
    assert_eq!(axis.cut_shift([], 3), 0);
}

#[test]
fn the_scale_axis_labels_every_row_and_marks_each_root() {
    use crate::computer_keyboard::KeyboardScale::NaturalMinor;
    let axis = scale_axis(2, NaturalMinor);
    for row in 0..axis.rows() as i32 {
        let pitch = axis.pitch_at_row(row);
        assert!(axis.labels(pitch));
        assert_eq!(axis.marks_octave(pitch), pitch % 12 == 2, "pitch {pitch}");
    }
}
