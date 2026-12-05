//! The A/B switch's session side: one writer, the key, the fallbacks to the song, never saved
//! and never an undo step. The button's own clicks are in `ui/tracks/central_panel_smoke_tests/
//! ab_button.rs`.

use crate::audio_backend::fake::{FakeBackend, FakeDriver};
use crate::{InstrumentKind, SlimphonicApp};
use eframe::egui;
use test_tmp::TestDir;

/// An app on the fake backend, so the engine's value can be read back. Keep the driver alive.
pub(crate) fn app_with_engine() -> (SlimphonicApp, FakeDriver) {
    // The engine reads id 0 as the song, and a test's ids count from 0.
    crate::app_state::use_random_ids_on_this_thread();
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let app = SlimphonicApp::new(egui::Context::default(), Some(engine), None);
    (app, driver)
}

/// `references` Reference tracks on a new app; their ids.
fn song(references: usize) -> (SlimphonicApp, FakeDriver, Vec<u64>) {
    let (mut app, driver) = app_with_engine();
    let ids = (0..references)
        .map(|_| {
            let idx = app.add_track(InstrumentKind::Reference);
            app.tracks[idx].id
        })
        .collect();
    app.selection = crate::Selection::None;
    (app, driver, ids)
}

fn heard(app: &SlimphonicApp) -> Option<u64> {
    app.audio.as_ref().unwrap().ab_source()
}

/// One frame of the fixed keys with a text field in it (focused on request), `Backquote` pressed.
fn press_key(app: &mut SlimphonicApp, in_text_field: bool) {
    let ctx = egui::Context::default();
    let mut text = String::new();
    for pressed in [false, true] {
        let events = if pressed {
            vec![egui::Event::Key {
                key: egui::Key::Backtick,
                physical_key: Some(egui::Key::Backtick),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        } else {
            Vec::new()
        };
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            if in_text_field {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let field = ui.text_edit_singleline(&mut text);
                    if !pressed {
                        field.request_focus();
                    }
                });
            }
            app.handle_fixed_keys(ctx);
        });
    }
}

/// Selects `id` and lets the per-frame pass see it.
fn select(app: &mut SlimphonicApp, id: u64) {
    app.selection = crate::Selection::single(id);
    app.refresh_track_layout();
}

#[test]
fn the_key_toggles_the_song_and_the_last_selected_reference() {
    let (mut app, _driver, ids) = song(2);
    select(&mut app, ids[1]);
    press_key(&mut app, false);
    assert_eq!(
        (app.tracks_view.ab.listened, heard(&app)),
        (Some(ids[1]), Some(ids[1]))
    );
    press_key(&mut app, false);
    assert_eq!((app.tracks_view.ab.listened, heard(&app)), (None, None));
    select(&mut app, ids[0]);
    press_key(&mut app, false);
    assert_eq!(heard(&app), Some(ids[0]));
    // Selecting another row while listening leaves the listened one; the key goes back to the song.
    select(&mut app, ids[1]);
    assert_eq!(heard(&app), Some(ids[0]));
    press_key(&mut app, false);
    assert_eq!(heard(&app), None);
    press_key(&mut app, false);
    assert_eq!(heard(&app), Some(ids[1]), "the last selected reference");
}

#[test]
fn the_key_does_nothing_in_a_text_field_or_without_a_reference() {
    let (mut app, _driver, _ids) = song(1);
    press_key(&mut app, true);
    assert_eq!(heard(&app), None, "a text field has the keyboard");
    app.finish_remove_track(0);
    assert!(app.tracks.is_empty());
    press_key(&mut app, false);
    assert_eq!(heard(&app), None, "no reference in the song");
    assert_eq!(app.tracks_view.ab.listened, None);
}

#[test]
fn with_one_reference_the_key_needs_no_selection() {
    let (mut app, _driver, ids) = song(1);
    app.add_track(InstrumentKind::Bus);
    app.selection = crate::Selection::None;
    press_key(&mut app, false);
    assert_eq!(heard(&app), Some(ids[0]));
}

#[test]
fn opening_a_project_returns_to_the_song() {
    let dir = TestDir::new("ab_open");
    let (mut app, _driver, ids) = song(1);
    app.save_project_as(dir.to_path_buf(), None).expect("saves");
    app.set_ab(Some(ids[0]));
    assert_eq!(heard(&app), Some(ids[0]));
    app.open_project(dir.to_path_buf()).expect("reopens");
    assert_eq!((app.tracks_view.ab.listened, heard(&app)), (None, None));
    app.set_ab(Some(app.tracks[0].id));
    app.start_blank_project();
    assert_eq!(
        (app.tracks_view.ab.listened, heard(&app)),
        (None, None),
        "a new project"
    );
}

#[test]
fn export_freeze_and_bake_return_to_the_song() {
    let (mut app, _driver, ids) = song(1);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let synth_id = app.tracks[synth].id;
    let clip = app.create_kept_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    let finish = |app: &mut SlimphonicApp| {
        let started = std::time::Instant::now();
        while app.freeze.is_running() {
            app.poll_freeze();
            assert!(started.elapsed().as_secs() < 60, "the run never ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    app.set_ab(Some(ids[0]));
    app.begin_freeze(&[synth_id], crate::audio::TapPoint::Dry);
    assert_eq!(heard(&app), None, "Freeze");
    finish(&mut app);
    app.set_ab(Some(ids[0]));
    app.begin_bake(&[synth_id], crate::audio::TapPoint::Dry);
    assert_eq!(heard(&app), None, "Bake");
    finish(&mut app);
    app.set_ab(Some(ids[0]));
    let info = app.export_context();
    let mut dlg =
        crate::ui::export_ui::ExportDialog::new(&crate::settings::load_export_settings(), &info);
    app.begin_check_from(&mut dlg, &info);
    assert_eq!(heard(&app), None, "Export");
    dlg.clear_check_scratch();
}

#[test]
fn deleting_the_listened_reference_returns_to_the_song_also_through_undo_and_redo() {
    let (mut app, _driver, ids) = song(2);
    app.set_ab(Some(ids[1]));
    app.push_app_undo();
    app.finish_remove_track(1);
    app.refresh_track_layout();
    assert_eq!(
        (app.tracks_view.ab.listened, heard(&app)),
        (None, None),
        "deleted"
    );
    app.undo();
    assert!(
        app.tracks.iter().any(|t| t.id == ids[1]),
        "undo brings it back"
    );
    app.set_ab(Some(ids[1]));
    app.redo();
    app.refresh_track_layout();
    assert!(
        app.tracks.iter().all(|t| t.id != ids[1]),
        "redo removes it again"
    );
    assert_eq!(
        (app.tracks_view.ab.listened, heard(&app)),
        (None, None),
        "redone"
    );
    // A track that stops being a Reference leaves the song too.
    app.set_ab(Some(ids[0]));
    app.tracks[0].kind = crate::TrackKind::Bus;
    app.refresh_track_layout();
    assert_eq!(heard(&app), None);
}

#[test]
fn ab_is_never_saved_and_never_an_undo_step() {
    let dir = TestDir::new("ab_saved");
    let (mut app, _driver, ids) = song(1);
    let (undo, redo) = (app.undo.undo_stack.len(), app.undo.redo_stack.len());
    app.toggle_ab_of(ids[0]);
    app.toggle_ab_of(ids[0]);
    app.toggle_ab_of(ids[0]);
    assert_eq!(
        (app.undo.undo_stack.len(), app.undo.redo_stack.len()),
        (undo, redo)
    );
    app.save_project_as(dir.to_path_buf(), None).expect("saves");
    let (mut again, _driver) = app_with_engine();
    again.open_project(dir.to_path_buf()).expect("reopens");
    assert_eq!((again.tracks_view.ab.listened, heard(&again)), (None, None));
}

#[test]
fn the_key_is_listed_in_the_fixed_keys_table_and_collides_with_none() {
    let rows: Vec<&str> = crate::app_keys::FIXED_KEYS
        .iter()
        .flat_map(|(_, rows)| rows.iter())
        .map(|(keys, _)| *keys)
        .collect();
    assert_eq!(rows.iter().filter(|k| **k == "`").count(), 1, "listed once");
    let mut seen = std::collections::HashSet::new();
    for keys in rows.iter().filter(|k| !k.starts_with('{')) {
        for one in keys.split(" / ") {
            assert!(seen.insert(one), "{one} is bound twice in the fixed keys");
        }
    }
}

#[test]
fn only_a_reference_gets_a_loudness_meter_and_is_charted() {
    let (mut app, _driver, ids) = song(1);
    let plain = app.add_track(InstrumentKind::Sample);
    app.settle_reference_meters();
    let has_meter = |app: &SlimphonicApp, idx: usize| app.tracks[idx].track.has_level_meter();
    let reference = app.tracks.iter().position(|t| t.id == ids[0]).unwrap();
    assert!(has_meter(&app, reference));
    assert!(!has_meter(&app, plain));
    assert_eq!(app.reference_chart_series().len(), 1);
    assert_eq!(app.reference_chart_series()[0].0, ids[0]);
}
