use super::*;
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
