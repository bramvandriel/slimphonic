//! A song as per-piece files: saved and reopened equal, a change rewriting only its own
//! piece, deletions staying deleted, half-arrived tracks left out, an older `project.json`
//! folder refused untouched, Save As and versions on the pieces.

use super::*;
use crate::app_state::SaveTier;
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
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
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

/// The piece files (`*.json`) whose bytes differ between two snapshots, by relative name.
fn changed_pieces(
    before: &BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)>,
    after: &BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)>,
) -> Vec<String> {
    after
        .iter()
        .filter(|(name, _)| name.extension().is_some_and(|e| e == "json"))
        .filter(|(name, (bytes, _))| before.get(*name).map(|b| &b.0) != Some(bytes))
        .map(|(name, _)| name.to_string_lossy().into_owned())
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
        let synth = nudge_first_control(&app);
        app.save_project(SaveTier::Manual).expect("save again");
        let after = snapshot(rig.path());
        let changed = changed_pieces(&before, &after);
        let sound = format!("tracks/{synth}/sound.json");
        assert_eq!(changed, [sound]);
        for name in ["song.json", "machine.json", "master/master.json"] {
            assert_eq!(before[Path::new(name)], after[Path::new(name)], "{name}");
        }
    });
}

#[test]
fn soloing_and_scrolling_rewrite_only_machine_json() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("machine");
        let mut app = busy_song();
        app.save_project_as(rig.to_path_buf()).expect("save");
        let before = snapshot(rig.path());
        app.tracks[0].solo = !app.tracks[0].solo;
        app.tracks[1].height.state = HeightState::Expanded;
        app.save_project(SaveTier::Manual).expect("save again");
        assert_eq!(
            changed_pieces(&before, &snapshot(rig.path())),
            ["machine.json"]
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
        assert!(second.join("machine.json").is_file());
    });
}

#[test]
fn a_version_restores_the_pieces() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("version");
        let mut app = busy_song();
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
        app.add_track(InstrumentKind::Bus);
        app.tempo_bpm = 140.0;
        app.save_project(SaveTier::Manual).expect("manual again");
        app.revert_to(&chosen).expect("revert");
        assert_eq!(app.tracks.len(), tracks, "the track added since is gone");
        assert_eq!(app.tempo_bpm, 100.0);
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
