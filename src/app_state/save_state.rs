//! What the project has saved and whether it differs: the open folder, the saved
//! revision, the dirty flag and the quit/new-after-save questions. Written by
//! `app_project_io.rs`, the edit paths that mark it dirty and `update`'s dirty check.

use std::path::{Path, PathBuf};

/// Where the project lives. A never-saved project has a hidden folder under the state
/// directory (`settings::unsaved_root`): chosen at start, created on disk by the first write
/// into it, deleted by Save As, Quit without saving or New's Don't save, left by a crash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectHome {
    Unsaved(PathBuf),
    Saved(PathBuf),
}

impl ProjectHome {
    /// A fresh hidden folder for a new session (not created until something is written).
    pub(crate) fn new_unsaved() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // A second folder in the same second (File > New, or a test's second app) must not
        // share the first's.
        static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let session = match n {
            0 => std::process::id().to_string(),
            n => format!("{}.{n}", std::process::id()),
        };
        let name = crate::settings::unsaved_folder_name(secs, &session);
        let root = crate::settings::unsaved_root().unwrap_or_else(std::env::temp_dir);
        ProjectHome::Unsaved(root.join(name))
    }

    /// The folder the project's files go in: the user's, or the hidden one.
    pub(crate) fn dir(&self) -> &Path {
        match self {
            ProjectHome::Unsaved(dir) | ProjectHome::Saved(dir) => dir,
        }
    }

    /// The user's folder; `None` for the hidden one, which is not theirs to browse or export to.
    pub(crate) fn saved(&self) -> Option<&Path> {
        match self {
            ProjectHome::Unsaved(_) => None,
            ProjectHome::Saved(dir) => Some(dir),
        }
    }

    pub(crate) fn is_unsaved(&self) -> bool {
        matches!(self, ProjectHome::Unsaved(_))
    }
}

pub(crate) struct SaveState {
    /// The open project folder, or the hidden `Unsaved` one.
    pub(crate) home: ProjectHome,
    /// The Save As the New question opened starts the new project once it saves.
    pub(crate) new_after_save: bool,
    /// The user chose to quit: the next close goes through unasked.
    pub(crate) quit_allowed: bool,
    /// The edit revision and plugin hash at the last save/new/open (see
    /// `differs_from_saved`).
    pub(crate) saved_state: Option<(u64, u64)>,
    /// `ui_time` of the last dirty-flag recomputation — see `update`.
    pub(crate) last_dirty_check: f64,
    pub(crate) dirty: bool,
    /// The main window title last sent (`update`): a viewport command
    /// also requests a repaint, so sending it every frame kept the whole
    /// app repainting at the display's full rate forever.
    pub(crate) sent_window_title: String,
    /// Sample files Clean Up moved into `samples/.cleaned/`; undo moves them back, and
    /// they are deleted when the project closes (`project::purge_cleaned_samples`).
    pub(crate) parked_samples: Vec<crate::project::ParkedSample>,
    /// Hashes of the files the last save wrote: an unchanged one is not written again.
    pub(crate) written: super::WrittenFiles,
}

impl SaveState {
    pub(crate) fn new() -> Self {
        Self {
            home: ProjectHome::new_unsaved(),
            new_after_save: false,
            quit_allowed: false,
            saved_state: None,
            last_dirty_check: f64::NEG_INFINITY,
            dirty: false,
            sent_window_title: String::new(),
            parked_samples: Vec::new(),
            written: super::WrittenFiles::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unsaved_home_is_not_the_users_folder() {
        let home = ProjectHome::Unsaved(PathBuf::from("/tmp/h"));
        assert!(home.is_unsaved() && home.saved().is_none());
        assert_eq!(home.dir(), Path::new("/tmp/h"));
        let saved = ProjectHome::Saved(PathBuf::from("/tmp/x"));
        assert!(!saved.is_unsaved() && saved.saved() == Some(Path::new("/tmp/x")));
        assert_eq!(saved.dir(), Path::new("/tmp/x"));
    }
}
