//! Files dragged in from the OS file manager land on the selected track, or make one.

use super::*;
use crate::ui::tracks::actions::drop_below_tracks_tests::temp_midi_file;
use crate::TrackKind;
use std::path::PathBuf;

/// One Tracks-pane frame whose raw input carries `files` as a drop.
fn drop_files(app: &mut SlimphonicApp, files: &[&PathBuf]) {
    let ctx = crate::fonts::context();
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        dropped_files: files
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some((*p).clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
        app.draw_central_panel(ui);
    });
}

fn app() -> SlimphonicApp {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.grid_division = 4;
    app
}

#[test]
fn a_dropped_wav_lands_on_the_selected_samples_track_at_the_playhead() {
    let path = temp_wav("os_drop_selected", 44100, 4410);
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    app.playhead_beats = 8.0;
    let tracks = app.tracks.len();
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), tracks, "no new track");
    let track = &app.tracks[idx];
    assert_eq!(track.sample_instances.len(), 1);
    assert_eq!(track.sample_instances[0].start_beat, 8.0);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_wav_with_no_fitting_track_makes_a_samples_track() {
    let path = temp_wav("os_drop_new", 44100, 4410);
    let mut app = app();
    let inst = app.add_empty_instrument_track();
    app.focus_track(inst);
    drop_files(&mut app, &[&path]);
    let track = app.tracks.last().unwrap();
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(track.kind, TrackKind::Sample);
    assert_eq!(track.sample_instances.len(), 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_mid_lands_on_the_selected_instrument_track() {
    let path = temp_midi_file("os_drop_selected");
    let mut app = app();
    let idx = app.add_empty_instrument_track();
    app.focus_track(idx);
    app.playhead_beats = 4.0;
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), 1);
    assert_eq!(app.tracks[idx].midi_instances.len(), 1);
    assert_eq!(app.tracks[idx].midi_instances[0].start_beat, 4.0);
    assert_eq!(app.midi_library.len(), 1);
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_mid_with_no_fitting_track_makes_an_empty_instrument_track() {
    let path = temp_midi_file("os_drop_new");
    let mut app = app();
    let samples = app.add_track(InstrumentKind::Sample);
    app.focus_track(samples);
    drop_files(&mut app, &[&path]);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(app.tracks[1].midi_instances.len(), 1);
    assert!(app.tracks[samples].midi_instances.is_empty());
    std::fs::remove_file(&path).ok();
}

#[test]
fn a_dropped_txt_is_refused_with_a_line() {
    let path = std::env::temp_dir().join("slimphonic_os_drop_notes.txt");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    let undo_depth = app.undo.undo_stack.len();
    drop_files(&mut app, &[&path]);
    assert_eq!(
        app.status.text(),
        Some("slimphonic_os_drop_notes.txt: not an audio or MIDI file")
    );
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    assert!(app.tracks[idx].sample_instances.is_empty());
}

#[test]
fn a_dropped_kit_is_refused_with_a_line_as_any_other_file() {
    let path = std::env::temp_dir().join("slimphonic_os_drop_Kit.SFZ");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    let undo_depth = app.undo.undo_stack.len();
    drop_files(&mut app, &[&path]);
    assert_eq!(
        app.status.text(),
        Some("slimphonic_os_drop_Kit.SFZ: not an audio or MIDI file")
    );
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    assert!(app.tracks[idx].sample_instances.is_empty());
}

#[test]
fn three_dropped_files_are_one_undo_step() {
    let a = temp_wav("os_drop_three_a", 44100, 4410);
    let b = temp_wav("os_drop_three_b", 44100, 4410);
    let mid = temp_midi_file("os_drop_three");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    let undo_depth = app.undo.undo_stack.len();
    drop_files(&mut app, &[&a, &b, &mid]);
    assert_eq!(app.tracks[idx].sample_instances.len(), 2);
    let first_end = app.tracks[idx].sample_instances[0].start_beat
        + app.tracks[idx].sample_instances[0].length_beats(&app.sample_library, &app.song_map());
    assert!(
        (app.tracks[idx].sample_instances[1].start_beat - first_end).abs() < 0.26,
        "end to end (snapped)"
    );
    assert_eq!(
        app.tracks.len(),
        2,
        "the MIDI file made an Instrument track"
    );
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1, "one undo step");
    app.undo();
    assert_eq!(app.tracks.len(), 1);
    assert!(app.tracks[idx].sample_instances.is_empty());
    for p in [a, b, mid] {
        std::fs::remove_file(p).ok();
    }
}

/// With 50 steps the history drops its oldest as the drop's step is made: the files still
/// join that one step.
#[test]
fn three_dropped_files_are_one_undo_step_in_a_full_history() {
    let a = temp_wav("os_drop_full_a", 44100, 4410);
    let b = temp_wav("os_drop_full_b", 44100, 4410);
    let mid = temp_midi_file("os_drop_full");
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.focus_track(idx);
    for _ in 0..50 {
        app.push_app_undo();
    }
    drop_files(&mut app, &[&a, &b, &mid]);
    assert_eq!(app.tracks.len(), 2);
    assert_eq!(app.tracks[idx].sample_instances.len(), 2);
    app.undo();
    assert_eq!(app.tracks.len(), 1, "one undo takes the whole drop back");
    assert!(app.tracks[idx].sample_instances.is_empty());
    for p in [a, b, mid] {
        std::fs::remove_file(p).ok();
    }
}

#[test]
fn a_dropped_wav_skips_a_frozen_selected_track_and_makes_a_new_one() {
    let path = temp_wav("os_drop_frozen", 44100, 4410);
    let mut app = app();
    let idx = app.add_track(InstrumentKind::Sample);
    app.tracks[idx].frozen = Some(crate::Frozen {
        render: 1,
        tap: crate::audio::TapPoint::Dry,
        start_beat: 0.0,
        frames: 4800,
        sample_rate: 48_000,
        song_end_secs: 4.0,
        meter_denominator: 4,
        song_end_beats: 8.0,
        stale: false,
        stale_why: String::new(),
        baseline: None,
    });
    app.focus_track(idx);
    drop_files(&mut app, &[&path]);
    assert!(
        app.tracks[idx].sample_instances.is_empty(),
        "the frozen track took nothing"
    );
    assert_eq!(app.tracks.len(), 2, "a new Samples track took the file");
    assert_eq!(app.tracks[1].sample_instances.len(), 1);
    std::fs::remove_file(&path).ok();
}
