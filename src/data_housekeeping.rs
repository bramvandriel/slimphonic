//! What the app tidies in its own data folder (`settings::data_dir()`) when it closes. It
//! deletes only what it can name: folders an older version created and no code uses any more.

use std::path::{Path, PathBuf};

use crate::SlimphonicApp;

/// Folders directly in the data folder that an earlier version created and nothing reads or
/// writes now; the app removes them on close. To retire a folder, add its name here in the
/// commit that deletes the code that used it. An entry stays for at least a release (a user
/// may skip versions), and a name is never reused for a folder the app does use.
pub(crate) const RETIRED_DATA_DIRS: &[&str] = &["web_sounds"];

/// Removes each `RETIRED_DATA_DIRS` entry that is a directory directly in `data_dir`; a
/// symlink of that name is unlinked, its target left alone. Returns what went. A folder that
/// cannot be removed stays and is left out (the next close tries again); nothing else is
/// touched.
pub(crate) fn remove_retired_dirs(data_dir: &Path) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for name in RETIRED_DATA_DIRS {
        let path = data_dir.join(name);
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        let gone = if meta.file_type().is_symlink() {
            std::fs::remove_file(&path).is_ok()
        } else if meta.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            false
        };
        if gone {
            removed.push(path);
        }
    }
    removed
}

impl SlimphonicApp {
    /// From `on_exit`, which only the process that owns the window reaches (the supervisor, the
    /// plugin sandbox and the web child never build an app); a smoke run leaves the data
    /// folder alone. Synchronous: a folder of tens of megabytes goes in milliseconds.
    pub(crate) fn housekeep_data_dir_on_exit(&self) {
        if cfg!(test) || self.smoke.is_some() {
            return;
        }
        let Some(data_dir) = crate::settings::data_dir() else {
            return;
        };
        let removed = remove_retired_dirs(&data_dir);
        if !removed.is_empty() {
            let names: Vec<_> = removed.iter().map(|p| p.display().to_string()).collect();
            eprintln!(
                "[housekeeping] removed retired folders: {}",
                names.join(", ")
            );
        }
    }
}
