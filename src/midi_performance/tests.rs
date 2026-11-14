//! `perform`'s Velocity section: the formula, the clamp and where the centre comes from.

use super::*;
use crate::midi_clip::{expand_notes, DEFAULT_RELEASE_VELOCITY};

fn note(start_beat: f32, velocity: u8) -> MidiNote {
    MidiNote {
        id: 1,
        note: 60,
        start_beat,
        length_beats: 0.5,
        velocity,
        release_velocity: DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    }
}

/// Written notes one beat apart with these velocities.
fn written(velocities: &[u8]) -> Vec<MidiNote> {
    velocities
        .iter()
        .enumerate()
        .map(|(i, &v)| note(i as f32, v))
        .collect()
}

fn velocity_on(range: f32, offset: i8, centre: Option<u8>) -> Performance {
    let mut p = Performance::new(1);
    p.enabled = true;
    p.velocity = Velocity {
        enabled: true,
        range,
        offset,
        centre,
    };
    p
}

/// The velocities `performance` gives `written`, played whole from beat 0.
fn performed(written: &[MidiNote], performance: &Performance) -> Vec<u8> {
    let expanded = expand_notes(written, 0.0, written.len() as f32, None);
    perform(expanded, written, performance)
        .iter()
        .map(|n| n.velocity)
        .collect()
}

#[test]
fn range_zero_sets_every_note_to_the_centre_plus_the_offset() {
    let notes = written(&[40, 80, 120]);
    assert_eq!(performed(&notes, &velocity_on(0.0, 0, None)), vec![80; 3]);
    assert_eq!(performed(&notes, &velocity_on(0.0, -10, None)), vec![70; 3]);
}

#[test]
fn range_one_and_offset_zero_changes_nothing() {
    let mut notes = written(&[1, 33, 64, 100, 127]);
    notes[2].release_velocity = 10;
    let expanded = expand_notes(&notes, 0.0, 5.0, None);
    let out = perform(expanded.clone(), &notes, &velocity_on(1.0, 0, None));
    assert_eq!(out, expanded);
}

#[test]
fn no_result_leaves_one_to_127_at_the_extremes_of_range_and_offset() {
    let notes = written(&[1, 2, 64, 126, 127]);
    let (lo, hi) = (*VELOCITY_RANGE.start(), *VELOCITY_RANGE.end());
    let (down, up) = (*VELOCITY_OFFSET.start(), *VELOCITY_OFFSET.end());
    for range in [lo, hi] {
        for offset in [down, 0, up] {
            for centre in [None, Some(1), Some(127)] {
                let out = performed(&notes, &velocity_on(range, offset, centre));
                assert!(
                    out.iter().all(|v| (1..=127).contains(v)),
                    "range {range}, offset {offset}, centre {centre:?}: {out:?}"
                );
            }
        }
    }
    assert_eq!(performed(&notes, &velocity_on(hi, up, None))[4], 127);
    assert_eq!(performed(&notes, &velocity_on(hi, down, None))[0], 1);
}

#[test]
fn the_centre_is_the_mean_of_all_written_notes_even_when_only_some_are_expanded() {
    // Mean of 20, 60 and 100 is 60; the crop plays only the first note.
    let notes = written(&[20, 60, 100]);
    let expanded = expand_notes(&notes, 0.0, 1.0, None);
    assert_eq!(expanded.len(), 1);
    let out = perform(expanded, &notes, &velocity_on(0.0, 0, None));
    assert_eq!(out[0].velocity, 60, "not the cropped note's own 20");
}

#[test]
fn a_stored_centre_wins_over_the_mean() {
    let notes = written(&[20, 60, 100]);
    assert_eq!(
        performed(&notes, &velocity_on(0.0, 0, Some(90))),
        vec![90; 3]
    );
    // Range 0.5 around 90: 20 -> 55, 60 -> 75, 100 -> 95.
    assert_eq!(
        performed(&notes, &velocity_on(0.5, 0, Some(90))),
        vec![55, 75, 95]
    );
}

#[test]
fn an_empty_clip_uses_64_as_its_centre() {
    assert_eq!(mean_velocity(&[]), 64.0);
    // An expanded note with no written notes behind it (a stale source) still has a centre.
    let lone = written(&[100]);
    let expanded = expand_notes(&lone, 0.0, 1.0, None);
    let out = perform(expanded, &[], &velocity_on(0.0, 0, None));
    assert_eq!(out[0].velocity, 64);
}
