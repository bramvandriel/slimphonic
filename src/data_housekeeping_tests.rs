//! Retired data folders and old staged downloads, in temp folders only (the app-level ones
//! inside `settings::with_temp_config_home`).

use super::data_housekeeping::*;
use crate::SlimphonicApp;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use test_tmp::TestDir;

/// A temp folder, removed on drop.
struct Rig(TestDir);

impl Rig {
    fn new(name: &str) -> Rig {
        Rig(TestDir::new(&format!("slim_housekeeping_{name}")))
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
}

#[test]
fn a_listed_folder_with_nested_files_is_removed() {
    let rig = Rig::new("listed");
    let nested = rig.data().join("web_sounds").join("a").join("b");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("x.wav"), b"x").unwrap();

    let removed = remove_retired_dirs(&rig.data());

    assert_eq!(removed, vec![rig.data().join("web_sounds")]);
    assert!(!rig.data().join("web_sounds").exists());
}

#[test]
fn an_unlisted_folder_and_a_file_named_like_a_listed_one_stay() {
    let rig = Rig::new("unlisted");
    std::fs::create_dir_all(rig.data().join("online")).unwrap();
    std::fs::write(rig.data().join("online").join("login"), b"x").unwrap();
    std::fs::write(rig.data().join("web_sounds"), b"a file").unwrap();

    assert!(remove_retired_dirs(&rig.data()).is_empty());

    assert!(rig.data().join("online").join("login").exists());
    assert_eq!(
        std::fs::read(rig.data().join("web_sounds")).unwrap(),
        b"a file"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_named_like_a_listed_folder_is_unlinked_and_its_target_kept() {
    let rig = Rig::new("symlink");
    let target = rig.0.join("precious");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("keep.wav"), b"x").unwrap();
    std::fs::create_dir_all(rig.data()).unwrap();
    std::os::unix::fs::symlink(&target, rig.data().join("web_sounds")).unwrap();

    let removed = remove_retired_dirs(&rig.data());

    assert_eq!(removed.len(), 1);
    assert!(rig.data().join("web_sounds").symlink_metadata().is_err());
    assert!(target.join("keep.wav").exists());
}

#[test]
fn a_missing_data_folder_is_fine() {
    let rig = Rig::new("missing");
    assert!(remove_retired_dirs(&rig.data().join("nowhere")).is_empty());
}

const DAY: Duration = Duration::from_secs(86_400);

/// `name` under `dir` with `age` since its last change; parents are made.
fn aged_file(dir: &Path, name: &str, age: Duration) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"sound").unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
    path
}

fn canonical(path: &Path) -> PathBuf {
    crate::platform::fs::canonicalize(path).unwrap()
}

#[test]
fn an_old_unused_staged_file_is_removed_with_the_folder_it_leaves_empty() {
    let rig = Rig::new("old_unused");
    let old = aged_file(rig.0.path(), "Pack/loop.wav", 31 * DAY);

    let removed = prune_staged_downloads(rig.0.path(), &HashSet::new(), SystemTime::now());

    assert_eq!(removed, vec![old]);
    assert!(!rig.0.join("Pack").exists());
    assert!(rig.0.exists(), "the staging folder itself stays");
}

#[test]
fn an_old_staged_file_the_open_project_uses_is_kept() {
    let rig = Rig::new("old_used");
    let old = aged_file(rig.0.path(), "loop.wav", 90 * DAY);
    let used = HashSet::from([canonical(&old)]);

    assert!(prune_staged_downloads(rig.0.path(), &used, SystemTime::now()).is_empty());
    assert!(old.exists());
}

#[test]
fn a_new_staged_file_and_one_with_a_future_time_are_kept() {
    let rig = Rig::new("new");
    let new = aged_file(rig.0.path(), "new.wav", 29 * DAY);
    let future = rig.0.join("future.wav");
    std::fs::write(&future, b"x").unwrap();
    let file = std::fs::File::options().write(true).open(&future).unwrap();
    file.set_modified(SystemTime::now() + 40 * DAY).unwrap();

    assert!(prune_staged_downloads(rig.0.path(), &HashSet::new(), SystemTime::now()).is_empty());
    assert!(new.exists() && future.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_symlink_in_the_staging_folder_is_never_followed_out_of_it() {
    let rig = Rig::new("link");
    let outside = aged_file(rig.0.path(), "outside/precious.wav", 90 * DAY);
    let staging = rig.0.join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    std::os::unix::fs::symlink(&outside, staging.join("link.wav")).unwrap();
    std::os::unix::fs::symlink(rig.0.join("outside"), staging.join("dir")).unwrap();

    prune_staged_downloads(&staging, &HashSet::new(), SystemTime::now());

    assert!(outside.exists());
}

/// A hidden folder of an unsaved project under `root` whose project file holds `json`.
fn unsaved_folder(root: &Path, name: &str, json: &str) -> PathBuf {
    let folder = root.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("song.json"), json).unwrap();
    folder
}

#[test]
fn an_old_staged_file_an_unsaved_project_names_is_kept() {
    let rig = Rig::new("unsaved_names");
    let staging = rig.0.join("staging");
    let named = aged_file(&staging, "kept.wav", 60 * DAY);
    let other = aged_file(&staging, "gone.wav", 60 * DAY);
    let root = rig.0.join("unsaved");
    unsaved_folder(
        &root,
        "20261101-100000-1",
        r#"{"clips": ["/x/staging/kept.wav"]}"#,
    );

    let candidates = vec![canonical(&named), canonical(&other)];
    let used = named_by_unsaved_projects(&root, &candidates).unwrap();
    let removed = prune_staged_downloads(&staging, &used, SystemTime::now());

    assert_eq!(removed, vec![other]);
    assert!(named.exists());
}

#[test]
fn an_unreadable_unsaved_project_folder_is_an_error_so_nothing_is_pruned() {
    let rig = Rig::new("unsaved_broken");
    let root = rig.0.join("unsaved");
    unsaved_folder(&root, "20261101-100000-1", "{ half written");

    assert!(named_by_unsaved_projects(&root, &[rig.0.join("a.wav")]).is_err());
}

#[test]
fn no_unsaved_folder_at_all_names_nothing() {
    let rig = Rig::new("unsaved_none");
    let used = named_by_unsaved_projects(&rig.0.join("nowhere"), &[rig.0.join("a.wav")]);
    assert_eq!(used, Ok(HashSet::new()));
}

/// An app whose staging folder is `staging`, and the unsaved root `with_temp_config_home` gives.
fn app_staging_in(staging: &Path) -> SlimphonicApp {
    let app = SlimphonicApp::for_test();
    app.online().project_staging = staging.to_path_buf();
    app
}

#[test]
fn closing_prunes_old_unused_staged_files_only() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("exit_prune");
        let old = aged_file(rig.0.path(), "old.wav", 45 * DAY);
        let kept = aged_file(rig.0.path(), "recent.wav", 2 * DAY);
        let root = crate::settings::unsaved_root().unwrap();
        unsaved_folder(&root, "20261101-100000-1", r#"{"clips": ["other.wav"]}"#);

        app_staging_in(rig.0.path()).prune_staged_downloads_on_exit();

        assert!(!old.exists() && kept.exists());
        std::fs::remove_dir_all(&root).ok();
    });
}

#[test]
fn closing_keeps_the_old_sounds_of_a_staged_instrument_edited_lately() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("exit_instrument");
        let sound = aged_file(rig.0.path(), "a.wav", 45 * DAY);
        std::fs::write(rig.0.join("tone.sfz"), "<region> sample=a.wav").unwrap();
        let root = crate::settings::unsaved_root().unwrap();
        unsaved_folder(&root, "20261101-100000-1", r#"{"clips": ["x/tone.sfz"]}"#);

        app_staging_in(rig.0.path()).prune_staged_downloads_on_exit();

        assert!(sound.exists());
        std::fs::remove_dir_all(&root).ok();
    });
}

#[test]
fn closing_prunes_nothing_when_an_unsaved_project_cannot_be_read() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("exit_unreadable");
        let old = aged_file(rig.0.path(), "old.wav", 45 * DAY);
        let root = crate::settings::unsaved_root().unwrap();
        unsaved_folder(&root, "20261101-100000-1", "{ half written");

        app_staging_in(rig.0.path()).prune_staged_downloads_on_exit();

        assert!(old.exists());
        std::fs::remove_dir_all(&root).ok();
    });
}

#[test]
fn closing_keeps_an_old_staged_file_an_unsaved_project_names() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::new("exit_named");
        let old = aged_file(rig.0.path(), "old.wav", 45 * DAY);
        let root = crate::settings::unsaved_root().unwrap();
        unsaved_folder(
            &root,
            "20261101-100000-1",
            r#"{"clips": ["staging/old.wav"]}"#,
        );

        app_staging_in(rig.0.path()).prune_staged_downloads_on_exit();

        assert!(old.exists());
        std::fs::remove_dir_all(&root).ok();
    });
}
