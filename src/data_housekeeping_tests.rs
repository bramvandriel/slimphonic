//! Retired data folders and old staged downloads, in temp folders only.

use super::data_housekeeping::*;
use std::path::PathBuf;

/// A temp folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir =
            std::env::temp_dir().join(format!("slim_housekeeping_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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
