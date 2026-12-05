//! A load that fails after it cleared the session leaves a blank unsaved project, and a Model
//! autosave never names a state file made for another plugin.

use super::*;
use crate::app_state::SaveTier;
use crate::InstrumentKind;
use std::cell::Cell;
use test_tmp::TestDir;

thread_local! {
    static PANIC_AFTER_CLEAR: Cell<bool> = const { Cell::new(false) };
}

/// Called by the apply phase right after it cleared the session; a test arms it to make that
/// phase panic where a malformed project would.
pub(super) fn panic_if_armed() {
    if PANIC_AFTER_CLEAR.get() {
        panic!("armed by a test");
    }
}

/// A temp project folder, removed on drop; it also disarms the panic hook of the apply phase.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_failed_load_{name}")))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        PANIC_AFTER_CLEAR.set(false);
    }
}

fn saved_synth(dir: &Path) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.add_track(InstrumentKind::TriadicSynth);
    app.save_project_as(dir.to_path_buf(), None).expect("save");
    app
}

fn failing_open(app: &mut SlimphonicApp, dir: &Path) {
    PANIC_AFTER_CLEAR.set(true);
    let opened = app.open_project(dir.to_path_buf());
    PANIC_AFTER_CLEAR.set(false);
    assert!(opened.is_err(), "the armed load fails");
}

#[test]
fn a_load_that_panics_after_the_clear_leaves_a_blank_unsaved_project() {
    crate::settings::with_temp_config_home(|| {
        let a = Rig::new("blank_a");
        let b = Rig::new("blank_b");
        let _b_app = saved_synth(b.0.path());
        let mut app = saved_synth(a.0.path());
        failing_open(&mut app, b.0.path());
        assert!(app.tracks.is_empty(), "nothing of A or B is left");
        assert!(app.save.home.is_unsaved(), "tied to no folder");
        assert_eq!(app.project_name, "Untitled Project");
    });
}

#[test]
fn an_unreadable_project_keeps_the_copies_the_open_one_made() {
    crate::settings::with_temp_config_home(|| {
        let a = Rig::new("copies_a");
        let empty = Rig::new("copies_empty");
        let mut app = saved_synth(a.0.path());
        let copies = crate::plugin_files::FileCopies::from([(
            PathBuf::from("/outside/kick.wav"),
            a.0.join("kick.wav"),
        )]);
        app.plugin_file_copies = copies.clone();
        assert!(app.open_project(empty.0.to_path_buf()).is_err());
        assert_eq!(
            app.plugin_file_copies, copies,
            "a refused open changed nothing"
        );
    });
}

#[test]
fn an_unreadable_project_leaves_the_open_one_alone() {
    crate::settings::with_temp_config_home(|| {
        let a = Rig::new("alone_a");
        let empty = Rig::new("alone_empty");
        let mut app = saved_synth(a.0.path());
        assert!(app.open_project(empty.0.to_path_buf()).is_err());
        assert_eq!(app.tracks.len(), 1);
        assert_eq!(app.save.home.saved(), Some(a.0.path()));
    });
}

#[test]
fn autosave_never_writes_a_failed_load_into_the_previous_folder() {
    crate::settings::with_temp_config_home(|| {
        let a = Rig::new("auto_a");
        let b = Rig::new("auto_b");
        let _b_app = saved_synth(b.0.path());
        let mut app = saved_synth(a.0.path());
        let before = std::fs::read(a.0.join("song.json")).unwrap();
        failing_open(&mut app, b.0.path());
        app.add_track(InstrumentKind::TriadicSynth);
        app.ui_time = 100.0;
        let _ = app.save_project(SaveTier::Model);
        assert_eq!(
            std::fs::read(a.0.join("song.json")).unwrap(),
            before,
            "A's song.json is untouched"
        );
    });
}

#[test]
fn a_model_autosave_after_an_instrument_swap_does_not_reuse_the_old_state_file() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("swap");
        let mut app = saved_synth(rig.0.path());
        let state_path = |dir: &std::path::Path| {
            let sound = project::track_piece(dir, 0, project::pieces::sound_file);
            project::read_piece::<project::pieces::Sound>(&sound)
                .instrument
                .state_path()
                .map(str::to_string)
        };
        let old = state_path(rig.0.path()).expect("the synth's state was written");
        let sampler = InstrumentKind::Sampler.bundled_source();
        app.load_instrument_onto_track(0, &sampler, "Sampler", &[], None, None)
            .expect("the swap loads");
        app.save_project(SaveTier::Model).expect("model write");
        let after = state_path(rig.0.path());
        assert_ne!(after.as_deref(), Some(old.as_str()));
    });
}
