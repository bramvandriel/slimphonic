//! `perform`'s sections: Velocity (the formula, the clamp, where the centre comes from),
//! Humanize (the seeded draws, their bounds, what rerolls them, the edges), Strum and Flam
//! (the grace notes, their edges, how Humanize moves them), Chance and the Arp.

use super::*;
use crate::computer_keyboard::DEFAULT_KEY;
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
    perform(expanded, written, &segments, window, performance, None)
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
    perform(expanded, written, &segments, window, performance, None)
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

fn velocity_on(range: f32, offset: i8) -> Performance {
    let mut p = Performance::new(1);
    p.velocity = Velocity { range, offset };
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
    assert_eq!(performed(&notes, &velocity_on(0.0, 0)), vec![80; 3]);
    assert_eq!(performed(&notes, &velocity_on(0.0, -10)), vec![70; 3]);
}

#[test]
fn no_result_leaves_one_to_127_at_the_extremes_of_range_and_offset() {
    let notes = written(&[1, 2, 64, 126, 127]);
    let (lo, hi) = (*VELOCITY_RANGE.start(), *VELOCITY_RANGE.end());
    let (down, up) = (*VELOCITY_OFFSET.start(), *VELOCITY_OFFSET.end());
    for range in [lo, hi] {
        for offset in [down, 0, up] {
            let out = performed(&notes, &velocity_on(range, offset));
            assert!(
                out.iter().all(|v| (1..=127).contains(v)),
                "range {range}, offset {offset}: {out:?}"
            );
        }
    }
    assert_eq!(performed(&notes, &velocity_on(hi, up))[4], 127);
    assert_eq!(performed(&notes, &velocity_on(hi, down))[0], 1);
}

#[test]
fn the_centre_is_the_mean_of_all_written_notes_even_when_only_some_are_expanded() {
    // Mean of 20, 60 and 100 is 60; the crop plays only the first note.
    let notes = written(&[20, 60, 100]);
    let expanded = expand_notes(&notes, 0.0, 1.0, None);
    assert_eq!(expanded.len(), 1);
    let out = perform_over(expanded, &notes, 1.0, &velocity_on(0.0, 0));
    assert_eq!(out[0].velocity, 60, "not the cropped note's own 20");
}

#[test]
fn an_empty_clip_uses_64_as_its_centre() {
    assert_eq!(mean_velocity(&[]), 64.0);
    // An expanded note with no written notes behind it (a stale source) still has a centre.
    let lone = written(&[100]);
    let expanded = expand_notes(&lone, 0.0, 1.0, None);
    let out = perform_over(expanded, &[], 1.0, &velocity_on(0.0, 0));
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
    p.seed = seed;
    p.humanize = Humanize {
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
    let mut master_off = Performance::new(9);
    master_off.enabled = false;
    for performance in [Performance::new(9), master_off] {
        let clip = phrase_clip(performance);
        let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
        assert_eq!(played.written.len(), clip.notes.len());
        assert!(played.added.is_empty());
        for n in clip.notes.iter() {
            assert_eq!(
                played.written[&n.id],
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
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    let most = f32::from(timing) / 100.0 * QUARTER_STEP;
    let mut moved = 0;
    for n in clip.notes.iter() {
        // Keyed by the written note's id, within Timing's reach of where it is written.
        let shift = played.written[&n.id].start - n.start_beat;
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
        crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY),
        crate::played_notes(&clip, 4.0, 1, DEFAULT_KEY),
        "with Vary per pass off every pass plays as the first"
    );
    performance.vary_per_pass = true;
    let clip = phrase_clip(performance);
    assert_ne!(
        crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY),
        crate::played_notes(&clip, 4.0, 1, DEFAULT_KEY)
    );
}

#[test]
fn a_note_after_the_loop_end_has_no_played_note() {
    let mut clip = phrase_clip(every_amount_at_its_maximum(7));
    clip.loop_end = 4.0;
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    for n in clip.notes.iter() {
        assert_eq!(
            played.written.contains_key(&n.id),
            n.start_beat < 4.0,
            "the note at {}",
            n.start_beat
        );
    }
}

#[test]
fn a_note_with_some_steps_playing_is_not_marked_skipped() {
    // One note held a beat under Arp Up at 4 steps a beat and Chance 50: four steps, each
    // rolled on its own.
    let (mut first_dropped_later_plays, mut all_dropped) = (false, false);
    for seed in 0..200 {
        let mut clip = phrase_clip(arp_with_chance(seed, 50, 0, false));
        let mut one = note(0.0, 100);
        one.length_beats = 1.0;
        clip.notes = vec![one].into();
        let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
        let plays = !played.written.is_empty() || !played.added.is_empty();
        assert_eq!(played.skipped.contains(&1), !plays, "seed {seed}");
        first_dropped_later_plays |= played.written.is_empty() && !played.added.is_empty();
        all_dropped |= !plays;
    }
    assert!(first_dropped_later_plays && all_dropped);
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
        cache.refresh_played_views([(&clip, 0)].into_iter(), 4.0, DEFAULT_KEY);
    }
    assert_eq!(
        played_view_builds() - first,
        1,
        "quiet frames build nothing"
    );
    assert_eq!(
        cache.played_view(clip.id),
        Some(&crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY))
    );
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0, DEFAULT_KEY);
    assert_eq!(played_view_builds() - first, 2, "a new pass builds");
    clip.performance.seed = 12;
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0, DEFAULT_KEY);
    cache.refresh_played_views([(&clip, 1)].into_iter(), 4.0, DEFAULT_KEY);
    assert_eq!(played_view_builds() - first, 3, "a new seed builds once");
    cache.refresh_played_views(std::iter::empty(), 4.0, DEFAULT_KEY);
    assert_eq!(cache.played_view(clip.id), None, "a closed view is dropped");
}

/// The notes at `(pitch, start)`, each a beat long, expanded over `window` beats through
/// `region`.
fn chord_notes(tones: &[(u8, f32)]) -> Vec<MidiNote> {
    tones.iter().map(|&(p, s)| pitched(p, s, 1.0)).collect()
}

/// Each chord of `notes` as its tones' pitches, lowest first.
fn chord_pitches(notes: &[ExpandedNote]) -> Vec<Vec<u8>> {
    chords(notes)
        .iter()
        .map(|tones| tones.iter().map(|&i| notes[i].note).collect())
        .collect()
}

#[test]
fn notes_within_a_quarter_of_the_quarter_step_of_the_first_are_one_chord_and_one_just_outside_starts_the_next(
) {
    let notes = chord_notes(&[(60, 1.0), (64, 1.0 + CHORD_WINDOW), (67, 1.07)]);
    let expanded = expand_notes(&notes, 0.0, 4.0, None);
    assert_eq!(chord_pitches(&expanded), vec![vec![60, 64], vec![67]]);
}

#[test]
fn a_run_of_close_notes_does_not_chain_past_the_anchors_window() {
    // Each 0.04 after the one before: the third is 0.08 after the anchor.
    let notes = chord_notes(&[(60, 0.0), (62, 0.04), (64, 0.08), (65, 0.12)]);
    let expanded = expand_notes(&notes, 0.0, 4.0, None);
    assert_eq!(chord_pitches(&expanded), vec![vec![60, 62], vec![64, 65]]);
}

#[test]
fn tones_are_numbered_by_pitch_from_the_lowest() {
    // Written high to low, the lowest a little late, two on one pitch.
    let notes = chord_notes(&[(72, 2.0), (67, 2.0), (67, 2.01), (60, 2.03)]);
    let expanded = expand_notes(&notes, 0.0, 4.0, None);
    let groups: Vec<Vec<usize>> = chords(&expanded).iter().map(<[usize]>::to_vec).collect();
    assert_eq!(chord_pitches(&expanded), vec![vec![60, 67, 67, 72]]);
    // Equal pitches keep their start order: the one at 2.0 before the one at 2.01.
    let sources: Vec<usize> = groups[0].iter().map(|&i| expanded[i].source).collect();
    assert_eq!(sources, vec![3, 1, 2, 0]);
}

#[test]
fn the_same_notes_in_two_passes_are_two_groups() {
    // A chord on the loop's last stretch and its repeat at the next pass's start would sit
    // within the window if passes were ignored; here, one chord per pass.
    let notes = chord_notes(&[(60, 0.0), (64, 0.0)]);
    let region = LoopRegion::new(0.0, 1.0);
    let expanded = expand_notes(&notes, 0.0, 2.0, region);
    let groups: Vec<Vec<u32>> = chords(&expanded)
        .iter()
        .map(|tones| tones.iter().map(|&i| expanded[i].pass).collect())
        .collect();
    assert_eq!(groups.len(), 2, "{groups:?}");
    assert!(groups.iter().all(|g| g.len() == 2 && g[0] == g[1]));
}

#[test]
fn groups_never_span_passes_even_when_their_starts_touch() {
    // A pass ending right after a note, the next pass's note within the window of it.
    let notes = chord_notes(&[(60, 0.0), (64, 0.97)]);
    let region = LoopRegion::new(0.0, 1.0);
    let mut expanded = expand_notes(&notes, 0.0, 2.0, region);
    // Pull pass 1's first note back to 0.99: within 0.0625 of the 0.97 in pass 0.
    let first_of_pass_one = expanded.iter().position(|n| n.pass == 1).unwrap();
    expanded[first_of_pass_one].offset = 0.99;
    let sizes: Vec<usize> = chords(&expanded).iter().map(<[usize]>::len).collect();
    assert!(sizes.iter().all(|&s| s == 1), "{sizes:?}");
}

/// Strum on in `direction` at `speed`, every other section off.
fn strum_on(direction: StrumDirection, speed: u8) -> Performance {
    let mut p = Performance::new(1);
    p.strum = Strum {
        direction: Some(direction),
        speed,
    };
    p
}

/// Each played note's start, by pitch (one note per pitch).
fn starts_by_pitch(out: &[ExpandedNote], pitches: &[u8]) -> Vec<f32> {
    pitches
        .iter()
        .map(|&p| out.iter().find(|n| n.note == p).unwrap().offset)
        .collect()
}

fn assert_starts(actual: &[f32], expected: &[f32]) {
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-5, "{actual:?} against {expected:?}");
    }
}

#[test]
fn up_down_and_alternate_give_the_expected_starts_for_a_three_tone_chord_at_speed_10_and_50() {
    // Written high to low, so Up's order is not the written one.
    let notes = chord_notes(&[(67, 1.0), (64, 1.0), (60, 1.0)]);
    let pitches = [60, 64, 67];
    for speed in [10u8, 50] {
        let step = f32::from(speed) / 100.0 * QUARTER_STEP;
        let up = [1.0, 1.0 + step, 1.0 + 2.0 * step];
        let down = [1.0 + 2.0 * step, 1.0 + step, 1.0];
        for (direction, expected) in [
            (StrumDirection::Up, up),
            (StrumDirection::Down, down),
            // One chord: Alternate starts Up.
            (StrumDirection::Alternate, up),
        ] {
            let out = played(&notes, 4.0, None, &strum_on(direction, speed));
            assert_starts(&starts_by_pitch(&out, &pitches), &expected);
            assert!(out.iter().all(|n| n.length_beats == 1.0), "lengths kept");
        }
    }
}

#[test]
fn alternate_restarts_with_up_at_each_pass_and_skips_single_notes() {
    // Per one-bar pass: a chord, a single note, a chord.
    let notes = chord_notes(&[(60, 0.0), (64, 0.0), (72, 1.0), (62, 2.0), (65, 2.0)]);
    let region = LoopRegion::new(0.0, 4.0);
    let out = played(
        &notes,
        8.0,
        region,
        &strum_on(StrumDirection::Alternate, 20),
    );
    let step = 0.2 * QUARTER_STEP;
    for pass in [0u32, 1] {
        let bar = 4.0 * pass as f32;
        let of = |pitch: u8| {
            out.iter()
                .find(|n| n.pass == pass && n.note == pitch)
                .unwrap()
                .offset
                - bar
        };
        // First chord Up, the single note untouched, the second chord Down.
        assert_starts(
            &[of(60), of(64), of(72), of(62), of(65)],
            &[0.0, step, 1.0, 2.0 + step, 2.0],
        );
    }
}

#[test]
fn a_strummed_tone_is_cut_at_its_passs_end_and_never_shorter_than_a_64th_beat() {
    // A chord just before a one-bar loop's end: Speed 50 pushes the top tone 0.25 later.
    let notes = vec![
        pitched(60, 3.8, 0.2),
        pitched(64, 3.8, 0.2),
        pitched(67, 3.8, 0.2),
    ];
    let region = LoopRegion::new(0.0, 4.0);
    let out = played(&notes, 8.0, region, &strum_on(StrumDirection::Up, 50));
    for n in &out {
        let pass_end = 4.0 * (n.pass as f32 + 1.0);
        assert!(n.offset + n.length_beats <= pass_end + 1e-5, "{n:?}");
        assert!(n.length_beats >= MIN_NOTE_BEATS, "{n:?}");
    }
    let top = out.iter().find(|n| n.pass == 0 && n.note == 67).unwrap();
    assert!(
        (top.offset - (4.0 - MIN_NOTE_BEATS)).abs() < 1e-5,
        "{top:?}"
    );
    assert_eq!(top.length_beats, MIN_NOTE_BEATS);
}

#[test]
fn strum_then_humanize_is_deterministic_over_100_builds() {
    let mut notes = phrase();
    notes.extend(chord_notes(&[(70, 1.0), (74, 1.02), (77, 1.0)]));
    let mut p = every_amount_at_its_maximum(21);
    p.strum = Strum {
        direction: Some(StrumDirection::Alternate),
        speed: 30,
    };
    let first = played(&notes, 8.0, None, &p);
    for _ in 0..100 {
        assert_eq!(played(&notes, 8.0, None, &p), first);
    }
}

#[test]
fn with_strum_off_or_the_master_off_nothing_moves() {
    let notes = chord_notes(&[(60, 1.0), (64, 1.0), (67, 1.0)]);
    let written = expand_notes(&notes, 0.0, 4.0, None);
    let mut section_off = strum_on(StrumDirection::Down, 50);
    section_off.strum.direction = None;
    let mut master_off = strum_on(StrumDirection::Down, 50);
    master_off.enabled = false;
    for p in [section_off, master_off] {
        assert!(p.is_neutral());
        assert_eq!(played(&notes, 4.0, None, &p), written);
    }
}

#[test]
fn the_played_view_shows_a_strummed_tone_where_it_plays() {
    let mut clip = crate::midi_clip::MidiClip::new(9, "Chord".to_string());
    clip.notes = chord_notes(&[(60, 1.0), (64, 1.0), (67, 1.0)]).into();
    for (i, n) in clip.notes.iter_mut().enumerate() {
        n.id = i as u64 + 1;
    }
    clip.performance = strum_on(StrumDirection::Down, 20);
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    let step = 0.2 * QUARTER_STEP;
    // Down: 67 first, 60 last.
    assert_starts(
        &[
            played.written[&1].start,
            played.written[&2].start,
            played.written[&3].start,
        ],
        &[1.0 + 2.0 * step, 1.0 + step, 1.0],
    );
}

/// Flam on at `time`, `level` and `above`, every other section off.
fn flam_on(time: u8, level: u8, above: u8) -> Performance {
    let mut p = Performance::new(1);
    p.flam = Flam { time, level, above };
    p
}

/// Each added note with the written note it plays before.
fn grace_pairs(out: &[ExpandedNote]) -> Vec<(&ExpandedNote, &ExpandedNote)> {
    out.iter()
        .filter(|g| g.added)
        .map(|g| {
            let n = out
                .iter()
                .find(|n| !n.added && n.source == g.source && n.pass == g.pass)
                .unwrap();
            (g, n)
        })
        .collect()
}

#[test]
fn every_note_gets_a_grace_note_of_level_percent_velocity_ending_where_the_note_starts() {
    let notes = phrase();
    let out = played(&notes, 8.0, None, &flam_on(20, 50, 0));
    let pairs = grace_pairs(&out);
    assert_eq!(
        pairs.len(),
        notes.len() - 1,
        "every note but the one at beat 0"
    );
    let time = 0.2 * QUARTER_STEP;
    for (g, n) in pairs {
        assert_eq!((g.note, g.release_velocity), (n.note, n.release_velocity));
        assert_eq!(g.velocity, 50, "50 % of 100");
        assert!((g.offset - (n.offset - time)).abs() < 1e-6);
        assert!((g.offset + g.length_beats - n.offset).abs() < 1e-6);
        assert_eq!(g.expressions, n.expressions);
        assert!(g.curves.iter().all(Vec::is_empty), "no curves");
    }
}

#[test]
fn the_first_note_at_the_placements_start_gets_no_grace_note() {
    // `phrase` starts at beat 0: its grace note would start before the placement.
    let notes = phrase();
    let out = played(&notes, 8.0, None, &flam_on(32, 50, 0));
    assert!(!out.iter().any(|g| g.added && g.source == 0));
    assert!(
        out.iter()
            .any(|n| !n.added && n.source == 0 && n.offset == 0.0),
        "its note still plays"
    );
}

#[test]
fn with_above_at_100_only_notes_louder_than_100_get_a_grace_note() {
    let notes = written(&[90, 100, 101, 127]);
    let out = played(&notes, 4.0, None, &flam_on(12, 50, 100));
    let sources: Vec<usize> = out.iter().filter(|n| n.added).map(|n| n.source).collect();
    assert_eq!(sources, vec![2, 3]);
}

#[test]
fn a_grace_notes_velocity_is_never_under_1() {
    let notes = written(&[1, 1, 3, 5]);
    let out = played(&notes, 4.0, None, &flam_on(12, 10, 0));
    let graces: Vec<u8> = out.iter().filter(|n| n.added).map(|n| n.velocity).collect();
    assert_eq!(
        graces,
        vec![1, 1, 1],
        "10 % of 1, 3 and 5, rounded, at least 1"
    );
}

#[test]
fn added_notes_are_marked_added_and_written_ones_are_not() {
    let notes = phrase();
    let out = played(&notes, 8.0, None, &flam_on(12, 50, 0));
    assert_eq!(out.iter().filter(|n| n.added).count(), notes.len() - 1);
    assert_eq!(out.iter().filter(|n| !n.added).count(), notes.len());
    assert!(expand_notes(&notes, 0.0, 8.0, None)
        .iter()
        .all(|n| !n.added));
}

#[test]
fn with_humanize_on_a_note_and_its_grace_note_shift_alike_and_the_grace_never_ends_after_its_note_starts(
) {
    let mut notes = phrase();
    // Notes just after the placement's start, so the edge stops some pairs.
    notes.push(pitched(80, 0.1, 0.25));
    notes.push(pitched(81, 0.12, 0.25));
    let without = played(&notes, 8.0, None, &flam_on(*FLAM_TIME.end(), 50, 0));
    for seed in 0..200 {
        let mut p = every_amount_at_its_maximum(seed);
        p.flam = flam_on(*FLAM_TIME.end(), 50, 0).flam;
        let out = played(&notes, 8.0, None, &p);
        for (g, n) in grace_pairs(&out) {
            assert!(
                g.offset + g.length_beats <= n.offset + 1e-6,
                "seed {seed}: the grace note of {} sounds into it",
                n.note
            );
            let (g0, n0) = grace_pairs(&without)
                .into_iter()
                .find(|(_, n0)| n0.source == n.source)
                .unwrap();
            let (dg, dn) = (g.offset - g0.offset, n.offset - n0.offset);
            // Away from the placement's start the pair moves as one.
            if g.offset > 0.0 {
                assert!((dg - dn).abs() < 1e-5, "seed {seed}: {dg} against {dn}");
            }
        }
    }
}

#[test]
fn flam_after_strum_puts_each_grace_note_before_its_strummed_tone() {
    let notes = chord_notes(&[(60, 1.0), (64, 1.0), (67, 1.0)]);
    let mut p = strum_on(StrumDirection::Up, 30);
    p.flam = flam_on(8, 50, 0).flam;
    let out = played(&notes, 4.0, None, &p);
    let step = 0.3 * QUARTER_STEP;
    let time = 0.08 * QUARTER_STEP;
    for (k, pitch) in [60u8, 64, 67].into_iter().enumerate() {
        let grace = out.iter().find(|n| n.added && n.note == pitch).unwrap();
        assert_starts(&[grace.offset], &[1.0 + k as f32 * step - time]);
    }
}

#[test]
fn a_hundred_flam_builds_are_equal() {
    let mut notes = phrase();
    notes.extend(chord_notes(&[(70, 1.0), (74, 1.02), (77, 1.0)]));
    let mut p = every_amount_at_its_maximum(4);
    p.strum = strum_on(StrumDirection::Alternate, 20).strum;
    p.flam = flam_on(16, 40, 0).flam;
    let first = played(&notes, 8.0, None, &p);
    for _ in 0..100 {
        assert_eq!(played(&notes, 8.0, None, &p), first);
    }
}

#[test]
fn velocity_range_moves_main_notes_and_grace_follows_at_level() {
    // Notes at beats 1 and 2 (a note at 0 has no room for a grace note); the mean is 80.
    let notes = vec![note(1.0, 60), note(2.0, 100)];
    let mut p = flam_on(12, 50, 0);
    let velocities = |p: &Performance| -> Vec<u8> {
        let out = played(&notes, 4.0, None, p);
        // Each grace note first, then its note: grace, 60-note, grace, 100-note.
        assert_eq!(out.len(), 4, "{out:?}");
        out.iter().map(|n| n.velocity).collect()
    };
    // Range 0: the mains meet at the centre 80, each grace is 50 % of its note's 80.
    p.velocity = Velocity {
        range: 0.0,
        offset: 0,
    };
    assert_eq!(velocities(&p), [40, 80, 40, 80]);
    // Range 2: 80 + (60 - 80) x 2 = 40 and 80 + (100 - 80) x 2 = 120; graces 20 and 60.
    p.velocity.range = 2.0;
    assert_eq!(velocities(&p), [20, 40, 60, 120]);
}

#[test]
fn humanize_velocity_survives_a_velocity_range_of_zero() {
    let notes = written(&[100; 16]);
    let mut p = humanize_on(3, [0, 0, 20, 0, 0, 0]);
    p.velocity = Velocity {
        range: 0.0,
        offset: 0,
    };
    let out = played(&notes, 16.0, None, &p);
    let first = out[0].velocity;
    assert!(out.iter().any(|n| n.velocity != first), "{out:?}");
    // Every note sits within the amount of the centre 100.
    assert!(out.iter().all(|n| (80..=120).contains(&n.velocity)));
}

#[test]
fn the_played_notes_list_the_grace_notes_as_added() {
    let mut clip = phrase_clip(flam_on(12, 50, 0));
    clip.loop_end = 0.0;
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    // Every note but the one at beat 0, each before its written note's played start.
    assert_eq!(played.added.len(), clip.notes.len() - 1);
    for a in &played.added {
        let n = clip.notes.iter().find(|n| n.note == a.pitch).unwrap();
        assert_eq!(a.velocity, 50);
        assert!((a.start + a.length - played.written[&n.id].start).abs() < 1e-6);
    }
    assert_eq!(played.written.len(), clip.notes.len());
}

#[test]
fn flam_and_humanize_over_5000_notes_and_8_passes_keep_each_grace_note_directly_before_its_note() {
    let notes: Vec<MidiNote> = (0..5000)
        .map(|i| pitched(36 + (i % 60) as u8, 0.1 + i as f32 * 0.125, 0.1))
        .collect();
    let content = 0.1 + 5000.0 * 0.125;
    let region = LoopRegion {
        start: 0.0,
        end: content,
    };
    let mut p = every_amount_at_its_maximum(9);
    p.flam = flam_on(*FLAM_TIME.end(), 50, 0).flam;
    let out = played(&notes, 8.0 * content, Some(region), &p);
    let graces = out.iter().filter(|n| n.added).count();
    assert!(graces > 5000 * 7, "{graces} grace notes");
    for (i, g) in out.iter().enumerate().filter(|(_, g)| g.added) {
        let n = &out[i + 1];
        assert!(!n.added && (n.source, n.pass) == (g.source, g.pass));
        // f32 rounding at offsets near 5,000 beats is under 1e-3.
        assert!(g.offset + g.length_beats <= n.offset + 1e-3);
    }
}

/// Chance on at `chance` % and `skew`, Protect root as given, every other section off.
fn chance_on(chance: u8, skew: i8, protect_root: bool) -> Performance {
    let mut p = Performance::new(21);
    p.chance = Chance {
        chance,
        skew,
        protect_root,
    };
    p
}

/// `written` performed as [`played`] does, with each note's root flag in the default key.
fn played_with_roots(
    written: &[MidiNote],
    window: f32,
    region: Option<LoopRegion>,
    performance: &Performance,
) -> Vec<ExpandedNote> {
    let roots = root_flags(written, region, chord_key(DEFAULT_KEY));
    let expanded = expand_notes(written, 0.0, window, region);
    let segments = content_segments(0.0, window, region);
    perform(
        expanded,
        written,
        &segments,
        window,
        performance,
        Some(&roots),
    )
}

/// `count` chords of `pitches`, one a beat apart, each tone half a beat long.
fn repeated_chord(pitches: &[u8], count: usize) -> Vec<MidiNote> {
    (0..count)
        .flat_map(|i| pitches.iter().map(move |&p| pitched(p, i as f32, 0.5)))
        .collect()
}

/// The pitches that play, chord by chord (by written start), lowest first.
fn playing_pitches(out: &[ExpandedNote], count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|i| {
            let mut pitches: Vec<u8> = out
                .iter()
                .filter(|n| !n.added && (n.offset - i as f32).abs() < 0.2)
                .map(|n| n.note)
                .collect();
            pitches.sort_unstable();
            pitches
        })
        .collect()
}

#[test]
fn at_chance_100_every_note_plays_and_at_0_none_at_skew_minus_100_0_and_plus_100() {
    let notes = repeated_chord(&[48, 60, 64, 67], 32);
    for skew in [-100, 0, 100] {
        let all = played(&notes, 32.0, None, &chance_on(100, skew, false));
        assert_eq!(all.len(), notes.len(), "Skew {skew}");
        let none = played(&notes, 32.0, None, &chance_on(0, skew, false));
        assert!(none.is_empty(), "Skew {skew}");
    }
}

#[test]
fn at_chance_50_and_skew_plus_100_the_lowest_tone_plays_and_the_highest_never_and_minus_100_the_reverse(
) {
    let count = 64;
    let notes = repeated_chord(&[48, 60, 64, 67], count);
    for (skew, kept, dropped) in [(100, 48, 67), (-100, 67, 48)] {
        let out = played(&notes, count as f32, None, &chance_on(50, skew, false));
        for (i, chord) in playing_pitches(&out, count).iter().enumerate() {
            assert!(chord.contains(&kept), "Skew {skew}, chord {i}: {chord:?}");
            assert!(
                !chord.contains(&dropped),
                "Skew {skew}, chord {i}: {chord:?}"
            );
        }
    }
}

#[test]
fn at_chance_50_and_skew_0_about_half_of_2000_single_notes_play_and_the_same_on_every_build() {
    let notes: Vec<MidiNote> = (0..2000).map(|i| pitched(60, i as f32, 0.5)).collect();
    let p = chance_on(50, 0, false);
    let first = played(&notes, 2000.0, None, &p);
    assert!(
        (900..=1100).contains(&first.len()),
        "{} of 2000 played",
        first.len()
    );
    for _ in 0..5 {
        assert_eq!(played(&notes, 2000.0, None, &p), first);
    }
}

#[test]
fn the_mean_chance_over_a_three_tone_chord_stays_the_chance_at_skew_50() {
    for c in 0..=100u8 {
        let section = Chance {
            chance: c,
            skew: 50,
            protect_root: false,
        };
        let mean = [0.0, 0.5, 1.0]
            .iter()
            .map(|&t| section.probability(t))
            .sum::<f32>()
            / 3.0;
        assert!((mean - f32::from(c) / 100.0).abs() < 1e-6, "{c}: {mean}");
    }
}

#[test]
fn with_protect_root_on_the_root_of_c_e_g_always_plays_at_chance_0_and_the_other_tones_never() {
    let notes = repeated_chord(&[60, 64, 67], 16);
    let out = played_with_roots(&notes, 16.0, None, &chance_on(0, 0, true));
    assert!(playing_pitches(&out, 16).iter().all(|c| c == &[60]));
}

#[test]
fn an_inversions_root_is_the_protected_tone() {
    // E-G-C: a C major chord over E.
    let notes = repeated_chord(&[64, 67, 72], 16);
    let out = played_with_roots(&notes, 16.0, None, &chance_on(0, 0, true));
    assert!(playing_pitches(&out, 16).iter().all(|c| c == &[72]));
}

#[test]
fn with_vary_per_pass_on_two_passes_skip_differently_and_with_it_off_alike() {
    let notes = phrase();
    let region = LoopRegion::new(0.0, 8.0);
    let sources_in_pass = |out: &[ExpandedNote], pass: u32| -> Vec<usize> {
        out.iter()
            .filter(|n| n.pass == pass)
            .map(|n| n.source)
            .collect()
    };
    let mut p = chance_on(50, 0, false);
    let out = played(&notes, 16.0, region, &p);
    assert_eq!(sources_in_pass(&out, 0), sources_in_pass(&out, 1));
    p.vary_per_pass = true;
    let out = played(&notes, 16.0, region, &p);
    assert_ne!(sources_in_pass(&out, 0), sources_in_pass(&out, 1));
}

#[test]
fn strum_after_chance_strums_only_the_surviving_tones() {
    let count = 32;
    let notes = repeated_chord(&[48, 60, 64, 67, 72], count);
    let mut p = chance_on(50, 0, false);
    p.strum = Strum {
        direction: Some(StrumDirection::Up),
        speed: 10,
    };
    let step = 0.1 * QUARTER_STEP;
    let out = played(&notes, count as f32, None, &p);
    let mut gaps = 0;
    for i in 0..count {
        let mut tones: Vec<&ExpandedNote> = out
            .iter()
            .filter(|n| (n.offset - i as f32).abs() < 0.2)
            .collect();
        tones.sort_by_key(|n| n.note);
        gaps += usize::from(tones.len() < 5);
        // The k-th survivor, not the k-th written tone, starts k steps late.
        for (k, n) in tones.iter().enumerate() {
            let expected = i as f32 + k as f32 * step;
            assert!((n.offset - expected).abs() < 1e-5, "chord {i}: {tones:?}");
        }
    }
    assert!(gaps > 0, "Chance skipped some tones");
}

#[test]
fn velocitys_centre_ignores_what_chance_skipped() {
    // Loud low tones, soft high ones: Skew +100 keeps the loud ones, raising their mean.
    let mut notes = repeated_chord(&[48, 72], 16);
    for n in &mut notes {
        n.velocity = if n.note == 48 { 120 } else { 20 };
    }
    let mut p = chance_on(50, 100, false);
    p.velocity = Velocity {
        range: 0.0,
        offset: 0,
    };
    let out = played(&notes, 16.0, None, &p);
    assert_eq!(out.len(), 16, "only the low tones play");
    assert!(
        out.iter().all(|n| n.velocity == 70),
        "the mean of all written notes"
    );
}

#[test]
fn a_skipped_notes_grace_note_is_not_added() {
    let notes: Vec<MidiNote> = (1..=200).map(|i| pitched(60, i as f32, 0.5)).collect();
    let mut p = chance_on(50, 0, false);
    p.flam = flam_on(20, 50, 0).flam;
    let out = played(&notes, 201.0, None, &p);
    let (graces, playing): (Vec<&ExpandedNote>, Vec<&ExpandedNote>) =
        out.iter().partition(|n| n.added);
    assert!(playing.len() < notes.len(), "Chance skipped some notes");
    assert_eq!(
        graces.len(),
        playing.len(),
        "one grace note per note that plays"
    );
    for g in graces {
        assert!(playing.iter().any(|n| n.source == g.source));
    }
}

#[test]
fn a_note_chance_skipped_is_listed_as_skipped_and_one_after_the_loop_end_is_neither() {
    let mut clip = phrase_clip(chance_on(0, 0, false));
    clip.loop_end = 4.0;
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    assert!(played.written.is_empty());
    for n in clip.notes.iter() {
        assert_eq!(
            played.is_skipped(&n.id),
            n.start_beat < 4.0,
            "the note at {}",
            n.start_beat
        );
    }
}

fn chords_named() -> usize {
    CHORDS_NAMED.with(|c| c.get())
}

#[test]
fn chords_over_5000_notes_and_64_passes_are_named_once_each_until_a_note_edit_or_a_key_change() {
    const CHORDS: usize = 1250;
    let mut clip = crate::midi_clip::MidiClip::new(5, "Chords".to_string());
    // 1,250 four-tone chords, half a beat apart, ids unique.
    clip.notes = (0..CHORDS)
        .flat_map(|i| {
            [60u8, 64, 67, 70].map(|p| MidiNote {
                id: (i * 4) as u64 + u64::from(p),
                ..pitched(p, i as f32 * 0.5, 0.25)
            })
        })
        .collect::<Vec<_>>()
        .into();
    let period = CHORDS as f32 * 0.5;
    clip.loop_end = period;
    clip.performance = chance_on(50, 0, true);
    clip.performance.vary_per_pass = true;
    let build = |clip: &crate::midi_clip::MidiClip, key| {
        crate::performed_curved_notes(clip, 0.0, 64.0 * period, clip.loop_region(), 0, 0.0, key);
        for pass in 0..3 {
            crate::played_notes(clip, 4.0, pass, key);
        }
    };
    let first = chords_named();
    build(&clip, DEFAULT_KEY);
    build(&clip, DEFAULT_KEY);
    assert_eq!(chords_named() - first, CHORDS, "each chord once");
    clip.notes[0].velocity = 90;
    build(&clip, DEFAULT_KEY);
    assert_eq!(
        chords_named() - first,
        2 * CHORDS,
        "again after a note edit"
    );
    let c_major = (0, crate::computer_keyboard::KeyboardScale::Major);
    build(&clip, c_major);
    build(&clip, c_major);
    assert_eq!(
        chords_named() - first,
        3 * CHORDS,
        "again after a key change"
    );
}

#[test]
fn a_played_view_is_rebuilt_for_a_key_change_only_while_its_clip_protects_roots() {
    let c_major = (0, crate::computer_keyboard::KeyboardScale::Major);
    for protects in [true, false] {
        let mut cache = crate::app_state::PerformedNotes::new();
        let clip = phrase_clip(chance_on(50, 0, protects));
        cache.refresh_played_views([(&clip, 0)].into_iter(), 4.0, DEFAULT_KEY);
        let first = played_view_builds();
        cache.refresh_played_views([(&clip, 0)].into_iter(), 4.0, c_major);
        assert_eq!(
            played_view_builds() - first,
            usize::from(protects),
            "protects roots: {protects}"
        );
    }
}

/// The Arp on with `pattern`, `rate` steps a beat and `range` octaves, every other section off.
fn arp_on(pattern: arp_patterns::Pattern, rate: u32, range: u8) -> Performance {
    let mut p = Performance::new(1);
    p.arp = Arp {
        pattern: Some(pattern),
        rate,
        range,
    };
    p
}

/// C, E and G at beat `start`, each `length` beats long.
fn c_e_g(start: f32, length: f32) -> Vec<MidiNote> {
    [60, 64, 67]
        .into_iter()
        .map(|p| pitched(p, start, length))
        .collect()
}

/// The played notes' pitches in start order (equal starts low to high).
fn pitches_in_order(out: &[ExpandedNote]) -> Vec<u8> {
    let mut sorted: Vec<&ExpandedNote> = out.iter().collect();
    sorted.sort_by(|a, b| a.offset.total_cmp(&b.offset).then(a.note.cmp(&b.note)));
    sorted.iter().map(|n| n.note).collect()
}

#[test]
fn a_held_c_e_g_over_one_beat_at_rate_4_plays_four_quarter_beat_steps_of_the_pattern() {
    use arp_patterns::Pattern;
    let notes = c_e_g(0.0, 1.0);
    for (pattern, expected) in [
        (Pattern::Up, [60, 64, 67, 60]),
        (Pattern::Down, [67, 64, 60, 67]),
        (Pattern::Alberti, [60, 67, 64, 67]),
    ] {
        let out = played(&notes, 4.0, None, &arp_on(pattern, 4, 1));
        assert_eq!(pitches_in_order(&out), expected, "{pattern:?}");
        for (k, n) in out.iter().enumerate() {
            assert!((n.offset - k as f32 * 0.25).abs() < 1e-6, "{out:?}");
            assert!((n.length_beats - 0.25).abs() < 1e-6, "{out:?}");
            assert_eq!(n.velocity, 100);
        }
    }
}

#[test]
fn steps_stop_when_the_longest_tone_ends_and_a_tone_that_ended_earlier_is_no_longer_drawn_from() {
    // C ends at half a beat, E and G hold to 0.9.
    let mut notes = c_e_g(0.0, 0.9);
    notes[0].length_beats = 0.5;
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    // From 0.5 Up walks E and G alone: step 2 is its first entry, step 3 its second.
    assert_eq!(pitches_in_order(&out), [60, 64, 64, 67]);
    assert!(out.iter().all(|n| n.note != 60 || n.offset < 0.5));
    let last = out
        .iter()
        .max_by(|a, b| a.offset.total_cmp(&b.offset))
        .unwrap();
    assert!(
        (last.offset + last.length_beats - 0.9).abs() < 1e-5,
        "the last step is cut where the chord ends: {last:?}"
    );
}

#[test]
fn a_single_note_repeats_at_the_rate() {
    let notes = vec![pitched(62, 1.0, 1.0)];
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 2, 1));
    let steps: Vec<(u8, f32, f32)> = out
        .iter()
        .map(|n| (n.note, n.offset, n.length_beats))
        .collect();
    assert_eq!(steps, [(62, 1.0, 0.5), (62, 1.5, 0.5)]);
}

#[test]
fn range_2_adds_the_octave() {
    let notes = c_e_g(0.0, 1.5);
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 2));
    assert_eq!(pitches_in_order(&out), [60, 64, 67, 72, 76, 79]);
}

#[test]
fn a_step_above_the_piano_rolls_range_is_dropped() {
    let notes = vec![pitched(120, 0.0, 1.0)];
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 2));
    // 132 is past the top, so the steps an octave up are silent.
    let steps: Vec<(u8, f32)> = out.iter().map(|n| (n.note, n.offset)).collect();
    assert_eq!(steps, [(120, 0.0), (120, 0.5)]);
}

#[test]
fn the_first_step_of_each_tone_is_not_added_and_the_others_are() {
    let notes = c_e_g(0.0, 2.0);
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 2));
    let written: Vec<(u8, f32)> = out
        .iter()
        .filter(|n| !n.added)
        .map(|n| (n.note, n.offset))
        .collect();
    assert_eq!(written, [(60, 0.0), (64, 0.25), (67, 0.5)]);
    assert_eq!(out.iter().filter(|n| n.added).count(), 8 - 3);
    // Each tone's occurrence plays the written note it comes from.
    for n in out.iter().filter(|n| !n.added) {
        assert_eq!(notes[n.source].note, n.note);
    }
}

#[test]
fn random_is_the_same_on_every_build_and_differs_with_another_seed() {
    let notes = c_e_g(0.0, 4.0);
    let p = arp_on(arp_patterns::Pattern::Random, 8, 2);
    let first = played(&notes, 4.0, None, &p);
    assert_eq!(first.len(), 32);
    for _ in 0..20 {
        assert_eq!(played(&notes, 4.0, None, &p), first);
    }
    let mut other = p.clone();
    other.seed = xorshift::mix(other.seed);
    assert_ne!(
        pitches_in_order(&played(&notes, 4.0, None, &other)),
        pitches_in_order(&first)
    );
    // Random reaches every entry of the two octaves.
    let mut seen = pitches_in_order(&first);
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, [60, 64, 67, 72, 76, 79]);
}

#[test]
fn strum_after_waltz_spreads_the_chord_steps() {
    let notes = c_e_g(0.0, 1.0);
    let mut p = arp_on(arp_patterns::Pattern::Waltz, 4, 1);
    p.strum = strum_on(StrumDirection::Up, 20).strum;
    let out = played(&notes, 4.0, None, &p);
    let step = 0.2 * QUARTER_STEP;
    let starts = |pitch: u8| -> Vec<f32> {
        let mut s: Vec<f32> = out
            .iter()
            .filter(|n| n.note == pitch)
            .map(|n| n.offset)
            .collect();
        s.sort_by(f32::total_cmp);
        s
    };
    assert_starts(&starts(60), &[0.0, 0.75]);
    assert_starts(&starts(64), &[0.25, 0.5]);
    assert_starts(&starts(67), &[0.25 + step, 0.5 + step]);
}

#[test]
fn flam_after_arp_puts_a_grace_note_before_each_step() {
    let notes = c_e_g(1.0, 1.0);
    let mut p = arp_on(arp_patterns::Pattern::Up, 4, 1);
    p.flam = flam_on(12, 50, 0).flam;
    let out = played(&notes, 4.0, None, &p);
    let time = 0.12 * QUARTER_STEP;
    let (graces, steps): (Vec<&ExpandedNote>, Vec<&ExpandedNote>) =
        out.iter().partition(|n| n.velocity == 50);
    assert_eq!(steps.len(), 4);
    assert_eq!(graces.len(), 4);
    for s in steps {
        assert!(
            graces
                .iter()
                .any(|g| g.note == s.note && (g.offset + time - s.offset).abs() < 1e-6),
            "no grace note before {s:?}"
        );
    }
    assert!(graces.iter().all(|g| g.added));
}

#[test]
fn flam_and_humanize_after_the_arp_build_alike_every_time_with_a_grace_note_per_step() {
    let notes = c_e_g(1.0, 3.0);
    let mut p = every_amount_at_its_maximum(3);
    p.arp = arp_on(arp_patterns::Pattern::UpDown, 8, 2).arp;
    p.flam = flam_on(12, 50, 0).flam;
    // Humanize's grace-note walk tells a grace note from an added step (a debug assertion).
    let first = played(&notes, 8.0, None, &p);
    for _ in 0..10 {
        assert_eq!(played(&notes, 8.0, None, &p), first);
    }
    // 24 steps; Humanize may drop a grace note squeezed against its step, never a step.
    assert!((40..=48).contains(&first.len()), "{}", first.len());
}

#[test]
fn two_passes_arpeggiate_alike_with_vary_off() {
    let notes = c_e_g(0.0, 1.0);
    let region = LoopRegion::new(0.0, 1.0);
    let mut p = arp_on(arp_patterns::Pattern::Random, 8, 3);
    let pass = |out: &[ExpandedNote], pass: u32| -> Vec<(u8, f32)> {
        out.iter()
            .filter(|n| n.pass == pass)
            .map(|n| (n.note, n.offset - pass as f32))
            .collect()
    };
    let out = played(&notes, 2.0, region, &p);
    assert_eq!(pass(&out, 0).len(), 8);
    assert_eq!(pass(&out, 0), pass(&out, 1));
    p.vary_per_pass = true;
    let out = played(&notes, 2.0, region, &p);
    assert_ne!(pass(&out, 0), pass(&out, 1));
}

#[test]
fn the_played_view_lists_the_later_steps_as_added() {
    let mut clip = crate::midi_clip::MidiClip::new(9, "Arp".to_string());
    clip.notes = c_e_g(0.0, 1.0).into();
    clip.loop_end = 0.0;
    clip.performance = arp_on(arp_patterns::Pattern::Up, 4, 1);
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    let starts: Vec<(u8, f32, f32)> = clip
        .notes
        .iter()
        .map(|n| {
            let p = played.written[&n.id];
            (n.note, p.start, p.length)
        })
        .collect();
    assert_eq!(starts, [(60, 0.0, 0.25), (64, 0.25, 0.25), (67, 0.5, 0.25)]);
    let added: Vec<(u8, f32)> = played.added.iter().map(|a| (a.pitch, a.start)).collect();
    assert_eq!(added, [(60, 0.75)]);
    assert!(played.skipped.is_empty());
}

#[test]
fn a_tone_no_step_plays_at_its_own_octave_is_listed_as_skipped() {
    let mut clip = crate::midi_clip::MidiClip::new(9, "Arp".to_string());
    clip.notes = c_e_g(0.0, 1.0).into();
    clip.loop_end = 0.0;
    clip.performance = arp_on(arp_patterns::Pattern::OctaveBass, 4, 1);
    let played = crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    let skipped: Vec<u8> = clip
        .notes
        .iter()
        .filter(|n| played.is_skipped(&n.id))
        .map(|n| n.note)
        .collect();
    assert_eq!(skipped, [64, 67]);
    let added: Vec<(u8, f32)> = played.added.iter().map(|a| (a.pitch, a.start)).collect();
    assert_eq!(added, [(72, 0.25), (60, 0.5), (72, 0.75)]);
}

#[test]
fn the_arp_switched_on_makes_the_performance_not_neutral() {
    let mut p = arp_on(arp_patterns::Pattern::Up, 4, 1);
    assert!(!p.is_neutral());
    p.arp.pattern = None;
    assert!(p.is_neutral());
}

#[test]
fn two_arp_steps_of_the_same_tone_humanize_differently() {
    let notes = vec![pitched(60, 1.0, 2.0)];
    let mut p = humanize_on(5, [20, 0, 30, 0, 0, 0]);
    p.arp = arp_on(arp_patterns::Pattern::Up, 4, 1).arp;
    let out = played(&notes, 4.0, None, &p);
    assert_eq!(out.len(), 8);
    let mut velocities: Vec<u8> = out.iter().map(|n| n.velocity).collect();
    velocities.sort_unstable();
    velocities.dedup();
    assert!(
        velocities.len() > 3,
        "each step draws its own: {velocities:?}"
    );
    // The timing shifts differ too: the steps are no longer a quarter beat apart throughout.
    let gaps: Vec<f32> = out.windows(2).map(|w| w[1].offset - w[0].offset).collect();
    assert!(gaps.iter().any(|g| (g - 0.25).abs() > 1e-4), "{gaps:?}");
}

#[test]
fn an_arp_steps_grace_note_still_moves_with_its_step() {
    let notes = c_e_g(1.0, 2.0);
    let mut p = humanize_on(8, [25, 0, 0, 0, 0, 0]);
    p.arp = arp_on(arp_patterns::Pattern::Up, 4, 1).arp;
    p.flam = flam_on(16, 50, 0).flam;
    let out = played(&notes, 8.0, None, &p);
    let time = 0.16 * QUARTER_STEP;
    let (graces, steps): (Vec<&ExpandedNote>, Vec<&ExpandedNote>) =
        out.iter().partition(|n| n.velocity == 50);
    assert_eq!(steps.len(), 8);
    assert_eq!(
        graces.len(),
        8,
        "the timing never squeezes a grace note out here"
    );
    for g in graces {
        assert!(
            steps.iter().any(|s| s.step == g.step
                && s.note == g.note
                && (g.offset + time - s.offset).abs() < 1e-5),
            "{g:?} is not Time before its step"
        );
    }
}

#[test]
fn a_note_without_the_arp_draws_with_step_0_as_before() {
    // The draw written out: the seed, the note's (pitch, tick, rank), the pass, the kind and
    // step 0, as every Humanize value was drawn before arp steps had their own.
    let note = pitched(60, 1.5, 1.0);
    let p = humanize_on(11, [0, 0, 30, 0, 0, 0]);
    let out = played(std::slice::from_ref(&note), 4.0, None, &p);
    assert_eq!(out[0].step, 0);
    let tick = crate::midi_file::clip_note_order_key(&note).0;
    let bits = xorshift::seed(&[11, 60, u64::from(tick), 0, 0, Draw::Velocity as u64, 0]);
    let value = (bits >> 40) as f32 / (1u64 << 23) as f32 - 1.0;
    let expected = (100.0 + (value * 30.0).round()).clamp(1.0, 127.0) as u8;
    assert_eq!(out[0].velocity, expected);
}

/// The chord change under a held note: C4, E4 and G4 from beat 0, C and G half the bar long,
/// E the whole bar, C#4 and G#4 from mid-bar to the bar's end.
fn chord_change_under_a_held_e() -> Vec<MidiNote> {
    vec![
        pitched(60, 0.0, 2.0),
        pitched(64, 0.0, 4.0),
        pitched(67, 0.0, 2.0),
        pitched(61, 2.0, 2.0),
        pitched(68, 2.0, 2.0),
    ]
}

/// The played notes as (pitch, start, step), in start order (equal starts low to high).
fn steps_in_order(out: &[ExpandedNote]) -> Vec<(u8, f32, u32)> {
    let mut sorted: Vec<&ExpandedNote> = out.iter().collect();
    sorted.sort_by(|a, b| a.offset.total_cmp(&b.offset).then(a.note.cmp(&b.note)));
    sorted.iter().map(|n| (n.note, n.offset, n.step)).collect()
}

/// `pitches` as one step each, a quarter beat apart from `start`, the counter from 0.
fn quarter_steps(start: f32, pitches: &[u8]) -> Vec<(u8, f32, u32)> {
    pitches
        .iter()
        .enumerate()
        .map(|(k, &p)| (p, start + k as f32 * 0.25, k as u32))
        .collect()
}

#[test]
fn a_new_chord_under_a_held_note_restarts_one_arpeggio_over_every_held_note() {
    let notes = chord_change_under_a_held_e();
    let out = played(&notes, 8.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    let mut expected = quarter_steps(0.0, &[60, 64, 67, 60, 64, 67, 60, 64]);
    // The counter restarts at the chord change: the lowest held tone, then up through the E.
    expected.extend(quarter_steps(2.0, &[61, 64, 68, 61, 64, 68, 61, 64]));
    assert_eq!(steps_in_order(&out), expected);
    // One arpeggio at a time: no step time carries two notes, and no step outlasts its step.
    let mut starts: Vec<f32> = out.iter().map(|n| n.offset).collect();
    starts.sort_by(f32::total_cmp);
    starts.dedup();
    assert_eq!(starts.len(), out.len());
    assert!(out.iter().all(|n| (n.length_beats - 0.25).abs() < 1e-6));
    // The E's first step is its occurrence; every later one, in either chord, is added.
    let e: Vec<(f32, bool)> = out
        .iter()
        .filter(|n| n.note == 64)
        .map(|n| (n.offset, n.added))
        .collect();
    assert_eq!(e[0], (0.25, false));
    assert!(e[1..].iter().all(|&(_, added)| added), "{e:?}");
    assert_eq!(e.len(), 6);
}

#[test]
fn a_held_note_joins_a_later_chord_in_pitch_order() {
    // B4 held from beat 0; C4 and E4 come in under it at beat 1.
    let notes = vec![
        pitched(71, 0.0, 2.0),
        pitched(60, 1.0, 1.0),
        pitched(64, 1.0, 1.0),
    ];
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    let mut expected = quarter_steps(0.0, &[71, 71, 71, 71]);
    expected.extend(quarter_steps(1.0, &[60, 64, 71, 60]));
    assert_eq!(steps_in_order(&out), expected);
}

#[test]
fn a_single_note_starting_under_held_notes_restarts_the_counter() {
    let mut notes = c_e_g(0.0, 2.0);
    notes.push(pitched(62, 0.5, 1.5));
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    let mut expected = quarter_steps(0.0, &[60, 64]);
    expected.extend(quarter_steps(0.5, &[60, 62, 64, 67, 60, 62]));
    assert_eq!(steps_in_order(&out), expected);
}

#[test]
fn when_every_note_has_ended_nothing_sounds_until_the_next_chord() {
    let notes = vec![pitched(60, 0.0, 0.5), pitched(62, 2.0, 0.5)];
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    let mut expected = quarter_steps(0.0, &[60, 60]);
    expected.extend(quarter_steps(2.0, &[62, 62]));
    assert_eq!(steps_in_order(&out), expected);
}

#[test]
fn two_chords_that_do_not_overlap_each_play_their_own_pattern_from_step_0() {
    use arp_patterns::{Pattern, Tone, MAX_STEP_TONES};
    let chord_tones: [[u8; 3]; 2] = [[60, 64, 67], [62, 65, 69]];
    let mut notes = c_e_g(0.0, 1.0);
    notes.extend(chord_tones[1].iter().map(|&p| pitched(p, 2.0, 1.0)));
    // Random keys on the seed; every other pattern is written out from the crate.
    for pattern in Pattern::ALL.into_iter().filter(|&p| p != Pattern::Random) {
        let out = played(&notes, 4.0, None, &arp_on(pattern, 4, 2));
        let mut expected = Vec::new();
        for (chord, start) in chord_tones.iter().zip([0.0f32, 2.0]) {
            for step in 0..4u32 {
                let mut tones = [Tone::default(); MAX_STEP_TONES];
                let count = arp_patterns::step(pattern, step, chord, 2, 0, &mut tones);
                for tone in &tones[..count] {
                    let pitch = i16::from(chord[tone.index]) + tone.semitones;
                    expected.push((pitch as u8, start + step as f32 * 0.25, step));
                }
            }
        }
        expected.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        assert_eq!(steps_in_order(&out), expected, "{pattern:?}");
    }
}

/// C3, E3 and G3, whose guitar grip is x32010: C3 E3 G3 C4 E4.
fn low_c_chord(length: f32) -> Vec<MidiNote> {
    [48, 52, 55]
        .into_iter()
        .map(|p| pitched(p, 0.0, length))
        .collect()
}

#[test]
fn guitar_picking_rings_each_string_until_its_next_turn_or_the_chords_end() {
    let p = arp_on(arp_patterns::Pattern::GuitarPicking, 4, 1);
    let out = played(&low_c_chord(2.0), 4.0, None, &p);
    let mut notes: Vec<_> = out
        .iter()
        .map(|n| (n.note, n.offset, n.length_beats))
        .collect();
    notes.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert_eq!(
        notes,
        [
            (48, 0.0, 2.0),
            (55, 0.25, 0.5),
            (60, 0.5, 1.0),
            (55, 0.75, 0.5),
            (64, 1.0, 1.0),
            (55, 1.25, 0.5),
            (60, 1.5, 0.5),
            (55, 1.75, 0.25),
        ]
    );
}

#[test]
fn guitar_strum_is_spread_by_strum_as_any_chord_is() {
    let mut p = arp_on(arp_patterns::Pattern::GuitarStrum, 1, 1);
    p.strum = strum_on(StrumDirection::Alternate, 20).strum;
    let out = played(&low_c_chord(2.0), 4.0, None, &p);
    assert_eq!(
        pitches_in_order(&out),
        [48, 52, 55, 60, 64, 64, 60, 55, 52, 48]
    );
    let later = out.iter().filter(|n| n.offset >= 1.0).count();
    assert_eq!(later, 5, "{out:?}");
}

#[test]
fn a_chord_written_slightly_spread_is_one_chord_start() {
    let notes = vec![
        pitched(60, 0.0, 1.0),
        pitched(64, 0.03, 0.97),
        pitched(67, 0.06, 0.94),
    ];
    let out = played(&notes, 4.0, None, &arp_on(arp_patterns::Pattern::Up, 4, 1));
    assert_eq!(steps_in_order(&out), quarter_steps(0.0, &[60, 64, 67, 60]));
}

#[test]
fn a_hundred_builds_of_a_chord_change_under_a_held_note_are_equal() {
    let notes = chord_change_under_a_held_e();
    for pattern in [arp_patterns::Pattern::Random, arp_patterns::Pattern::Waltz] {
        let p = arp_on(pattern, 8, 2);
        let first = played(&notes, 8.0, None, &p);
        assert!(!first.is_empty());
        for _ in 0..100 {
            assert_eq!(played(&notes, 8.0, None, &p), first, "{pattern:?}");
        }
    }
}

#[test]
fn the_played_view_of_a_chord_change_lists_each_notes_first_step_and_the_rest_as_added() {
    let mut clip = crate::midi_clip::MidiClip::new(9, "Arp".to_string());
    clip.notes = chord_change_under_a_held_e().into();
    clip.loop_end = 0.0;
    clip.performance = arp_on(arp_patterns::Pattern::Up, 4, 1);
    let played = crate::played_notes(&clip, 8.0, 0, DEFAULT_KEY);
    let starts: Vec<(u8, f32)> = clip
        .notes
        .iter()
        .map(|n| (n.note, played.written[&n.id].start))
        .collect();
    assert_eq!(
        starts,
        [(60, 0.0), (64, 0.25), (67, 0.5), (61, 2.0), (68, 2.5)]
    );
    assert_eq!(played.added.len(), 16 - 5);
    let later_es: Vec<f32> = played
        .added
        .iter()
        .filter(|a| a.pitch == 64)
        .map(|a| a.start)
        .collect();
    assert_eq!(later_es, [1.0, 1.75, 2.25, 3.0, 3.75]);
    assert!(played.skipped.is_empty());
}

#[test]
fn default_performance_is_neutral() {
    let p = Performance::new(3);
    assert!(p.is_neutral(), "master on, every section at its default");
    assert!(p.chance.is_neutral() && p.arp.is_neutral() && p.strum.is_neutral());
    assert!(p.flam.is_neutral() && p.humanize.is_neutral() && p.velocity.is_neutral());
}

/// A chord and a run of single notes, so every stage has something it would change.
fn chord_and_phrase() -> Vec<MidiNote> {
    let mut notes = chord_notes(&[(60, 1.0), (64, 1.0), (67, 1.0)]);
    notes.extend(phrase().into_iter().map(|mut n| {
        n.start_beat += 4.0;
        n
    }));
    notes
}

#[test]
fn a_neutral_section_is_bit_identical_to_no_section() {
    let notes = chord_and_phrase();
    let written = expand_notes(&notes, 0.0, 16.0, None);
    // Each stage at a value that does nothing, its other values left set to something.
    type Set = fn(&mut Performance);
    let neutral: [(&str, Set); 6] = [
        ("chance", |p| {
            p.chance = Chance {
                chance: 100,
                skew: 60,
                protect_root: true,
            }
        }),
        ("arp", |p| {
            p.arp = Arp {
                pattern: None,
                rate: 12,
                range: 3,
            }
        }),
        ("strum", |p| {
            p.strum = Strum {
                direction: None,
                speed: 50,
            }
        }),
        ("flam time", |p| {
            p.flam = Flam {
                time: 0,
                level: 90,
                above: 0,
            }
        }),
        ("flam level", |p| {
            p.flam = Flam {
                time: 30,
                level: 0,
                above: 0,
            }
        }),
        ("velocity", |p| {
            p.velocity = Velocity {
                range: 1.0,
                offset: 0,
            }
        }),
    ];
    for (stage, set) in neutral {
        let mut p = Performance::new(5);
        set(&mut p);
        assert!(p.is_neutral(), "{stage}");
        assert_eq!(played(&notes, 16.0, None, &p), written, "{stage}");
    }
    let p = humanize_on(5, [0; 6]);
    assert_eq!(played(&notes, 16.0, None, &p), written, "humanize");
}

#[test]
fn flam_time_or_level_zero_adds_no_grace_note() {
    let notes = phrase();
    for (time, level) in [(0, 50), (12, 0), (0, 0)] {
        let p = flam_on(time, level, 0);
        assert!(p.is_neutral(), "time {time}, level {level}");
        assert!(played(&notes, 8.0, None, &p).iter().all(|n| !n.added));
    }
    assert!(played(&notes, 8.0, None, &flam_on(1, 1, 0))
        .iter()
        .any(|n| n.added));
}

#[test]
fn a_flam_time_of_1_keeps_its_grace_note_before_its_note() {
    let mut notes = phrase();
    notes.push(pitched(80, 0.1, 0.25));
    for seed in 0..50 {
        let mut p = every_amount_at_its_maximum(seed);
        p.flam = flam_on(1, 50, 0).flam;
        let out = played(&notes, 8.0, None, &p);
        let pairs = grace_pairs(&out);
        assert!(!pairs.is_empty(), "seed {seed}: the grace notes stay");
        for (g, n) in pairs {
            assert!(
                g.offset + g.length_beats <= n.offset + 1e-6,
                "seed {seed}: the grace note of {} sounds into it",
                n.note
            );
        }
    }
}

/// `chance_on` with `seed`, over `arp_on`'s Arp.
fn arp_with_chance(seed: u64, chance: u8, skew: i8, protect_root: bool) -> Performance {
    let mut p = chance_on(chance, skew, protect_root);
    p.seed = seed;
    p.arp = arp_on(arp_patterns::Pattern::Up, 4, 1).arp;
    p
}

fn count_of(out: &[ExpandedNote], pitch: u8) -> usize {
    out.iter().filter(|n| n.note == pitch).count()
}

#[test]
fn chance_protects_arp_steps_of_the_root() {
    // C-E-G held one beat, Arp Up at 4 steps a beat: C E G C.
    let notes = c_e_g(0.0, 1.0);
    let (mut e_dropped, mut e_kept) = (0, 0);
    for seed in 0..200 {
        let out = played_with_roots(&notes, 1.0, None, &arp_with_chance(seed, 50, 0, true));
        assert_eq!(count_of(&out, 60), 2, "seed {seed}: every C step plays");
        e_dropped += usize::from(count_of(&out, 64) == 0);
        e_kept += count_of(&out, 64);
    }
    assert!(
        e_dropped > 50 && e_kept > 50,
        "{e_dropped} dropped, {e_kept} kept"
    );
}

#[test]
fn chance_draws_per_arp_step_deterministically() {
    // Held four beats: 16 steps, the E on steps 1, 4, 7, 10 and 13.
    let notes = c_e_g(0.0, 4.0);
    let mut partial = false;
    for seed in 0..50 {
        let p = arp_with_chance(seed, 50, 0, false);
        let out = played(&notes, 4.0, None, &p);
        assert_eq!(out, played(&notes, 4.0, None, &p), "seed {seed}");
        let es = count_of(&out, 64);
        partial |= (1..5).contains(&es);
    }
    assert!(partial, "some E steps play and some drop under one seed");
}

#[test]
fn skew_reads_the_written_chord_under_an_arp() {
    // Skew +60 at 50 %: the lowest written tone plays at 80 %, the highest at 20 %. Each
    // arp step holds one tone, so a skew read among the step's tones would treat all alike.
    let notes = c_e_g(0.0, 4.0);
    let (mut low, mut high) = (0, 0);
    for seed in 0..100 {
        let out = played(&notes, 4.0, None, &arp_with_chance(seed, 50, 60, false));
        low += count_of(&out, 60);
        high += count_of(&out, 67);
    }
    // 100 seeds x 6 C steps (80 %) and 5 G steps (20 %): about 480 against 100.
    assert!(low > 3 * high, "{low} C steps against {high} G steps");
}

#[test]
fn same_seed_same_notes_across_windows() {
    // Four one-beat arpeggios, each inside one window of either split.
    let notes: Vec<MidiNote> = (0..4).flat_map(|i| c_e_g(i as f32, 1.0)).collect();
    let p = arp_with_chance(7, 50, 20, false);
    let window = |trim: f32, len: f32| -> Vec<(u8, i32, usize)> {
        let expanded = expand_notes(&notes, trim, len, None);
        let segments = content_segments(trim, len, None);
        perform(expanded, &notes, &segments, len, &p, None)
            .iter()
            .map(|n| {
                (
                    n.note,
                    ((n.offset + trim) * 1000.0).round() as i32,
                    n.source,
                )
            })
            .collect()
    };
    let mut whole = window(0.0, 4.0);
    let mut parts = window(0.0, 2.0);
    parts.extend(window(2.0, 2.0));
    whole.sort_unstable();
    parts.sort_unstable();
    assert!(
        !whole.is_empty() && whole.len() < 16,
        "Chance dropped some steps"
    );
    assert_eq!(whole, parts);
}

#[test]
fn chance_without_an_arp_behaves_as_before_for_plain_notes() {
    // Recorded on the code before Chance moved behind the Arp: the written notes that
    // survive Chance 50, Skew 40, Protect root over twelve chords of four tones (0..48)
    // and twelve single notes (48..60).
    const BEFORE: [usize; 41] = [
        0, 1, 2, 4, 5, 8, 9, 10, 12, 13, 14, 16, 17, 20, 21, 24, 25, 26, 28, 29, 30, 32, 33, 36,
        37, 40, 41, 44, 45, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59,
    ];
    let mut notes = repeated_chord(&[48, 60, 64, 67], 12);
    notes.extend((0..12).map(|i| pitched(72, 12.0 + i as f32, 0.5)));
    let out = played_with_roots(&notes, 24.0, None, &chance_on(50, 40, true));
    let sources: Vec<usize> = out.iter().map(|n| n.source).collect();
    assert_eq!(sources, BEFORE);
}

#[test]
fn a_neutral_performance_returns_its_input_without_building_anything() {
    let written = chord_and_phrase();
    let segments = content_segments(0.0, 8.0, None);
    let built = DICE_BUILT.with(|c| c.get());
    let mut master_off = Performance::new(4);
    master_off.enabled = false;
    master_off.velocity.offset = 9;
    for performance in [Performance::new(4), master_off] {
        let expanded = expand_notes(&written, 0.0, 8.0, None);
        let (pointer, capacity) = (expanded.as_ptr(), expanded.capacity());
        let back = perform(expanded, &written, &segments, 8.0, &performance, None);
        assert_eq!((back.as_ptr(), back.capacity()), (pointer, capacity));
    }
    assert_eq!(DICE_BUILT.with(|c| c.get()), built, "no Dice built");
    let mut moving = Performance::new(4);
    moving.velocity.offset = 9;
    let expanded = expand_notes(&written, 0.0, 8.0, None);
    perform(expanded, &written, &segments, 8.0, &moving, None);
    assert_eq!(
        DICE_BUILT.with(|c| c.get()),
        built + 1,
        "a moving one builds"
    );
}

#[test]
fn a_neutral_clip_names_no_chords() {
    let mut clip = crate::midi_clip::MidiClip::new(5, "Chords".to_string());
    clip.notes = chord_notes(&[(60, 1.0), (64, 1.0), (67, 1.0)]).into();
    // Protect root is set but Chance is at 100 %: nothing to protect from.
    clip.performance.chance.protect_root = true;
    assert!(clip.performance.is_neutral());
    let first = chords_named();
    crate::performed_curved_notes(&clip, 0.0, 4.0, None, 0, 0.0, DEFAULT_KEY);
    crate::played_notes(&clip, 4.0, 0, DEFAULT_KEY);
    assert_eq!(chords_named(), first);
}

#[test]
fn a_neutral_clip_has_no_played_view_work() {
    let mut cache = crate::app_state::PerformedNotes::new();
    let clip = phrase_clip(Performance::new(3));
    assert!(clip.performance.is_neutral());
    let first = played_view_builds();
    // What the piano roll windows ask for: only clips whose panel changes notes.
    cache.refresh_played_views(
        [(&clip, 0)]
            .into_iter()
            .filter(|(c, _)| !c.performance.is_neutral()),
        4.0,
        DEFAULT_KEY,
    );
    assert_eq!(played_view_builds(), first);
    assert_eq!(cache.played_view(clip.id), None);
}

/// Publishing a 2,000-note clip, as the song build does: a performance that is on with every
/// section off against one switched off must cost the same. Run with
/// `cargo test bench_a_neutral_performance -- --ignored --nocapture` (the debug build is warm; the ratio is what counts).
#[test]
#[ignore]
fn bench_a_neutral_performance_costs_what_a_switched_off_one_does() {
    let mut clip = crate::midi_clip::MidiClip::new(5, "Big".to_string());
    clip.notes = (0..2000)
        .map(|i| MidiNote {
            id: i as u64 + 1,
            ..pitched(36 + (i % 48) as u8, i as f32 * 0.25, 0.25)
        })
        .collect::<Vec<_>>()
        .into();
    let time = |clip: &crate::midi_clip::MidiClip| {
        let start = std::time::Instant::now();
        for _ in 0..200 {
            std::hint::black_box(crate::performed_curved_notes(
                clip,
                0.0,
                500.0,
                None,
                0,
                0.0,
                DEFAULT_KEY,
            ));
        }
        start.elapsed()
    };
    let mut off = clip.snapshot_clone();
    off.performance.enabled = false;
    // A copy of the neutral clip too: what two clips that are alike differ by.
    let twin = clip.snapshot_clone();
    let mut best = [std::time::Duration::MAX; 3];
    for _ in 0..7 {
        for (best, clip) in best.iter_mut().zip([&clip, &off, &twin]) {
            *best = (*best).min(time(clip));
        }
    }
    eprintln!(
        "neutral on: {:?}, switched off: {:?}, neutral twin: {:?} (200 publishes, best of 7)",
        best[0], best[1], best[2]
    );
}
