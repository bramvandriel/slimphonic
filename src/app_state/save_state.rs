//! What the project has saved and whether it differs: the open folder, the saved
//! revision, the dirty flag and the quit/new-after-save questions. Written by
//! `app_project_io.rs`, the edit paths that mark it dirty and `update`'s dirty check.

use std::path::{Path, PathBuf};

/// Whether the project has a folder. Unsaved: no folder yet; the next unit gives it one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectHome {
    Unsaved,
    Saved(PathBuf),
}

impl ProjectHome {
    /// The project folder, if it has one.
    pub(crate) fn dir(&self) -> Option<&Path> {
        match self {
            ProjectHome::Unsaved => None,
            ProjectHome::Saved(dir) => Some(dir),
        }
    }

    pub(crate) fn is_unsaved(&self) -> bool {
        matches!(self, ProjectHome::Unsaved)
    }
}

pub(crate) struct SaveState {
    /// The open project folder, or `Unsaved`.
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
            home: ProjectHome::Unsaved,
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
    fn an_unsaved_home_has_no_dir() {
        let home = ProjectHome::Unsaved;
        assert!(home.is_unsaved() && home.dir().is_none());
        let saved = ProjectHome::Saved(PathBuf::from("/tmp/x"));
        assert!(!saved.is_unsaved() && saved.dir() == Some(Path::new("/tmp/x")));
    }
}
