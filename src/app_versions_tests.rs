//! Versions on disk through real project folders: when each kind is written, the keep rules and
//! Revert. `SlimphonicApp::save_project_as` makes the folders, as `save_as_tests.rs` does.

use super::app_versions::{names_to_prune, VersionWhy};
use crate::app_state::SaveTier;
use crate::{InstrumentKind, SlimphonicApp};
use eframe::egui;
use std::path::{Path, PathBuf};

/// A temp project folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_versions_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A project saved in `rig` and opened again, so no version exists and the next write is the
/// session's first.
fn opened_project(rig: &Rig) -> SlimphonicApp {
    let mut app = new_app();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(rig.0.clone()).expect("first save");
    std::fs::remove_dir_all(rig.0.join("versions")).unwrap();
    app.open_project(rig.0.clone()).expect("reopens");
    app
}

fn manual_versions(app: &SlimphonicApp) -> Vec<crate::app_versions::Version> {
    let all = app.list_versions();
    all.into_iter()
        .filter(|v| v.why == VersionWhy::Manual)
        .collect()
}

fn version_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn ending(names: &[String], suffix: &str) -> Vec<String> {
    names
        .iter()
        .filter(|n| n.ends_with(suffix))
        .cloned()
        .collect()
}

#[test]
fn the_first_autosave_writes_an_opened_version_before_touching_the_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("opened");
        let mut app = opened_project(&rig);
        let before = std::fs::read(rig.0.join("project.json")).unwrap();
        app.tempo_bpm = 91.0;
        app.save_project(SaveTier::Full).unwrap();
        let names = version_names(&rig.0);
        let opened = ending(&names, "-opened");
        assert_eq!(opened.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.0.join("versions").join(&opened[0]).join("project.json"));
        assert_eq!(kept.unwrap(), before);
        assert_ne!(std::fs::read(rig.0.join("project.json")).unwrap(), before);
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(ending(&version_names(&rig.0), "-opened").len(), 1, "once");
    });
}

#[test]
fn a_manual_save_writes_a_manual_version_after() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("manual");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 93.0;
        app.save_project(SaveTier::Manual).unwrap();
        let names = version_names(&rig.0);
        let manual = ending(&names, "-manual");
        assert_eq!(manual.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.0.join("versions").join(&manual[0]).join("project.json"));
        assert_eq!(
            kept.unwrap(),
            std::fs::read(rig.0.join("project.json")).unwrap()
        );
    });
}

#[test]
fn fifteen_minutes_of_editing_writes_a_timed_version() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("timed");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Full).unwrap();
        assert!(ending(&version_names(&rig.0), "-timed").is_empty());
        // 901 one-second edits.
        for second in 0..901 {
            app.save
                .autosave
                .note_change(1000.0 + f64::from(second), (second as u64, 0));
        }
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(ending(&version_names(&rig.0), "-timed").len(), 1);
        assert!(
            !app.save.autosave.timed_version_due(),
            "counting starts over"
        );
    });
}

#[test]
fn twelve_timed_versions_leave_three_and_every_manual() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("prune");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Full).unwrap();
        for n in 0..12 {
            app.write_version_unpruned(VersionWhy::Timed, &format!("20260101-1000{n:02}"))
                .unwrap();
        }
        for n in 0..3 {
            app.write_version_unpruned(VersionWhy::Manual, &format!("20260101-1100{n:02}"))
                .unwrap();
        }
        app.write_version(VersionWhy::Timed).unwrap();
        let names = version_names(&rig.0);
        assert_eq!(ending(&names, "-timed").len(), 3, "{names:?}");
        // The newest timed ones stay.
        assert!(names.iter().any(|n| n.starts_with("20260101-100011-")));
        assert_eq!(ending(&names, "-manual").len(), 3);
        assert_eq!(ending(&names, "-opened").len(), 1);
    });
}

#[test]
fn the_keep_rules_drop_the_oldest_of_a_kind() {
    let names: Vec<String> = (0..9)
        .map(|n| format!("20260101-10000{n}-manual"))
        .chain((0..4).map(|n| format!("20260101-11000{n}-timed")))
        .collect();
    let dropped = names_to_prune(&names);
    assert_eq!(
        dropped,
        vec![
            "20260101-110000-timed".to_string(),
            "20260101-100000-manual".to_string(),
            "20260101-100001-manual".to_string(),
        ]
    );
}

#[test]
fn revert_leaves_a_manual_version_of_the_current_state_and_reloads_the_chosen_one() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("revert");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 90.0;
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 140.0;
        app.revert_to(&chosen).unwrap();
        assert_eq!(app.tempo_bpm, 90.0);
        assert_eq!(app.save.home.saved(), Some(rig.0.as_path()));
        assert_eq!(
            app.status.text(),
            Some(format!("Reverted to {}", chosen.label()).as_str())
        );
        let manual: Vec<_> = app
            .list_versions()
            .into_iter()
            .filter(|v| v.why == VersionWhy::Manual)
            .collect();
        assert_eq!(manual.len(), 2);
        let current = std::fs::read_to_string(manual[0].path.join("project.json")).unwrap();
        assert!(
            current.contains("140"),
            "the state before the revert is kept"
        );
    });
}

#[test]
fn revert_keeps_sample_paths_intact() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("samples");
        let mut app = new_app();
        app.save.samples = crate::project::SamplesChoice::Collect;
        let track = app.add_track(InstrumentKind::Sample);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("revert", 44100, 4410);
        app.create_sample_instance(track, &wav, 0.0);
        app.save_project_as(rig.0.clone()).expect("first save");
        // The project's own copy must carry the clip from here on.
        let _ = std::fs::remove_file(&wav);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 133.0;
        app.save_project(SaveTier::Full).unwrap();
        app.revert_to(&chosen).unwrap();
        assert!(!app.sample_library.is_empty());
        for clip in &app.sample_library {
            assert!(clip.path.is_file(), "{:?} must resolve", clip.path);
            assert!(clip.path.starts_with(&rig.0), "{:?}", clip.path);
        }
    });
}

#[test]
fn revert_removes_a_mid_the_version_lacks() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("mid");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        let mids = |dir: &Path| file_count(&dir.join("midi"));
        assert_eq!(mids(&rig.0), 1, "the clip wrote its file");
        app.revert_to(&chosen).unwrap();
        assert_eq!(mids(&rig.0), 0);
    });
}

#[test]
fn versions_copy_only_the_projects_own_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("own");
        let mut app = opened_project(&rig);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        std::fs::create_dir_all(rig.0.join("plugins")).unwrap();
        std::fs::write(rig.0.join("midi/leftover.mid.1-2.tmp"), b"x").unwrap();
        std::fs::write(rig.0.join("plugins/notes.txt"), b"x").unwrap();
        app.save_project(SaveTier::Manual).unwrap();
        let version = manual_versions(&app).remove(0);
        assert_eq!(
            file_count(&version.path.join("midi")),
            1,
            "the clip file only"
        );
        assert!(!version.path.join("plugins/notes.txt").exists());
    });
}

fn file_count(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .count()
}

#[test]
fn an_unsaved_projects_versions_move_with_save_as() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("move");
        let mut app = new_app();
        app.add_track(InstrumentKind::TriadicSynth);
        app.save_project(SaveTier::Full).unwrap();
        app.write_version_unpruned(VersionWhy::Timed, "20260101-100000")
            .unwrap();
        let hidden = app.save.home.dir().to_path_buf();
        assert!(app.save.home.is_unsaved());
        app.save_project_as(rig.0.join("saved")).unwrap();
        let names = version_names(&rig.0.join("saved"));
        assert!(
            names.contains(&"20260101-100000-timed".to_string()),
            "{names:?}"
        );
        assert!(!hidden.exists(), "the hidden folder is gone");
    });
}

/// Every file under `dir` with its bytes, to compare a folder before and after.
fn folder_bytes(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn revert_refuses_a_version_this_build_cannot_open_and_changes_nothing() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("unopenable");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        // A version from before the schema's required `samples_choice`.
        let path = chosen.path.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("samples_choice");
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        app.tempo_bpm = 140.0;
        app.save_project(SaveTier::Full).unwrap();
        let before = folder_bytes(&rig.0);
        let tracks = app.tracks.len();
        let err = app.revert_to(&chosen).unwrap_err();
        assert_eq!(
            err,
            "this version cannot be opened by this build of Slimphonic; nothing was changed"
        );
        assert_eq!(folder_bytes(&rig.0), before, "the folder is untouched");
        assert_eq!((app.tempo_bpm, app.tracks.len()), (140.0, tracks));
        app.open_project(rig.0.clone())
            .expect("the project still reopens");
    });
}

#[test]
fn the_save_after_a_revert_writes_project_json_when_the_disk_differs() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("after_revert");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.revert_to(&chosen).unwrap();
        let json = rig.0.join("project.json");
        std::fs::write(&json, b"{}").unwrap();
        app.save_project(SaveTier::Full).unwrap();
        assert!(
            std::fs::read(&json).unwrap().len() > 2,
            "memory was written"
        );
    });
}
