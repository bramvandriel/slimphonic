//! Ctrl+J on MIDI clips: the song plays the same notes after a join, the new clip is a plain
//! one over the span, one undo step per key press.

use super::SelectedClipInstance;
use crate::app_midi::print_tests::{assert_same_sound, every_section, note, published};
use crate::audio::CurvedNote;
use crate::clip_placement::PlacementLength;
use crate::midi_clip::MidiClip;
use crate::midi_generator::GeneratorKind;
use crate::{ClipKind, SlimphonicApp};

/// A clip's placement: start, trim and a pinned length.
type At = (f32, f32, Option<f32>);

/// A clip "Bass" of notes (pitch, start, length) and loop markers.
fn bass(notes: &[(u8, f32, f32)], loop_markers: (f32, f32)) -> MidiClip {
    let mut clip = MidiClip::new(0, "Bass".into());
    clip.next_note_id = notes.len() as u64 + 1;
    *clip.notes_mut() = (1..)
        .zip(notes)
        .map(|(id, &(pitch, start, length))| note(id, pitch, start, length, 90))
        .collect();
    clip.set_loop_markers(loop_markers.0, loop_markers.1);
    clip
}

fn riff() -> MidiClip {
    bass(&[(60, 0.0, 1.0), (64, 2.0, 1.0)], (0.0, 0.0))
}

/// Puts `clip` in the library and its placement on `track`, selected.
fn place(app: &mut SlimphonicApp, track: usize, mut clip: MidiClip, (at, trim, length): At) {
    clip.id = 100 + app.midi_library.len() as u64;
    let id = clip.id;
    app.midi_library.push(clip);
    app.create_midi_instance(track, id, at);
    let track_id = app.tracks[track].id;
    let inst = app.tracks[track].midi_instances.last_mut().unwrap();
    inst.placement.trim_start = trim;
    inst.placement.length = length.map_or(inst.placement.length, PlacementLength::Pinned);
    let selected = SelectedClipInstance::on_track(track_id, ClipKind::Midi, inst.id);
    app.clip_selection.extend([selected]);
}

fn lane(app: &SlimphonicApp, track: usize) -> Vec<(f32, f32)> {
    let bar = app.time_sig().bar_beats();
    let lane = &app.tracks[track].midi_instances;
    lane.iter()
        .map(|i| (i.start_beat, i.effective_length(&app.midi_library, bar)))
        .collect()
}

fn played(app: &SlimphonicApp, track: usize) -> Vec<CurvedNote> {
    let mut notes = published(app, track);
    notes.sort_by(|a, b| {
        (a.note.start_beat.total_cmp(&b.note.start_beat)).then(a.note.note.cmp(&b.note.note))
    });
    notes
}

#[test]
fn a_join_plays_the_notes_the_song_played_and_lies_over_the_span() {
    let generator = {
        let mut app = SlimphonicApp::for_test();
        app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
        app.midi_library.pop().unwrap()
    };
    let mut swung = riff();
    every_section(&mut swung.performance);
    let cut = bass(&[(60, 0.5, 2.0), (67, 1.5, 1.0)], (0.0, 0.0));
    let looped = bass(&[(60, 0.0, 1.0), (64, 1.0, 1.0)], (0.0, 2.0));
    let cases: [(&str, [(MidiClip, At); 2]); 6] = [
        (
            "two clips with a gap",
            [(riff(), (0.0, 0.0, None)), (riff(), (8.0, 0.0, None))],
        ),
        (
            "a trimmed clip's cut note is shortened",
            [(cut, (2.0, 1.0, Some(2.0))), (riff(), (6.0, 0.0, None))],
        ),
        (
            "a looped clip's repeats",
            [(looped, (0.0, 0.0, Some(6.0))), (riff(), (6.0, 0.0, None))],
        ),
        (
            "overlapping clips keep every note",
            [(riff(), (0.0, 0.0, None)), (riff(), (1.0, 0.0, None))],
        ),
        (
            "swing and humanise are in the notes, applied once",
            [(swung, (0.0, 0.0, None)), (riff(), (8.0, 0.0, None))],
        ),
        (
            "a generator clip's rendered notes",
            [(generator, (0.0, 0.0, None)), (riff(), (8.0, 0.0, None))],
        ),
    ];
    for (name, parts) in cases {
        let mut app = SlimphonicApp::for_test();
        let track = app.add_empty_instrument_track();
        for (clip, at) in parts {
            place(&mut app, track, clip, at);
        }
        let (before, old) = (played(&app, track), lane(&app, track));
        let end = old.iter().map(|(s, l)| s + l).fold(0.0, f32::max);
        let start = old.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        assert!(before.len() > 2, "{name}");

        assert!(app.consolidate_selected_clips(), "{name}");

        assert_same_sound(&before, &played(&app, track));
        assert_eq!(lane(&app, track), [(start, end - start)], "{name}");
    }
}

#[test]
fn the_joined_clip_is_plain_and_neutral_named_after_the_first_and_the_old_clips_stay() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_empty_instrument_track();
    let mut first = riff();
    first.skips_midi_effects = true;
    first.performance.velocity.offset = 10;
    first.set_loop_markers(0.0, 2.0);
    place(&mut app, track, first, (0.0, 0.0, None));
    place(&mut app, track, riff(), (8.0, 0.0, None));

    app.consolidate_selected_clips();

    let joined = app.tracks[track].midi_instances[0].midi_id;
    let clip = app.midi_library.iter().find(|c| c.id == joined).unwrap();
    assert_eq!(clip.name, "Bass consolidated");
    assert!(clip.generator.is_none() && clip.loop_region().is_none());
    assert!(clip.performance.is_neutral() && clip.performance.velocity.offset == 0);
    assert!(clip.bypasses_midi_effects(), "the first clip's choice");
    assert_eq!(app.midi_library.len(), 3, "the old clips stay");
    let inst = app.tracks[track].midi_instances[0].id;
    let selected = SelectedClipInstance::on_track(app.tracks[track].id, ClipKind::Midi, inst);
    assert!(app.clip_selection.iter().eq([&selected]));
}

#[test]
fn two_tracks_make_two_joins_in_one_undo_step_and_a_lone_or_frozen_clip_changes_nothing() {
    let mut app = SlimphonicApp::for_test();
    let [a, b, lone, frozen] = std::array::from_fn(|_| app.add_empty_instrument_track());
    for track in [a, b, frozen] {
        place(&mut app, track, riff(), (0.0, 0.0, None));
        place(&mut app, track, riff(), (4.0, 0.0, None));
    }
    place(&mut app, lone, riff(), (0.0, 0.0, None));
    app.tracks[frozen].frozen = Some(crate::Frozen::stub());
    let counts =
        |app: &SlimphonicApp| [a, b, lone, frozen].map(|t| app.tracks[t].midi_instances.len());
    let depth = app.undo.undo_stack.len();

    assert!(
        !app.consolidate_selected_clips(),
        "a frozen track refuses the key press"
    );
    assert_eq!(
        (counts(&app), app.undo.undo_stack.len()),
        ([2, 2, 1, 2], depth)
    );

    app.tracks[frozen].frozen = None;
    assert!(app.consolidate_selected_clips());
    assert_eq!(
        (counts(&app), app.undo.undo_stack.len()),
        ([1, 1, 1, 1], depth + 1)
    );
    assert_eq!(app.clip_selection.iter().count(), 3);
    app.undo();
    assert_eq!(counts(&app), [2, 2, 1, 2]);
}
