//! "To MIDI clip" from the Sampler's Slicer: the notes a slice table gives, and the clip the
//! app places with them.

use super::*;
use sample_asset::{SliceMethod, SliceTable};

/// `count` Divisions over `secs` at `bpm`, from `play_start`, resolved as the Sampler does.
fn divided(
    count: u8,
    secs: f32,
    bpm: f32,
    play_start: f32,
    edit: impl FnOnce(&mut SliceTable),
) -> SliceClipSource {
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Divisions, &[]);
    table.set_knobs(sample_asset::SliceKnobs {
        count,
        ..table.knobs()
    });
    edit(&mut table);
    let resolved = table.resolve(&[], secs, bpm, play_start, 1.0);
    SliceClipSource {
        slices: resolved.slices,
        play_start,
        play_end: 1.0,
        sample_secs: secs,
        sample_bpm: bpm,
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn a_two_bar_loop_in_eight_divisions_gives_a_note_on_every_beat_one_beat_long() {
    // Two bars at 120 BPM: four seconds.
    let source = divided(8, 4.0, 120.0, 0.0, |_| {});
    let (notes, keyless) = slice_clip_notes(&source);
    assert_eq!((notes.len(), keyless), (8, 0));
    let base = source.slices[0].key.unwrap();
    for (i, n) in notes.iter().enumerate() {
        assert!(close(n.start_beat, i as f32), "{n:?}");
        assert!(close(n.length_beats, 1.0), "{n:?}");
        assert_eq!(n.note, base + i as u8);
        assert_eq!(n.velocity, 100);
    }
    assert!(close(source.region_beats(), 8.0));
}

#[test]
fn the_first_slice_starts_the_clip_when_play_start_is_not_at_zero() {
    // Play Start a quarter in: three seconds, six beats, left in six slices.
    let source = divided(6, 4.0, 120.0, 0.25, |_| {});
    let (notes, _) = slice_clip_notes(&source);
    let starts: Vec<f32> = notes.iter().map(|n| n.start_beat).collect();
    assert_eq!(notes.len(), 6);
    for (i, start) in starts.iter().enumerate() {
        assert!(close(*start, i as f32), "{starts:?}");
    }
    assert!(close(notes[5].start_beat + notes[5].length_beats, 6.0));
    assert!(close(source.region_beats(), 6.0));
}

#[test]
fn white_keys_only_puts_every_note_on_a_white_key() {
    let source = divided(8, 4.0, 120.0, 0.0, |t| {
        t.set_white_keys(true);
    });
    let (notes, _) = slice_clip_notes(&source);
    assert_eq!(notes.len(), 8);
    for n in &notes {
        assert!(!matches!(n.note % 12, 1 | 3 | 6 | 8 | 10), "{}", n.note);
    }
    assert!(notes.windows(2).all(|w| w[0].note < w[1].note));
}

#[test]
fn a_slice_above_key_127_is_left_out_and_counted() {
    let source = divided(16, 4.0, 120.0, 0.0, |t| t.set_base_key(Some(120)));
    let (notes, keyless) = slice_clip_notes(&source);
    assert_eq!((notes.len(), keyless), (8, 8));
    assert_eq!(notes.last().unwrap().note, 127);
}

#[test]
fn a_reversed_slice_still_gets_its_ordinary_note() {
    let forward = divided(4, 4.0, 120.0, 0.0, |_| {});
    let mut reversed = forward.clone();
    reversed.slices[2].reverse = true;
    assert_eq!(slice_clip_notes(&forward), slice_clip_notes(&reversed));
}

#[test]
fn to_midi_clip_places_one_selected_clip_at_the_bar_under_the_playhead_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let track_id = app.tracks[idx].id;
        // A clip already where the new one lands: it stays, the new one over it.
        let other = app.push_library_midi_clip("Other".to_string(), Vec::new(), Vec::new());
        app.create_midi_instance(idx, other, 4.0);
        app.playhead_beats = 5.5;
        let library = app.midi_library.len();
        let steps = app.undo.undo_stack.len();

        app.slices_to_midi_clip(track_id, &divided(8, 4.0, 120.0, 0.0, |_| {}));
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
        assert_eq!(app.midi_library.len(), library + 1);
        let clip = app.midi_library.last().unwrap();
        assert_eq!(clip.name, "Sampler slices");
        assert_eq!(clip.notes.len(), 8);
        let instances = &app.tracks[idx].midi_instances;
        assert_eq!(instances.len(), 2, "the clip already there stays");
        let placed = instances.last().unwrap();
        assert_eq!((placed.midi_id, placed.start_beat), (clip.id, 4.0));
        assert_eq!(
            placed.length,
            crate::clip_placement::PlacementLength::Pinned(8.0)
        );
        let selected = crate::app_clips::SelectedClipInstance::on_track(
            track_id,
            crate::ClipKind::Midi,
            placed.id,
        );
        assert!(app.clip_selection.contains(&selected));
        assert_eq!(app.clip_selection.len(), 1);

        app.undo();
        assert_eq!(app.midi_library.len(), library);
        assert_eq!(app.tracks[idx].midi_instances.len(), 1);
        app.redo();
        assert_eq!(app.midi_library.last().unwrap().name, "Sampler slices");
        assert_eq!(app.tracks[idx].midi_instances.len(), 2);
    });
}
