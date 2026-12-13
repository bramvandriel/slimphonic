//! Versions on disk through real project folders: when each kind is written, the keep rules and
//! Revert. `SlimphonicApp::save_project_as` makes the folders, as `save_as_tests.rs` does.

use super::app_versions::{names_to_prune, version_name, VersionWhy};
use crate::app_state::{AfterSave, BusyJob, SaveTier};
use crate::{InstrumentKind, SlimphonicApp};
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A project saved in `rig` and opened again, so no version exists and the next write is the
/// session's first.
fn opened_project(rig: &TestDir) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(rig.to_path_buf()).expect("first save");
    std::fs::remove_dir_all(rig.join("versions")).unwrap();
    app.open_project(rig.to_path_buf()).expect("reopens");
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
        let rig = TestDir::new("opened");
        let mut app = opened_project(&rig);
        let before = std::fs::read(rig.join("song.json")).unwrap();
        app.tempo_bpm = 91.0;
        app.save_project(SaveTier::Full).unwrap();
        let names = version_names(rig.path());
        let opened = ending(&names, "-opened");
        assert_eq!(opened.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.join("versions").join(&opened[0]).join("song.json"));
        assert_eq!(kept.unwrap(), before);
        assert_ne!(std::fs::read(rig.join("song.json")).unwrap(), before);
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(
            ending(&version_names(rig.path()), "-opened").len(),
            1,
            "once"
        );
    });
}

#[test]
fn a_manual_save_writes_a_manual_version_after() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("manual");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 93.0;
        app.save_project(SaveTier::Manual).unwrap();
        let names = version_names(rig.path());
        let manual = ending(&names, "-manual");
        assert_eq!(manual.len(), 1, "{names:?}");
        let kept = std::fs::read(rig.join("versions").join(&manual[0]).join("song.json"));
        assert_eq!(kept.unwrap(), std::fs::read(rig.join("song.json")).unwrap());
    });
}

#[test]
fn fifteen_minutes_of_editing_writes_a_timed_version() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("timed");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Full).unwrap();
        assert!(ending(&version_names(rig.path()), "-timed").is_empty());
        // 901 one-second edits.
        for second in 0..901 {
            app.save
                .autosave
                .note_change(1000.0 + f64::from(second), (second as u64, 0));
        }
        app.save_project(SaveTier::Full).unwrap();
        assert_eq!(ending(&version_names(rig.path()), "-timed").len(), 1);
        assert!(
            !app.save.autosave.timed_version_due(),
            "counting starts over"
        );
    });
}

#[test]
fn twelve_timed_versions_leave_three_and_every_manual() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("prune");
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
        let names = version_names(rig.path());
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
        let rig = TestDir::new("revert");
        let mut app = opened_project(&rig);
        app.tempo_bpm = 90.0;
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.tempo_bpm = 140.0;
        app.revert_to(&chosen).unwrap();
        assert_eq!(app.tempo_bpm, 90.0);
        assert_eq!(app.save.home.saved(), Some(rig.path()));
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
        let current = std::fs::read_to_string(manual[0].path.join("song.json")).unwrap();
        assert!(
            current.contains("140"),
            "the state before the revert is kept"
        );
    });
}

#[test]
fn revert_keeps_sample_paths_intact() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("samples");
        let mut app = SlimphonicApp::for_test();
        app.save.samples = crate::project::SamplesChoice::Collect;
        let track = app.add_track(InstrumentKind::Sample);
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav("revert", 44100, 4410);
        app.create_sample_instance(track, &wav, 0.0);
        app.save_project_as(rig.to_path_buf()).expect("first save");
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
            assert!(clip.path.starts_with(rig.path()), "{:?}", clip.path);
        }
    });
}

#[test]
fn a_version_reports_a_missing_companion_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("missing_companion");
        let mut app = opened_project(&rig);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        let mid = std::fs::read_dir(rig.join("clips"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "mid"))
            .expect("the clip's notes");
        std::fs::remove_file(&mid).unwrap();

        app.write_version(VersionWhy::Manual).expect("a version");

        let status = app.status.text().unwrap_or_default().to_string();
        assert!(status.contains("missing"), "{status}");
        assert!(
            status.contains(mid.file_name().unwrap().to_str().unwrap()),
            "{status}"
        );
    });
}

#[test]
fn revert_removes_a_mid_the_version_lacks() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("mid");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        let mids = |dir: &Path| {
            std::fs::read_dir(dir.join("clips"))
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "mid"))
                .count()
        };
        assert_eq!(mids(rig.path()), 1, "the clip wrote its file");
        app.revert_to(&chosen).unwrap();
        assert_eq!(mids(rig.path()), 0);
    });
}

#[test]
fn versions_copy_only_the_projects_own_files() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("own");
        let mut app = opened_project(&rig);
        app.add_midi_clip_at(0, 0.0);
        app.save_project(SaveTier::Full).unwrap();
        std::fs::write(rig.join("clips/leftover.mid.1-2.tmp"), b"x").unwrap();
        std::fs::write(rig.join("master/notes.txt"), b"x").unwrap();
        app.save_project(SaveTier::Manual).unwrap();
        let version = manual_versions(&app).remove(0);
        assert!(!version.path.join("clips/leftover.mid.1-2.tmp").exists());
        assert!(!version.path.join("master/notes.txt").exists());
    });
}

#[test]
fn an_unsaved_projects_versions_go_with_its_hidden_folder_on_save_as() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("not_moved");
        let mut app = SlimphonicApp::for_test();
        app.add_track(InstrumentKind::TriadicSynth);
        app.save_project(SaveTier::Full).unwrap();
        app.write_version_unpruned(VersionWhy::Timed, "20260101-100000")
            .unwrap();
        let hidden = app.save.home.dir().to_path_buf();
        app.save_project_as(rig.join("saved")).unwrap();
        let names = version_names(&rig.join("saved"));
        assert!(
            !names.contains(&"20260101-100000-timed".to_string()),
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
        let rig = TestDir::new("unopenable");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        // A version from before the schema's required `samples_choice`.
        let song = chosen.path.join("song.json");
        let text = std::fs::read_to_string(&song).unwrap();
        std::fs::write(&song, text.replace("samples_choice", "other_field")).unwrap();
        app.tempo_bpm = 140.0;
        app.save_project(SaveTier::Full).unwrap();
        let before = folder_bytes(rig.path());
        let tracks = app.tracks.len();
        let err = app.revert_to(&chosen).unwrap_err();
        assert_eq!(
            err,
            "this version cannot be opened by this build of Slimphonic; nothing was changed"
        );
        assert_eq!(folder_bytes(rig.path()), before, "the folder is untouched");
        assert_eq!((app.tempo_bpm, app.tracks.len()), (140.0, tracks));
        app.open_project(rig.to_path_buf())
            .expect("the project still reopens");
    });
}

#[test]
fn the_save_after_a_revert_writes_song_json_when_the_disk_differs() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("after_revert");
        let mut app = opened_project(&rig);
        app.save_project(SaveTier::Manual).unwrap();
        let chosen = manual_versions(&app).remove(0);
        app.revert_to(&chosen).unwrap();
        let json = rig.join("song.json");
        std::fs::write(&json, b"{}").unwrap();
        app.save_project(SaveTier::Full).unwrap();
        assert!(
            std::fs::read(&json).unwrap().len() > 2,
            "memory was written"
        );
    });
}

/// Runs `job` the way a frame does: queued, then run behind the busy cursor.
fn run_job(app: &mut SlimphonicApp, job: BusyJob) {
    let ctx = crate::fonts::context();
    app.queue_busy_job(job);
    for _ in 0..2 {
        let root = eframe::egui::ViewportId::ROOT;
        crate::app_busy_tests::frame_on(app, &ctx, root, None, Vec::new(), |_| {});
    }
}

fn kept_names(dir: &Path) -> Vec<String> {
    ending(&version_names(dir), "-kept")
}

#[test]
fn kept_versions_are_never_pruned_and_the_other_counts_stay() {
    let names: Vec<String> = (0..9)
        .flat_map(|n| ["kept", "manual"].map(|k| format!("20260101-10000{n}-{k}")))
        .chain((0..4).map(|n| format!("20260101-11000{n}-timed")))
        .collect();
    let dropped = names_to_prune(&names);
    assert_eq!(dropped.len(), 3, "{dropped:?}");
    assert!(dropped.iter().all(|n| !n.ends_with("-kept")), "{dropped:?}");
}

#[test]
fn save_version_keeps_the_one_version_its_save_wrote_and_it_outlives_the_prune() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_version");
        let mut app = opened_project(&rig);
        run_job(
            &mut app,
            BusyJob::Save(AfterSave::KeepVersion("rough mix".into())),
        );
        let kept = kept_names(rig.path());
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(ending(&version_names(rig.path()), "-manual").is_empty());
        assert_eq!(
            version_name(&rig.join("versions").join(&kept[0])).unwrap(),
            "rough mix"
        );
        assert_eq!(app.status.text(), Some("Saved version \"rough mix\""));
        for _ in 0..20 {
            app.save_project(SaveTier::Manual).unwrap();
        }
        assert_eq!(kept_names(rig.path()), kept);
    });
}

#[test]
fn a_never_saved_song_keeps_its_version_when_the_save_as_job_runs() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("save_version_first");
        let mut app = SlimphonicApp::for_test();
        app.save.after_save_as = Some(AfterSave::KeepVersion("first".into()));
        let (samples, format) = Default::default();
        run_job(
            &mut app,
            BusyJob::SaveAs(rig.to_path_buf(), "song".into(), samples, format),
        );
        let kept = kept_names(rig.path());
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(
            version_name(&rig.join("versions").join(&kept[0])).unwrap(),
            "first"
        );
        assert!(app.save.keep_next_version.is_none() && app.save.after_save_as.is_none());
    });
}

#[test]
fn a_name_file_is_read_as_one_short_clean_line() {
    let long = "x".repeat(70);
    let cases: [(Option<&str>, Option<&str>); 6] = [
        (None, None),
        (Some(""), None),
        (Some("a\u{7}b\u{1b}c"), Some("abc")),
        (Some("first\nsecond"), Some("first")),
        (Some(&long), Some(&long[..60])),
        (Some("  spaced  \n"), Some("spaced")),
    ];
    for (file, expected) in cases {
        let rig = TestDir::new("name_file");
        if let Some(text) = file {
            std::fs::write(rig.join("name.txt"), text).unwrap();
        }
        assert_eq!(version_name(rig.path()).as_deref(), expected, "{file:?}");
    }
}

#[test]
fn save_version_is_refused_while_recording_and_for_a_version_naming_a_loose_take() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("keep_refused");
        let mut app = opened_project(&rig);
        app.recording = true;
        app.open_save_version_dialog();
        assert_eq!(app.status.text(), Some("Stop recording first."));
        assert!(app.dialogs.save_version.is_none());
        app.recording = false;
        let version = app.write_version(VersionWhy::Manual).unwrap();
        let takes = crate::project::pieces::machine_folder_or_temp(rig.path(), app.save.project_id)
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        std::fs::write(takes.join("loose_take.wav"), b"x").unwrap();
        std::fs::write(version.join("song.json"), r#"{"take":"loose_take.wav"}"#).unwrap();
        let err = app.keep_version(&version, "no").unwrap_err();
        assert_eq!(
            err,
            "This version uses a recording that is not saved into the song yet"
        );
        assert!(version.is_dir() && !version.join("name.txt").exists());
    });
}
