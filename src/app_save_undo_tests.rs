//! Save As and undo through real project folders: an undo step must never name a file a save
//! removed, and a stale sample path costs one warning, not the save.

use crate::app_state::SaveTier;
use crate::{InstrumentKind, SampleLibraryClip, SlimphonicApp};
use eframe::egui;
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

/// A temp folder, removed on drop.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_saveundo_{name}")))
    }
    fn project(&self) -> PathBuf {
        self.0.join("project")
    }
}

fn new_app() -> SlimphonicApp {
    SlimphonicApp::new(egui::Context::default(), None, None)
}

fn add_sample(app: &mut SlimphonicApp, id: u64, path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"RIFF").unwrap();
    app.sample_library.push(SampleLibraryClip {
        id,
        name: format!("clip{id}"),
        path: path.to_path_buf(),
        natural_length_secs: 1.0,
        tempo_bpm: None,
        overview: None,
        color_override: None,
        original_frames: None,
    });
}

#[test]
fn save_as_of_an_unsaved_project_starts_a_fresh_undo_history() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("fresh");
        let mut app = new_app();
        let hidden = app.save.home.dir().to_path_buf();
        add_sample(&mut app, 1, &hidden.join("samples/take.wav"));
        app.push_app_undo();
        app.add_track(InstrumentKind::Bus);
        app.push_app_undo();
        app.add_track(InstrumentKind::Bus);
        app.undo();
        assert!(!app.undo.undo_stack.is_empty() && !app.undo.redo_stack.is_empty());
        app.save_project_as(rig.project(), None).expect("saves");
        assert!(!hidden.exists(), "the hidden folder went");
        assert!(app.undo.undo_stack.is_empty() && app.undo.redo_stack.is_empty());
        app.undo();
        let saved = app.save_project(SaveTier::Manual).expect("still saves");
        assert_eq!(saved, None, "no warning either");
    });
}

#[test]
fn undo_after_a_regular_save_still_saves() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("regular");
        let mut app = new_app();
        let outside = rig.0.join("outside/kick.wav");
        add_sample(&mut app, 1, &outside);
        app.save_project_as(rig.project(), None)
            .expect("first save");
        app.push_app_undo();
        app.add_track(InstrumentKind::Bus);
        assert_eq!(app.save_project(SaveTier::Manual), Ok(None));
        app.undo();
        assert_eq!(app.save_project(SaveTier::Manual), Ok(None));
        assert!(app.sample_library[0].path.is_file());
    });
}

#[test]
fn a_missing_sample_source_skips_one_clip_with_a_warning_not_the_whole_save() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("missing");
        let mut app = new_app();
        app.save.samples = crate::project::SamplesChoice::Collect;
        let good = rig.0.join("outside/good.wav");
        let gone = rig.0.join("outside/gone.wav");
        add_sample(&mut app, 1, &gone);
        add_sample(&mut app, 2, &good);
        std::fs::remove_file(&gone).unwrap();
        let issues = app
            .save_project_as(rig.project(), None)
            .expect("the save goes through");
        assert!(
            issues.is_some_and(|m| m.contains("gone.wav")),
            "one warning"
        );
        assert_eq!(app.sample_library[0].path, gone, "the stale path is kept");
        assert!(
            crate::project::sample_path_for(&rig.project().join("samples"), "good", &good)
                .is_file(),
            "the other clip is copied"
        );
        assert!(rig.project().join("song.json").is_file());
    });
}
