//! What the project has saved and whether it differs: the open folder, the saved
//! revision, the dirty flag and the quit/new-after-save questions. Written by
//! `app_project_io.rs`, the edit paths that mark it dirty and `update`'s dirty check.
//!
//! Three homes: `Unsaved` (a hidden working folder), `Saved` (the user's folder) and `Package`
//! (the user's `.slimphonic` file, worked on in a folder beside it). `home.dir()` is always the
//! folder the files go in; `known_path()` is the path the user knows. The one saved baseline the
//! title's asterisk and the quit / New / Open questions read is `SaveState::kept_baseline`.

use std::path::{Path, PathBuf};

/// Where the project lives. A never-saved project has a hidden folder under the state
/// directory (`settings::unsaved_root`): chosen at start, created on disk by the first write
/// into it, deleted by Save As, Quit without saving or New's Continue without saving, left by
/// a crash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectHome {
    Unsaved(PathBuf),
    Saved(PathBuf),
    /// A package file and the working folder the app writes in: autosaves go to the working
    /// folder, every user Save packs it into the package. The working folder is deleted when the
    /// song is left with the package up to date, or after "Quit without saving" or "Continue without
    /// saving" (`package_open.rs`).
    Package {
        package: PathBuf,
        working: PathBuf,
    },
}

/// How a Save As writes the song.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum SaveFormat {
    Folder,
    #[default]
    Package,
}

impl ProjectHome {
    /// What Save As offers first: a folder song stays one, any other is a package.
    pub(crate) fn save_format(&self) -> SaveFormat {
        match self {
            ProjectHome::Saved(_) => SaveFormat::Folder,
            _ => SaveFormat::Package,
        }
    }

    /// A fresh hidden folder for a new session (not created until something is written).
    pub(crate) fn new_unsaved() -> Self {
        // A second folder in the same second (File > New, or a test's second app) must not
        // share the first's.
        static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let session = match n {
            0 => std::process::id().to_string(),
            n => format!("{}.{n}", std::process::id()),
        };
        let name = crate::settings::unsaved_folder_name(
            crate::platform::stdout::local_time(std::time::SystemTime::now()),
            &session,
        );
        let root = crate::settings::unsaved_root().unwrap_or_else(std::env::temp_dir);
        ProjectHome::Unsaved(root.join(name))
    }

    /// The home of a folder being opened: one under the hidden root stays hidden, so Save As
    /// still moves it and Open Recent does not list it twice.
    pub(crate) fn for_opened(dir: PathBuf) -> Self {
        if Self::is_hidden_dir(&dir) {
            ProjectHome::Unsaved(dir)
        } else {
            ProjectHome::Saved(dir)
        }
    }

    /// Whether `dir` is a folder under the hidden root of never-saved songs.
    pub(crate) fn is_hidden_dir(dir: &Path) -> bool {
        crate::settings::unsaved_root().is_some_and(|root| dir.parent() == Some(&root))
    }

    /// The folder the project's files go in: the user's, the hidden one or a package's
    /// working folder.
    pub(crate) fn dir(&self) -> &Path {
        match self {
            ProjectHome::Unsaved(dir) | ProjectHome::Saved(dir) => dir,
            ProjectHome::Package { working, .. } => working,
        }
    }

    /// The path the user knows the song by: the package file for a package, the folder
    /// otherwise (the hidden one for an unsaved song). The title's name, the recent list, the
    /// session marker's label and the per-machine folder's key all use this, never `dir()`.
    pub(crate) fn known_path(&self) -> &Path {
        match self {
            ProjectHome::Package { package, .. } => package,
            other => other.dir(),
        }
    }

    /// The folder the user has saved to (a package's working folder counts); `None` for the
    /// hidden one, which is not theirs to browse or export to.
    pub(crate) fn saved(&self) -> Option<&Path> {
        match self {
            ProjectHome::Unsaved(_) => None,
            ProjectHome::Saved(dir) => Some(dir),
            ProjectHome::Package { working, .. } => Some(working),
        }
    }

    /// The package file, for a package home.
    pub(crate) fn package(&self) -> Option<&Path> {
        match self {
            ProjectHome::Package { package, .. } => Some(package),
            _ => None,
        }
    }

    pub(crate) fn is_unsaved(&self) -> bool {
        matches!(self, ProjectHome::Unsaved(_))
    }
}

pub(crate) struct SaveState {
    /// The open project folder, or the hidden `Unsaved` one.
    pub(crate) home: ProjectHome,
    /// What the Save As a leave question opened does once it saves (`NewProject` or `Quit`);
    /// dropped when the picker is cancelled or the save fails.
    pub(crate) after_save_as: Option<crate::app_state::AfterSave>,
    /// One-shot: the next Manual save keeps the version it writes under this name
    /// (`version_after_write`).
    pub(crate) keep_next_version: Option<String>,
    /// Why that keep failed, for the save's Status line (`post_saved`).
    pub(crate) keep_error: Option<String>,
    /// The user chose to quit: the next close goes through unasked.
    pub(crate) quit_allowed: bool,
    /// `ui_time` of the last dirty-flag recomputation — see `update`.
    pub(crate) last_dirty_check: f64,
    /// `ui_time` of the last Full or Manual save that wrote everything: a lock rests only
    /// once such a save holds its piece's last edit (`rest_pieces`); `saved_pair` is its change pair.
    pub(crate) saved_at: f64,
    pub(crate) saved_pair: Option<super::ChangePair>,
    pub(crate) dirty: bool,
    /// The hidden folder a shipped song was opened into and its change pair then
    /// (`is_untouched`). Naming the folder, it never speaks for a song opened or started later.
    pub(crate) untouched: Option<(PathBuf, super::ChangePair)>,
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
    /// The user answered "Quit without saving" or "Continue without saving" to the question
    /// that leaves the song: the next leave
    /// (quit, New, Open) deletes a package's working folder though the package is behind it.
    pub(crate) dont_save: bool,
    /// The change pair the package file last held (a Package home's baseline): set only by a
    /// successful pack, an open or New, never by an autosave of the working folder.
    last_packed: Option<super::ChangePair>,
    /// The session marker file and the reopen-after-a-crash bookkeeping.
    pub(crate) marker: super::SessionMarkerState,
    /// The project was opened with `--safe-mode`: its plugins load as kept-but-missing slots
    /// until the next Open, New or Save As.
    pub(crate) safe_mode: bool,
    /// Plugins kept unloaded by the open in safe mode, for the Status line.
    pub(crate) safe_mode_kept: usize,
    /// Whether a Save copies outside samples in (`song.json`'s `samples_choice`).
    pub(crate) samples: crate::project::SamplesChoice,
    /// The SoundFonts, by fingerprint, a Collect copies whatever their size (`song.json`'s
    /// `collect_anyway`, kept with the song).
    pub(crate) collect_anyway: std::collections::BTreeSet<String>,
    /// Sample files the last user's Save left outside the project (the Status line's count).
    pub(crate) left_outside: usize,
    /// A plugin state named a file still in project staging at the last Full or Manual write
    /// (a Drum Kit pad's sample): the song is unsaved until a user Save collects it.
    pub(crate) states_in_staging: bool,
    /// The open song's id (`song.json`): kept by Save, read on open, new for a new song and
    /// for a Save As into another folder.
    pub(crate) project_id: u64,
    /// Who else has this song open (`project/presence.rs`): this window's people file, its
    /// schedule and what it has seen of the others' files.
    pub(crate) presence: crate::project::presence::Watch,
    /// Set while another session has the song open: nothing is written into its folder.
    pub(crate) read_only: Option<crate::project::presence::Seen>,
    /// Which pieces of the song changed since the last look (`app_pieces_watch.rs`).
    pub(crate) pieces: crate::collab::piece_watch::PieceWatch,
    /// The pieces this window holds (`app_locks.rs`).
    pub(crate) locks: crate::collab::locks::MyLocks,
    /// The worker that reads the song folder for the writing window (`collab/folder_worker.rs`).
    pub(crate) folder: crate::collab::folder_worker::FolderWatch,
    /// Without an audio engine (never made later) the open Master's effects and its off flag
    /// are kept as read, so a save writes them back.
    pub(crate) unloaded_master: (Vec<crate::project::EffectSlotData>, bool),
}

impl SaveState {
    pub(crate) fn new() -> Self {
        Self {
            home: ProjectHome::new_unsaved(),
            after_save_as: None,
            keep_next_version: None,
            keep_error: None,
            quit_allowed: false,
            last_dirty_check: f64::NEG_INFINITY,
            saved_at: f64::NEG_INFINITY,
            saved_pair: None,
            dirty: false,
            untouched: None,
            sent_window_title: String::new(),
            parked_samples: Vec::new(),
            autosave: super::AutosaveState::default(),
            dont_save: false,
            last_packed: None,
            marker: super::SessionMarkerState::default(),
            safe_mode: false,
            safe_mode_kept: 0,
            samples: crate::settings::load_samples_choice(),
            collect_anyway: Default::default(),
            left_outside: 0,
            states_in_staging: false,
            project_id: super::id_counters::new_project_id(),
            presence: Default::default(),
            read_only: None,
            pieces: Default::default(),
            locks: Default::default(),
            folder: Default::default(),
            unloaded_master: Default::default(),
        }
    }

    /// What the song looked like when it was last kept where the user keeps it: the last
    /// written pair for a folder, the last packed one for a package. The one baseline the
    /// title's asterisk and the quit / New / Open questions read.
    pub(crate) fn kept_baseline(&self) -> Option<super::ChangePair> {
        match self.home {
            ProjectHome::Package { .. } => self.last_packed,
            _ => self.autosave.last_full,
        }
    }

    /// The package was written with the song as `pair`.
    pub(crate) fn mark_packed(&mut self, pair: super::ChangePair) {
        self.last_packed = Some(pair);
    }

    /// The package does not hold the song as it is now (a working folder continued after a
    /// session that did not close): a pair no edit revision reaches, so the song reads changed.
    pub(crate) fn mark_package_behind(&mut self) {
        self.last_packed = Some((u64::MAX, 0));
    }

    /// New or Open: nothing is kept yet, the next pass sets the baseline.
    pub(crate) fn clear_baseline(&mut self) {
        self.autosave.last_full = None;
        self.last_packed = None;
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

    #[test]
    fn a_package_home_works_in_its_folder_and_is_known_by_its_package() {
        let home = ProjectHome::Package {
            package: PathBuf::from("/tmp/s.slimphonic"),
            working: PathBuf::from("/tmp/s_20261204.slimphonic-open"),
        };
        assert_eq!(home.dir(), Path::new("/tmp/s_20261204.slimphonic-open"));
        assert_eq!(home.saved(), Some(home.dir()));
        assert_eq!(home.known_path(), Path::new("/tmp/s.slimphonic"));
        assert_eq!(home.package(), Some(Path::new("/tmp/s.slimphonic")));
        assert!(!home.is_unsaved());
    }
}
