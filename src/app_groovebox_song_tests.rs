use crate::audio_backend::fake::FakeBackend;
use crate::clip_placement::PlacementLength;
use crate::edit_history::GestureEdge;
use crate::SlimphonicApp;
use test_tmp::TestDir;

pub(crate) fn app_with_groovebox() -> (SlimphonicApp, usize, u64) {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let id = app.tracks[idx].id;
    (app, idx, id)
}

fn light(app: &mut SlimphonicApp, idx: usize, slot: usize, step: usize) {
    let id = app.tracks[idx].id;
    let mut g = app.tracks[idx].groovebox.clone().unwrap();
    g.slots[slot].rows[0].steps[step] = 100;
    app.apply_groovebox_edit(id, g, GestureEdge::Instant);
}

fn select(app: &mut SlimphonicApp, idx: usize, slot: usize) {
    let id = app.tracks[idx].id;
    let mut g = app.tracks[idx].groovebox.clone().unwrap();
    g.selected = slot;
    app.apply_groovebox_edit(id, g, GestureEdge::Instant);
}

/// An Instrument track with one clip placed at beat 0 and pinned `length` beats long.
fn clip_ending_at(app: &mut SlimphonicApp, length: f32) -> usize {
    let other = app.add_empty_instrument_track();
    let clip = app.create_kept_midi_clip(Some(other));
    app.create_midi_instance(other, clip, 0.0);
    app.tracks[other].midi_instances[0].length = PlacementLength::Pinned(length);
    other
}

fn published(app: &SlimphonicApp, idx: usize) -> Vec<f32> {
    let mut starts: Vec<f32> = app.tracks[idx]
        .track
        .published_curved_notes()
        .iter()
        .map(|n| n.note.start_beat)
        .collect();
    starts.sort_by(f32::total_cmp);
    starts
}

#[test]
fn an_empty_groovebox_track_plays_its_pattern_to_the_end_of_the_last_clips_bar() {
    let (mut app, idx, _) = app_with_groovebox();
    light(&mut app, idx, 0, 0);
    light(&mut app, idx, 0, 14);
    clip_ending_at(&mut app, 5.0);
    app.publish_midi_notes(4.0);
    // The clip ends at beat 5, its bar at 8: the second pass's step 15 (7.5) still sounds.
    assert_eq!(published(&app, idx), vec![0.0, 3.5, 4.0, 7.5]);
}

#[test]
fn a_groovebox_with_a_clip_on_its_lane_plays_only_its_clips() {
    let (mut app, idx, id) = app_with_groovebox();
    light(&mut app, idx, 0, 4);
    clip_ending_at(&mut app, 16.0);
    app.bake_groovebox(id);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![1.0], "the baked pass, no tiling");
}

#[test]
fn a_clip_on_a_parent_group_counts_as_midi_on_the_groovebox() {
    let (mut app, idx, id) = app_with_groovebox();
    light(&mut app, idx, 0, 0);
    clip_ending_at(&mut app, 16.0);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx).len(), 4, "alone, it tiles the song");
    let other = app.add_empty_instrument_track();
    let group = app.group_tracks(&[id, app.tracks[other].id]).unwrap();
    let group_idx = app.tracks.iter().position(|t| t.id == group).unwrap();
    let clip = app.create_kept_midi_clip(Some(group_idx));
    app.create_midi_instance(group_idx, clip, 0.0);
    app.publish_midi_notes(4.0);
    assert!(app.song_pattern(id).is_none());
    assert!(
        published(&app, idx).is_empty(),
        "only the Group's (empty) clip"
    );
}

#[test]
fn picking_another_slot_switches_the_song_pattern_at_once() {
    let (mut app, idx, _) = app_with_groovebox();
    light(&mut app, idx, 0, 0);
    light(&mut app, idx, 1, 8);
    clip_ending_at(&mut app, 8.0);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![0.0, 4.0]);
    select(&mut app, idx, 1);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![2.0, 6.0]);
}

#[test]
fn a_groovebox_only_song_plays_one_pattern_pass_and_exports_it() {
    let (mut app, idx, _) = app_with_groovebox();
    light(&mut app, idx, 0, 0);
    assert_eq!(app.song_length_beats(), 4.0);
    assert_eq!(app.loop_length_bars(), 1.0);
    assert_eq!(app.export_context().song_beats, 4.0);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![0.0]);
}

#[test]
fn export_and_freeze_render_the_song_pattern() {
    let (backend, _driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
    let id = app.tracks[idx].id;
    light(&mut app, idx, 0, 0);
    let folder = TestDir::new("slimphonic-song-pattern");
    app.freeze.set_scratch(folder.join("frozen"));
    // The render reads the notes the frame published; the song is not "empty".
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![0.0]);
    app.begin_freeze(&[id], crate::audio::TapPoint::Dry);
    assert!(app.freeze.is_running(), "{:?}", app.status.text());
    let started = std::time::Instant::now();
    while app.freeze.is_running() {
        app.poll_freeze();
        assert!(started.elapsed().as_secs() < 60, "the freeze never ended");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(app.export_context().song_beats > 0.0);
}

#[test]
fn the_window_play_and_the_song_pattern_never_both_sound() {
    let (mut app, idx, id) = app_with_groovebox();
    app.tracks[idx].view.show_editor = true;
    light(&mut app, idx, 0, 0);
    clip_ending_at(&mut app, 8.0);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![0.0, 4.0], "the song pattern");
    app.playhead_beats = 0.0;
    app.toggle_groovebox_play(id);
    app.publish_midi_notes(4.0);
    assert_eq!(published(&app, idx), vec![0.0], "Play's one pass alone");
    app.toggle_groovebox_play(id);
    app.publish_midi_notes(4.0);
    assert_eq!(
        published(&app, idx),
        vec![0.0, 4.0],
        "the song pattern again"
    );
}

#[test]
fn a_meter_change_moves_every_groovebox_length_onto_the_new_meters_list_in_one_undo_step() {
    use crate::midi_generator::groovebox::nearest_length;
    use crate::time_signature::TimeSignature;
    // (old meter, old Length, new meter, Length after)
    let table = [
        ((4, 4), 16, (7, 8), 14),
        ((4, 4), 32, (7, 8), 28),
        (
            (7, 8),
            14,
            (4, 4),
            nearest_length(TimeSignature::COMMON, 14),
        ),
        (
            (4, 4),
            16,
            (3, 4),
            nearest_length(TimeSignature::new(3, 4), 16),
        ),
        ((4, 4), 16, (2, 4), 16),
    ];
    for (old, length, new, expected) in table {
        let (mut app, idx, id) = app_with_groovebox();
        app.set_time_signature(old.0, old.1);
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.length = length;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        app.set_time_signature(new.0, new.1);
        assert_eq!(
            app.tracks[idx].groovebox.as_ref().unwrap().length,
            expected,
            "{old:?} -> {new:?}"
        );
        app.undo();
        assert_eq!((app.time_sig_num, app.time_sig_den), old);
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().length, length);
        app.redo();
        assert_eq!((app.time_sig_num, app.time_sig_den), new);
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().length, expected);
    }
}

/// The pattern is the user's work: an undo or an open that cannot load the Groovebox keeps it
/// on the placeholder, and a save writes it back for the next open to bring to life.
#[test]
fn a_pattern_outlives_an_undo_and_an_open_that_cannot_load_its_groovebox() {
    crate::settings::with_temp_config_home(|| {
        let (mut app, idx, _) = app_with_groovebox();
        light(&mut app, idx, 0, 0);
        app.close_editor();
        let dir = TestDir::new("slimphonic-pattern-without-plugin");
        app.save_project_as(dir.join("song")).expect("saves");
        app.remove_track(idx);
        app.save.safe_mode = true;
        app.undo();
        let track = &app.tracks[0];
        assert!(matches!(track.slot, crate::InstrumentSlot::Missing { .. }));
        assert_eq!(
            track.groovebox.as_ref().unwrap().slots[0].rows[0].steps[0],
            100
        );

        app.status.clear();
        app.open_project_keeping_safe_mode(dir.join("song"))
            .expect("opens");
        let said = app.status.text().unwrap_or_default().to_string();
        assert!(!said.contains("without the Groovebox"), "{said}");
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("saves");
        app.open_project(dir.join("song")).expect("opens");
        let steps = &app.tracks[0].groovebox.as_ref().unwrap().slots[0].rows[0].steps;
        assert_eq!(steps[0], 100);
    });
}
