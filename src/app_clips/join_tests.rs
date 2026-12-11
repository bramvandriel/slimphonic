//! Ctrl+J on MIDI clips: what the song plays is the same after the join, the new clip is a
//! plain one over the span, one undo step per key press.

use super::SelectedClipInstance;
use crate::clip_placement::PlacementLength;
use crate::midi_clip::{MidiClip, MidiNote};
use crate::midi_generator::GeneratorKind;
use crate::{ClipKind, SlimphonicApp};

/// One placed clip: notes as (pitch, start, length), loop markers, trim, a pinned length, its
/// start on the lane and the velocity offset of its performance.
struct Part {
    notes: &'static [(u8, f32, f32)],
    loop_markers: (f32, f32),
    trim: f32,
    length: Option<f32>,
    at: f32,
    velocity_offset: i8,
}

const PLAIN: Part = Part {
    notes: &[(60, 0.0, 1.0), (64, 2.0, 1.0)],
    loop_markers: (0.0, 0.0),
    trim: 0.0,
    length: None,
    at: 0.0,
    velocity_offset: 0,
};

/// Places `parts` on `track` (each its own library clip, the first named "Bass") and selects
/// them; returns the instance ids.
fn place(app: &mut SlimphonicApp, track: usize, parts: &[Part]) -> Vec<u64> {
    let mut ids = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let clip_id = 100 + (track * 10 + i) as u64;
        let mut clip = MidiClip::new(clip_id, if i == 0 { "Bass" } else { "Other" }.into());
        let notes: Vec<MidiNote> = p
            .notes
            .iter()
            .enumerate()
            .map(|(n, &(pitch, start_beat, length_beats))| MidiNote {
                id: n as u64 + 1,
                note: pitch,
                start_beat,
                length_beats,
                velocity: 90,
                release_velocity: 64,
                expressions: Vec::new(),
            })
            .collect();
        clip.next_note_id = notes.len() as u64 + 1;
        *clip.notes_mut() = notes;
        clip.set_loop_markers(p.loop_markers.0, p.loop_markers.1);
        clip.performance.velocity.offset = p.velocity_offset;
        app.midi_library.push(clip);
        app.create_midi_instance(track, clip_id, p.at);
        let inst = app.tracks[track].midi_instances.last_mut().unwrap();
        inst.placement.trim_start = p.trim;
        if let Some(length) = p.length {
            inst.placement.length = PlacementLength::Pinned(length);
        }
        ids.push(inst.id);
    }
    ids
}

fn select(app: &mut SlimphonicApp, track: usize, ids: &[u64]) {
    let track_id = app.tracks[track].id;
    let all: Vec<_> = ids
        .iter()
        .map(|&id| SelectedClipInstance::on_track(track_id, ClipKind::Midi, id))
        .collect();
    app.clip_selection.extend(all);
}

/// What the lane plays, as (pitch, start, length, velocity), in song order.
fn played(app: &SlimphonicApp, track: usize) -> Vec<(u8, f32, f32, u8)> {
    app.publish_midi_notes(app.time_sig().bar_beats());
    let mut notes: Vec<_> = app.tracks[track]
        .track
        .published_curved_notes()
        .iter()
        .map(|c| {
            let n = c.note;
            (n.note, n.start_beat, n.length_beats, n.velocity)
        })
        .collect();
    notes.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    notes
}

/// The lane's instances as (start, length).
fn lane(app: &SlimphonicApp, track: usize) -> Vec<(f32, f32)> {
    let bar = app.time_sig().bar_beats();
    app.tracks[track]
        .midi_instances
        .iter()
        .map(|i| (i.start_beat, i.effective_length(&app.midi_library, bar)))
        .collect()
}

#[test]
fn a_join_plays_the_notes_the_song_played_and_lies_over_the_span() {
    let cut = Part {
        trim: 1.0,
        length: Some(2.0),
        at: 2.0,
        notes: &[(60, 0.5, 2.0), (67, 1.5, 1.0)],
        ..PLAIN
    };
    let looped = Part {
        loop_markers: (0.0, 2.0),
        length: Some(6.0),
        ..PLAIN
    };
    let cases: [(&str, Vec<Part>, (f32, f32)); 5] = [
        (
            "two clips with a gap",
            vec![PLAIN, Part { at: 8.0, ..PLAIN }],
            (0.0, 12.0),
        ),
        (
            "a trimmed clip's cut note is shortened",
            vec![cut, Part { at: 6.0, ..PLAIN }],
            (2.0, 8.0),
        ),
        (
            "a looped clip's repeats",
            vec![looped, Part { at: 6.0, ..PLAIN }],
            (0.0, 10.0),
        ),
        (
            "overlapping clips keep every note",
            vec![PLAIN, Part { at: 1.0, ..PLAIN }],
            (0.0, 5.0),
        ),
        (
            "a performance's offset is in the notes",
            vec![
                Part {
                    velocity_offset: 10,
                    ..PLAIN
                },
                Part { at: 8.0, ..PLAIN },
            ],
            (0.0, 12.0),
        ),
    ];
    for (name, parts, span) in cases {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_empty_instrument_track();
        let ids = place(&mut app, track, &parts);
        select(&mut app, track, &ids);
        let before = played(&app, track);
        assert!(!before.is_empty(), "{name}");

        assert!(app.join_selected_clips(), "{name}");

        assert_eq!(played(&app, track), before, "{name}: the same sound");
        assert_eq!(
            lane(&app, track),
            vec![span],
            "{name}: one clip over the span"
        );
    }
}

#[test]
fn the_joined_clip_is_plain_and_neutral_named_after_the_first_and_the_old_clips_stay() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_empty_instrument_track();
    let generator = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    app.midi_library
        .iter_mut()
        .find(|c| c.id == generator)
        .unwrap()
        .name = "Bass".into();
    app.create_midi_instance(track, generator, 0.0);
    let mut ids = vec![app.tracks[track].midi_instances[0].id];
    ids.extend(place(&mut app, track, &[Part { at: 8.0, ..PLAIN }]));
    select(&mut app, track, &ids);
    let before = played(&app, track);
    let libraries = app.midi_library.len();

    app.join_selected_clips();

    assert_eq!(played(&app, track), before);
    let joined = app.tracks[track].midi_instances[0].midi_id;
    let clip = app.midi_library.iter().find(|c| c.id == joined).unwrap();
    assert_eq!(clip.name, "Bass joined");
    assert!(clip.generator.is_none() && clip.loop_region().is_none());
    assert!(clip.performance.velocity.offset == 0 && clip.performance.is_neutral());
    assert_eq!(app.midi_library.len(), libraries + 1, "the old clips stay");
    let inst = app.tracks[track].midi_instances[0].id;
    assert_eq!(
        app.clip_selection.iter().copied().collect::<Vec<_>>(),
        vec![SelectedClipInstance::on_track(
            app.tracks[track].id,
            ClipKind::Midi,
            inst
        )]
    );
}

#[test]
fn two_tracks_make_two_joins_in_one_undo_step_and_a_lone_clip_changes_nothing() {
    let mut app = SlimphonicApp::for_test();
    let (a, b, c) = (
        app.add_empty_instrument_track(),
        app.add_empty_instrument_track(),
        app.add_empty_instrument_track(),
    );
    for track in [a, b] {
        let ids = place(&mut app, track, &[PLAIN, Part { at: 4.0, ..PLAIN }]);
        select(&mut app, track, &ids);
    }
    let ids = place(&mut app, c, &[PLAIN]);
    select(&mut app, c, &ids);
    let depth = app.undo.undo_stack.len();

    assert!(app.join_selected_clips());

    assert_eq!(app.undo.undo_stack.len(), depth + 1);
    assert_eq!(app.clip_selection.iter().count(), 2);
    assert_eq!(
        [a, b, c].map(|t| app.tracks[t].midi_instances.len()),
        [1, 1, 1]
    );
    app.undo();
    assert_eq!(
        [a, b, c].map(|t| app.tracks[t].midi_instances.len()),
        [2, 2, 1]
    );

    let mut lone = SlimphonicApp::for_test();
    let track = lone.add_empty_instrument_track();
    let ids = place(&mut lone, track, &[PLAIN]);
    select(&mut lone, track, &ids);
    let depth = lone.undo.undo_stack.len();
    assert!(!lone.join_selected_clips());
    assert_eq!(lone.undo.undo_stack.len(), depth);
}

#[test]
fn a_frozen_track_refuses_the_join() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_empty_instrument_track();
    let ids = place(&mut app, track, &[PLAIN, Part { at: 4.0, ..PLAIN }]);
    select(&mut app, track, &ids);
    app.tracks[track].frozen = Some(crate::Frozen::stub());

    assert!(!app.join_selected_clips());
    assert_eq!(app.tracks[track].midi_instances.len(), 2);
}
