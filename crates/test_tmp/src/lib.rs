//! A scratch folder for a test that removes itself when dropped, also when
//! the test panics.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty folder under the system temp dir, removed recursively on drop.
pub struct TestDir(PathBuf);

impl TestDir {
    /// `name` only makes the folder recognisable; the pid and a process-wide
    /// counter make it unique.
    pub fn new(name: &str) -> TestDir {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{name}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the test folder");
        TestDir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }

    /// Writes `bytes` to `name` in the folder and returns the path.
    pub fn file(&self, name: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(name);
        std::fs::write(&path, bytes).expect("write the test file");
        path
    }
}

/// Every file under `dir` (relative path) with its bytes and modified time: two snapshots that
/// are equal prove nothing was written, changed or removed in between.
pub fn snapshot(
    dir: &Path,
) -> std::collections::BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut found = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                let bytes = std::fs::read(&path).unwrap_or_default();
                let relative = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
                found.insert(relative, (bytes, modified));
            }
        }
    }
    found
}

/// Lets `&dir` stand where a `&Path` is wanted.
impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_exists_while_held_and_is_gone_after_drop() {
        let dir = TestDir::new("test_tmp_exists");
        let path = dir.path().to_path_buf();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert!(path.join("a.txt").exists());
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn a_snapshot_sees_a_changed_file_and_a_new_one() {
        let dir = TestDir::new("test_tmp_snapshot");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("a.txt"), b"x").unwrap();
        let before = snapshot(dir.path());
        assert_eq!(before.len(), 1);
        assert_eq!(snapshot(dir.path()), before);
        std::fs::write(dir.join("sub").join("a.txt"), b"y").unwrap();
        assert_ne!(snapshot(dir.path()), before);
        std::fs::write(dir.join("b.txt"), b"x").unwrap();
        assert_eq!(snapshot(dir.path()).len(), 2);
    }

    #[test]
    fn two_dirs_with_one_name_differ() {
        let a = TestDir::new("test_tmp_same");
        let b = TestDir::new("test_tmp_same");
        assert_ne!(a.path(), b.path());
    }

    #[test]
    fn a_panicking_test_still_removes_its_folder() {
        let seen = std::sync::Mutex::new(PathBuf::new());
        let result = std::panic::catch_unwind(|| {
            let dir = TestDir::new("test_tmp_panic");
            *seen.lock().unwrap() = dir.path().to_path_buf();
            panic!("a failing test");
        });
        assert!(result.is_err());
        let path = seen.lock().unwrap().clone();
        assert!(!path.as_os_str().is_empty() && !path.exists());
    }
}
