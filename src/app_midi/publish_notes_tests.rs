//! `publish_midi_notes` builds a destination's notes only when something they are built from
//! changed: one republish test per kind of input, and the cost of a frame where nothing did.

use super::group_midi_tests::grouped_pair;
use super::*;
use crate::clip_placement::PlacementLength;
use crate::edit_history::GestureEdge;

fn note(id: u64, start_beat: f32, length_beats: f32) -> midi_clip::MidiNote {
    midi_clip::MidiNote {
        id,
        note: 60,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    }
}

/// One instrument track playing library clip 7 (`starts` as one-beat notes) from beat 0.
fn one_track(starts: &[f32]) -> (SlimphonicApp, usize) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_empty_instrument_track();
    let mut clip = midi_clip::MidiClip::new(7, "Clip".to_string());
    clip.notes = starts
        .iter()
        .enumerate()
        .map(|(i, &s)| note(i as u64 + 1, s, 1.0))
        .collect::<Vec<_>>()
        .into();
    app.midi_library.push(clip);
    app.create_midi_instance(idx, 7, 0.0);
    (app, idx)
}

fn starts(app: &SlimphonicApp, idx: usize) -> Vec<f32> {
    app.tracks[idx]
        .track
        .midi_notes
        .with_published(|s| s.notes().iter().map(|n| n.start_beat).collect())
}

fn builds() -> usize {
    BUILDS.with(|b| b.get())
}

#[test]
fn unchanged_notes_are_expanded_once_over_many_frames() {
    let mut app = SlimphonicApp::for_test();
    let mut clip_ids = Vec::new();
    for t in 0..64u64 {
        let idx = app.add_empty_instrument_track();
        let mut clip = midi_clip::MidiClip::new(100 + t, format!("Clip {t}"));
        clip.notes = (0..4000u64)
            .map(|i| note(i + 1, i as f32 * 0.25, 0.2))
            .collect::<Vec<_>>()
            .into();
        app.midi_library.push(clip);
        app.create_midi_instance(idx, 100 + t, 0.0);
        clip_ids.push(100 + t);
    }
    let first = builds();
    for _ in 0..50 {
        app.publish_midi_notes(4.0);
    }
    assert_eq!(
        builds() - first,
        1,
        "fifty frames, one build for all 64 tracks"
    );
    assert_eq!(starts(&app, 5).len(), 4000);
    app.midi_library[3].notes[0].start_beat = 0.1;
    app.publish_midi_notes(4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(
        builds() - first,
        2,
        "an edit builds once, the next frame does not"
    );
    assert_eq!(starts(&app, 3)[0], 0.1);
    assert_eq!(starts(&app, 4)[0], 0.0, "the other tracks keep their notes");
}

#[test]
fn a_dragged_note_reaches_the_engine_mid_drag() {
    let (mut app, idx) = one_track(&[0.0, 2.0]);
    app.publish_midi_notes(4.0);
    for step in 1..=3 {
        // The piano roll writes through `iter_mut`/indexing every frame of a drag.
        app.midi_library[0].notes[1].start_beat = 2.0 + step as f32;
        app.publish_midi_notes(4.0);
        assert_eq!(starts(&app, idx), vec![0.0, 2.0 + step as f32]);
    }
}

#[test]
fn a_moved_or_trimmed_instance_is_republished() {
    let (mut app, idx) = one_track(&[0.0, 2.0]);
    app.publish_midi_notes(4.0);
    app.tracks[idx].midi_instances[0].start_beat = 8.0;
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![8.0, 10.0]);
    app.tracks[idx].midi_instances[0].placement.length = PlacementLength::Pinned(1.5);
    app.publish_midi_notes(4.0);
    assert_eq!(
        starts(&app, idx),
        vec![8.0],
        "a pinned length cuts the second note"
    );
    app.tracks[idx].midi_instances[0].placement.length = PlacementLength::FollowsClip;
    app.tracks[idx].midi_instances[0].placement.trim_start = 2.0;
    app.publish_midi_notes(4.0);
    assert_eq!(
        starts(&app, idx),
        vec![8.0],
        "the trim starts at the second note"
    );
}

#[test]
fn a_loop_marker_change_is_republished() {
    let (mut app, idx) = one_track(&[0.0]);
    app.tracks[idx].midi_instances[0].placement.length = PlacementLength::Pinned(8.0);
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![0.0]);
    app.midi_library[0].loop_end = 2.0;
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![0.0, 2.0, 4.0, 6.0]);
}

#[test]
fn a_generator_edit_is_republished() {
    use crate::midi_generator::{Generator, GeneratorEdit, GeneratorKind, Phase};
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_empty_instrument_track();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    app.create_midi_instance(idx, id, 1.0);
    app.tracks[idx].midi_instances[0].placement.length = PlacementLength::Pinned(8.0);
    let edit_to = |app: &mut SlimphonicApp, phase: Phase| {
        let Some(Generator::Schrittmacher(mut s)) = app.midi_library[0].generator.clone() else {
            panic!("a generator clip");
        };
        s.phase = phase;
        s.clear_all();
        s.rows[0].steps[0] = 100;
        s.rows[0].steps[6] = 100;
        app.apply_generator_edits(vec![GeneratorEdit {
            clip_id: id,
            generator: Generator::Schrittmacher(s),
            gesture: GestureEdge::Instant,
            bar_before: None,
            bake: false,
        }]);
    };
    edit_to(&mut app, Phase::ClipStart);
    app.publish_midi_notes(4.0);
    let before = starts(&app, idx);
    edit_to(&mut app, Phase::SongBars);
    app.publish_midi_notes(4.0);
    let expected: Vec<f32> = {
        let mut v: Vec<f32> =
            crate::instance_notes(&app.tracks[idx].midi_instances[0], &app.midi_library, 4.0)
                .iter()
                .map(|n| n.start_beat)
                .collect();
        v.sort_by(f32::total_cmp);
        v
    };
    let mut got = starts(&app, idx);
    got.sort_by(f32::total_cmp);
    assert_eq!(got, expected);
    assert_ne!(
        got, before,
        "the song-bar phase moves the pattern on a placement at beat 1"
    );
}

#[test]
fn a_tempo_change_moves_a_felt_note() {
    let (mut app, idx) = one_track(&[0.25]);
    app.swing = crate::swing::Swing::STRAIGHT.with_feel(20.0).unwrap();
    app.publish_midi_notes(4.0);
    let slow = starts(&app, idx)[0];
    app.tempo_bpm = 240.0;
    app.publish_midi_notes(4.0);
    assert!(
        starts(&app, idx)[0] > slow,
        "20 ms is more beats at a faster tempo"
    );
}

#[test]
fn a_swing_change_moves_an_offbeat_note() {
    let (mut app, idx) = one_track(&[0.25]);
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![0.25]);
    app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
    app.publish_midi_notes(4.0);
    assert!(starts(&app, idx)[0] > 0.25);
}

#[test]
fn a_meter_change_moves_where_swing_pairs_begin() {
    let (mut app, idx) = one_track(&[1.5]);
    app.swing = crate::swing::Swing::STRAIGHT.with_amount(75.0).unwrap();
    app.publish_midi_notes(4.0);
    assert_eq!(
        starts(&app, idx),
        vec![1.5],
        "an even sixteenth of 4/4 stays"
    );
    app.time_sig_num = 5;
    app.time_sig_den = 16;
    app.publish_midi_notes(app.bar_beats());
    assert!(
        starts(&app, idx)[0] > 1.5,
        "in 5/16 the bar starts at 1.25: a second sixteenth"
    );
}

#[test]
fn leaving_a_group_stops_its_clips_playing_on_that_instrument() {
    let (mut app, group, a, b, clip) = grouped_pair();
    app.create_midi_instance(group, clip, 4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, b), vec![5.0]);
    app.tracks[b].parent_id = None;
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, a), vec![5.0]);
    assert!(starts(&app, b).is_empty());
}

#[test]
fn a_clip_removed_from_the_library_goes_silent() {
    let (mut app, idx) = one_track(&[0.0]);
    app.publish_midi_notes(4.0);
    app.midi_library.clear();
    app.publish_midi_notes(4.0);
    assert!(starts(&app, idx).is_empty());
}

#[test]
fn a_new_track_handle_gets_the_notes_although_nothing_else_changed() {
    let (mut app, idx) = one_track(&[0.0]);
    app.publish_midi_notes(4.0);
    let fresh = crate::audio::TrackHandle::new(app.tracks[idx].id);
    app.tracks[idx].track = fresh;
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![0.0]);
}

#[test]
fn a_running_take_is_heard_and_the_placed_notes_return_after_it() {
    let (mut app, idx) = one_track(&[0.0]);
    app.publish_midi_notes(4.0);
    let id = app.tracks[idx].id;
    let mut take = crate::midi_take::MidiTake::start(id, 0.0, 2.0, [(0u8, 64u8, 90u8)].into_iter());
    take.close_open_notes(0.5);
    app.takes.midi_takes.insert(id, take);
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx).len(), 2, "the placed note and the take's");
    app.takes.midi_takes.clear();
    app.publish_midi_notes(4.0);
    assert_eq!(starts(&app, idx), vec![0.0]);
}

/// (start, velocity) of every published note, in start order.
fn published_velocities(app: &SlimphonicApp, idx: usize) -> Vec<(f32, u8)> {
    let mut v: Vec<(f32, u8)> = app.tracks[idx].track.midi_notes.with_published(|s| {
        s.notes()
            .iter()
            .map(|n| (n.start_beat, n.velocity))
            .collect()
    });
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

/// `one_track` with the written velocities 40, 80 and 120 and Velocity on at Range 0, so
/// every note plays at the mean, 80, plus `offset`.
fn equalised_track(offset: i8) -> (SlimphonicApp, usize) {
    let (mut app, idx) = one_track(&[0.0, 1.0, 2.0]);
    for (i, v) in [40u8, 80, 120].into_iter().enumerate() {
        app.midi_library[0].notes[i].velocity = v;
    }
    let p = &mut app.midi_library[0].performance;
    p.enabled = true;
    p.velocity.range = 0.0;
    p.velocity.offset = offset;
    (app, idx)
}

#[test]
fn a_neutral_clip_publishes_the_written_notes_bit_for_bit() {
    let (mut app, idx) = one_track(&[0.0, 1.5, 3.0]);
    app.midi_library[0].notes[1].velocity = 30;
    app.midi_library[0].notes[2].set_expression(midi_clip::NoteExpressionKind::Tuning, 0.5);
    app.midi_library[0].loop_end = 4.0;
    app.tracks[idx].midi_instances[0].placement.length = PlacementLength::Pinned(10.0);
    // The master switch on with every section off is still neutral, as is the reverse.
    for (master, velocity) in [(false, false), (true, false), (false, true)] {
        app.midi_library[0].performance.enabled = master;
        app.midi_library[0].performance.velocity.range = if velocity { 0.0 } else { 1.0 };
        let inst = &app.tracks[idx].midi_instances[0];
        let performed = crate::instance_performed_notes(inst, &app.midi_library, 4.0, app.key);
        assert_eq!(
            performed,
            crate::instance_curved_notes(inst, &app.midi_library, 4.0),
            "master {master}, velocity {velocity}"
        );
        assert_eq!(performed.len(), 8, "three notes, then two looped passes");
    }
}

#[test]
fn with_velocity_on_the_song_plays_the_new_velocities_and_the_views_the_written_ones() {
    let (app, idx) = equalised_track(5);
    app.publish_midi_notes(4.0);
    assert_eq!(
        published_velocities(&app, idx),
        vec![(0.0, 85), (1.0, 85), (2.0, 85)]
    );
    let shown: Vec<u8> =
        crate::instance_notes(&app.tracks[idx].midi_instances[0], &app.midi_library, 4.0)
            .iter()
            .map(|n| n.velocity)
            .collect();
    assert_eq!(
        shown,
        vec![40, 80, 120],
        "the lane and the ghost notes show what is written"
    );
}

#[test]
fn the_same_clip_placed_twice_performs_alike() {
    let (mut app, idx) = equalised_track(-20);
    app.create_midi_instance(idx, 7, 8.0);
    app.publish_midi_notes(4.0);
    let all = published_velocities(&app, idx);
    assert_eq!(all.len(), 6);
    let velocities = |notes: &[(f32, u8)]| notes.iter().map(|n| n.1).collect::<Vec<_>>();
    assert_eq!(velocities(&all[..3]), velocities(&all[3..]));
    assert_eq!(velocities(&all[..3]), vec![60; 3]);
}

#[test]
fn switching_the_master_switch_off_returns_the_written_notes() {
    let (mut app, idx) = equalised_track(0);
    app.publish_midi_notes(4.0);
    assert_eq!(
        published_velocities(&app, idx),
        vec![(0.0, 80), (1.0, 80), (2.0, 80)]
    );
    app.midi_library[0].performance.enabled = false;
    app.publish_midi_notes(4.0);
    assert_eq!(
        published_velocities(&app, idx),
        vec![(0.0, 40), (1.0, 80), (2.0, 120)]
    );
}

/// A two-beat loop placed twice for three passes each, Humanize's Timing and Velocity at
/// their maximum with Vary per pass on: each placement's pass n plays as the other's.
#[test]
fn the_same_clip_placed_twice_humanizes_alike_pass_for_pass() {
    let (mut app, idx) = one_track(&[0.0, 0.5, 1.0, 1.5]);
    app.create_midi_instance(idx, 7, 16.0);
    let clip = &mut app.midi_library[0];
    clip.loop_end = 2.0;
    let p = &mut clip.performance;
    p.enabled = true;
    p.vary_per_pass = true;
    p.humanize.timing = *crate::midi_performance::HUMANIZE_TIMING.end();
    p.humanize.velocity = *crate::midi_performance::HUMANIZE_VELOCITY.end();
    for inst in &mut app.tracks[idx].midi_instances {
        inst.placement.length = PlacementLength::Pinned(6.0);
    }
    app.publish_midi_notes(4.0);
    let mut all: Vec<(f32, u8, f32)> = app.tracks[idx].track.midi_notes.with_published(|s| {
        s.notes()
            .iter()
            .map(|n| (n.start_beat, n.velocity, n.length_beats))
            .collect()
    });
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(all.len(), 24, "four notes, three passes, two placements");
    // Starts from each placement's own, and lengths (a note cut at the next same-key start is
    // a difference of two absolute starts), to a ten-thousandth of a beat.
    let from = |notes: &[(f32, u8, f32)], base: f32| -> Vec<(i32, u8, i32)> {
        notes
            .iter()
            .map(|&(s, v, l)| {
                (
                    ((s - base) * 1e4).round() as i32,
                    v,
                    (l * 1e4).round() as i32,
                )
            })
            .collect()
    };
    let (first, second) = all.split_at(12);
    assert_eq!(from(first, 0.0), from(second, 16.0));
    assert_ne!(
        from(&first[..4], 0.0)
            .iter()
            .map(|n| n.1)
            .collect::<Vec<_>>(),
        from(&first[4..8], 2.0)
            .iter()
            .map(|n| n.1)
            .collect::<Vec<_>>(),
        "the passes vary"
    );
}

fn placement_performs() -> usize {
    crate::app_state::PLACEMENT_PERFORMS.with(|b| b.get())
}

/// `one_track` with a running take on its track, so every frame builds the song's notes.
fn with_a_running_take(starts: &[f32]) -> (SlimphonicApp, usize) {
    let (mut app, idx) = one_track(starts);
    let id = app.tracks[idx].id;
    let mut take = crate::midi_take::MidiTake::start(id, 0.0, 2.0, [(0u8, 64u8, 90u8)].into_iter());
    take.close_open_notes(0.5);
    app.takes.midi_takes.insert(id, take);
    (app, idx)
}

#[test]
fn with_a_take_running_a_second_frame_performs_no_placement_again() {
    let (mut app, idx) = with_a_running_take(&[0.0, 1.0]);
    app.create_midi_instance(idx, 7, 8.0);
    app.publish_midi_notes(4.0);
    let (first, built) = (placement_performs(), builds());
    app.publish_midi_notes(4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(builds() - built, 2, "the take makes each frame build");
    assert_eq!(
        placement_performs(),
        first,
        "but no placement performs again"
    );
    assert_eq!(
        starts(&app, idx).len(),
        5,
        "two placements and the take's note"
    );
}

#[test]
fn changing_one_clips_settings_performs_only_that_clips_placements_again() {
    let (mut app, idx) = with_a_running_take(&[0.0]);
    let mut other = midi_clip::MidiClip::new(8, "Other".to_string());
    other.notes = vec![note(1, 0.0, 1.0)].into();
    app.midi_library.push(other);
    app.create_midi_instance(idx, 7, 4.0);
    app.create_midi_instance(idx, 8, 8.0);
    app.publish_midi_notes(4.0);
    let first = placement_performs();
    app.midi_library[0].performance.velocity.offset = 5;
    app.publish_midi_notes(4.0);
    assert_eq!(
        placement_performs() - first,
        2,
        "clip 7's two placements, not clip 8's"
    );
}

#[test]
fn a_removed_placement_leaves_the_memo_and_a_clip_placed_twice_is_two_entries() {
    let (mut app, idx) = with_a_running_take(&[0.0]);
    app.create_midi_instance(idx, 7, 4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(
        app.performed.placement_count(),
        2,
        "one clip, two placements"
    );
    app.tracks[idx].midi_instances.remove(0);
    app.publish_midi_notes(4.0);
    assert_eq!(app.performed.placement_count(), 1);
    app.tracks[idx].midi_instances.clear();
    app.publish_midi_notes(4.0);
    assert_eq!(app.performed.placement_count(), 0);
}

#[test]
fn a_strummed_chord_reaches_the_song_build_with_shifted_starts_and_the_views_keep_the_written_ones()
{
    use crate::midi_performance::{StrumDirection, QUARTER_STEP};
    let (mut app, idx) = one_track(&[1.0, 1.0, 1.0]);
    for (i, pitch) in [60u8, 64, 67].into_iter().enumerate() {
        app.midi_library[0].notes[i].note = pitch;
    }
    let p = &mut app.midi_library[0].performance;
    p.enabled = true;
    p.strum.direction = Some(StrumDirection::Up);
    p.strum.speed = 40;
    app.publish_midi_notes(4.0);
    let step = 0.4 * QUARTER_STEP;
    let played = starts(&app, idx);
    let mut played = played.clone();
    played.sort_by(f32::total_cmp);
    for (a, e) in played.iter().zip([1.0, 1.0 + step, 1.0 + 2.0 * step]) {
        assert!((a - e).abs() < 1e-5, "{played:?}");
    }
    let shown: Vec<f32> =
        crate::instance_notes(&app.tracks[idx].midi_instances[0], &app.midi_library, 4.0)
            .iter()
            .map(|n| n.start_beat)
            .collect();
    assert_eq!(
        shown,
        vec![1.0; 3],
        "the lane and the ghost notes show what is written"
    );
}

#[test]
fn the_song_build_holds_the_grace_notes_and_the_views_do_not() {
    use crate::midi_performance::QUARTER_STEP;
    let (mut app, idx) = one_track(&[1.0, 2.0]);
    let p = &mut app.midi_library[0].performance;
    p.enabled = true;
    p.flam.time = 20;
    app.publish_midi_notes(4.0);
    let mut played = starts(&app, idx);
    played.sort_by(f32::total_cmp);
    let before = 0.2 * QUARTER_STEP;
    for (a, e) in played.iter().zip([1.0 - before, 1.0, 2.0 - before, 2.0]) {
        assert!((a - e).abs() < 1e-5, "{played:?}");
    }
    assert_eq!(played.len(), 4, "{played:?}");
    let shown: Vec<f32> =
        crate::instance_notes(&app.tracks[idx].midi_instances[0], &app.midi_library, 4.0)
            .iter()
            .map(|n| n.start_beat)
            .collect();
    assert_eq!(
        shown,
        vec![1.0, 2.0],
        "the lane and the ghost notes show what is written"
    );
}

#[test]
fn the_song_build_holds_the_arpeggiated_steps_and_the_views_keep_the_written_notes() {
    let (mut app, idx) = one_track(&[1.0, 1.0, 1.0]);
    for (i, pitch) in [60u8, 64, 67].into_iter().enumerate() {
        app.midi_library[0].notes[i].note = pitch;
    }
    let p = &mut app.midi_library[0].performance;
    p.enabled = true;
    p.arp.pattern = Some(arp_patterns::Pattern::Up);
    p.arp.rate = 4;
    app.publish_midi_notes(4.0);
    let mut played: Vec<(f32, u8, f32)> = app.tracks[idx].track.midi_notes.with_published(|s| {
        s.notes()
            .iter()
            .map(|n| (n.start_beat, n.note, n.length_beats))
            .collect()
    });
    played.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(
        played,
        [
            (1.0, 60, 0.25),
            (1.25, 64, 0.25),
            (1.5, 67, 0.25),
            (1.75, 60, 0.25)
        ]
    );
    let shown: Vec<(f32, u8)> =
        crate::instance_notes(&app.tracks[idx].midi_instances[0], &app.midi_library, 4.0)
            .iter()
            .map(|n| (n.start_beat, n.note))
            .collect();
    assert_eq!(
        shown,
        [(1.0, 60), (1.0, 64), (1.0, 67)],
        "the lane and the ghost notes show what is written"
    );
}

#[test]
fn a_key_change_republishes_a_clip_that_protects_roots_and_no_other() {
    for protects in [true, false] {
        let (mut app, _) = one_track(&[0.0, 0.0, 0.0]);
        let chance = &mut app.midi_library[0].performance;
        chance.enabled = true;
        chance.chance.chance = 50;
        chance.chance.protect_root = protects;
        app.publish_midi_notes(4.0);
        let (first, performs) = (builds(), placement_performs());
        app.key = (0, crate::computer_keyboard::KeyboardScale::Major);
        app.publish_midi_notes(4.0);
        let rebuilt = usize::from(protects);
        assert_eq!(builds() - first, rebuilt, "protects roots: {protects}");
        assert_eq!(
            placement_performs() - performs,
            rebuilt,
            "protects roots: {protects}"
        );
    }
}

/// `(start, bypass)` of the track's published notes.
fn bypasses(app: &SlimphonicApp, idx: usize) -> Vec<(f32, bool)> {
    let mut notes = app.tracks[idx].track.midi_notes.with_published(|s| {
        s.notes()
            .iter()
            .map(|n| (n.start_beat, n.bypass))
            .collect::<Vec<_>>()
    });
    notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    notes
}

#[test]
fn a_new_clip_goes_through_the_track_midi_effects() {
    let (mut app, idx) = one_track(&[0.0]);
    assert!(!app.midi_library[0].skips_midi_effects);
    assert!(app.midi_library[0].performance.enabled);
    app.midi_library[0].performance.velocity.offset = 5;
    app.publish_midi_notes(4.0);
    assert_eq!(bypasses(&app, idx), [(0.0, false)]);
}

#[test]
fn ticking_the_box_skips_them() {
    let (mut app, idx) = one_track(&[0.0]);
    app.midi_library[0].skips_midi_effects = true;
    app.publish_midi_notes(4.0);
    assert_eq!(
        bypasses(&app, idx),
        [(0.0, true)],
        "also with every section off"
    );
}

#[test]
fn a_clip_with_the_master_switch_off_goes_through_the_midi_effects_whatever_the_flag() {
    let (mut app, idx) = one_track(&[0.0]);
    app.midi_library[0].performance.enabled = false;
    for skips in [true, false] {
        app.midi_library[0].skips_midi_effects = skips;
        app.publish_midi_notes(4.0);
        assert_eq!(bypasses(&app, idx), [(0.0, false)], "flag {skips}");
    }
}

#[test]
fn a_clip_that_skips_midi_effects_publishes_its_notes_as_bypassing_and_a_toggle_republishes() {
    // Clip 7 at beat 0 follows the MIDI effects; clip 8, on the same track at beat 4, skips
    // them.
    let (mut app, idx) = one_track(&[0.0]);
    let mut clip = midi_clip::MidiClip::new(8, "Around".to_string());
    clip.notes = vec![note(1, 0.0, 1.0)].into();
    clip.skips_midi_effects = true;
    app.midi_library.push(clip);
    app.create_midi_instance(idx, 8, 4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(bypasses(&app, idx), [(0.0, false), (4.0, true)]);
    app.midi_library[0].skips_midi_effects = true;
    app.midi_library[1].skips_midi_effects = false;
    app.publish_midi_notes(4.0);
    assert_eq!(bypasses(&app, idx), [(0.0, true), (4.0, false)]);
}

#[test]
fn a_song_pattern_without_clips_is_built_only_when_an_input_of_it_changes() {
    use crate::app_groovebox_song_tests::app_with_groovebox;
    use crate::midi_generator::groovebox::Groovebox;
    use crate::ui::drumkit_ui::MODE_BASE_ID;
    let (mut app, idx, id) = app_with_groovebox();
    let edit = |app: &mut SlimphonicApp, change: fn(&mut Groovebox)| {
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        change(&mut g);
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
    };
    edit(&mut app, |g| {
        g.slots[0].rows[0].steps[0] = 100;
        // Heard only once the second row, or the second slot, plays.
        g.slots[0].rows[1].steps[2] = 100;
        g.slots[1].rows[0].steps[1] = 100;
    });
    let notes = |app: &mut SlimphonicApp| {
        app.publish_midi_notes(4.0);
        app.tracks[idx].track.published_curved_notes()
    };
    let mut before = notes(&mut app);
    let built = builds();
    assert_eq!((notes(&mut app), builds()), (before.clone(), built));

    type Change<'a> = &'a dyn Fn(&mut SlimphonicApp);
    let changes: [(&str, Change); 6] = [
        ("a step", &|app| {
            edit(app, |g| g.slots[0].rows[0].steps[4] = 100)
        }),
        ("the rows", &|app| edit(app, |g| g.rows = 2)),
        ("the length", &|app| edit(app, |g| g.length = 8)),
        ("the slot", &|app| edit(app, |g| g.selected = 1)),
        ("the song's end", &|app| {
            let other = app.add_empty_instrument_track();
            let clip = app.create_kept_midi_clip(Some(other));
            app.create_midi_instance(other, clip, 0.0);
            app.tracks[other].midi_instances[0].length = PlacementLength::Pinned(8.0);
        }),
        ("the pad's Run mode", &|app| {
            let handle = app.tracks[idx].slot.handle().unwrap();
            let mode = &handle.controls[MODE_BASE_ID].value;
            mode.set(1.0 - mode.get().round());
        }),
    ];
    for (what, change) in changes {
        change(&mut app);
        let after = notes(&mut app);
        assert_ne!(after, before, "{what}");
        before = after;
    }
}

#[test]
fn grid_assist_and_the_top_menus_grid_reach_the_engine_on_the_next_publish() {
    crate::settings::with_temp_config_home(|| {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
        let published = |app: &SlimphonicApp| app.audio.as_ref().unwrap().grid_assist();
        app.grid_division = 4;
        app.play_helpers.set_grid_assist(false).unwrap();
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app), 0, "off");
        app.play_helpers.set_grid_assist(true).unwrap();
        assert_eq!(published(&app), 0, "not before the next publish");
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app), 4, "on: the Top menu's grid");
        app.grid_division = 12;
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app), 12, "the grid changed");
        app.play_helpers.set_grid_assist(false).unwrap();
        app.publish_midi_notes(4.0);
        assert_eq!(published(&app), 0, "off again");
    });
}
