//! An app undo checkpoint holds clip content only; the piano roll's own history stays with the
//! live clip.

use crate::midi_clip::{MidiClip, MidiNote, UndoSnapshot};
use crate::SlimphonicApp;
use std::collections::HashSet;

fn note(id: u64) -> MidiNote {
    MidiNote {
        id,
        note: 40 + (id % 40) as u8,
        start_beat: id as f32 * 0.25,
        length_beats: 0.25,
        velocity: 100,
        release_velocity: 64,
        expressions: Vec::new(),
    }
}

fn step(notes: usize) -> UndoSnapshot {
    UndoSnapshot {
        notes: (0..notes as u64).map(note).collect(),
        selected: HashSet::new(),
        loop_markers: None,
        performance: None,
    }
}

/// `clips` library clips of `notes` notes, each with `steps` editor history entries.
fn app_with(clips: u64, notes: usize, steps: usize) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    for id in 1..=clips {
        let mut clip = MidiClip::new(id, format!("clip {id}"));
        *clip.notes = (0..notes as u64).map(note).collect();
        for _ in 0..steps {
            clip.history.push(step(500));
        }
        app.midi_library.push(clip);
    }
    app
}

#[test]
fn an_undo_checkpoint_copies_each_note_once_not_once_per_editor_step() {
    let app = app_with(40, 2_000, 50);
    let before = crate::edit_history::CLONES.with(|c| c.get());
    let snapshot = app.snapshot_tracks();
    // No history is cloned, so none of the 50 steps of 500 notes per clip is
    // copied into every checkpoint.
    let copies = crate::edit_history::CLONES.with(|c| c.get()) - before;
    assert_eq!(copies, 0, "no history is cloned");
    assert!(snapshot
        .midi_library
        .iter()
        .all(|c| !c.history.can_undo() && c.notes.len() == 2_000));
    assert!(app.midi_library.iter().all(|c| c.history.can_undo()));
}

#[test]
fn app_undo_keeps_the_piano_roll_history_of_untouched_clips() {
    let mut app = app_with(2, 3, 4);
    app.push_app_undo();
    app.midi_library[1].notes.push(note(99));
    app.undo();
    assert!(
        app.midi_library[0].history.can_undo(),
        "an untouched clip keeps its steps"
    );
    assert!(
        !app.midi_library[1].history.can_undo(),
        "a clip the undo changed starts empty"
    );
    assert_eq!(app.midi_library[1].notes.len(), 3);
    app.redo();
    assert!(app.midi_library[0].history.can_undo());
    assert_eq!(app.midi_library[1].notes.len(), 4);
}

#[test]
fn an_undo_and_a_redo_keep_the_tab_and_the_ghost_toggle_the_clip_shows() {
    use crate::midi_clip::{GhostNotes, PitchView};
    let mut app = app_with(1, 3, 0);
    // An edit in Tracks, then the piano roll's switch to Scale and its Ghost notes pill.
    app.push_app_undo();
    app.midi_library[0].notes.push(note(99));
    app.midi_library[0].pitch_view = PitchView::Scale;
    app.midi_library[0].ghost_notes = GhostNotes::On;
    app.undo();
    assert_eq!(app.midi_library[0].notes.len(), 3, "the edit is undone");
    assert_eq!(app.midi_library[0].pitch_view, PitchView::Scale);
    assert_eq!(app.midi_library[0].ghost_notes, GhostNotes::On);
    app.midi_library[0].pitch_view = PitchView::Piano;
    app.redo();
    assert_eq!(app.midi_library[0].notes.len(), 4, "the edit is redone");
    assert_eq!(
        app.midi_library[0].pitch_view,
        PitchView::Piano,
        "the live tab"
    );
}

#[test]
fn a_clip_an_undo_brings_back_returns_with_the_tab_it_had() {
    use crate::midi_clip::PitchView;
    let mut app = app_with(1, 3, 0);
    app.midi_library[0].pitch_view = PitchView::Scale;
    app.delete_midi_clip(1);
    assert!(app.midi_library.is_empty());
    app.undo();
    assert_eq!(app.midi_library[0].pitch_view, PitchView::Scale);
}
