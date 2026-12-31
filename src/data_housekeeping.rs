//! What the app tidies in its own data folder (`settings::data_dir()`) when it closes. It
//! deletes only what it can name: folders an older version created and no code uses any more,
//! and staged downloads that are old and used by no project.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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

/// The regular files under `staging` (never through a symlink) not modified for
/// `settings::UNSAVED_KEEP_DAYS`; a file whose time is unreadable or in the future is not one.
pub(crate) fn old_staged_files(staging: &Path, now: SystemTime) -> Vec<PathBuf> {
    let limit = Duration::from_secs(crate::settings::UNSAVED_KEEP_DAYS * 86_400);
    let mut found = Vec::new();
    let mut folders = vec![staging.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age > limit);
                if old {
                    found.push(entry.path());
                }
            }
        }
    }
    found.sort();
    found
}

/// Removes the files `old_staged_files` finds under `staging` that are not in `used`
/// (canonical paths), then the empty subfolders; `staging` itself stays. A file whose real
/// path leaves `staging` is skipped; one that cannot be removed stays. Returns the files that
/// went.
pub(crate) fn prune_staged_downloads(
    staging: &Path,
    used: &HashSet<PathBuf>,
    now: SystemTime,
) -> Vec<PathBuf> {
    let Ok(root) = crate::platform::fs::canonicalize(staging) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for file in old_staged_files(staging, now) {
        let Ok(real) = crate::platform::fs::canonicalize(&file) else {
            continue;
        };
        if real.starts_with(&root) && !used.contains(&real) && std::fs::remove_file(&file).is_ok() {
            removed.push(file);
        }
    }
    remove_empty_subfolders(&root);
    removed
}

/// Removes every folder under `folder` that holds nothing (after its own subfolders went).
fn remove_empty_subfolders(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_subfolders(&entry.path());
            // `remove_dir` refuses a folder with anything in it.
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

/// Which of `candidates` (canonical paths) an unsaved project's hidden folder under `root`, or
/// a version in one, names. `Err` when `root` or any of them cannot be read: what such a
/// folder names is then unknown.
pub(crate) fn named_by_unsaved_projects(
    root: &Path,
    candidates: &[PathBuf],
) -> Result<HashSet<PathBuf>, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(format!("{}: {e}", root.display())),
    };
    let mut unnamed = candidates.to_vec();
    for entry in entries {
        let folder = entry.map_err(|e| e.to_string())?.path();
        let unreadable = |()| format!("{} could not be read", folder.display());
        // A folder without a project file is not a project yet (the first save writes it last).
        if crate::project::pieces::is_project_dir(&folder) {
            unnamed = crate::app_versions::without_files_named_in(&folder, &folder, unnamed)
                .map_err(unreadable)?;
        }
        unnamed = crate::app_versions::without_files_versions_name(&folder, unnamed, |_| true)
            .map_err(|v| format!("{} (version {v}) could not be read", folder.display()))?;
    }
    Ok(candidates
        .iter()
        .filter(|c| !unnamed.contains(c))
        .cloned()
        .collect())
}

impl SlimphonicApp {
    /// From `on_exit`, which only the process that owns the window reaches (the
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
        self.prune_staged_downloads_on_exit();
    }

    /// Old staged downloads that the open project, its versions and every unsaved project's
    /// hidden folder do not name. If any of those cannot be read, nothing is pruned.
    pub(crate) fn prune_staged_downloads_on_exit(&self) {
        let staging = self.online().project_staging.clone();
        let now = SystemTime::now();
        // Nothing old, nothing to ask the plugins about.
        let canonical = |f: PathBuf| crate::platform::fs::canonicalize(&f).ok();
        let mut old: Vec<PathBuf> = old_staged_files(&staging, now)
            .into_iter()
            .filter_map(canonical)
            .collect();
        if old.is_empty() {
            return;
        }
        // Every `.sfz` is asked about too, whatever its age (all are old seen from far enough
        // ahead): one edited lately still needs its old sounds.
        let ahead = now + std::time::Duration::from_secs(u32::MAX.into());
        let instruments = old_staged_files(&staging, ahead)
            .into_iter()
            .filter(|f| crate::file_kind::is_sound_font(f))
            .filter_map(canonical);
        old.extend(instruments);
        old.sort();
        old.dedup();
        let dir = self.save.home.dir();
        let open = self.files_in_use(dir, &old);
        let unused: Vec<PathBuf> = old.iter().filter(|f| !open.contains(*f)).cloned().collect();
        let unused = match crate::app_versions::without_files_versions_name(dir, unused, |_| true) {
            Ok(unused) => unused,
            Err(version) => {
                eprintln!("[housekeeping] staged downloads kept: version {version} unreadable");
                return;
            }
        };
        let root = crate::settings::unsaved_root();
        let named = match root
            .as_deref()
            .map(|r| named_by_unsaved_projects(r, &unused))
        {
            Some(Err(why)) => {
                eprintln!("[housekeeping] staged downloads kept: {why}");
                return;
            }
            Some(Ok(named)) => named,
            None => HashSet::new(),
        };
        let mut used: HashSet<PathBuf> = old
            .into_iter()
            .filter(|f| !unused.contains(f) || named.contains(f))
            .collect();
        // A version or an unsaved song names only the `.sfz`; its sounds are as used.
        let needed: Vec<PathBuf> = (used.iter())
            .filter(|f| crate::file_kind::is_sound_font(f))
            .flat_map(|f| crate::soundfont_item::files_of(f))
            .collect();
        used.extend(needed);
        let removed = prune_staged_downloads(&staging, &used, now);
        if !removed.is_empty() {
            eprintln!(
                "[housekeeping] removed {} staged download(s) unused for over {} days",
                removed.len(),
                crate::settings::UNSAVED_KEEP_DAYS
            );
        }
    }
}
