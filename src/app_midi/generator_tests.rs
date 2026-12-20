//! A generator clip through the session model: creating, editing and undoing
//! it, how an instance plays it, and its save/load.

use super::*;
use crate::clip_placement::{Placement, PlacementLength};
use crate::edit_history::GestureEdge;
use crate::midi_generator::schrittmacher::{self, Mode, Schrittmacher};
use crate::midi_generator::{GeneratorEntry, Phase};
use crate::project::{self, GeneratorData};

fn generator_of(app: &SlimphonicApp, id: u64) -> Schrittmacher {
    let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
    match clip.generator.as_ref().unwrap() {
        Generator::Schrittmacher(s) => s.clone(),
    }
}

fn clip_of(app: &SlimphonicApp, id: u64) -> &midi_clip::MidiClip {
    app.midi_library.iter().find(|c| c.id == id).unwrap()
}

fn edited(app: &SlimphonicApp, id: u64, f: impl FnOnce(&mut Schrittmacher)) -> Generator {
    let mut s = generator_of(app, id);
    f(&mut s);
    Generator::Schrittmacher(s)
}

/// Leaves row 0 the only one that shapes the cycle: every other row takes its rate and
/// length, with no steps.
fn only_row_zero(s: &mut Schrittmacher) {
    let (rate, length) = (s.rows[0].rate, s.rows[0].length);
    for row in &mut s.rows[1..] {
        row.rate = rate;
        row.length = length;
        row.steps = [0; 16];
    }
}

fn edit(clip_id: u64, generator: Generator, gesture: GestureEdge) -> GeneratorEdit {
    GeneratorEdit {
        clip_id,
        generator,
        gesture,
        bar_before: None,
        bake: false,
    }
}

fn note_tuples(clip: &midi_clip::MidiClip) -> Vec<(u8, f32, f32, u8)> {
    clip.notes
        .iter()
        .map(|n| (n.note, n.start_beat, n.length_beats, n.velocity))
        .collect()
}

/// Row 1 only, steps at 0 and 6 (beats 0 and 1.5 of a 4-beat cycle): a pattern
/// whose phase shows.
fn two_step_pattern(app: &mut SlimphonicApp, id: u64, phase: Phase) {
    let g = edited(app, id, |s| {
        s.phase = phase;
        s.clear_all();
        s.rows[0].steps[0] = 100;
        s.rows[0].steps[6] = 100;
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
}

/// The song beats an instance's notes start on.
fn played_starts(app: &SlimphonicApp, placement: Placement, clip_id: u64) -> Vec<f32> {
    let instance = MidiClipInstance {
        id: 1,
        midi_id: clip_id,
        placement,
    };
    let mut starts: Vec<f32> = crate::instance_notes(&instance, &app.midi_library, 4.0)
        .iter()
        .map(|n| n.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    starts
}

fn pinned(start: f32, trim: f32, length: f32) -> Placement {
    Placement {
        start_beat: start,
        trim_start: trim,
        length: PlacementLength::Pinned(length),
    }
}

#[test]
fn a_new_generator_clip_is_rendered_named_and_closed() {
    let mut app = SlimphonicApp::for_test();
    let a = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let b = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    assert_eq!(clip_of(&app, a).name, "Schrittmacher 1");
    assert_eq!(clip_of(&app, b).name, "Schrittmacher 2");
    let clip = clip_of(&app, a);
    assert!(!clip.show_piano_roll, "a drop just places");
    assert_eq!(clip.notes.len(), 4, "the Init is four kicks");
    assert_eq!(clip.loop_markers(), (0.0, 4.0));
}

#[test]
fn rerendering_a_plain_clip_changes_nothing_and_a_generator_keeps_its_view_state() {
    let mut plain = midi_clip::MidiClip::new(1, "Plain".into());
    plain.loop_end = 8.0;
    plain.rerender_generator(crate::time_signature::TimeSignature::COMMON);
    assert!(plain.notes.is_empty());
    assert_eq!(plain.loop_markers(), (0.0, 8.0));

    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    clip.scroll_beats = 12.0;
    clip.selected_notes.insert(99);
    clip.rerender_generator(crate::time_signature::TimeSignature::COMMON);
    assert_eq!(clip.scroll_beats, 12.0);
    assert!(clip.selected_notes.contains(&99));
}

#[test]
fn an_instant_edit_is_one_app_undo_step_and_one_history_entry() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let before = clip_of(&app, id).generator.clone().unwrap();
    let depth = app.undo.undo_stack.len();

    let g = edited(&app, id, |s| s.rows[1].velocity = 5);
    app.apply_generator_edits(vec![edit(id, g.clone(), GestureEdge::Instant)]);

    assert_eq!(app.undo.undo_stack.len(), depth + 1);
    let clip = clip_of(&app, id);
    assert_eq!(clip.generator.as_ref(), Some(&g));
    assert_eq!(
        clip.generator_history.peek_undo(),
        Some(&GeneratorEntry::plain(before.clone()))
    );
    app.undo();
    assert_eq!(clip_of(&app, id).generator.as_ref(), Some(&before));
}

#[test]
fn a_five_frame_drag_is_one_app_undo_step_and_one_history_entry() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let before = clip_of(&app, id).generator.clone().unwrap();
    let depth = app.undo.undo_stack.len();

    for (frame, boost) in [10u8, 20, 30, 40, 50].into_iter().enumerate() {
        let g = edited(&app, id, |s| s.rows[1].velocity = boost);
        let gesture = if frame == 0 {
            GestureEdge::Begin
        } else {
            GestureEdge::Continue
        };
        app.apply_generator_edits(vec![edit(id, g, gesture)]);
    }

    assert_eq!(app.undo.undo_stack.len(), depth + 1);
    assert_eq!(generator_of(&app, id).rows[1].velocity, 50);
    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    let current = clip.generator.clone().unwrap();
    assert_eq!(
        clip.generator_history.undo(GeneratorEntry::plain(current)),
        Some(GeneratorEntry::plain(before.clone()))
    );
    assert!(!clip.generator_history.can_undo(), "one entry for the drag");
    app.undo();
    assert_eq!(clip_of(&app, id).generator.as_ref(), Some(&before));
}

#[test]
fn editor_undo_restores_parameters_and_notes_without_a_new_history_entry() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let original_notes = note_tuples(clip_of(&app, id));
    let g = edited(&app, id, |s| s.rows[1].steps[3] = 127);
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_ne!(note_tuples(clip_of(&app, id)), original_notes);

    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    let current = clip.generator.clone().unwrap();
    let previous = clip
        .generator_history
        .undo(GeneratorEntry::plain(current))
        .unwrap()
        .generator;
    app.set_generator(id, previous);

    let clip = clip_of(&app, id);
    assert_eq!(note_tuples(clip), original_notes);
    assert!(!clip.generator_history.can_undo());
    assert!(
        clip.generator_history.can_redo(),
        "undo left a redo, no new undo"
    );
}

#[test]
fn a_parameter_edit_that_changes_no_note_is_still_an_unsaved_change() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| s.rows[7].steps = [0; 16]);
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    let notes = note_tuples(clip_of(&app, id));
    app.mark_saved();

    let g = edited(&app, id, |s| s.rows[7].note = 90);
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);

    assert_eq!(note_tuples(clip_of(&app, id)), notes);
    assert!(app.differs_from_saved());
}

#[test]
fn a_clip_start_generator_plays_its_rendered_notes_offset_and_looped() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let starts = played_starts(&app, pinned(8.0, 0.0, 8.0), id);
    assert_eq!(starts, vec![8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0]);
}

#[test]
fn a_right_edge_extension_past_one_cycle_plays_the_second_loop() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    two_step_pattern(&mut app, id, Phase::ClipStart);
    assert_eq!(
        played_starts(&app, pinned(0.0, 0.0, 4.0), id),
        vec![0.0, 1.5]
    );
    assert_eq!(
        played_starts(&app, pinned(0.0, 0.0, 8.0), id),
        vec![0.0, 1.5, 4.0, 5.5]
    );
}

#[test]
fn a_song_bars_generator_placed_at_beat_5_of_a_4_beat_cycle_starts_at_content_beat_1() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    // The Init's kicks are on every beat; content beat 1 is the second one.
    let g = edited(&app, id, |s| s.phase = Phase::SongBars);
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(
        played_starts(&app, Placement::at(5.0), id),
        vec![5.0, 6.0, 7.0, 8.0]
    );

    // Distinguishable steps: beat 5 sits 1 beat into the cycle, whose next step
    // (content 1.5) is heard at 5.5.
    two_step_pattern(&mut app, id, Phase::SongBars);
    assert_eq!(played_starts(&app, Placement::at(5.0), id), vec![5.5, 8.0]);
}

#[test]
fn a_left_trim_of_one_beat_shifts_the_pattern_under_clip_start() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    two_step_pattern(&mut app, id, Phase::ClipStart);
    // The first step (content beat 0) is cut off; the second moves to 0.5.
    assert_eq!(
        played_starts(
            &app,
            Placement {
                trim_start: 1.0,
                ..Placement::at(0.0)
            },
            id
        ),
        vec![0.5]
    );
}

#[test]
fn a_left_trim_of_one_beat_keeps_every_step_on_its_beat_under_song_bars() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    two_step_pattern(&mut app, id, Phase::SongBars);
    // The trim only shortens the window; both steps stay where the song puts them.
    assert_eq!(
        played_starts(
            &app,
            Placement {
                trim_start: 1.0,
                ..Placement::at(0.0)
            },
            id
        ),
        vec![0.0, 1.5]
    );
}

#[test]
fn a_time_signature_change_moves_a_bar_row() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| {
        let row = &mut s.rows[0];
        row.rate = schrittmacher::Rate::Bar;
        row.length = 2;
        row.steps = [0; 16];
        row.steps[1] = 100;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(clip_of(&app, id).notes[0].start_beat, 4.0);
    assert_eq!(clip_of(&app, id).loop_end, 8.0);

    app.time_sig_num = 3;
    app.rerender_generators();

    assert_eq!(clip_of(&app, id).notes[0].start_beat, 3.0);
    assert_eq!(clip_of(&app, id).loop_end, 6.0);
}

#[test]
fn a_7_and_a_half_beat_cycle_gets_a_natural_length_of_15_beats_in_4_4() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| {
        s.rows[0].rate = schrittmacher::Rate::N8;
        s.rows[0].length = 15;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    let clip = clip_of(&app, id);
    assert_eq!(clip.loop_end, 7.5);
    assert_eq!(clip.length_beats(4.0), 15.0);
}

#[test]
fn a_generator_clips_natural_length_is_whole_cycles_of_at_least_a_bar() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    assert_eq!(clip_of(&app, id).length_beats(4.0), 4.0, "one 4-beat cycle");
    let g = edited(&app, id, |s| {
        s.rows[0].rate = schrittmacher::Rate::N4;
        s.rows[0].length = 3;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    // Two 3-beat cycles: the first multiple that fills a bar.
    assert_eq!(clip_of(&app, id).length_beats(4.0), 6.0);
}

/// A `Bar` step and the natural length follow the true bar: 6/8 is three
/// quarters, 7/8 three and a half (`time_signature::quarters_per_bar`).
#[test]
fn a_bar_step_and_the_natural_length_follow_the_true_bar_in_eighth_meters() {
    let mut app = SlimphonicApp::for_test();
    (app.time_sig_num, app.time_sig_den) = (6, 8);
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| {
        let row = &mut s.rows[0];
        row.rate = schrittmacher::Rate::Bar;
        row.length = 2;
        row.steps = [0; 16];
        row.steps[1] = 100;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(clip_of(&app, id).notes[0].start_beat, 3.0);
    assert_eq!(clip_of(&app, id).loop_end, 6.0);
    assert_eq!(clip_of(&app, id).length_beats(app.bar_beats()), 6.0);

    (app.time_sig_num, app.time_sig_den) = (7, 8);
    app.rerender_generators();
    assert_eq!(clip_of(&app, id).notes[0].start_beat, 3.5);
    assert_eq!(clip_of(&app, id).loop_end, 7.0);
    assert_eq!(clip_of(&app, id).length_beats(app.bar_beats()), 7.0);

    // A one-bar cycle of seven eighths is one bar long, not rounded up to a
    // whole quarter (the length counts in the meter's beat units).
    let g = edited(&app, id, |s| {
        let row = &mut s.rows[0];
        row.rate = schrittmacher::Rate::N8;
        row.length = 7;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(clip_of(&app, id).loop_end, 3.5);
    assert_eq!(clip_of(&app, id).length_beats(app.bar_beats()), 3.5);
    // Five sixteenths (1.25 quarters) in 6/8: four cycles, the first
    // multiple that fills a bar and ends on an eighth.
    let g = edited(&app, id, |s| {
        s.rows[0].rate = schrittmacher::Rate::N16;
        s.rows[0].length = 5;
        only_row_zero(s);
    });
    (app.time_sig_num, app.time_sig_den) = (6, 8);
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(clip_of(&app, id).loop_end, 1.25);
    assert_eq!(clip_of(&app, id).length_beats(app.bar_beats()), 5.0);
    assert_eq!(
        midi_clip::template_length_beats(GeneratorKind::Schrittmacher, app.time_sig()),
        4.0
    );
}

#[test]
fn cloning_a_generator_clip_keeps_the_generator_loop_markers_and_lanes() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    app.midi_library[0]
        .automation_lanes
        .push(midi_clip::MidiAutomationLane {
            target: midi_clip::MidiAutomationTarget::ModWheel,
            instances: Vec::new(),
        });
    app.clone_midi_clip(id);

    let (source, copy) = (&app.midi_library[0], &app.midi_library[1]);
    assert_eq!(copy.generator, source.generator);
    assert_eq!(copy.loop_markers(), (0.0, 4.0));
    assert_eq!(note_tuples(copy), note_tuples(source));
    assert_eq!(copy.automation_lanes.len(), 1);
    assert_ne!(copy.name, source.name);
}

#[test]
fn cloning_a_generator_clip_keeps_the_meter_it_was_rendered_in() {
    let mut app = SlimphonicApp::for_test();
    app.time_sig_num = 3;
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    app.clone_midi_clip(id);

    let (source, copy) = (&app.midi_library[0], &app.midi_library[1]);
    assert_eq!(copy.generator_meter, source.generator_meter);
    assert_eq!(copy.length_beats(3.0), source.length_beats(3.0));
}

#[test]
fn a_duplicate_keeps_the_performance_settings_the_seed_and_the_midi_effects_choice() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_midi_clip(None);
    let source = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    source.performance.velocity.range = 0.25;
    source.skips_midi_effects = true;
    source.pitch_view = midi_clip::PitchView::Scale;
    let depth = app.undo.undo_stack.len();
    app.clone_midi_clip(id);

    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    let (source, copy) = (&app.midi_library[0], &app.midi_library[1]);
    assert_ne!(copy.id, source.id);
    assert_eq!(copy.performance, source.performance, "the seed included");
    assert_eq!(copy.skips_midi_effects, source.skips_midi_effects);
    assert_eq!(
        copy.pitch_view,
        midi_clip::PitchView::Scale,
        "so does its tab"
    );
}

#[test]
fn clone_midi_clip_with_takes_the_given_notes_and_pushes_no_undo_step() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_midi_clip(None);
    let note = midi_clip::MidiNote {
        id: 40,
        note: 60,
        start_beat: 1.0,
        length_beats: 1.0,
        velocity: 90,
        release_velocity: 64,
        expressions: Vec::new(),
    };
    let depth = app.undo.undo_stack.len();
    let copy = app
        .clone_midi_clip_with(id, vec![note.clone()], (0.0, 4.0), "Printed".to_string())
        .unwrap();

    assert_eq!(app.undo.undo_stack.len(), depth);
    let copy = clip_of(&app, copy);
    assert_eq!(*copy.notes, vec![note]);
    assert_eq!(copy.loop_markers(), (0.0, 4.0));
    assert_eq!(copy.name, "Printed");
    assert!(
        copy.next_note_id > 40,
        "a new note never reuses a copied id"
    );
    assert_eq!(copy.performance, clip_of(&app, id).performance);
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "a generator clip's notes are rendered")]
fn writing_a_generator_clips_notes_by_hand_is_refused() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    clip.notes_mut().clear();
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "a generator clip's loop is its cycle")]
fn setting_a_generator_clips_loop_by_hand_is_refused() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let clip = app.midi_library.iter_mut().find(|c| c.id == id).unwrap();
    clip.set_loop_markers(0.0, 2.0);
}

#[test]
fn an_edit_for_a_plain_or_missing_clip_is_ignored() {
    let mut app = SlimphonicApp::for_test();
    let plain = app.create_midi_clip(None);
    let depth = app.undo.undo_stack.len();
    let g = GeneratorKind::Schrittmacher.init();
    app.apply_generator_edits(vec![
        edit(plain, g.clone(), GestureEdge::Instant),
        edit(999, g, GestureEdge::Instant),
    ]);
    assert!(clip_of(&app, plain).generator.is_none());
    assert_eq!(app.undo.undo_stack.len(), depth);
}

/// One 16-bar generator (eight rows of coprime lengths, every step on) placed
/// four times: what `publish_midi_notes` rebuilds and compares every frame.
#[test]
fn publishing_four_placements_of_a_16_bar_generator_stays_cheap() {
    let mut app = SlimphonicApp::for_test();
    let track = app.add_track(InstrumentKind::TriadicSynth);
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| {
        for (i, row) in s.rows.iter_mut().enumerate() {
            row.length = 9 + i as u8;
            row.steps = [100; 16];
        }
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    assert_eq!(clip_of(&app, id).loop_end, 64.0, "capped at 16 bars");
    for i in 0..4 {
        app.create_midi_instance(track, id, i as f32 * 64.0);
    }

    app.publish_midi_notes(4.0);
    let frames = 20;
    let start = std::time::Instant::now();
    for _ in 0..frames {
        app.publish_midi_notes(4.0);
    }
    let per_frame = start.elapsed() / frames;
    // A debug build on a busy CI box; the point is the order of magnitude
    // (about 12 000 notes a frame), not the figure.
    assert!(
        per_frame < std::time::Duration::from_millis(100),
        "one frame's rebuild took {per_frame:?}"
    );
}

mod save_and_load {
    use super::*;
    use crate::project::{SchrittmacherData, SchrittmacherRowData};

    fn empty_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_generator_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn saved_with_a_generator(name: &str, phase: Phase) -> (std::path::PathBuf, SlimphonicApp) {
        let mut app = SlimphonicApp::for_test();
        let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
        let g = edited(&app, id, |s| {
            s.phase = phase;
            s.mode = Mode::Gate;
            s.rows[2].rate = schrittmacher::Rate::N8T;
            s.rows[2].length = 5;
            s.rows[2].offset_pct = 30;
            s.rows[2].steps[1] = 127;
            s.rows[3].velocity = 70;
        });
        app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
        let dir = empty_dir(name);
        app.save_project_as(dir.clone()).expect("save as");
        (dir, app)
    }

    #[test]
    fn a_generator_clips_notes_and_parameters_round_trip_in_both_phases() {
        for phase in [Phase::ClipStart, Phase::SongBars] {
            crate::settings::with_temp_config_home(|| {
                let (dir, saved) = saved_with_a_generator("round_trip", phase);
                let mut reopened = SlimphonicApp::for_test();
                reopened.open_project(dir.clone()).expect("open");
                let (a, b) = (&saved.midi_library[0], &reopened.midi_library[0]);
                assert_eq!(b.generator, a.generator);
                assert_eq!(b.generator.as_ref().unwrap().phase(), phase);
                assert_eq!(note_tuples(b), note_tuples(a));
                assert_eq!(b.loop_markers(), a.loop_markers());
                assert_eq!(reopened.status.text(), Some("Project ready."));
                std::fs::remove_dir_all(&dir).ok();
            });
        }
    }

    #[test]
    fn a_missing_or_corrupt_mid_file_keeps_the_generator_clip() {
        crate::settings::with_temp_config_home(|| {
            let (dir, saved) = saved_with_a_generator("lost_mid", Phase::ClipStart);
            let mid = dir.join(crate::project::pieces::clip_notes_file(
                saved.midi_library[0].id,
            ));

            for corrupt in [false, true] {
                if corrupt {
                    std::fs::write(&mid, b"not a midi file").unwrap();
                } else {
                    std::fs::remove_file(&mid).unwrap();
                }
                let mut reopened = SlimphonicApp::for_test();
                reopened.open_project(dir.clone()).expect("open");
                assert_eq!(reopened.midi_library.len(), 1, "corrupt: {corrupt}");
                assert_eq!(
                    note_tuples(&reopened.midi_library[0]),
                    note_tuples(&saved.midi_library[0])
                );
                assert!(reopened.status.text().is_some(), "the loss is reported");
            }
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn opening_a_project_renders_generators_at_its_time_signature() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::for_test();
            let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
            let g = edited(&app, id, |s| {
                s.rows[0].rate = schrittmacher::Rate::Bar;
                s.rows[0].length = 1;
                s.clear_all();
                s.rows[0].steps[0] = 100;
                only_row_zero(s);
            });
            app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
            app.time_sig_num = 3;
            app.rerender_generators();
            let dir = empty_dir("time_sig");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = SlimphonicApp::for_test();
            reopened.open_project(dir.clone()).expect("open");
            assert_eq!(reopened.time_sig_num, 3);
            assert_eq!(reopened.midi_library[0].loop_end, 3.0);
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    fn row(steps: &str) -> SchrittmacherRowData {
        SchrittmacherRowData {
            note: 36,
            rate: "1/16".into(),
            length: 16,
            velocity: 100,
            offset_pct: 0,
            // 'x' is a step at velocity 100, anything else is off.
            steps: steps
                .chars()
                .map(|c| if c == 'x' { 100 } else { 0 })
                .collect(),
            pitch: Vec::new(),
            pan: Vec::new(),
        }
    }

    #[test]
    fn a_rows_pitch_and_pan_load_and_bad_or_off_step_values_do_not() {
        let mut lit = row("xx..............");
        lit.pitch = vec![0; 16];
        lit.pitch[1] = 5;
        lit.pitch[2] = 3; // an off step: dropped
        lit.pan = vec![0; 16];
        lit.pan[0] = -4;
        let mut bad = row("x...............");
        bad.pitch = vec![30; 16];
        let mut rows = vec![lit, bad];
        rows.extend((2..8).map(|_| row("................")));
        let (s, message) = load(data(rows));
        assert_eq!(
            (s.rows[0].pitch[1], s.rows[0].pitch[2], s.rows[0].pan[0]),
            (5, 0, -4)
        );
        assert!(s.rows[1].pitch.iter().all(|&p| p == 0));
        assert_eq!(message.matches("cleared").count(), 1, "{message}");
        assert!(message.contains("row 2 pitch"), "{message}");
    }

    fn data(rows: Vec<SchrittmacherRowData>) -> SchrittmacherData {
        SchrittmacherData {
            phase: "clip-start".into(),
            mode: "pulse".into(),
            rows,
        }
    }

    fn load(d: SchrittmacherData) -> (Schrittmacher, String) {
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let Generator::Schrittmacher(s) =
            project::generator_from_data(GeneratorData::Schrittmacher(d), &mut warnings);
        (s, warnings.into_status_message("x").unwrap_or_default())
    }

    #[test]
    fn out_of_range_generator_data_is_clamped_with_a_warning_per_field() {
        let mut bad = row("x...............");
        bad.note = 200;
        bad.length = 0;
        bad.velocity = 255;
        bad.offset_pct = 500;
        let mut early = row("................");
        early.offset_pct = -20;
        let mut rows = vec![bad, early];
        rows.extend((2..8).map(|_| row("................")));
        let d = data(rows);
        let (s, message) = load(d);
        let r = &s.rows[0];
        assert_eq!(
            (r.note, r.length, r.velocity, r.offset_pct),
            (119, 1, 127, 100)
        );
        assert_eq!(s.rows[1].offset_pct, 0, "an offset is never early");
        for expected in [
            "note 200",
            "length 0",
            "velocity 255",
            "offset 500",
            "offset -20",
        ] {
            assert!(message.contains(expected), "{expected} not in {message}");
        }
    }

    #[test]
    fn a_row_note_is_clamped_into_c0_to_b8_at_both_ends() {
        let mut low = row("................");
        low.note = 3;
        let mut high = row("................");
        high.note = 125;
        let (s, message) = load(data(vec![low, high]));
        assert_eq!((s.rows[0].note, s.rows[1].note), (12, 119));
        assert!(
            message.contains("note 3") && message.contains("note 125"),
            "{message}"
        );
    }

    #[test]
    fn unknown_names_take_the_init_value_with_a_warning() {
        let mut bad = row("x...............");
        bad.rate = "1/3".into();
        let mut d = data(vec![bad]);
        d.phase = "sideways".into();
        d.mode = "fortissimo".into();
        let (s, message) = load(d);
        assert_eq!(s.phase, Phase::ClipStart);
        assert_eq!(s.mode, Mode::Pulse);
        assert_eq!(s.rows[0].rate, schrittmacher::Rate::N16);
        for expected in ["sideways", "fortissimo", "1/3"] {
            assert!(message.contains(expected), "{expected} not in {message}");
        }
    }

    #[test]
    fn a_wrong_row_count_or_step_list_is_repaired_to_eight_rows_of_sixteen() {
        let (s, message) = load(data(vec![row("xq.")]));
        assert_eq!(s.rows.len(), 8);
        assert!(s.rows.iter().all(|r| r.steps.iter().all(|st| *st == 0)));
        assert!(
            message.contains("1 rows") && message.contains("row 1 steps"),
            "{message}"
        );

        let mut loud = row("................");
        loud.steps[3] = 200;
        loud.steps[4] = 90;
        let (s, message) = load(data(vec![loud]));
        assert_eq!(s.rows[0].steps, [0; 16], "one bad velocity clears the row");
        assert!(message.contains("row 1 steps"), "{message}");

        let mut fine = row("................");
        fine.steps[3] = 127;
        fine.steps[4] = 1;
        let (s, _) = load(data(vec![fine]));
        assert_eq!((s.rows[0].steps[3], s.rows[0].steps[4]), (127, 1));

        let (s, message) = load(data((0..11).map(|_| row("................")).collect()));
        assert_eq!(s.rows.len(), 8);
        assert!(message.contains("11 rows"), "{message}");
    }

    #[test]
    fn data_from_the_runtime_generator_loads_back_unchanged_and_silent() {
        let init = GeneratorKind::Schrittmacher.init();
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let back = project::generator_from_data(project::generator_to_data(&init), &mut warnings);
        assert_eq!(back, init);
        assert_eq!(warnings.into_status_message("x"), None);
    }
}

#[test]
fn undo_restores_the_meter() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let g = edited(&app, id, |s| {
        s.rows[0].rate = schrittmacher::Rate::Bar;
        s.rows[0].length = 2;
        s.rows[0].steps = [0; 16];
        s.rows[0].steps[1] = 100;
        only_row_zero(s);
    });
    app.apply_generator_edits(vec![edit(id, g, GestureEdge::Instant)]);
    app.mark_saved();

    let before = app.song_settings();
    app.push_song_step(GestureEdge::Instant, before);
    app.time_sig_num = 3;
    app.rerender_generators();
    assert_eq!(clip_of(&app, id).notes[0].start_beat, 3.0);
    assert!(app.has_unsaved_work());

    app.undo();
    assert_eq!(app.time_sig_num, 4);
    assert_eq!(
        clip_of(&app, id).notes[0].start_beat,
        4.0,
        "generators re-render"
    );
}
