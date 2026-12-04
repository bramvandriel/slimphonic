//! A song as per-piece files: saved and reopened equal, a change rewriting only its own
//! piece, deletions staying deleted, half-arrived tracks left out, an older `project.json`
//! folder refused untouched, Save As and versions on the pieces.

use super::*;
use crate::app_state::SaveTier;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, is_project_dir};
use crate::track_layout::{HeightState, TrackHeight};
use crate::InstrumentKind;
use eframe::egui;
use std::collections::BTreeMap;
use test_tmp::TestDir;

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A song with a synth, a Bus with a send into a group, MIDI, sample and automation clips,
/// a solo, a loop range and a changed height.
fn busy_song() -> SlimphonicApp {
    let mut app = new_app();
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let clip = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, clip, 0.0);
    let verb = app.add_track(InstrumentKind::Bus);
    app.tracks[verb].name = "Verb".to_string();
    let verb_id = app.tracks[verb].id;
    app.tracks[synth].route_targets = vec![crate::RouteEdge {
        target: crate::RouteTarget::Track(verb_id),
        gain: 70.0,
    }];
    app.tracks[synth].solo = true;
    app.tracks[verb].height.state = HeightState::Hidden;
    app.tracks[verb].height_before_fold = Some(TrackHeight::STANDARD);
    let auto = app.add_automation_track();
    let knob = app.create_automation_clip(4.0);
    app.create_automation_instance(auto, knob, 0.0);
    let ids = [app.tracks[synth].id, verb_id];
    app.group_tracks(&ids).expect("grouped");
    app.tempo_bpm = 97.0;
    app.song_loop.range = crate::loop_range::LoopRange::new(4.0, 12.0);
    app
}

/// Every file under `dir` but the versions: bytes and modified time.
fn snapshot(dir: &Path) -> Snapshot {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.ends_with("versions") {
                continue;
            }
            if path.is_dir() {
                todo.push(path);
            } else {
                let modified = entry.metadata().unwrap().modified().unwrap();
                out.insert(
                    path.strip_prefix(dir).unwrap().to_path_buf(),
                    (std::fs::read(&path).unwrap(), modified),
                );
            }
        }
    }
    out
}

type Snapshot = BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)>;

/// The files whose bytes or modified time differ between two snapshots (a file written again
/// with the same bytes counts), by relative name.
fn changed_files(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let all: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
    all.into_iter()
        .filter(|name| before.get(*name) != after.get(*name))
        .map(|name| name.to_string_lossy().into_owned())
        .collect()
}

/// Moves the first control of the synth and returns the synth's track id.
fn nudge_first_control(app: &SlimphonicApp) -> u64 {
    let synth = app
        .tracks
        .iter()
        .find(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_)))
        .expect("a plugin instrument");
    let crate::InstrumentSlot::Plugin(handle) = &synth.slot else {
        unreachable!()
    };
    let control = &handle.controls[0];
    let (min, max) = (control.min(), control.max());
    let now = control.value.get();
    control.value.set(if now - min < (max - min) * 0.5 {
        max
    } else {
        min
    });
    synth.id
}

fn track_ids(dir: &Path) -> Vec<u64> {
    let mut ids: Vec<u64> = std::fs::read_dir(dir.join("tracks"))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_song_saved_and_reopened_is_equal() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("equal_a"), TestDir::new("equal_b"));
        let mut app = busy_song();
        app.save_project_as(first.to_path_buf()).expect("save");
        let saved = crate::project::read_json(first.path());
        assert!(saved["tracks"].as_array().unwrap().len() >= 4);
        assert_eq!(saved["loop_range"]["start"], 4.0);

        let mut reopened = new_app();
        reopened.open_project(first.to_path_buf()).expect("open");
        assert_eq!(reopened.status.text(), Some("Project ready."));
        assert_eq!(reopened.tracks.len(), app.tracks.len());
        assert_eq!(reopened.tempo_bpm, 97.0);
        assert!(reopened.tracks.iter().any(|t| t.solo));
        reopened
            .save_project_as(second.to_path_buf())
            .expect("save again");
        // The name is the folder's, so the copy's differs.
        let mut again = crate::project::read_json(second.path());
        again["project_name"] = saved["project_name"].clone();
        assert_eq!(saved, again);
    });
}

#[test]
fn a_knob_move_rewrites_one_sound_piece_and_nothing_else() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("knob");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let before = snapshot(rig.path());
        // A mixer knob of a track with no plugin of its own.
        let bus = app.tracks.iter().find(|t| t.name == "Verb").expect("a bus");
        bus.track.set_output_gain(bus.track.output_gain() * 0.5);
        let sound = format!("tracks/{}/sound.json", bus.id);
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(changed_files(&before, &snapshot(rig.path())), [sound]);
    });
}

#[test]
fn a_plugin_knob_move_rewrites_its_sound_piece_and_its_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("plugin_knob");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        // A version would keep the old state file.
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        let before = snapshot(rig.path());
        let synth = nudge_first_control(&app);
        app.save_project(SaveTier::Manual).expect("save again");
        let changed = changed_files(&before, &snapshot(rig.path()));
        let folder = format!("tracks/{synth}/");
        assert!(
            changed.contains(&format!("{folder}sound.json")),
            "{changed:?}"
        );
        let states = changed.iter().filter(|f| f.ends_with("state")).count();
        assert_eq!(
            states, 2,
            "the old state file goes, a new one comes: {changed:?}"
        );
        assert_eq!(changed.len(), 3, "{changed:?}");
    });
}

#[test]
fn soloing_and_scrolling_write_nothing_into_the_song_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let before = snapshot(rig.path());
        let side = side_file(&app, rig.path());
        let side_before = std::fs::read(&side).expect("the side file is written");
        app.tracks[0].solo = !app.tracks[0].solo;
        app.tracks[1].height.state = HeightState::Expanded;
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(
            changed_files(&before, &snapshot(rig.path())),
            [] as [&str; 0]
        );
        assert_ne!(
            std::fs::read(&side).unwrap(),
            side_before,
            "the side file took it"
        );
    });
}

/// The side file of the song `app` has open in `dir`.
fn side_file(app: &SlimphonicApp, dir: &Path) -> PathBuf {
    pieces::machine_file(dir, app.save.project_id).expect("a state folder")
}

#[test]
fn the_per_machine_data_survives_a_reopen() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_reopen");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.tracks[1].solo = true;
        app.song_loop.range = crate::loop_range::LoopRange::new(2.0, 6.0);
        app.save_project(SaveTier::Manual).expect("save again");
        let reopened = open(&rig);
        assert!(reopened.tracks[1].solo);
        assert_eq!(
            reopened.song_loop.range,
            crate::loop_range::LoopRange::new(2.0, 6.0)
        );
        assert_eq!(reopened.tracks[2].height.state, app.tracks[2].height.state);
    });
}

#[test]
fn a_folder_copied_by_hand_does_not_share_the_side_file() {
    crate::settings::with_temp_config_home(|| {
        let (rig, copy) = (TestDir::new("machine_orig"), TestDir::new("machine_copy"));
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.tracks[0].solo = true;
        app.save_project(SaveTier::Manual).expect("save again");
        for file in pieces::song_files(rig.path(), &mut LoadWarnings::default()) {
            let to = copy.join(&file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(rig.join(&file), to).unwrap();
        }
        let id = app.save.project_id;
        assert_eq!(
            crate::project::read_song(copy.path()).unwrap().project_id,
            id
        );
        assert_ne!(
            pieces::machine_file(copy.path(), id),
            pieces::machine_file(rig.path(), id)
        );
        let opened = open(&copy);
        assert!(
            opened.tracks.iter().all(|t| !t.solo),
            "the copy starts at defaults"
        );
        assert!(open(&rig).tracks.iter().any(|t| t.solo));
    });
}

#[test]
fn save_as_carries_the_per_machine_data_to_the_new_folder() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("machine_a"), TestDir::new("machine_b"));
        let mut app = busy_song();
        app.save_project_as(first.to_path_buf()).expect("save");
        app.save_project_as(second.to_path_buf()).expect("save as");
        assert_ne!(
            side_file(&app, second.path()),
            pieces::machine_file(first.path(), app.save.project_id).unwrap()
        );
        assert!(side_file(&app, second.path()).is_file());
        assert!(
            open(&second).tracks.iter().any(|t| t.solo),
            "the solo came along"
        );
    });
}

#[test]
fn a_damaged_side_file_gives_defaults_and_one_warning() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_damaged");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        std::fs::write(side_file(&app, rig.path()), b"{ not json").unwrap();
        let mut warnings = LoadWarnings::default();
        let read = pieces::read_pieces(rig.path(), &mut warnings).expect("the song reads");
        assert!(read.machine.tracks.is_empty());
        assert_eq!(warnings.into_list().len(), 1);
        // Missing is not damaged.
        std::fs::remove_file(side_file(&app, rig.path())).unwrap();
        let mut warnings = LoadWarnings::default();
        pieces::read_pieces(rig.path(), &mut warnings).expect("the song reads");
        assert!(warnings.into_list().is_empty());
    });
}

#[test]
fn a_machine_json_in_the_song_folder_is_ignored() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_ignored");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let stray = rig.join("machine.json");
        std::fs::write(&stray, b"{ not json").unwrap();
        let mut warnings = LoadWarnings::default();
        let read = pieces::read_pieces(rig.path(), &mut warnings).expect("the song reads");
        assert!(warnings.into_list().is_empty(), "never read");
        assert!(!read.machine.tracks.is_empty());
        assert!(
            !pieces::song_files(rig.path(), &mut LoadWarnings::default())
                .contains(&PathBuf::from("machine.json"))
        );
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(
            std::fs::read(&stray).unwrap(),
            b"{ not json",
            "never deleted"
        );
    });
}

#[test]
fn a_version_holds_no_per_machine_data() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_version");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a manual version");
        assert!(!chosen.path.join("machine.json").exists());
        // The view and solo of now stay through a revert; a track that comes back starts at defaults.
        app.tracks[1].solo = true;
        app.save_project(SaveTier::Manual).expect("save solo");
        app.revert_to(&chosen).expect("revert");
        assert!(
            app.tracks[1].solo,
            "the side file is what this machine holds"
        );
    });
}

#[test]
fn the_side_file_drops_entries_of_tracks_that_are_gone() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_gone");
        let (mut app, ids) = three_buses(&rig);
        let ids_in = |app: &SlimphonicApp| -> Vec<u64> {
            let bytes = std::fs::read(side_file(app, rig.path())).unwrap();
            let envelope =
                pieces::decode::<pieces::Machine>("side", &bytes, &mut LoadWarnings::default());
            envelope
                .unwrap()
                .piece
                .tracks
                .iter()
                .map(|t| t.id)
                .collect()
        };
        assert!(ids_in(&app).contains(&ids[1]));
        app.delete_tracks(&[ids[1]], false);
        app.save_project(SaveTier::Manual).expect("save");
        let left = ids_in(&app);
        assert!(!left.contains(&ids[1]) && left.contains(&ids[0]));
    });
}

#[test]
fn a_failed_revert_does_not_leave_the_versions_extra_tracks_behind() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert_extra");
        let (mut app, ids) = three_buses(&rig);
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a version");
        // The session drops the second and third tracks; the version still has them.
        app.delete_tracks(&[ids[1], ids[2]], false);
        app.save_project(SaveTier::Manual).expect("save without it");
        // The copy writes the second track's folder, then fails on the third's.
        let blocked = rig.join(format!("tracks/{}", ids[2]));
        std::fs::remove_dir_all(&blocked).unwrap();
        std::fs::write(&blocked, b"in the way").unwrap();
        assert!(app.revert_to(&chosen).is_err());
        assert!(
            !pieces::is_tombstone(&std::fs::read(rig.join(pieces::sound_file(ids[1]))).unwrap()),
            "copied in before the failure"
        );
        std::fs::remove_file(&blocked).unwrap();
        app.save_project(SaveTier::Manual).expect("save after");
        let reopened = open(&rig);
        assert!(
            reopened.tracks.iter().all(|t| t.id != ids[1]),
            "the version's extra track is not back"
        );
    });
}

#[test]
fn a_folder_with_only_an_old_project_json_is_refused_and_left_untouched() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("old");
        std::fs::write(rig.join("project.json"), br#"{"daw_version": "0.1.0"}"#).unwrap();
        let before = snapshot(rig.path());
        let mut app = new_app();
        let err = app.open_project(rig.to_path_buf()).unwrap_err();
        assert!(
            err.contains("made by an older Slimphonic: this version cannot read it"),
            "{err}"
        );
        assert_eq!(
            pieces::read_pieces(rig.path(), &mut Default::default()).err(),
            Some("made by an older Slimphonic: this version cannot read it".to_string())
        );
        assert_eq!(snapshot(rig.path()), before);
    });
}

#[test]
fn a_deleted_track_stays_deleted_when_its_files_linger() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("deleted");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let gone = app.tracks[1].id;
        let kept = app.tracks.len() - 1;
        app.delete_tracks(&[gone], false);
        assert!(app.tracks.len() <= kept);
        let left = app.tracks.len();
        app.save_project(SaveTier::Manual).expect("save again");
        let sound = std::fs::read_to_string(rig.join(pieces::sound_file(gone))).unwrap();
        assert!(
            sound.contains("\"deleted\": true"),
            "the file lingers as a tombstone"
        );

        let mut reopened = new_app();
        reopened.open_project(rig.to_path_buf()).expect("open");
        assert_eq!(reopened.tracks.len(), left);
        assert!(reopened.tracks.iter().all(|t| t.id != gone));
    });
}

#[test]
fn a_half_arrived_track_does_not_appear() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("half");
        let mut app = new_app();
        app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        app.save_project_as(rig.to_path_buf()).expect("save");
        let ids = track_ids(rig.path());
        std::fs::remove_file(rig.join(pieces::lane_file(ids[0]))).unwrap();
        std::fs::remove_file(rig.join(pieces::sound_file(ids[1]))).unwrap();

        let mut reopened = new_app();
        reopened.open_project(rig.to_path_buf()).expect("open");
        let shown: Vec<u64> = reopened.tracks.iter().map(|t| t.id).collect();
        assert_eq!(shown, [ids[2]], "only the complete track appears");
    });
}

#[test]
fn save_as_gives_the_copy_its_own_project_id() {
    crate::settings::with_temp_config_home(|| {
        let (first, second) = (TestDir::new("id_a"), TestDir::new("id_b"));
        let mut app = busy_song();
        app.save_project_as(first.to_path_buf()).expect("save");
        let id = crate::project::read_song(first.path()).unwrap().project_id;
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(
            crate::project::read_song(first.path()).unwrap().project_id,
            id,
            "a save keeps the id"
        );
        app.save_project_as(second.to_path_buf()).expect("save as");
        let copy = crate::project::read_song(second.path()).unwrap().project_id;
        assert_ne!(copy, id);
    });
}

#[test]
fn a_version_restores_the_pieces() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version");
        let mut app = busy_song();
        let spare = app.add_track(InstrumentKind::Bus);
        let removed = app.tracks[spare].id;
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.tempo_bpm = 100.0;
        app.save_project(SaveTier::Manual).expect("manual");
        let tracks = app.tracks.len();
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a manual version");
        let kept = crate::project::read_json(&chosen.path);
        app.delete_tracks(&[removed], false);
        let added = app.add_track(InstrumentKind::Bus);
        let added = app.tracks[added].id;
        app.tempo_bpm = 140.0;
        app.save_project(SaveTier::Manual).expect("manual again");
        app.revert_to(&chosen).expect("revert");
        assert!(
            app.tracks.iter().any(|t| t.id == removed),
            "the deleted track is back"
        );
        assert!(
            app.tracks.iter().all(|t| t.id != added),
            "the added track is gone"
        );
        assert_eq!(app.tracks.len(), tracks, "the track added since is gone");
        assert_eq!(app.tempo_bpm, 100.0);
        // Per-machine data is not in a version: this machine's side file is not what it was.
        std::fs::remove_file(side_file(&app, rig.path())).unwrap();
        assert_eq!(crate::project::read_json(rig.path()), kept);
    });
}

#[test]
fn is_project_dir_means_song_json() {
    let rig = TestDir::new("is_project");
    assert!(!is_project_dir(rig.path()));
    std::fs::write(rig.join("project.json"), "{}").unwrap();
    assert!(
        !is_project_dir(rig.path()),
        "an old project.json is not one"
    );
    std::fs::write(rig.join("song.json"), "{}").unwrap();
    assert!(is_project_dir(rig.path()));
}

/// A saved song of three Bus tracks with the pieces of the first one's track id, in `rig`.
fn three_buses(rig: &TestDir) -> (SlimphonicApp, Vec<u64>) {
    let mut app = new_app();
    for _ in 0..3 {
        app.add_track(InstrumentKind::Bus);
    }
    app.save_project_as(rig.to_path_buf()).expect("save");
    let ids = track_ids(rig.path());
    (app, ids)
}

fn open(rig: &TestDir) -> SlimphonicApp {
    let mut app = new_app();
    app.open_project(rig.to_path_buf()).expect("open");
    app
}

#[test]
fn a_damaged_lane_survives_a_save_and_the_track_returns_when_it_is_repaired() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("damaged_lane");
        let (_, ids) = three_buses(&rig);
        let lane = rig.join(pieces::lane_file(ids[0]));
        let sound = rig.join(pieces::sound_file(ids[0]));
        let healthy = std::fs::read_to_string(&lane).unwrap();
        std::fs::write(&lane, &healthy[..healthy.len() / 2]).unwrap();
        let sound_before = snapshot(rig.path())[Path::new(&pieces::sound_file(ids[0]))].clone();

        let mut app = open(&rig);
        assert_eq!(app.tracks.len(), 2);
        app.save_project(SaveTier::Manual).expect("save");
        assert_eq!(std::fs::read(&sound).unwrap(), sound_before.0);
        assert_eq!(
            snapshot(rig.path())[Path::new(&pieces::sound_file(ids[0]))],
            sound_before,
            "the healthy half is not even rewritten"
        );
        std::fs::write(&lane, healthy).unwrap();
        assert_eq!(open(&rig).tracks.len(), 3, "repaired, the track is back");
    });
}

#[test]
fn a_track_that_did_not_load_keeps_its_per_machine_entry() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine_entry_kept");
        let (mut app, ids) = three_buses(&rig);
        for track in app.tracks.iter_mut().filter(|t| t.id != ids[2]) {
            track.solo = true;
        }
        app.save_project(SaveTier::Manual).expect("save");
        let id = app.save.project_id;
        let lane = rig.join(pieces::lane_file(ids[0]));
        let healthy = std::fs::read_to_string(&lane).unwrap();
        std::fs::write(&lane, &healthy[..healthy.len() / 2]).unwrap();

        let mut app = open(&rig);
        assert_eq!(app.tracks.len(), 2, "the damaged track did not load");
        // A track the session removes loses its entry; the one that never loaded keeps its own.
        app.delete_tracks(&[ids[1]], false);
        app.save_project(SaveTier::Manual).expect("save");
        let entries = |dir: &Path| -> Vec<u64> {
            pieces::unloaded_machine_tracks(dir, id, &Default::default(), &Default::default())
                .iter()
                .map(|t| t.id)
                .collect()
        };
        let kept = entries(rig.path());
        assert!(kept.contains(&ids[0]), "{kept:?}");
        assert!(!kept.contains(&ids[1]), "{kept:?}");
        std::fs::write(&lane, healthy).unwrap();
        let repaired = open(&rig);
        let track = repaired.tracks.iter().find(|t| t.id == ids[0]).unwrap();
        assert!(track.solo, "solo came back with the track");
    });
}

/// The side file's track entries as JSON, for a test to edit or read.
fn side_tracks(dir: &Path, id: u64) -> (PathBuf, serde_json::Value) {
    let path = pieces::machine_file(dir, id).expect("a state folder");
    let json = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    (path, json)
}

#[test]
fn an_unloaded_tracks_frozen_audio_survives_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("unloaded_frozen");
        let (app, ids) = three_buses(&rig);
        let id = app.save.project_id;
        // This machine froze the first track: its entry names render 3 and the file is there.
        let (path, mut json) = side_tracks(rig.path(), id);
        let entry = json["piece"]["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|t| t["id"] == ids[0])
            .unwrap();
        entry["frozen"] = serde_json::json!({
            "render": 3, "tap": "dry", "start_beat": 0.0, "frames": 1, "sample_rate": 48000,
            "meter_denominator": 4, "song_end_beats": 4.0, "song_end_secs": 2.0, "stale": false
        });
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let frozen = crate::app_freeze::frozen_dir_of(rig.path(), id);
        std::fs::create_dir_all(&frozen).unwrap();
        let render = frozen.join(format!("{}-3.wav", ids[0]));
        std::fs::write(&render, b"render").unwrap();
        let lane = rig.join(pieces::lane_file(ids[0]));
        let healthy = std::fs::read_to_string(&lane).unwrap();
        std::fs::write(&lane, &healthy[..healthy.len() / 2]).unwrap();

        let mut app = open(&rig);
        assert_eq!(app.tracks.len(), 2, "the damaged track did not load");
        app.save_project(SaveTier::Manual).expect("save");
        assert!(render.is_file(), "its render is not swept");
    });
}

#[test]
fn a_side_file_entry_of_a_tombstoned_track_goes() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("entry_tombstoned");
        let (mut app, ids) = three_buses(&rig);
        for track in app.tracks.iter_mut() {
            track.solo = true;
        }
        app.save_project(SaveTier::Manual).expect("save");
        let id = app.save.project_id;
        // Another machine deleted the second track: its Sound piece is a tombstone here.
        let sound = rig.join(pieces::sound_file(ids[1]));
        let tomb = pieces::tombstone(&std::fs::read(&sound).unwrap()).unwrap();
        std::fs::write(&sound, tomb).unwrap();

        let mut app = open(&rig);
        app.save_project(SaveTier::Manual).expect("save");
        let (_, json) = side_tracks(rig.path(), id);
        let listed: Vec<u64> = json["piece"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_u64().unwrap())
            .collect();
        assert!(!listed.contains(&ids[1]), "{listed:?}");
        assert!(
            listed.contains(&ids[0]) && listed.contains(&ids[2]),
            "{listed:?}"
        );
    });
}

#[test]
fn a_half_arrived_track_is_untouched_by_a_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("half_save");
        let (_, ids) = three_buses(&rig);
        std::fs::remove_file(rig.join(pieces::lane_file(ids[0]))).unwrap();
        let before = snapshot(rig.path());

        let mut app = open(&rig);
        app.tempo_bpm = 101.0;
        app.save_project(SaveTier::Manual).expect("save");
        let after = snapshot(rig.path());
        let folder = format!("tracks/{}/", ids[0]);
        for (name, kept) in &before {
            if name.starts_with(&folder) {
                assert_eq!(&after[name], kept, "{name:?}");
            }
        }
        assert!(!rig.join(pieces::lane_file(ids[0])).exists());
    });
}

#[test]
fn a_delete_then_undo_then_save_writes_the_piece_live_again() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("undo_delete");
        let (mut app, ids) = three_buses(&rig);
        app.delete_tracks(&[ids[1]], false);
        app.save_project(SaveTier::Manual).expect("save");
        let sound = rig.join(pieces::sound_file(ids[1]));
        assert!(pieces::is_tombstone(&std::fs::read(&sound).unwrap()));
        app.undo();
        assert_eq!(app.tracks.len(), 3);
        app.save_project(SaveTier::Manual).expect("save again");
        assert!(!pieces::is_tombstone(&std::fs::read(&sound).unwrap()));
        assert_eq!(open(&rig).tracks.len(), 3);
    });
}

#[test]
fn a_tombstone_from_an_earlier_session_stays_deleted_and_is_not_rewritten() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("old_tombstone");
        let (mut app, ids) = three_buses(&rig);
        app.delete_tracks(&[ids[1]], false);
        app.save_project(SaveTier::Manual).expect("save");
        drop(app);
        let before = snapshot(rig.path());

        let mut again = open(&rig);
        assert_eq!(again.tracks.len(), 2);
        again.save_project(SaveTier::Manual).expect("save again");
        let after = snapshot(rig.path());
        let folder = format!("tracks/{}/", ids[1]);
        for (name, kept) in before.iter().filter(|(n, _)| n.starts_with(&folder)) {
            assert_eq!(&after[name], kept, "{name:?} is not rewritten");
        }
        assert_eq!(open(&rig).tracks.len(), 2);
    });
}

#[test]
fn a_deleted_tracks_state_file_is_freed_by_clean_up() {
    let rig = TestDir::new("freed");
    let samples = rig.join("samples");
    std::fs::create_dir_all(&samples).unwrap();
    let (live, gone) = (samples.join("live.wav"), samples.join("gone.wav"));
    for file in [&live, &gone] {
        std::fs::write(file, b"RIFF").unwrap();
    }
    std::fs::write(rig.join("song.json"), "{}").unwrap();
    // Each track's piece lists a content-named state file that names its sample, as a save
    // writes them; the second track is deleted (a tombstone keeps its manifest).
    for (id, name, deleted) in [(1, "live.wav", false), (2, "gone.wav", true)] {
        let dir = rig.join(format!("tracks/{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        let state = format!("{}.clapstate", pieces::sha256_hex(name.as_bytes()));
        std::fs::write(dir.join(&state), format!("sample=samples/{name}")).unwrap();
        let deleted = if deleted { ", \"deleted\": true" } else { "" };
        let sound = format!(
            "{{\"manifest\": {{\"{state}\": \"{}\"}}, \"piece\": {{\"id\": {id}{deleted}}}}}",
            pieces::sha256_hex(name.as_bytes())
        );
        std::fs::write(dir.join("sound.json"), sound).unwrap();
    }
    let left = crate::app_versions::without_files_named_in(
        rig.path(),
        rig.path(),
        vec![live, gone.clone()],
    )
    .expect("reads");
    assert_eq!(left, [gone], "only the deleted track's file is free");
}

#[test]
fn a_failed_save_as_leaves_deletes_still_tombstoned_on_the_next_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_as_fails");
        let (mut app, ids) = three_buses(&rig);
        app.delete_tracks(&[ids[1]], false);
        // A folder that cannot be made: its parent is a file.
        let file = rig.join("a-file");
        std::fs::write(&file, b"x").unwrap();
        assert!(app.save_project_as(file.join("inside")).is_err());

        app.save_project(SaveTier::Manual).expect("save back");

        let sound = rig.join(pieces::sound_file(ids[1]));
        assert!(pieces::is_tombstone(&std::fs::read(&sound).unwrap()));
    });
}

#[test]
fn a_revert_that_fails_half_way_leaves_no_stale_write_cache() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert_fails");
        let (mut app, ids) = three_buses(&rig);
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a version");
        // The copy fails on the second track: a file stands where its folder must go.
        let blocked = rig.join(format!("tracks/{}", ids[1]));
        std::fs::remove_dir_all(&blocked).unwrap();
        std::fs::write(&blocked, b"in the way").unwrap();
        assert!(app.revert_to(&chosen).is_err());
        std::fs::remove_file(&blocked).unwrap();
        app.delete_tracks(&[ids[2]], false);
        app.save_project(SaveTier::Manual).expect("save after");
        for id in &ids[..2] {
            assert!(
                rig.join(pieces::sound_file(*id)).is_file(),
                "{id} was rewritten"
            );
        }
        let sound = rig.join(pieces::sound_file(ids[2]));
        assert!(
            pieces::is_tombstone(&std::fs::read(&sound).unwrap()),
            "a delete after the failed revert is still tombstoned"
        );
    });
}

#[test]
fn a_crash_between_the_notes_and_the_clip_piece_is_reported() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("notes_torn");
        let mut app = new_app();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.create_midi_instance(synth, clip, 0.0);
        app.save_project_as(rig.to_path_buf()).expect("save");
        // The new notes landed; the clip piece naming their hash did not.
        let notes = rig.join(pieces::clip_notes_file(clip));
        let mut bytes = std::fs::read(&notes).unwrap();
        bytes.push(0);
        std::fs::write(&notes, bytes).unwrap();

        let mut reopened = new_app();
        reopened.open_project(rig.to_path_buf()).expect("opens");

        let status = reopened.status.text().unwrap_or_default().to_string();
        assert!(status.contains("interrupted"), "{status}");
        assert!(status.contains(&format!("{clip}.mid")), "{status}");
    });
}

#[test]
fn the_marker_covers_the_note_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("marker_notes");
        let mut app = new_app();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let clip = app.create_midi_clip(Some(synth));
        app.create_midi_instance(synth, clip, 0.0);
        app.save_project_as(rig.to_path_buf()).expect("save");
        // The next save changes only the notes file, and fails right after writing it: the
        // piece naming its hash cannot be written because a folder stands in its place.
        app.midi_library[0]
            .notes_mut()
            .push(crate::midi_clip::MidiNote {
                id: 1,
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 90,
                release_velocity: 64,
                expressions: Vec::new(),
            });
        let piece = rig.join(pieces::clip_file(clip));
        std::fs::remove_file(&piece).unwrap();
        std::fs::create_dir(&piece).unwrap();

        assert!(app.save_project(SaveTier::Manual).is_err());

        assert!(
            rig.join(pieces::SAVING_MARKER).exists(),
            "the save was torn"
        );
    });
}

#[test]
fn an_interrupted_save_is_reported_on_the_next_open() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("torn");
        three_buses(&rig);
        std::fs::write(rig.join(pieces::SAVING_MARKER), b"saving").unwrap();
        let mut app = new_app();
        app.open_project(rig.to_path_buf()).expect("opens as it is");
        assert_eq!(app.tracks.len(), 3);
        let status = app.status.text().unwrap_or_default().to_string();
        assert_eq!(
            status
                .matches("The last save of this song was interrupted")
                .count(),
            1,
            "{status}"
        );
        app.save_project(SaveTier::Manual).expect("save");
        assert!(!rig.join(pieces::SAVING_MARKER).exists());
    });
}

#[test]
fn a_completed_save_leaves_no_marker() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("marker");
        let (mut app, _) = three_buses(&rig);
        assert!(!rig.join(pieces::SAVING_MARKER).exists());
        app.tempo_bpm = 111.0;
        app.save_project(SaveTier::Manual).expect("save");
        assert!(!rig.join(pieces::SAVING_MARKER).exists());
        assert!(!pieces::song_files(rig.path(), &mut Default::default())
            .iter()
            .any(|f| f.ends_with(pieces::SAVING_MARKER)));
    });
}

#[test]
fn an_old_format_folder_can_be_picked_and_gets_the_older_slimphonic_message() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("old_pick");
        std::fs::write(rig.join("project.json"), "{}").unwrap();
        assert!(pieces::looks_like_a_song(rig.path()));
        assert!(!is_project_dir(rig.path()));
        let err = new_app().open_project(rig.to_path_buf()).unwrap_err();
        assert!(err.contains("made by an older Slimphonic"), "{err}");

        let partial = TestDir::new("pieces_only");
        std::fs::create_dir_all(partial.join("tracks/1")).unwrap();
        std::fs::write(partial.join("tracks/1/sound.json"), "{}").unwrap();
        assert!(!pieces::looks_like_a_song(partial.path()));
    });
}

/// The saved song's state files, by path in the song.
fn state_files(dir: &Path) -> Vec<String> {
    pieces::state_files_in(dir)
        .iter()
        .map(|f| f.display().to_string())
        .collect()
}

/// The state files the Sound piece of track `id` names, as written on disk.
fn sound_manifest_on_disk(dir: &Path, id: u64) -> Vec<String> {
    let bytes = std::fs::read(dir.join(pieces::sound_file(id))).unwrap();
    let envelope = pieces::decode_sound(id, &bytes, &mut LoadWarnings::default()).unwrap();
    envelope.manifest.into_keys().collect()
}

#[test]
fn a_state_file_is_named_by_its_content_and_sits_in_its_tracks_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("content_name");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let synth = nudge_first_control(&app);
        let files = state_files(rig.path());
        assert!(!files.is_empty(), "the synth keeps a state");
        for file in &files {
            let name = file.rsplit('/').next().unwrap();
            let hash = name.split('.').next().unwrap();
            assert_eq!(
                hash,
                pieces::sha256_hex(&std::fs::read(rig.join(file)).unwrap())
            );
            assert!(file.starts_with(&format!("tracks/{synth}/")), "{file}");
        }
        let json = crate::project::read_text(rig.path());
        assert!(files.iter().all(|f| json.contains(f.as_str())), "{files:?}");
        assert!(!rig.join("plugins").exists() && !rig.join("midi").exists());
    });
}

#[test]
fn saving_an_unchanged_plugin_writes_no_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("unchanged_state");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let before = snapshot(rig.path());
        app.save_project(SaveTier::Manual).expect("save again");
        let changed = changed_files(&before, &snapshot(rig.path()));
        assert!(!changed.iter().any(|f| f.ends_with("state")), "{changed:?}");
    });
}

#[test]
fn a_changed_plugin_state_adds_a_file_and_the_sound_piece_names_it() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("changed_state");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let old = state_files(rig.path());
        let synth = nudge_first_control(&app);
        app.save_project(SaveTier::Full).expect("save again");
        let new: Vec<String> = state_files(rig.path())
            .into_iter()
            .filter(|f| !old.contains(f))
            .collect();
        assert_eq!(new.len(), 1, "{new:?}");
        let name = new[0].rsplit('/').next().unwrap().to_string();
        assert_eq!(sound_manifest_on_disk(rig.path(), synth), [name]);
    });
}

#[test]
fn a_model_autosave_writes_no_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("model_state");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let old = state_files(rig.path());
        let synth = nudge_first_control(&app);
        app.save_project(SaveTier::Model).expect("model write");
        assert_eq!(state_files(rig.path()), old, "no file added or removed");
        // The Sound still names the file the last full write made.
        assert_eq!(sound_manifest_on_disk(rig.path(), synth).len(), old.len());
    });
}

#[test]
fn the_unused_state_file_is_removed_on_the_next_full_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("unused_state");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        let old = state_files(rig.path());
        nudge_first_control(&app);
        app.save_project(SaveTier::Model).expect("model write");
        assert_eq!(
            state_files(rig.path()),
            old,
            "a Model write cannot tell what is unused"
        );
        app.save_project(SaveTier::Full).expect("full save");
        let now = state_files(rig.path());
        assert_eq!(now.len(), old.len());
        assert!(now.iter().all(|f| !old.contains(f)), "{old:?} -> {now:?}");
    });
}

#[test]
fn a_missing_state_file_warns_once_and_the_plugin_loads_from_params() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("missing_state");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let files = state_files(rig.path());
        assert_eq!(files.len(), 1, "{files:?}");
        std::fs::remove_file(rig.join(&files[0])).unwrap();
        let reopened = open(&rig);
        let msg = reopened.status.text().unwrap_or_default().to_string();
        assert_eq!(msg.matches("saved state file").count(), 1, "{msg:?}");
        assert!(reopened
            .tracks
            .iter()
            .any(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_))));
    });
}

#[test]
fn a_midi_clips_notes_sit_beside_its_piece() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("notes_beside");
        let mut app = busy_song();
        let id = app.create_kept_midi_clip(Some(0));
        app.save_project_as(rig.to_path_buf()).expect("save");
        assert!(rig.join(pieces::clip_file(id)).is_file());
        let notes = rig.join(pieces::clip_notes_file(id));
        assert!(notes.is_file());
        assert!(!rig.join("midi").exists());
        let bytes = std::fs::read(rig.join(pieces::clip_file(id))).unwrap();
        let envelope = pieces::decode_clip(id, &bytes, &mut LoadWarnings::default()).unwrap();
        assert_eq!(
            envelope.manifest.get(&format!("{id}.mid")),
            Some(&pieces::sha256_hex(&std::fs::read(&notes).unwrap()))
        );
        // Rewritten in place when the clip changes.
        let before = std::fs::read(&notes).unwrap();
        app.midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
            .notes
            .push(crate::midi_clip::MidiNote {
                id: 99,
                note: 64,
                start_beat: 1.0,
                length_beats: 1.0,
                velocity: 90,
                release_velocity: 64,
                expressions: Vec::new(),
            });
        app.save_project(SaveTier::Manual).expect("save again");
        assert_ne!(std::fs::read(&notes).unwrap(), before);
    });
}

#[test]
fn a_version_and_a_revert_carry_the_note_files_and_keep_the_state_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_files");
        let mut app = busy_song();
        let id = app.create_kept_midi_clip(Some(0));
        app.save_project_as(rig.to_path_buf()).expect("save");
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app
            .list_versions()
            .into_iter()
            .find(|v| v.why == crate::app_versions::VersionWhy::Manual)
            .expect("a manual version");
        let kept = state_files(rig.path());
        assert!(
            state_files(&chosen.path).is_empty(),
            "a version copies no state file"
        );
        assert!(chosen.path.join(pieces::clip_notes_file(id)).is_file());

        nudge_first_control(&app);
        app.save_project(SaveTier::Full).expect("full save");
        assert_ne!(state_files(rig.path()), kept);
        app.revert_to(&chosen).expect("revert");
        let now = state_files(rig.path());
        assert!(kept.iter().all(|f| now.contains(f)), "{kept:?} in {now:?}");
        assert!(rig.join(pieces::clip_notes_file(id)).is_file());
    });
}

/// The `n`-th plugin instrument's first control.
fn nth_plugin_control(app: &SlimphonicApp, n: usize) -> &crate::effects::EffectControl {
    let mut handles = app.tracks.iter().filter_map(|t| match &t.slot {
        crate::InstrumentSlot::Plugin(handle) => Some(handle),
        _ => None,
    });
    &handles.nth(n).expect("a plugin instrument").controls[0]
}

/// Puts the `n`-th plugin instrument at `fraction` of its first control's range.
fn set_first_control(app: &SlimphonicApp, n: usize, fraction: f32) {
    let control = nth_plugin_control(app, n);
    control
        .value
        .set(control.min() + (control.max() - control.min()) * fraction);
}

fn first_control(app: &SlimphonicApp, n: usize) -> f32 {
    nth_plugin_control(app, n).value.get()
}

/// Every file under `dir` outside `versions/` and `samples/` that is not a state file.
fn piece_file_count(dir: &Path) -> usize {
    snapshot(dir)
        .keys()
        .filter(|f| !f.starts_with("samples") && !f.to_string_lossy().ends_with("state"))
        .count()
}

/// A song with a synth, saved as a folder with its first (Manual) version.
fn saved_synth(rig: &TestDir) -> SlimphonicApp {
    let mut app = busy_song();
    app.save_project_as(rig.to_path_buf()).expect("save");
    app
}

/// A synth and a Bus, neither grouped (the synth can be deleted alone), saved as a folder.
fn saved_lone_synth(rig: &TestDir) -> SlimphonicApp {
    let mut app = new_app();
    app.add_track(InstrumentKind::TriadicSynth);
    app.add_track(InstrumentKind::Bus);
    // An open editor would hold the removal back a frame.
    for track in &mut app.tracks {
        track.view.show_editor = false;
    }
    app.save_project_as(rig.to_path_buf()).expect("save");
    app
}

fn manual_save_with_control(app: &mut SlimphonicApp, synth: usize, fraction: f32) {
    set_first_control(app, synth, fraction);
    app.save_project(SaveTier::Manual).expect("manual save");
}

#[test]
fn a_version_holds_no_state_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_no_state");
        let app = saved_synth(&rig);
        assert!(!state_files(rig.path()).is_empty(), "the song has state");
        let version = app.list_versions().remove(0);
        assert!(
            snapshot(&version.path)
                .keys()
                .all(|f| !f.to_string_lossy().ends_with("state")),
            "no state file in the version"
        );
        assert!(version.path.join("song.json").is_file());
    });
}

#[test]
fn a_state_file_a_version_names_survives_the_next_saves() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_keeps_state");
        let mut app = saved_synth(&rig);
        let first = state_files(rig.path());
        for fraction in [0.2, 0.5, 0.8] {
            manual_save_with_control(&mut app, 0, fraction);
        }
        let now = state_files(rig.path());
        assert!(
            first.iter().all(|f| now.contains(f)),
            "{first:?} in {now:?}"
        );
        assert!(now.len() > first.len(), "the new states were written");
    });
}

#[test]
fn a_state_file_goes_when_the_last_version_naming_it_is_pruned() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_pruned_state");
        let mut app = saved_synth(&rig);
        let first = state_files(rig.path());
        // Nine versions in all; the keep rule holds seven, so the first two go. The control
        // rounds to a whole number and starts at 3: these eight fractions all differ from it
        // and from each other.
        for sixteenths in [1, 3, 7, 9, 11, 13, 15, 16] {
            manual_save_with_control(&mut app, 0, sixteenths as f32 / 16.0);
        }
        assert_eq!(app.list_versions().len(), 7);
        let now = state_files(rig.path());
        assert!(
            first.iter().all(|f| !now.contains(f)),
            "{first:?} in {now:?}"
        );
        assert!(
            now.len() <= 7,
            "at most one state file per kept version: {now:?}"
        );
    });
}

#[test]
fn revert_brings_the_plugin_state_back_without_copying_a_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert_state");
        let mut app = saved_synth(&rig);
        let synth = nudge_first_control(&app);
        let value = first_control(&app, 0);
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app.list_versions().remove(0);
        let named = sound_manifest_on_disk(rig.path(), synth);
        let bytes = std::fs::read(rig.join(format!("tracks/{synth}/{}", named[0]))).unwrap();
        manual_save_with_control(&mut app, 0, 0.37);
        assert_ne!(first_control(&app, 0), value);

        // The save before the Revert may write; the Revert's own copy must not.
        app.save_project(SaveTier::Full).expect("full save");
        let before = snapshot(rig.path());
        app.revert_to(&chosen).expect("revert");
        let changed = changed_files(&before, &snapshot(rig.path()));
        assert!(
            changed.iter().all(|f| !f.ends_with("state")),
            "no state file created or rewritten: {changed:?}"
        );
        assert_eq!(sound_manifest_on_disk(rig.path(), synth), named);
        let file = rig.join(format!("tracks/{synth}/{}", named[0]));
        assert_eq!(std::fs::read(file).unwrap(), bytes, "the version's state");
        assert_eq!(first_control(&app, 0), value, "the reopened plugin");
    });
}

#[test]
fn revert_after_many_edits_restores_every_tracks_state() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert_many");
        let mut app = busy_song();
        app.add_track(InstrumentKind::TriadicSynth);
        let synths = [0, 1];
        app.save_project_as(rig.to_path_buf()).expect("save");
        set_first_control(&app, synths[0], 0.15);
        set_first_control(&app, synths[1], 0.85);
        app.save_project(SaveTier::Manual).expect("manual");
        let chosen = app.list_versions().remove(0);
        let values = |app: &SlimphonicApp| -> Vec<f32> {
            synths.iter().map(|&i| first_control(app, i)).collect()
        };
        let wanted = values(&app);
        for k in 1..=4 {
            set_first_control(&app, synths[0], 0.3 + k as f32 / 20.0);
            set_first_control(&app, synths[1], 0.4 - k as f32 / 20.0);
            app.save_project(SaveTier::Manual).expect("edit");
        }
        app.revert_to(&chosen).expect("revert");
        assert_eq!(values(&app), wanted);
    });
}

#[test]
fn an_unreadable_version_keeps_every_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_unreadable");
        let mut app = saved_synth(&rig);
        let synth = nudge_first_control(&app);
        let junk = |name: &str| {
            rig.join(format!(
                "tracks/{synth}/{}.clapstate",
                pieces::sha256_hex(name.as_bytes())
            ))
        };
        std::fs::write(junk("a"), b"x").unwrap();
        app.save_project(SaveTier::Full).expect("full save");
        assert!(!junk("a").exists(), "an unnamed state file goes");

        let version = app.list_versions().remove(0);
        std::fs::write(version.path.join(pieces::sound_file(synth)), b"{").unwrap();
        std::fs::write(junk("b"), b"x").unwrap();
        app.save_project(SaveTier::Full).expect("full save");
        assert!(junk("b").exists(), "an unreadable version may name it");
    });
}

#[test]
fn a_deleted_tracks_state_files_stay_while_a_version_names_them() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("deleted_state_stays");
        let mut app = saved_lone_synth(&rig);
        let synth = app
            .tracks
            .iter()
            .find(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_)))
            .unwrap()
            .id;
        let files = state_files(rig.path());
        app.delete_tracks(&[synth], false);
        app.save_project(SaveTier::Manual).expect("save");
        assert!(
            rig.join(pieces::sound_file(synth)).is_file(),
            "the tombstone"
        );
        assert!(files.iter().all(|f| rig.join(f).is_file()), "{files:?}");
    });
}

#[test]
fn a_deleted_tracks_state_files_go_when_no_version_names_them() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("deleted_state_goes");
        let mut app = saved_lone_synth(&rig);
        let synth = app
            .tracks
            .iter()
            .find(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_)))
            .unwrap()
            .id;
        let files = state_files(rig.path());
        app.delete_tracks(&[synth], false);
        app.save_project(SaveTier::Manual).expect("save");
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        app.save_project(SaveTier::Full).expect("full save");
        assert!(
            rig.join(pieces::sound_file(synth)).is_file(),
            "the tombstone"
        );
        assert!(files.iter().all(|f| !rig.join(f).exists()), "{files:?}");
    });
}

#[test]
fn save_as_brings_the_state_files_its_versions_name() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_as_states");
        let mut app = new_app();
        app.add_track(InstrumentKind::TriadicSynth);
        set_first_control(&app, 0, 0.1);
        app.save_project(SaveTier::Full).unwrap();
        let old = state_files(app.save.home.dir());
        app.write_version_unpruned(crate::app_versions::VersionWhy::Timed, "20260101-100000")
            .unwrap();
        set_first_control(&app, 0, 0.9);
        app.save_project(SaveTier::Full).unwrap();
        assert!(old.iter().all(|f| app.save.home.dir().join(f).is_file()));
        app.save_project_as(rig.join("saved")).unwrap();
        let now = state_files(&rig.join("saved"));
        assert!(old.iter().all(|f| now.contains(f)), "{old:?} in {now:?}");
        assert!(now.len() > old.len(), "and the live song's own");
    });
}

#[test]
fn a_revert_whose_state_file_is_missing_says_so_and_still_reverts() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("revert_missing_state");
        let mut app = saved_synth(&rig);
        let chosen = app.list_versions().remove(0);
        let lost = state_files(rig.path());
        app.tempo_bpm = 133.0;
        manual_save_with_control(&mut app, 0, 0.77);
        for file in &lost {
            std::fs::remove_file(rig.join(file)).unwrap();
        }
        app.revert_to(&chosen).expect("the revert goes through");
        assert_eq!(app.tempo_bpm, 97.0);
        let status = app.status.text().unwrap_or_default().to_string();
        assert!(status.contains("missing"), "{status}");
    });
}

#[test]
fn a_thousand_edits_leave_a_bounded_file_count() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("thousand_edits");
        let mut app = saved_synth(&rig);
        let slots = state_files(rig.path()).len();
        for k in 0..1000 {
            manual_save_with_control(&mut app, 0, (k % 211) as f32 / 211.0);
        }
        // The song's own state file per slot, and one more per slot for each kept version
        // (7 opened or manual, 3 timed). The clock is not stepped: the bound does not depend on
        // which versions the stamps keep. Without the sweep the count would be in the hundreds.
        let bound = slots * (1 + 10);
        let states = state_files(rig.path()).len();
        assert!(states <= bound, "{states} state files, bound {bound}");
        assert!(piece_file_count(rig.path()) < 40);
    });
}

#[test]
fn a_track_deleted_while_playing_and_undone_keeps_its_state_through_a_prune() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("deleted_undone");
        let mut app = saved_lone_synth(&rig);
        let synth = app
            .tracks
            .iter()
            .find(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_)))
            .unwrap()
            .id;
        let files = state_files(rig.path());
        // While playing the autosave is the Model tier: it tombstones, and names the old files.
        app.delete_tracks(&[synth], false);
        app.save_project(SaveTier::Model).expect("model save");
        // Every version that named the file is pruned.
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        app.undo();
        app.save_project(SaveTier::Model).expect("model save");
        assert!(files.iter().all(|f| rig.join(f).is_file()), "{files:?}");
        let mut reopened = new_app();
        reopened.open_project(rig.to_path_buf()).expect("reopens");
        assert_eq!(sound_manifest_on_disk(rig.path(), synth).len(), files.len());
        app.save_project(SaveTier::Full).expect("full save");
        assert!(files.iter().all(|f| rig.join(f).is_file()), "{files:?}");
    });
}

#[test]
fn a_linked_track_folder_is_never_swept() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("linked_folder");
        let outside = TestDir::new("linked_folder_outside");
        let mut app = saved_lone_synth(&rig);
        let name = format!("{}.clapstate", pieces::sha256_hex(b"outside"));
        std::fs::write(outside.join(&name), b"x").unwrap();
        std::os::unix::fs::symlink(outside.path(), rig.join("tracks/7")).unwrap();
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        app.save_project(SaveTier::Full).expect("full save");
        assert!(outside.join(&name).is_file());
    });
}

#[test]
fn a_track_whose_sound_piece_is_a_link_keeps_its_state_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("linked_piece");
        let outside = TestDir::new("linked_piece_outside");
        let app = saved_lone_synth(&rig);
        let synth = app
            .tracks
            .iter()
            .find(|t| matches!(t.slot, crate::InstrumentSlot::Plugin(_)))
            .unwrap()
            .id;
        let files = state_files(rig.path());
        std::fs::remove_dir_all(rig.join("versions")).unwrap();
        let piece = rig.join(pieces::sound_file(synth));
        std::fs::copy(&piece, outside.join("sound.json")).unwrap();
        std::fs::remove_file(&piece).unwrap();
        std::os::unix::fs::symlink(outside.join("sound.json"), &piece).unwrap();
        let removed =
            crate::app_versions::remove_unused_state(rig.path(), &Default::default(), None);
        assert_eq!(removed, 0);
        assert!(files.iter().all(|f| rig.join(f).is_file()), "{files:?}");
    });
}

#[test]
fn a_save_that_changes_no_plugin_state_reads_no_version() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("no_version_read");
        let mut app = saved_synth(&rig);
        app.save_project(SaveTier::Manual).expect("manual save");
        let reads = || crate::app_versions::PIECE_READS.with(|r| r.get());
        let before = reads();
        app.tempo_bpm = 111.0;
        app.save_project(SaveTier::Full).expect("full save");
        assert_eq!(
            reads(),
            before,
            "nothing unnamed: no piece of any version was read"
        );
        set_first_control(&app, 0, 0.9);
        app.save_project(SaveTier::Full).expect("full save");
        assert!(
            reads() > before,
            "an old state file is checked against the versions"
        );
    });
}

#[test]
fn save_as_keeps_the_old_folder_when_a_version_cannot_be_read() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_as_unreadable");
        let mut app = new_app();
        app.add_track(InstrumentKind::TriadicSynth);
        app.save_project(SaveTier::Full).unwrap();
        let hidden = app.save.home.dir().to_path_buf();
        let version = app
            .write_version_unpruned(crate::app_versions::VersionWhy::Timed, "20260101-100000")
            .unwrap();
        std::fs::write(version.join(pieces::sound_file(0)), b"{").unwrap();
        app.save_project_as(rig.join("saved")).expect("saved");
        assert!(hidden.join("versions").is_dir(), "the old folder stays");
        let status = app.status.text().unwrap_or_default().to_string();
        assert!(status.contains(&hidden.display().to_string()), "{status}");
    });
}

#[test]
fn save_as_keeps_the_old_folder_when_a_state_copy_fails() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_as_copy_fails");
        let mut app = new_app();
        app.add_track(InstrumentKind::TriadicSynth);
        app.save_project(SaveTier::Full).unwrap();
        let hidden = app.save.home.dir().to_path_buf();
        let kept = state_files(&hidden);
        app.write_version_unpruned(crate::app_versions::VersionWhy::Timed, "20260101-100000")
            .unwrap();
        // The new folder has a directory where the state file should land.
        let home = rig.join("saved");
        std::fs::create_dir_all(home.join(&kept[0])).unwrap();
        app.save.home = crate::app_state::ProjectHome::Saved(home);
        assert!(app.move_versions(&hidden).is_err());
        assert!(hidden.join(&kept[0]).is_file());
    });
}

/// A hidden folder with one version, and a Save As home `rig/saved` that is not yet made.
fn hidden_with_one_version(rig: &TestDir) -> (SlimphonicApp, PathBuf, PathBuf) {
    let mut app = new_app();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project(SaveTier::Full).unwrap();
    let hidden = app.save.home.dir().to_path_buf();
    let version = app
        .write_version_unpruned(crate::app_versions::VersionWhy::Timed, "20260101-100000")
        .unwrap();
    let name = version.file_name().unwrap().to_os_string();
    app.save.home = crate::app_state::ProjectHome::Saved(rig.join("saved"));
    (app, hidden, rig.join("saved/versions").join(name))
}

#[test]
fn a_version_that_cannot_be_renamed_is_copied() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_copied");
        let (app, hidden, arrived) = hidden_with_one_version(&rig);
        // A non-empty folder under the version's name fails the rename like another
        // filesystem does (the copy then goes in beside what is there).
        std::fs::create_dir_all(arrived.join("in_the_way")).unwrap();
        app.move_versions(&hidden).expect("copied");
        assert!(arrived.join(pieces::SONG_FILE).is_file());
        assert!(
            !arrived.join("in_the_way").exists(),
            "not merged into what was there"
        );
        assert!(
            hidden.join("versions").read_dir().unwrap().count() > 0,
            "the source stays for the caller to remove"
        );
    });
}

#[test]
fn save_as_keeps_the_old_folder_when_a_version_cannot_be_moved_or_copied() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version_not_moved");
        let (app, hidden, arrived) = hidden_with_one_version(&rig);
        // A file under the version's name fails the rename and the copy.
        std::fs::create_dir_all(arrived.parent().unwrap()).unwrap();
        std::fs::write(&arrived, b"in the way").unwrap();
        assert!(app.move_versions(&hidden).is_err());
        assert!(hidden.join("versions").read_dir().unwrap().count() > 0);
        assert!(arrived.is_file(), "no half folder took the place");
    });
}
