//! The session marker through real folders: reopening after a crash, the crash-loop guard,
//! the live-marker rules and the refusal. Linux only: a "live" other process is pid 1.

#![cfg(target_os = "linux")]

use crate::app_state::{session_marker, SaveTier, SessionMarker, Stage};
use crate::platform::{os, process};
use crate::SlimphonicApp;
use eframe::egui;
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A temp project folder, removed on drop together with the markers the test left.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_marker_{name}")))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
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
    app.save_project_as(rig.0.to_path_buf())
        .expect("first save");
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
        let old = dead(rig.0.path(), Stage::Open);
        old.write(&sessions()).unwrap();

        let mut app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.path()));
        let status = app.status.text().unwrap().to_string();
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
        assert_eq!(own.project_dir, rig.0.path());
    });
}

#[test]
fn a_live_marker_is_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("live");
        saved_project(&rig);
        let other = live(rig.0.path());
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
            rig.0.path(),
            std::process::id(),
            process::own_start_time(),
            "another boot",
            Stage::Open,
        )
        .write(&sessions())
        .unwrap();

        let app = new_app();
        assert_eq!(app.save.home.saved(), Some(rig.0.path()));
    });
}

#[test]
fn a_reopening_marker_starts_blank_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("loop");
        saved_project(&rig);
        dead(rig.0.path(), Stage::Reopening)
            .write(&sessions())
            .unwrap();

        let app = new_app();
        assert!(app.save.home.is_unsaved());
        let status = app.status.text().unwrap().to_string();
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
        live(rig.0.path()).write(&sessions()).unwrap();

        let mut app = new_app();
        assert!(app.open_project(rig.0.to_path_buf()).is_err());
        app.request_open_project(rig.0.to_path_buf());
        app.run_busy_jobs(&egui::Context::default());
        let status = app.status.text().unwrap().to_string();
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

#[test]
fn a_terminate_request_writes_removes_the_marker_and_closes() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("terminate");
        let mut app = new_app();
        app.save_project_as(rig.0.to_path_buf())
            .expect("first save");
        assert_eq!(marker_files().len(), 1);
        app.project_name = "Changed by the last edit".to_string();
        app.save.marker.terminate_requested = true;

        let ctx = egui::Context::default();
        let output = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            let ctx = &ui.ctx().clone();
            app.handle_terminate_request(ctx);
        });
        let saved = crate::project::read(rig.0.path()).expect("the song reads");
        assert_eq!(saved.project_name, "Changed by the last edit");
        assert!(marker_files().is_empty());
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close)));
    });
}

#[test]
fn a_terminate_signal_ends_the_app_without_a_frame() {
    let ended = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = ended.clone();
    static OWN_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    crate::app_session_marker::raise_terminate(
        &OWN_FLAG,
        std::time::Duration::from_millis(10),
        move || flag.store(true, std::sync::atomic::Ordering::SeqCst),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ended.load(std::sync::atomic::Ordering::SeqCst) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        ended.load(std::sync::atomic::Ordering::SeqCst),
        "no frame was pumped"
    );
}

#[test]
fn a_terminate_request_keeps_an_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let _rig = Rig::new("terminate_unsaved");
        let mut app = new_app();
        app.project_name = "Never saved".to_string();
        app.save.marker.terminate_requested = true;
        app.handle_terminate_request(&egui::Context::default());
        assert!(app.save.home.is_unsaved());
        assert!(crate::project::pieces::is_project_dir(app.save.home.dir()));
        assert!(marker_files().is_empty());
        let _ = std::fs::remove_dir_all(app.save.home.dir());
    });
}

/// A project with one Recording track, a marker of a dead process naming a take file for it,
/// and the take's WAV; returns the track's id.
fn crashed_with_a_take(rig: &Rig, held_by_the_model: bool) -> (u64, PathBuf) {
    let mut app = new_app();
    let idx = app.add_track(crate::InstrumentKind::Recording);
    let track_id = app.tracks[idx].id;
    let project = rig.0.join("project");
    app.save_project_as(project.clone()).expect("save");
    // Where a real take's file sits: inside the project folder.
    std::fs::create_dir_all(project.join("samples")).unwrap();
    let wav = project.join("samples").join("take.wav");
    crate::app_samples::sample_clip_instance_tests::write_test_wav(&wav, 44100, 44100);
    if held_by_the_model {
        app.create_sample_instance(idx, &wav, 3.0);
    }
    app.save_project(SaveTier::Manual).expect("second save");
    app.remove_session_marker();
    let mut crashed = dead(&project, Stage::Open);
    crashed.takes.push(crate::app_state::TakeEntry {
        path: wav.clone(),
        track_id,
        start_beat: 4.0,
        sample_rate: 44100,
        trim_frames: 0,
    });
    crashed.write(&sessions()).unwrap();
    (track_id, wav)
}

#[test]
fn recovery_places_a_take_the_model_does_not_have() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_placed");
        let (track_id, wav) = crashed_with_a_take(&rig, false);
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        assert_eq!(track.sample_instances[0].start_beat, 4.0);
        assert!(app.sample_library.iter().any(|c| c.path == wav));
        let status = app.status.text().unwrap().to_string();
        assert!(status.contains("recovered take take"), "{status}");
    });
}

#[test]
fn recovery_skips_a_take_the_model_already_holds() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_held");
        let (track_id, _) = crashed_with_a_take(&rig, true);
        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1, "no second copy");
        assert_eq!(track.sample_instances[0].start_beat, 3.0);
    });
}

#[test]
fn a_take_interrupted_by_a_crash_is_recovered_from_the_machine_folder() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("take_machine");
        let mut app = new_app();
        let idx = app.add_track(crate::InstrumentKind::Recording);
        let track_id = app.tracks[idx].id;
        let project = rig.0.join("project");
        app.save_project_as(project.clone()).expect("save");
        let takes = crate::project::pieces::machine_folder(&project, app.save.project_id)
            .expect("a state folder")
            .join("takes");
        std::fs::create_dir_all(&takes).unwrap();
        let wav = takes.join("Take 1.wav");
        crate::app_samples::sample_clip_instance_tests::write_test_wav(&wav, 44100, 44100);
        app.remove_session_marker();
        let mut crashed = dead(&project, Stage::Open);
        crashed.takes.push(crate::app_state::TakeEntry {
            path: wav.clone(),
            track_id,
            start_beat: 4.0,
            sample_rate: 44100,
            trim_frames: 0,
        });
        crashed.write(&sessions()).unwrap();

        let app = new_app();
        let track = app.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert_eq!(track.sample_instances.len(), 1);
        let placed = &app.sample_library[0].path;
        assert_eq!(placed.parent(), Some(project.join("samples").as_path()));
        assert!(placed.is_file() && !wav.exists(), "moved, not copied");
        let name = placed.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("Take 1-") && name.ends_with(".wav"),
            "{name}"
        );
    });
}
