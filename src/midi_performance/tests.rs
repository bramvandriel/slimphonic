//! `perform`'s sections: Velocity (the formula, the clamp, where the centre comes from) and
//! Humanize (the seeded draws, their bounds, what rerolls them, the edges).

use super::*;
use crate::midi_clip::{
    content_segments, expand_notes, ExpressionPoint, LoopRegion, NoteExpression,
    DEFAULT_RELEASE_VELOCITY,
};

/// `expanded` performed as a placement from content beat 0 over `window` beats without a
/// loop.
fn perform_over(
    expanded: Vec<ExpandedNote>,
    written: &[MidiNote],
    window: f32,
    performance: &Performance,
) -> Vec<ExpandedNote> {
    let segments = content_segments(0.0, window, None);
    perform(expanded, written, &segments, window, performance)
}

/// `written` expanded and performed as a placement from content beat 0 over `window` beats
/// through `region`.
fn played(
    written: &[MidiNote],
    window: f32,
    region: Option<LoopRegion>,
    performance: &Performance,
) -> Vec<ExpandedNote> {
    let expanded = expand_notes(written, 0.0, window, region);
    let segments = content_segments(0.0, window, region);
    perform(expanded, written, &segments, window, performance)
}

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
    perform_over(expanded, written, written.len() as f32, performance)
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
    let out = perform_over(expanded.clone(), &notes, 5.0, &velocity_on(1.0, 0, None));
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
    let out = perform_over(expanded, &notes, 1.0, &velocity_on(0.0, 0, None));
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
    let out = perform_over(expanded, &[], 1.0, &velocity_on(0.0, 0, None));
    assert_eq!(out[0].velocity, 64);
}

/// A note of `pitch` at `start_beat`, `length` beats long, velocity 100, release 64.
fn pitched(pitch: u8, start_beat: f32, length_beats: f32) -> MidiNote {
    MidiNote {
        id: u64::from(pitch),
        note: pitch,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    }
}

/// A two-bar phrase on the sixteenth grid, a different pitch on every step it plays.
fn phrase() -> Vec<MidiNote> {
    (0..16)
        .map(|i| pitched(48 + i as u8, i as f32 * 0.5, 0.375))
        .collect()
}

/// Humanize on with these amounts, Velocity off.
fn humanize_on(seed: u64, amounts: [u8; 6]) -> Performance {
    let [timing, length, velocity, release_velocity, pan, tuning] = amounts;
    let mut p = Performance::new(1);
    p.enabled = true;
    p.seed = seed;
    p.humanize = Humanize {
        enabled: true,
        timing,
        length,
        velocity,
        release_velocity,
        pan,
        tuning,
    };
    p
}

fn every_amount_at_its_maximum(seed: u64) -> Performance {
    humanize_on(
        seed,
        [
            *HUMANIZE_TIMING.end(),
            *HUMANIZE_LENGTH.end(),
            *HUMANIZE_VELOCITY.end(),
            *HUMANIZE_RELEASE_VELOCITY.end(),
            *HUMANIZE_PAN.end(),
            *HUMANIZE_TUNING.end(),
        ],
    )
}

/// The played note whose written note is `source` (the first pass's).
fn of_source(out: &[ExpandedNote], source: usize) -> &ExpandedNote {
    out.iter().find(|n| n.source == source).unwrap()
}

#[test]
fn a_hundred_builds_of_the_same_clip_are_equal() {
    let notes = phrase();
    let p = every_amount_at_its_maximum(7);
    let first = played(&notes, 8.0, None, &p);
    assert_ne!(
        first,
        expand_notes(&notes, 0.0, 8.0, None),
        "humanize moved something"
    );
    for _ in 0..100 {
        assert_eq!(played(&notes, 8.0, None, &p), first);
    }
}

#[test]
fn two_different_seeds_humanize_differently() {
    let notes = phrase();
    assert_ne!(
        played(&notes, 8.0, None, &every_amount_at_its_maximum(1)),
        played(&notes, 8.0, None, &every_amount_at_its_maximum(2))
    );
}

#[test]
fn humanize_with_every_amount_at_zero_changes_nothing() {
    let notes = phrase();
    let p = humanize_on(3, [0; 6]);
    assert_eq!(
        played(&notes, 8.0, None, &p),
        expand_notes(&notes, 0.0, 8.0, None)
    );
}

/// A looped phrase at every amount's maximum, over many seeds: each note keeps to its pass
/// and the window, never under 1/64 beat, its timing within 25 % of the 1/4 step of where it
/// was written (or on an edge), its velocities in range.
#[test]
fn no_value_leaves_its_bounds_at_the_maximum_amounts() {
    let mut notes = phrase();
    // One at the very start (pulled earlier lands on it) and one just before the loop end.
    notes.push(pitched(100, 0.0, 0.25));
    notes.push(pitched(101, 3.99, 0.01));
    notes[3].velocity = 1;
    notes[4].velocity = 127;
    notes[5].release_velocity = 0;
    notes[6].release_velocity = 127;
    let region = LoopRegion::new(0.0, 4.0);
    let window = 14.0;
    let segments = content_segments(0.0, window, region);
    let written = expand_notes(&notes, 0.0, window, region);
    for seed in 0..50 {
        let mut p = every_amount_at_its_maximum(seed);
        p.vary_per_pass = true;
        let out = played(&notes, window, region, &p);
        assert_eq!(out.len(), written.len());
        for (n, w) in out.iter().zip(&written) {
            let pass_end = segments
                .get(w.pass as usize + 1)
                .map_or(window, |s| s.offset);
            assert!(n.offset >= 0.0, "seed {seed}: {n:?}");
            assert!(n.length_beats >= MIN_NOTE_BEATS, "seed {seed}: {n:?}");
            assert!(
                n.offset + n.length_beats <= pass_end + 1e-5,
                "seed {seed}: past the pass end {pass_end}: {n:?}"
            );
            let on_an_edge = n.offset == 0.0 || n.offset + MIN_NOTE_BEATS >= pass_end - 1e-5;
            assert!(
                on_an_edge || (n.offset - w.offset).abs() <= 0.25 * QUARTER_STEP + 1e-5,
                "seed {seed}: moved {} from {}",
                n.offset,
                w.offset
            );
            assert!((1..=127).contains(&n.velocity));
            assert!(n.release_velocity <= 127);
            assert!((-1.0..=1.0).contains(&n.expressions.pan.unwrap()));
        }
    }
}

#[test]
fn adding_a_note_leaves_every_other_notes_values_alone() {
    let notes = phrase();
    let p = every_amount_at_its_maximum(11);
    let before = played(&notes, 8.0, None, &p);
    let mut more = notes.clone();
    more.insert(5, pitched(90, 2.25, 0.5));
    let after = played(&more, 8.0, None, &p);
    for (i, n) in before.iter().enumerate() {
        let source = if i < 5 { i } else { i + 1 };
        let mut moved = of_source(&after, source).clone();
        moved.source = n.source;
        assert_eq!(&moved, n, "note {i}");
    }
}

#[test]
fn moving_one_note_changes_only_that_notes_values() {
    let notes = phrase();
    let p = every_amount_at_its_maximum(12);
    let before = played(&notes, 8.0, None, &p);
    let mut moved = notes.clone();
    moved[4].start_beat += 0.25;
    let after = played(&moved, 8.0, None, &p);
    for i in 0..notes.len() {
        let (b, a) = (of_source(&before, i), of_source(&after, i));
        if i == 4 {
            assert_ne!(a.velocity, b.velocity, "the moved note draws anew");
        } else {
            assert_eq!(a, b, "note {i}");
        }
    }
}

#[test]
fn two_identical_notes_on_the_same_pitch_and_start_draw_differently() {
    let notes = vec![pitched(60, 1.0, 0.5), pitched(60, 1.0, 0.5)];
    let p = every_amount_at_its_maximum(13);
    let out = played(&notes, 4.0, None, &p);
    let (a, b) = (of_source(&out, 0), of_source(&out, 1));
    assert_ne!(
        (a.offset, a.velocity, a.expressions.pan),
        (b.offset, b.velocity, b.expressions.pan)
    );
}

/// The one-bar phrase looped: pass 2's notes, moved back by a bar, against pass 1's.
#[test]
fn with_vary_per_pass_off_pass_two_equals_pass_one_and_with_it_on_they_differ() {
    let notes: Vec<_> = phrase().into_iter().take(8).collect();
    let region = LoopRegion::new(0.0, 4.0);
    // Offsets to a hundred-thousandth of a beat: moving back by a bar rounds the last bit.
    let pass = |out: &[ExpandedNote], pass: u32| -> Vec<(u8, i32, f32, u8)> {
        out.iter()
            .filter(|n| n.pass == pass)
            .map(|n| {
                let back = 4.0 * pass as f32;
                let at = ((n.offset - back) * 1e5).round() as i32;
                (n.note, at, n.length_beats, n.velocity)
            })
            .collect()
    };
    let mut p = every_amount_at_its_maximum(14);
    let out = played(&notes, 12.0, region, &p);
    assert_eq!(pass(&out, 1), pass(&out, 2));
    p.vary_per_pass = true;
    let out = played(&notes, 12.0, region, &p);
    assert_ne!(pass(&out, 1), pass(&out, 2));
}

#[test]
fn pan_and_tuning_shift_the_start_value_and_every_curve_point_by_the_same_amount() {
    let mut note = pitched(60, 0.0, 2.0);
    note.set_expression(NoteExpressionKind::Pan, 0.1);
    note.expressions.push(NoteExpression {
        kind: NoteExpressionKind::Tuning,
        points: [(0.0, 0.5), (0.5, -1.0), (1.5, 2.0)]
            .into_iter()
            .map(|(offset_beats, value)| ExpressionPoint {
                offset_beats,
                value,
            })
            .collect(),
    });
    let notes = vec![note];
    let written = expand_notes(&notes, 0.0, 4.0, None);
    let out = played(&notes, 4.0, None, &humanize_on(15, [0, 0, 0, 0, 50, 20]));
    let (w, n) = (&written[0], &out[0]);
    let pan_shift = n.expressions.pan.unwrap() - w.expressions.pan.unwrap();
    assert!(pan_shift != 0.0 && pan_shift.abs() <= 0.5);
    let tuning_shift = n.expressions.tuning.unwrap() - w.expressions.tuning.unwrap();
    assert!(tuning_shift != 0.0 && tuning_shift.abs() <= 0.2, "20 cents");
    assert_eq!(n.curves[0].len(), 3);
    for (a, b) in n.curves[0].iter().zip(&w.curves[0]) {
        assert_eq!(a.offset_beats, b.offset_beats);
        assert!((a.value - b.value - tuning_shift).abs() < 1e-6);
    }
}

/// A clip of [`phrase`] (two bars, 4/4) with `performance`.
fn phrase_clip(performance: Performance) -> crate::midi_clip::MidiClip {
    let mut clip = crate::midi_clip::MidiClip::new(9, "Phrase".to_string());
    clip.notes = phrase().into();
    clip.performance = performance;
    clip
}

#[test]
fn the_played_notes_of_a_neutral_clip_are_the_written_ones() {
    let mut master_on = Performance::new(9);
    master_on.enabled = true;
    for performance in [Performance::new(9), master_on] {
        let clip = phrase_clip(performance);
        let played = crate::played_notes(&clip, 4.0, 0);
        assert_eq!(played.len(), clip.notes.len());
        for n in clip.notes.iter() {
            assert_eq!(
                played[&n.id],
                PlayedNote {
                    start: n.start_beat,
                    length: n.length_beats,
                    velocity: n.velocity,
                    pan: None,
                    tuning: None,
                }
            );
        }
    }
}

#[test]
fn with_humanize_timing_on_a_notes_played_start_moves_and_stays_its_written_notes() {
    let timing = *HUMANIZE_TIMING.end();
    let clip = phrase_clip(humanize_on(3, [timing, 0, 0, 0, 0, 0]));
    let played = crate::played_notes(&clip, 4.0, 0);
    let most = f32::from(timing) / 100.0 * QUARTER_STEP;
    let mut moved = 0;
    for n in clip.notes.iter() {
        // Keyed by the written note's id, within Timing's reach of where it is written.
        let shift = played[&n.id].start - n.start_beat;
        assert!(shift.abs() <= most + 1e-5, "{} moved {shift}", n.id);
        moved += usize::from(shift.abs() > 1e-5);
    }
    assert!(moved > clip.notes.len() / 2, "{moved} notes moved");
}

#[test]
fn with_vary_per_pass_on_pass_one_plays_differently_from_pass_zero() {
    let mut performance = every_amount_at_its_maximum(5);
    let clip = phrase_clip(performance.clone());
    assert_eq!(
        crate::played_notes(&clip, 4.0, 0),
        crate::played_notes(&clip, 4.0, 1),
        "with Vary per pass off every pass plays as the first"
    );
    performance.vary_per_pass = true;
    let clip = phrase_clip(performance);
    assert_ne!(
        crate::played_notes(&clip, 4.0, 0),
        crate::played_notes(&clip, 4.0, 1)
    );
}

#[test]
fn a_note_after_the_loop_end_has_no_played_note() {
    let mut clip = phrase_clip(every_amount_at_its_maximum(7));
    clip.loop_end = 4.0;
    let played = crate::played_notes(&clip, 4.0, 0);
    for n in clip.notes.iter() {
        assert_eq!(
            played.contains_key(&n.id),
            n.start_beat < 4.0,
            "the note at {}",
            n.start_beat
        );
    }
}

fn played_view_builds() -> usize {
    crate::app_state::PLAYED_VIEW_BUILDS.with(|b| b.get())
}

#[test]
fn a_played_view_is_built_once_until_its_clip_or_its_pass_changes() {
    let mut cache = crate::app_state::PerformedNotes::new();
    let mut clip = phrase_clip(every_amount_at_its_maximum(11));
    let first = played_view_builds();
    for _ in 0..5 {
        cache.refresh_played_views([(&clip, 0)].into_iter(), 4.0);
    }
    assert_eq!(
        played_view_builds() - first,
        1,
        "quiet frames build nothing"
    );
    assert_eq!(
        cache.played_view(clip.id),
        Some(&crate::played_notes(&clip, 4.0, 0))
    );
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0);
    assert_eq!(played_view_builds() - first, 2, "a new pass builds");
    clip.performance.seed = 12;
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0);
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0);
    assert_eq!(played_view_builds() - first, 3, "a new seed builds once");
    cache.refresh_played_views(std::iter::empty(), 4.0);
    assert_eq!(cache.played_view(clip.id), None, "a closed view is dropped");
}
