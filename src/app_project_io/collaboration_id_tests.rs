//! Ids are made once and never renumbered: two sessions adding to one project do not
//! collide, a re-opened project keeps every id, and a project saved before placements and
//! effect slots had ids gets them at load and keeps them from the next save on.

use super::*;
use crate::{AnyPluginInfo, InstrumentKind};
use std::sync::Arc;
use test_tmp::TestDir;

fn gate() -> AnyPluginInfo {
    let gate = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(
        "slimphonic_gate",
        "gate.clap",
    ))
    .expect("the bundled Gate scans")
    .remove(0);
    AnyPluginInfo::from_arc(Arc::new(gate))
}

/// A Bus with a Gate on it and a MIDI clip placed on it.
fn project_with_one_of_each() -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    let bus = app.add_track(InstrumentKind::Bus);
    let chain = app.tracks[bus].track.clone();
    app.add_effect_to_chain(&chain.effects, &gate());
    let clip = app.create_midi_clip(Some(bus));
    app.create_midi_instance(bus, clip, 0.0);
    app
}

/// Track, MIDI clip, placement and effect slot ids of `app`, in that order.
fn all_ids(app: &SlimphonicApp) -> Vec<u64> {
    let mut ids = Vec::new();
    ids.extend(app.tracks.iter().map(|t| t.id));
    ids.extend(app.midi_library.iter().map(|c| c.id));
    for track in &app.tracks {
        ids.extend(track.midi_instances.iter().map(|i| i.id));
        ids.extend(track.track.effects.snapshot().iter().map(|s| s.id));
    }
    ids
}

fn state_files(dir: &Path) -> Vec<String> {
    crate::project::pieces::state_files_in(dir)
        .iter()
        .map(|f| f.display().to_string())
        .collect()
}

fn save(app: &mut SlimphonicApp, dir: &TestDir) {
    app.save_project_as(dir.to_path_buf()).expect("save");
}

fn open_in(app: &mut SlimphonicApp, dir: &TestDir) {
    app.open_project(dir.to_path_buf()).expect("open");
}

#[test]
fn two_sessions_opening_one_project_make_ids_that_differ_from_each_other_and_the_loaded_ones() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("two_sessions");
        let mut first = project_with_one_of_each();
        save(&mut first, &dir);
        let loaded = all_ids(&first);

        crate::app_state::use_random_ids_on_this_thread();
        let mut made = Vec::new();
        for _ in 0..2 {
            let mut session = SlimphonicApp::for_test();
            open_in(&mut session, &dir);
            let bus = session.add_track(InstrumentKind::Bus);
            let chain = session.tracks[bus].track.clone();
            session.add_effect_to_chain(&chain.effects, &gate());
            let clip = session.create_midi_clip(Some(bus));
            session.create_midi_instance(bus, clip, 0.0);
            made.extend(
                all_ids(&session)
                    .into_iter()
                    .filter(|id| !loaded.contains(id)),
            );
        }
        assert_eq!(
            made.len(),
            8,
            "a track, a clip, a placement, an effect each"
        );
        let distinct: std::collections::HashSet<u64> = made.iter().copied().collect();
        assert_eq!(distinct.len(), 8, "{made:?}");
        assert!(made.iter().all(|id| *id != 0 && *id < 1 << 53));
    });
}

#[test]
fn reopening_a_project_in_a_running_session_keeps_every_id_and_state_file_name() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("reopen");
        let mut app = project_with_one_of_each();
        save(&mut app, &dir);
        let ids = all_ids(&app);
        let files = state_files(dir.path());
        assert!(!files.is_empty(), "{files:?}");

        open_in(&mut app, &dir);
        assert_eq!(all_ids(&app), ids);
        save(&mut app, &dir);
        assert_eq!(state_files(dir.path()), files);
    });
}

#[test]
fn placement_and_effect_slot_ids_survive_a_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("save_reopen");
        let mut app = project_with_one_of_each();
        save(&mut app, &dir);
        let mut other = SlimphonicApp::for_test();
        open_in(&mut other, &dir);
        assert_eq!(all_ids(&other), all_ids(&app));
    });
}

/// The one saved track's Sound and Lane.
fn saved_track(dir: &Path) -> (project::pieces::Sound, project::pieces::Lane) {
    let saved = project::pieces::read_pieces(dir, &mut LoadWarnings::default()).expect("read");
    let (mut sounds, mut lanes) = (saved.sounds, saved.lanes);
    (sounds.remove(0), lanes.remove(0))
}

/// The song as an older Slimphonic wrote it: no `id` on placements or effect slots.
fn strip_placement_and_slot_ids(dir: &TestDir) {
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(map) => {
                for key in ["midi_instances", "effects"] {
                    if let Some(serde_json::Value::Array(items)) = map.get_mut(key) {
                        for item in items {
                            if let Some(o) = item.as_object_mut() {
                                o.remove("id");
                            }
                        }
                    }
                }
                map.values_mut().for_each(strip);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    project::edit_every_piece(dir.path(), strip);
}

#[test]
fn a_project_saved_before_placement_and_slot_ids_loads_clean_and_gets_them_at_the_next_save() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("old_file");
        let mut app = project_with_one_of_each();
        save(&mut app, &dir);
        let before_states = state_files(dir.path());
        strip_placement_and_slot_ids(&dir);
        let (sound, lane) = saved_track(dir.path());
        assert!(sound.effects[0].id.is_none());
        assert!(lane.midi_instances[0].id.is_none());

        let mut old = SlimphonicApp::for_test();
        open_in(&mut old, &dir);
        assert_eq!(old.tracks.len(), 1);
        assert!(!old.differs_from_saved(), "assigned ids are not an edit");
        let slot = old.tracks[0].track.effects.snapshot()[0].clone();
        assert_ne!(slot.id, 0, "an id was assigned");
        assert!(
            slot.save_state(None).is_some(),
            "the plugin state came back"
        );

        save(&mut old, &dir);
        let (sound, lane) = saved_track(dir.path());
        assert_eq!(sound.effects[0].id, Some(slot.id));
        assert_eq!(
            lane.midi_instances[0].id,
            Some(old.tracks[0].midi_instances[0].id)
        );
        assert_eq!(
            state_files(dir.path()),
            before_states,
            "the same files, none left over"
        );
    });
}

#[test]
fn a_track_folder_holding_another_tracks_id_loads_with_one_warning_and_no_second_track() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("duplicate");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        save(&mut app, &dir);
        crate::project::copy_one_track_folder_over_another(dir.path());

        let mut reopened = SlimphonicApp::for_test();
        open_in(&mut reopened, &dir);
        assert_eq!(
            reopened.tracks.len(),
            1,
            "an id is one track, in the pieces"
        );
        let status = reopened.status.text().unwrap_or_default().to_string();
        assert_eq!(status.matches("holds the id").count(), 2, "{status}");
    });
}

#[test]
fn undo_and_redo_of_adding_a_track_a_clip_and_an_effect_restore_the_same_ids() {
    crate::settings::with_temp_config_home(|| {
        let mut app = project_with_one_of_each();
        let with = all_ids(&app);
        let slot = app.tracks[0].track.effects.snapshot()[0].id;
        app.remove_effect(crate::EffectChainId::Track(app.tracks[0].id), slot);
        app.undo();
        assert_eq!(
            all_ids(&app),
            with,
            "undoing a removal brings the same ids back"
        );
        app.remove_track(0);
        app.undo();
        assert_eq!(all_ids(&app), with);
        app.undo();
        app.redo();
        assert_eq!(all_ids(&app), with, "redo of the add keeps the ids");
    });
}

#[test]
fn a_new_track_midi_clip_and_automation_clip_get_small_human_numbers_not_their_ids() {
    crate::settings::with_temp_config_home(|| {
        crate::app_state::use_random_ids_on_this_thread();
        let mut app = SlimphonicApp::for_test();
        let first = app.add_track(InstrumentKind::Bus);
        let second = app.add_track(InstrumentKind::Bus);
        for idx in [first, second] {
            let track = &app.tracks[idx];
            assert!(track.id > 1000, "random ids are large");
            assert!(
                !track.name.contains(&track.id.to_string()),
                "{}",
                track.name
            );
        }
        assert_ne!(app.tracks[first].name, app.tracks[second].name);
        let midi = app.create_midi_clip(Some(first));
        let a = app.push_library_automation_clip(Vec::new(), 4.0);
        let b = app.push_library_automation_clip(Vec::new(), 4.0);
        let name = |id: u64| {
            app.automation_library
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .name
                .clone()
        };
        assert_eq!(
            (name(a).as_str(), name(b).as_str()),
            ("Automation 1", "Automation 2")
        );
        let midi_name = &app.midi_library.iter().find(|c| c.id == midi).unwrap().name;
        assert!(!midi_name.contains(&midi.to_string()), "{midi_name}");
    });
}

#[test]
fn new_open_and_revert_refuse_while_a_take_records_so_it_is_never_placed_on_the_next_song() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("recording_blocks");
        let mut app = project_with_one_of_each();
        save(&mut app, &dir);
        let ids = all_ids(&app);
        app.takes.start_midi_take();

        assert_eq!(
            app.open_project(dir.to_path_buf()),
            Err("Stop recording first.".to_string())
        );
        let version = app.list_versions().remove(0);
        assert!(app.revert_to(&version).is_err());
        app.file_new();
        assert!(!app.dialogs.new_project_dialog_open);
        assert_eq!(all_ids(&app), ids, "the song being left is untouched");

        // Record armed, playing, no take: it opens with Record off, not said to be a Stop.
        app.takes.midi_takes.clear();
        (app.recording, app.playing) = (true, true);
        app.update_midi_recording();
        open_in(&mut app, &dir);
        assert_eq!(all_ids(&app), ids);
        assert!(!app.recording);
        app.status.clear();
        app.update_midi_recording();
        assert_eq!(app.status.text(), None);
    });
}
