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

    /// The home of a folder being opened: one under the hidden root stays hidden, so Save As
    /// still moves it and Open Recent does not list it twice.
    pub(crate) fn for_opened(dir: PathBuf) -> Self {
        let hidden =
            crate::settings::unsaved_root().is_some_and(|root| dir.parent() == Some(&root));
        if hidden {
            ProjectHome::Unsaved(dir)
        } else {
            ProjectHome::Saved(dir)
        }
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

/// The home a Save As left, kept until a save into the new folder has succeeded: only then does a
/// hidden folder (with the takes in it) go.
pub(crate) struct LeftHome {
    pub(crate) home: ProjectHome,
    /// The song's id there, for the machine files the old folder leaves behind.
    pub(crate) project_id: u64,
}

pub(crate) struct SaveState {
    /// The open project folder, or the hidden `Unsaved` one.
    pub(crate) home: ProjectHome,
    /// The Save As the New question opened starts the new project once it saves.
    pub(crate) new_after_save: bool,
    /// The user chose to quit: the next close goes through unasked.
    pub(crate) quit_allowed: bool,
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
    /// What is on disk and when the next automatic write is due (`differs_from_saved` reads
    /// its `last_full`).
    pub(crate) autosave: super::AutosaveState,
    /// The session marker file and the reopen-after-a-crash bookkeeping.
    pub(crate) marker: super::SessionMarkerState,
    /// The project was opened with `--safe-mode`: its plugins load as kept-but-missing slots
    /// until the next Open, New or Save As.
    pub(crate) safe_mode: bool,
    /// Plugins kept unloaded by the open in safe mode, for the Status line.
    pub(crate) safe_mode_kept: usize,
    /// Whether a Save copies outside samples in (`song.json`'s `samples_choice`).
    pub(crate) samples: crate::project::SamplesChoice,
    /// Sample files the last user's Save left outside the project (the Status line's count).
    pub(crate) left_outside: usize,
    /// The open song's id (`song.json`): kept by Save, read on open, new for a new song and
    /// for a Save As into another folder.
    pub(crate) project_id: u64,
    /// The folders Save As left, until a Manual save without issues retires them: a Save As that
    /// fails half way keeps the new folder as home, and files may live only in any of these.
    pub(crate) left: Vec<LeftHome>,
}

impl SaveState {
    pub(crate) fn new() -> Self {
        Self {
            home: ProjectHome::new_unsaved(),
            new_after_save: false,
            quit_allowed: false,
            last_dirty_check: f64::NEG_INFINITY,
            dirty: false,
            sent_window_title: String::new(),
            parked_samples: Vec::new(),
            autosave: super::AutosaveState::default(),
            marker: super::SessionMarkerState::default(),
            safe_mode: false,
            safe_mode_kept: 0,
            samples: crate::settings::load_samples_choice(),
            left_outside: 0,
            project_id: super::id_counters::new_project_id(),
            left: Vec::new(),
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
