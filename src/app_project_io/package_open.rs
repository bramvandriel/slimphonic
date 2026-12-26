//! Opening and leaving a `.slimphonic` package. `open_target` decides what a path is before any
//! state changes; a package is unpacked into a working folder beside it (into `.partial` first)
//! and then opened as that folder with the Package home. The working folder is deleted when the
//! song is left with the package up to date (or after "Continue without saving") and kept after a crash, a
//! kill or a failed pack, so the next open continues in it.
//!
//! A package that ships with the app (`shipped_songs_root`) opens as a new song instead: unpacked
//! into a hidden unsaved folder, never written back.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::app_state::ProjectHome;
use crate::load_safety::LoadWarnings;
use crate::platform::fs::{canonicalize, free_bytes, rename_when_free};
use crate::project::pieces::{self, SONG_FILE, WORKING_SUFFIX};
use crate::SlimphonicApp;

use super::package::{working_serial, PackageInfo, PACKAGE_INFO_FILE};

/// What an unpack in progress is called until it is complete.
const PARTIAL_SUFFIX: &str = ".partial";

/// `package.json` is a few bytes; a bigger one is not ours.
const PACKAGE_INFO_MAX: u64 = 4096;

pub(crate) const UNFINISHED_SAVE_LINE: &str = "The last save of this package did not finish; \
     continued from the working copy, and the next Save writes the package again.";

pub(crate) const CONTINUED_LINE: &str =
    "Continued where the last session stopped; the package is saved again with the next Save.";

/// What opening a path means, decided before anything changes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OpenPlan {
    /// A song folder: opened as it is, and the home is the folder.
    Folder(PathBuf),
    /// A song folder under the hidden root of never-saved songs.
    Unsaved(PathBuf),
    /// A `.slimphonic` package file that `project_package` reads and that names a `song.json`
    /// (a working folder of an existing package lands here too).
    Package(PathBuf),
    /// Such a package among the songs that ship with the app: it opens as a new song.
    Shipped(PathBuf),
    /// Not something to open, with the reason; nothing has been touched.
    Refused(String),
}

#[cfg(test)]
thread_local! {
    /// A test's own songs root, so it need not write into the checkout.
    pub(super) static TEST_SONGS_ROOT: std::cell::RefCell<Option<PathBuf>> = Default::default();
}

/// Where the songs that come with the app are: the `demo` and `templates` folders.
fn shipped_songs_root() -> PathBuf {
    #[cfg(test)]
    if let Some(root) = TEST_SONGS_ROOT.with_borrow(Clone::clone) {
        return root;
    }
    crate::plugin_library::resources_root().join("assets/songs")
}

/// The shipped songs of one kind (`demo`, `templates`), by name; none when the folder is missing.
pub(crate) fn shipped_songs(kind: &str) -> Vec<PathBuf> {
    let mut songs: Vec<PathBuf> = std::fs::read_dir(shipped_songs_root().join(kind))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| pieces::is_package_file(path))
        .collect();
    songs.sort();
    songs
}

fn is_shipped(package: &Path) -> bool {
    match (canonicalize(package), canonicalize(shipped_songs_root())) {
        (Ok(package), Ok(root)) => package.starts_with(root),
        _ => false,
    }
}

/// The one decision of how a path opens, for the picker, Open Recent, a drop, the command line
/// and crash recovery alike. Reads at most the package's central directory.
pub(crate) fn open_target(path: &Path) -> OpenPlan {
    let shown = pieces::shown_folder_name(path);
    if path.is_file() {
        if !pieces::is_package_file(path) {
            return OpenPlan::Refused(format!(
                "\"{shown}\" is neither a project folder nor a .slimphonic package."
            ));
        }
        return match project_package::list(path) {
            Ok(entries) if entries.iter().any(|e| e.name == SONG_FILE) => {
                if is_shipped(path) {
                    OpenPlan::Shipped(path.to_path_buf())
                } else {
                    OpenPlan::Package(path.to_path_buf())
                }
            }
            Ok(_) => OpenPlan::Refused(format!("\"{shown}\" is a package without a song in it.")),
            Err(e) => OpenPlan::Refused(format!("\"{shown}\" is not a readable package: {e}.")),
        };
    }
    // The user opens a package, never its working folder as a folder project.
    if let Some(package) = pieces::package_of_working(path).filter(|p| p.is_file()) {
        // It holds a session's unsaved work: continued, never opened afresh as a shipped song.
        return match open_target(&package) {
            OpenPlan::Shipped(package) => OpenPlan::Package(package),
            plan => plan,
        };
    }
    if crate::app_state::ProjectHome::is_hidden_dir(path) {
        OpenPlan::Unsaved(path.to_path_buf())
    } else {
        OpenPlan::Folder(path.to_path_buf())
    }
}

/// The folder a package sits in (`.` for a bare file name).
fn beside(package: &Path) -> &Path {
    package
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// What is beside `package` from an earlier session: its working folders (any day) and the
/// `.partial` of an unpack that did not finish.
fn leftovers_of(package: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut workings, mut partials) = (Vec::new(), Vec::new());
    let ours = package.file_name();
    let belongs =
        |dir: &Path| pieces::package_of_working(dir).is_some_and(|p| p.file_name() == ours);
    for entry in std::fs::read_dir(beside(package))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(unfinished) = name.strip_suffix(PARTIAL_SUFFIX) {
            if belongs(&path.with_file_name(unfinished)) {
                partials.push(path);
            }
        } else if name.ends_with(WORKING_SUFFIX) && path.is_dir() && belongs(&path) {
            workings.push(path);
        }
    }
    workings.sort();
    (workings, partials)
}

/// A Save's temporary file (`<package>.<unique>.tmp`) that a crash left beside the package.
fn remove_stale_temp_files(package: &Path) {
    let Some(name) = package
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return;
    };
    let prefix = format!("{name}.");
    for entry in std::fs::read_dir(beside(package))
        .into_iter()
        .flatten()
        .flatten()
    {
        let file = entry.file_name().to_string_lossy().into_owned();
        if file.starts_with(&prefix) && file.ends_with(".tmp") && entry.path().is_file() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The serial the package file holds; 0 when it has no `package.json` (a package made by
/// another tool).
fn package_serial(package: &Path) -> Result<u64, String> {
    let bytes = project_package::read_entry(package, PACKAGE_INFO_FILE, PACKAGE_INFO_MAX)
        .map_err(|e| e.to_string())?;
    Ok(bytes
        .and_then(|b| serde_json::from_slice::<PackageInfo>(&b).ok())
        .map_or(0, |info| info.save_serial))
}

/// Whether the song in `working` is the package's, by the project id in both `song.json`.
/// An unreadable `song.json` is never taken for another song: the package's fails the open,
/// the working folder's is its own refusal.
fn same_song(working: &Path, package: &Path) -> Result<bool, String> {
    let id_of = |bytes: Option<Vec<u8>>| {
        bytes
            .and_then(|b| pieces::decode_song(&b, &mut LoadWarnings::default()))
            .map(|envelope| envelope.piece.project_id)
    };
    let shown = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let theirs = project_package::read_entry(package, SONG_FILE, pieces::MAX_PIECE_BYTES)
        .map_err(|e| e.to_string())?;
    let Some(theirs) = id_of(theirs) else {
        return Err(format!(
            "The song in \"{}\" cannot be read.",
            shown(package)
        ));
    };
    let Some(ours) = id_of(std::fs::read(working.join(SONG_FILE)).ok()) else {
        return Err(format!(
            "The working copy \"{}\" cannot be read; move the folder aside to open the package.",
            shown(working)
        ));
    };
    Ok(ours == theirs)
}

/// Reopens the open song's own folder keeping its home: a package home stays the package's
/// (and the package is behind the reopened state), any other home is the folder's.
/// One `LoadWarnings` line for each kind of entry `unpack` left out.
fn skip_warnings(report: &project_package::Report, warnings: &mut LoadWarnings) {
    use project_package::Skip;
    let mut kinds: Vec<(&'static str, usize, &str)> = Vec::new();
    for (name, why) in &report.skipped {
        let kind = match why {
            Skip::UnsafeName => "with an unsafe name",
            Skip::Symlink => "that are links",
            Skip::Encrypted => "that are encrypted",
            Skip::DuplicateIgnoringCase => "whose name repeats another's apart from case",
            Skip::UnsupportedMethod => "in a compression Slimphonic does not read",
            Skip::MacosxMetadata => "of macOS metadata",
            Skip::Corrupt(_) => "that are damaged",
        };
        match kinds.iter_mut().find(|(k, _, _)| *k == kind) {
            Some((_, count, _)) => *count += 1,
            None => kinds.push((kind, 1, name)),
        }
    }
    for (kind, count, first) in kinds {
        warnings.push(format!(
            "{count} package entr{} {kind} left out (first: {first:?})",
            if count == 1 { "y" } else { "ies" }
        ));
    }
}

/// Whether the disk at `at` holds what `package` unpacks to.
fn check_free_space(package: &Path, at: &Path) -> Result<(), String> {
    let shown = pieces::shown_folder_name(package);
    let entries = project_package::list(package).map_err(|e| e.to_string())?;
    let needed = entries
        .iter()
        .fold(0u64, |sum, e| sum.saturating_add(e.size));
    let free = free_bytes(at);
    if free < needed {
        return Err(format!(
            "There is not enough free space to open \"{shown}\": it needs {} MB and {} MB are free.",
            needed.div_ceil(1_000_000),
            free / 1_000_000
        ));
    }
    Ok(())
}

/// Unpacks `package` into a new working folder beside it: the free space is checked against
/// the entries' sizes, the files go into `<working>.partial`, and only a complete unpack is
/// renamed to the working folder. A failure leaves nothing. `replacing` is the open song's own
/// working folder to unpack afresh under the same name: it is removed only once the new
/// unpack is complete, so a failed unpack leaves it as it was.
fn unpack_beside(
    package: &Path,
    replacing: Option<PathBuf>,
    warnings: &mut LoadWarnings,
) -> Result<PathBuf, String> {
    let shown = pieces::shown_folder_name(package);
    let working = replacing
        .clone()
        .unwrap_or_else(|| pieces::working_folder_of(package, pieces::today()));
    let mut partial_name = working.file_name().unwrap_or_default().to_os_string();
    partial_name.push(PARTIAL_SUFFIX);
    let partial = working.with_file_name(partial_name);
    // Probed before the free space: a read-only disk reports none.
    std::fs::create_dir_all(&partial)
        .and_then(|()| std::fs::remove_dir(&partial))
        .map_err(|e| match e.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => format!(
                "\"{shown}\" cannot be opened where it is: copy it to a folder of your own first."
            ),
            _ => format!("\"{shown}\" could not be unpacked: {e}"),
        })?;
    check_free_space(package, beside(package))?;
    let unpacked = project_package::unpack(package, &partial)
        .map_err(|e| e.to_string())
        .and_then(|report| {
            if replacing.is_some() {
                std::fs::remove_dir_all(&working).map_err(|e| e.to_string())?;
            }
            rename_when_free(&partial, &working).map_err(|e| e.to_string())?;
            Ok(report)
        });
    match unpacked {
        Ok(report) => {
            skip_warnings(&report, warnings);
            Ok(working)
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&partial);
            Err(format!("\"{shown}\" could not be unpacked: {e}"))
        }
    }
}

/// What `apply_project` needs of a package open: the package the working folder belongs to and
/// the unpack's own warnings.
pub(super) struct PackageOpen {
    pub(super) package: PathBuf,
    pub(super) warnings: LoadWarnings,
}

impl SlimphonicApp {
    /// Opens whatever `path` is (`open_target`), replacing the open song. The "Continue without saving"
    /// answer is taken first, so a refusal never leaves it set for a later open.
    pub(crate) fn open_path(&mut self, path: PathBuf) -> Result<(), String> {
        let dont_save = std::mem::take(&mut self.save.dont_save);
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        self.leave_safe_mode();
        self.open_path_leaving(path, dont_save)
    }

    /// `open_path` without ending safe mode: the command line's own open. The song being left
    /// loses its working folder (`working_to_leave`) once the new one is open.
    pub(crate) fn open_path_keeping_safe_mode(&mut self, path: PathBuf) -> Result<(), String> {
        let dont_save = std::mem::take(&mut self.save.dont_save);
        self.open_path_leaving(path, dont_save)
    }

    fn open_path_leaving(&mut self, path: PathBuf, dont_save: bool) -> Result<(), String> {
        let leaving = self.working_to_leave_with(dont_save);
        let opened = match open_target(&path) {
            OpenPlan::Folder(dir) | OpenPlan::Unsaved(dir) => {
                self.open_project_keeping_safe_mode(dir)
            }
            OpenPlan::Package(package) => self.open_package(package, leaving.as_deref()),
            OpenPlan::Shipped(package) => self.open_shipped(&package),
            OpenPlan::Refused(reason) => Err(reason),
        };
        if opened.is_ok() {
            self.remove_working_folder(leaving);
        }
        opened
    }

    /// A shipped song opens as a new one: unpacked into a hidden unsaved folder, so Save asks
    /// for a name and the package is never written. A skipped entry or any failure removes it.
    fn open_shipped(&mut self, package: &Path) -> Result<(), String> {
        let shown = pieces::shown_folder_name(package);
        let failed = format!("\"{shown}\" could not be unpacked");
        let dir = ProjectHome::new_unsaved().dir().to_path_buf();
        let root = dir.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(root).map_err(|e| format!("{failed}: {e}"))?;
        check_free_space(package, root)?;
        // Only a folder made here is ever removed below: `create_dir` fails on one that exists.
        std::fs::create_dir(&dir).map_err(|e| format!("{failed}: {e}"))?;
        let opened = project_package::unpack(package, &dir)
            .map_err(|e| format!("{failed}: {e}"))
            .and_then(|report| {
                let mut skipped = LoadWarnings::default();
                skip_warnings(&report, &mut skipped);
                match skipped.into_status_message(&failed) {
                    Some(reason) => Err(reason),
                    None => self.open_project_in(dir.clone(), None),
                }
            });
        match opened {
            Ok(()) => {
                self.project_name = shown;
                self.save.untouched = Some((dir, self.change_pair()));
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    /// Whether the open song is a shipped one nobody changed: its hidden folder holds nothing of
    /// the user's, so leaving it asks nothing and deletes it.
    pub(crate) fn is_untouched(&self) -> bool {
        self.save.home.is_unsaved()
            && self.save.untouched.as_ref().is_some_and(|(dir, pair)| {
                dir == self.save.home.dir() && *pair == self.change_pair()
            })
    }

    /// The package's open: leftovers decided first, then unpacked if there is none, then the
    /// ordinary folder open with the Package home.
    /// A leftover that is the open song's own working folder and that leaving drops (`leaving`)
    /// is unpacked afresh into `.partial` and swapped in once complete, so the dropped edits
    /// never come back as "saved" and a failed unpack leaves the folder; one that is kept is
    /// continued like any other.
    fn open_package(&mut self, package: PathBuf, leaving: Option<&Path>) -> Result<(), String> {
        let shown = pieces::shown_folder_name(&package);
        let (workings, partials) = leftovers_of(&package);
        let mut leftover = workings.last().cloned();
        let mut unfinished_save = false;
        // `leaving` only ever names the open song's own folder.
        let replacing = leftover.take_if(|w| leaving == Some(w.as_path()));
        if let Some(working) = &leftover {
            if self.open_in_another_window(working) {
                return Err(format!(
                    "\"{shown}\" is already open in another Slimphonic window."
                ));
            }
            let folder = working.file_name().unwrap_or_default().to_string_lossy();
            let file = package.file_name().unwrap_or_default().to_string_lossy();
            if !same_song(working, &package)? {
                return Err(format!(
                    "\"{folder}\" is not a working copy of \"{file}\"; \
                     move the folder aside to open the package."
                ));
            }
            // One save ahead (or a serial the restore lost) is a save that did not finish:
            // the working folder is the only copy of the work.
            let packaged = package_serial(&package)?;
            match working_serial(working) {
                Some(w) if w == packaged => {}
                Some(w) if w == packaged + 1 => unfinished_save = true,
                None => unfinished_save = true,
                Some(_) => {
                    return Err(format!(
                        "\"{file}\" was changed since the working copy \"{folder}\" was made; \
                         move the folder \"{folder}\" aside to open the package."
                    ));
                }
            }
        }
        remove_stale_temp_files(&package);
        for partial in partials {
            let _ = std::fs::remove_dir_all(partial);
        }
        let mut warnings = LoadWarnings::default();
        let continued = leftover.is_some();
        // A replaced folder is the open song's own: a failed open of it never deletes it.
        let fresh = leftover.is_none() && replacing.is_none();
        let working = match leftover {
            Some(working) => working,
            None => unpack_beside(&package, replacing, &mut warnings)?,
        };
        let package_open = PackageOpen { package, warnings };
        match self.open_project_in(working.clone(), Some(package_open)) {
            Ok(()) => {
                if continued {
                    self.save.mark_package_behind();
                    let line = if unfinished_save {
                        UNFINISHED_SAVE_LINE
                    } else {
                        CONTINUED_LINE
                    };
                    self.status
                        .amend(|shown| match shown.strip_prefix("Project ready.") {
                            Some(rest) => format!("{line}{rest}"),
                            None => format!("{shown} {line}"),
                        });
                }
                Ok(())
            }
            Err(e) => {
                if fresh {
                    let _ = std::fs::remove_dir_all(&working);
                }
                Err(e)
            }
        }
    }

    /// The hidden folder of an untouched shipped song (`is_untouched`), else the working folder
    /// of the open package if leaving it now may delete it: the package holds
    /// what is in memory (the last pack succeeded and nothing changed since), or the user
    /// answered "Continue without saving". A crash, a kill or a failed pack never reaches this, so the folder
    /// stays for the next open to continue in. Takes that answer.
    pub(crate) fn working_to_leave(&mut self) -> Option<PathBuf> {
        let dont_save = std::mem::take(&mut self.save.dont_save);
        self.working_to_leave_with(dont_save)
    }

    fn working_to_leave_with(&self, dont_save: bool) -> Option<PathBuf> {
        if self.is_untouched() {
            return Some(self.save.home.dir().to_path_buf());
        }
        let ProjectHome::Package { working, .. } = &self.save.home else {
            return None;
        };
        (dont_save || !self.differs_from_saved()).then(|| working.clone())
    }

    /// Reopens `dir`, the folder of the open song, after the folder changed under it (Revert):
    /// a package home stays the package's and the package is now behind.
    pub(crate) fn reopen_keeping_home(&mut self, dir: PathBuf) -> Result<(), String> {
        let Some(package) = self.save.home.package().map(Path::to_path_buf) else {
            return self.open_project(dir);
        };
        if let Some(reason) = self.recording_blocks_reason() {
            return Err(reason.to_string());
        }
        self.leave_safe_mode();
        let open = PackageOpen {
            package,
            warnings: LoadWarnings::default(),
        };
        self.open_project_in(dir, Some(open))?;
        self.save.mark_package_behind();
        Ok(())
    }

    /// Deletes a working folder `working_to_leave` named, unless the open song is in it again.
    /// Frozen audio and a take still recording live in the machine folder keyed by the package,
    /// not here, and stay; so does a finished take, which waits in the machine folder's `takes/`.
    pub(crate) fn remove_working_folder(&self, working: Option<PathBuf>) {
        if let Some(working) = working.filter(|w| self.save.home.dir() != w) {
            let _ = std::fs::remove_dir_all(working);
        }
    }

    /// Leaving the song for good (quit): its working folder goes if the rule says so.
    pub(crate) fn release_working_folder(&mut self) {
        if let Some(working) = self.working_to_leave() {
            let _ = std::fs::remove_dir_all(working);
        }
    }
}
