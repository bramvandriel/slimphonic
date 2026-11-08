//! The session marker through real folders: reopening after a crash, the crash-loop guard,
//! the live-marker rules and the refusal. Linux only: a "live" other process is pid 1.

#![cfg(target_os = "linux")]

use crate::app_state::{session_marker, SaveTier, SessionMarker, Stage};
use crate::platform::{os, process};
use crate::SlimphonicApp;
use eframe::egui;
use std::path::{Path, PathBuf};

/// A temp project folder, removed on drop together with the markers the test left.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_marker_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        if let Some(sessions) = crate::settings::sessions_dir() {
            let _ = std::fs::remove_dir_all(sessions);
        }
    }
}

fn sessions() -> PathBuf {
    crate::settings::sessions_dir().expect("inside with_temp_config_home")
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

/// A saved project in `rig`, left by an app that has since gone (its marker removed).
fn saved_project(rig: &Rig) {
    let mut app = new_app();
    app.save_project_as(rig.0.clone()).expect("first save");
    app.remove_session_marker();
}

fn marker(dir: &Path, pid: u32, start: u64, boot: &str, stage: Stage) -> SessionMarker {
    SessionMarker {
        project_dir: dir.to_path_buf(),
        pid,
        process_start: start,
        boot_id: boot.to_string(),
        stage,
        takes: Vec::new(),
    }
}

/// A marker of a process that is gone.
fn dead(dir: &Path, stage: Stage) -> SessionMarker {
    marker(dir, u32::MAX - 1, 1, &os::boot_id(), stage)
}

/// A marker of the machine's first process, which runs for the whole test.
fn live(dir: &Path) -> SessionMarker {
    let start = process::start_time(1).expect("pid 1 has a start time");
    marker(dir, 1, start, &os::boot_id(), Stage::Open)
}

fn marker_files() -> Vec<PathBuf> {
    session_marker::read_all(&sessions())
        .into_iter()
        .map(|(path, _, _)| path)
        .collect()
}

#[test]
fn a_stale_marker_reopens_its_project() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("reopen");
        saved_project(&rig);
        let old = dead(&rig.0, Stage::Open);
        old.write(&sessions()).unwrap();

        let mut app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.as_path()));
        let status = app.status_message.clone().unwrap();
        assert!(status.starts_with("Recovered "), "{status}");
        assert!(status.contains("the last few seconds may be missing"));
        assert!(app.title_suffix().contains("recovered"));
        // Until the first frame completes the crashed session's marker still stands.
        assert!(old.path_in(&sessions()).exists());

        app.session_marker_frame();
        assert_eq!(
            marker_files(),
            vec![session_marker::file_for(&sessions(), std::process::id())]
        );
        let own = session_marker::read_all(&sessions()).remove(0).2;
        assert_eq!(own.stage, Stage::Open);
        assert_eq!(own.project_dir, rig.0);
    });
}

#[test]
fn a_live_marker_is_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("live");
        saved_project(&rig);
        let other = live(&rig.0);
        other.write(&sessions()).unwrap();

        let app = new_app();
        assert_eq!(app.project_name, "Untitled Project");
        assert!(app.save.home.is_unsaved());
        assert_eq!(marker_files(), vec![other.path_in(&sessions())]);
    });
}

#[test]
fn a_different_boot_id_is_stale() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("boot");
        saved_project(&rig);
        // This very process, as it was in another boot.
        marker(
            &rig.0,
            std::process::id(),
            process::own_start_time(),
            "another boot",
            Stage::Open,
        )
        .write(&sessions())
        .unwrap();

        let app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.as_path()));
    });
}

#[test]
fn a_reopening_marker_starts_blank_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("loop");
        saved_project(&rig);
        dead(&rig.0, Stage::Reopening).write(&sessions()).unwrap();

        let app = new_app();
        assert!(app.save.home.is_unsaved());
        let status = app.status_message.clone().unwrap();
        assert!(status.contains("stopped while reopening"), "{status}");
        assert!(status.contains("File > Open Recent"));
        assert!(marker_files().is_empty());
    });
}

#[test]
fn a_second_open_of_a_live_folder_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("refuse");
        saved_project(&rig);
        live(&rig.0).write(&sessions()).unwrap();

        let mut app = new_app();
        assert!(app.open_project(rig.0.clone()).is_err());
        app.request_open_project(rig.0.clone());
        let status = app.status_message.clone().unwrap();
        assert!(
            status.ends_with("is open in another Slimphonic window"),
            "{status}"
        );
        assert!(app.save.home.is_unsaved(), "the blank session stays");
    });
}

#[test]
fn the_marker_appears_with_the_lazy_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("lazy");
        let mut app = new_app();
        assert!(marker_files().is_empty(), "no folder yet, no marker");

        app.save_project(SaveTier::Full).expect("autosave write");
        let found = session_marker::read_all(&sessions());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].2.project_dir, app.save.home.dir());
        assert!(found[0].2.is_live());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

#[test]
fn a_clean_quit_removes_the_marker() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("quit");
        let mut app = new_app();
        app.save_project(SaveTier::Full).expect("autosave write");
        assert_eq!(marker_files().len(), 1);

        app.quit_now(&egui::Context::default());
        assert!(marker_files().is_empty());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}
