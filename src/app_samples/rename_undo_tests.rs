//! Renaming a sample file or folder as an undo step: undo moves it back on disk and restores
//! the links, redo moves it forward, and a move that cannot be made drops the history.

use super::sample_clip_instance_tests::temp_wav;
use super::*;
use std::path::PathBuf;
use test_tmp::TestDir;

/// The temp project folder and source wav go when the rig drops, even after a failed assert.
pub(super) struct Rig {
    pub(super) app: SlimphonicApp,
    _dir: TestDir,
    pub(super) wav: PathBuf,
    /// The clip's file inside the project's `samples/`.
    pub(super) file: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.wav).ok();
    }
}

/// A saved project whose one sample-track clip lives in `samples/`.
pub(super) fn rig(name: &str) -> Rig {
    let mut app = SlimphonicApp::for_test();
    app.save.samples = crate::project::SamplesChoice::Collect;
    let idx = app.add_track(InstrumentKind::Sample);
    let wav = temp_wav(&format!("rename_undo_{name}"), 44100, 4410);
    app.create_sample_instance(idx, &wav, 0.0);
    let dir = TestDir::new(&format!("slimphonic_rename_undo_{name}"));
    app.save.home = crate::app_state::ProjectHome::Saved(dir.to_path_buf());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save should succeed");
    let file = app.sample_library[0].path.clone();
    app.undo.undo_stack.clear();
    Rig {
        app,
        _dir: dir,
        wav,
        file,
    }
}

fn sibling(path: &std::path::Path, name: &str) -> PathBuf {
    path.parent().unwrap().join(name)
}

/// Puts the clip's file into `samples/drums/`, a folder that may be renamed; returns it.
fn in_a_folder(r: &mut Rig) -> PathBuf {
    let folder = sibling(&r.file, "drums");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join(r.file.file_name().unwrap());
    std::fs::rename(&r.file, &file).unwrap();
    r.app.sample_library[0].path = file.clone();
    r.file = file;
    folder
}

#[test]
fn undo_renames_a_sample_file_back_and_redo_forward() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("file");
        let renamed = sibling(&r.file, "renamed.wav");
        r.app.rename_sample_file(&r.file, "renamed.wav").unwrap();
        assert_eq!(r.app.sample_library[0].path, renamed);

        r.app.undo();
        assert!(r.file.exists() && !renamed.exists());
        assert_eq!(r.app.sample_library[0].path, r.file);

        r.app.redo();
        assert!(renamed.exists() && !r.file.exists());
        assert_eq!(r.app.sample_library[0].path, renamed);
    });
}

#[test]
fn undo_renames_a_folder_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("folder");
        let folder = in_a_folder(&mut r);
        let renamed = r.app.rename_sample_folder(&folder, "moved").unwrap();
        let inside = renamed.join(r.file.file_name().unwrap());
        assert_eq!(r.app.sample_library[0].path, inside);

        r.app.undo();
        assert!(r.file.exists() && !renamed.exists());
        assert_eq!(r.app.sample_library[0].path, r.file);

        r.app.redo();
        assert!(inside.exists() && !folder.exists());
        assert_eq!(r.app.sample_library[0].path, inside);
    });
}

#[test]
fn undo_after_a_rename_and_another_edit_restores_both() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("both");
        let renamed = sibling(&r.file, "renamed.wav");
        r.app.rename_sample_file(&r.file, "renamed.wav").unwrap();
        let tracks = r.app.tracks.len();
        r.app.add_track(InstrumentKind::Sample);

        r.app.undo();
        assert_eq!(r.app.tracks.len(), tracks);
        assert!(
            renamed.exists(),
            "the edit after the rename leaves the file alone"
        );
        r.app.undo();
        assert!(r.file.exists() && !renamed.exists());

        r.app.redo();
        r.app.redo();
        assert_eq!(r.app.tracks.len(), tracks + 1);
        assert!(renamed.exists() && !r.file.exists());
        assert_eq!(r.app.sample_library[0].path, renamed);
    });
}

#[test]
fn a_rename_that_cannot_be_undone_drops_the_history_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("blocked");
        let renamed = sibling(&r.file, "renamed.wav");
        r.app.rename_sample_file(&r.file, "renamed.wav").unwrap();
        std::fs::write(&r.file, b"someone else's file").unwrap();

        r.app.undo();

        assert!(
            r.app.undo.undo_stack.is_empty(),
            "older steps name files that moved"
        );
        assert_eq!(
            r.app.sample_library[0].path, renamed,
            "the state stays as it was"
        );
        assert_eq!(std::fs::read(&r.file).unwrap(), b"someone else's file");
        assert!(renamed.exists());
        assert!(r
            .app
            .status
            .text()
            .unwrap()
            .contains("Undo history cleared"));
    });
}

#[test]
fn a_save_after_undoing_a_rename_names_an_existing_file() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("save");
        r.app.rename_sample_file(&r.file, "renamed.wav").unwrap();
        r.app.undo();

        r.app
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save should succeed");

        assert!(r.app.sample_library.iter().all(|c| c.path.exists()));
        assert!(r.file.exists());
    });
}

#[test]
fn undoing_a_folder_rename_moves_a_library_root_inside_it_back() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("root");
        let folder = in_a_folder(&mut r);
        let root = folder.join("lib");
        std::fs::create_dir(&root).unwrap();
        r.app.sample_libraries = vec![crate::ui::SampleLibrary::new("Lib".into(), root.clone())];
        let renamed = r.app.rename_sample_folder(&folder, "moved").unwrap();
        assert_eq!(r.app.sample_libraries[0].root, renamed.join("lib"));

        r.app.undo();
        assert_eq!(r.app.sample_libraries[0].root, root);

        r.app.redo();
        assert_eq!(r.app.sample_libraries[0].root, renamed.join("lib"));
    });
}

#[test]
fn a_rename_to_a_name_another_system_forbids_is_refused_and_touches_nothing() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("forbidden");
        let folder = r.file.parent().unwrap().to_path_buf();
        for bad in [
            "a:b.wav", "a*b.wav", "a?b.wav", "a\"b.wav", "a<b.wav", "a>b.wav", "a|b.wav", "a.wav.",
            "CON.wav", "NUL",
        ] {
            assert!(
                r.app.rename_sample_file(&r.file, bad).is_err(),
                "file {bad:?}"
            );
        }
        for bad in [
            "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "dir.", "NUL", "con.x",
        ] {
            assert!(
                r.app.rename_sample_folder(&folder, bad).is_err(),
                "folder {bad:?}"
            );
        }
        assert!(r.file.exists() && folder.is_dir());
        assert_eq!(r.app.sample_library[0].path, r.file);
        assert!(
            r.app.undo.undo_stack.is_empty(),
            "a refusal is no undo step"
        );
    });
}

#[test]
fn a_rename_to_an_ordinary_or_non_ascii_name_still_works() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig("ordinary");
        let renamed = sibling(&r.file, "Größe – kick.wav");
        r.app
            .rename_sample_file(&r.file, "Größe – kick.wav")
            .unwrap();
        assert!(renamed.exists() && !r.file.exists());
    });
}
