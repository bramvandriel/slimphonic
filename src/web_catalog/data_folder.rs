//! A vendor data folder (`~/.u-he/<Name>`) beside an installed plugin: where it goes, how it
//! is placed and updated, and what an uninstall may remove from it. The rule throughout: the
//! user's files in it are theirs. An install lists every file it placed (`Record::
//! data_files`, with its hash), an update replaces only those, and an uninstall removes only
//! those that are unchanged, then the folders that leaves empty. A marker file
//! (`DATA_MARKER`) tells a folder of ours that no record covers from one we must not touch.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::download;
use super::install::{
    copy_tree, remove_path, temp_sibling, DataFile, InstallError, Placement, PlannedInstall, Record,
};
use super::manifest::InstallTo;

/// The folder a data-folder target places into: `~/.u-he`, or for `XdgData` the data home
/// (`$XDG_DATA_HOME`, else `~/.local/share`), to which the entry adds its `under` folder.
pub(crate) fn data_root(to: InstallTo) -> Result<PathBuf, String> {
    match to {
        InstallTo::UHeData => Ok(plugin_home(passwd_home(), dirs::home_dir())
            .ok_or("no home directory found")?
            .join(".u-he")),
        InstallTo::XdgData => dirs::data_dir().ok_or_else(|| "no data folder found".into()),
        other => Err(format!("{other:?} is not a data-folder target")),
    }
}

/// Every folder a data folder of this catalogue may sit directly inside: `~/.u-he`, and
/// `<data home>/<under>` for each `XdgData` entry. An uninstall and the start-up sweeps touch
/// data folders only there.
pub(crate) fn data_roots(catalog: &super::manifest::Catalog) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = data_root(InstallTo::UHeData).into_iter().collect();
    let xdg = data_root(InstallTo::XdgData).ok();
    for entry in &catalog.plugins {
        for install in entry.install.values() {
            let Some(data) = &install.data else { continue };
            if let (InstallTo::XdgData, Some(under), Some(xdg)) =
                (data.install_to, &data.under, &xdg)
            {
                let root = xdg.join(under);
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
    }
    roots
}

/// The home a u-he plugin looks in: its library resolves `~/.u-he` through the passwd entry,
/// whatever `$HOME` says, so the data goes there too. `$HOME` only when there is no entry.
pub(crate) fn plugin_home(passwd: Option<PathBuf>, env_home: Option<PathBuf>) -> Option<PathBuf> {
    passwd.filter(|p| p.is_absolute()).or(env_home)
}

/// This user's home directory from the passwd entry (`getpwuid_r`), not `$HOME`.
pub(crate) fn passwd_home() -> Option<PathBuf> {
    let mut buf = vec![0u8; 4096];
    loop {
        // SAFETY: `passwd` is plain data the call fills; `buf` outlives every pointer into it.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: on success `pw_dir` points at a NUL-terminated string inside `buf`.
        let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }.to_bytes();
        return (!dir.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(dir)));
    }
}

/// The data files an earlier install placed stay listed (this install's copy of a path wins),
/// so an uninstall still removes a factory file a newer version no longer ships.
pub(super) fn merge_previous_data_files(
    plan: &PlannedInstall,
    mut files: Vec<DataFile>,
) -> Vec<DataFile> {
    if let Some(previous) = plan.previous.as_ref().and_then(|r| r.data_files.as_ref()) {
        for old in previous {
            if !files.iter().any(|f| f.path == old.path) {
                files.push(old.clone());
            }
        }
    }
    files
}

/// Did an earlier install of this entry place the data folder `path`?
fn recorded_data(plan: &PlannedInstall, path: &Path) -> bool {
    plan.previous
        .as_ref()
        .is_some_and(|r| r.data_dirs.iter().any(|d| d == path))
}

/// A file Slimphonic keeps inside a data folder it placed while no record covers that folder:
/// during a first install (until the app has saved the record), and after an uninstall that
/// left the user's own files behind. It is how a folder of ours is told apart from one the
/// vendor's installer or the user made, which is never replaced.
pub(crate) const DATA_MARKER: &str = ".slimphonic-install.json";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub(crate) enum DataMarker {
    /// Placed by an install in process `pid` that has not been recorded yet. Once that
    /// process is gone the folder is an orphan, removed whole: nothing of the user's can be in
    /// a folder no finished install ever offered them.
    Installing { catalog_id: String, pid: u32 },
    /// Uninstalled; what is left is the user's. A reinstall of `catalog_id` merges into it
    /// and keeps every file it finds there that differs from the download's (`files_listed`
    /// false: the uninstall knew no file list and removed nothing, so a reinstall replaces
    /// files as an update did before lists existed).
    Kept {
        catalog_id: String,
        files_listed: bool,
    },
}

/// The marker in `dir`, if it holds a readable one (a regular file, never a link).
pub(crate) fn read_marker(dir: &Path) -> Option<DataMarker> {
    let path = dir.join(DATA_MARKER);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()
}

/// Writes the marker through a temporary sibling and a rename, so a link at its name is
/// replaced, never followed.
pub(super) fn write_marker(dir: &Path, marker: &DataMarker) -> std::io::Result<()> {
    let path = dir.join(DATA_MARKER);
    let tmp = temp_sibling(&path);
    let text = serde_json::to_string(marker).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn remove_marker(dir: &Path) {
    let path = dir.join(DATA_MARKER);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_dir()) {
        let _ = std::fs::remove_file(path);
    }
}

/// The app saved `record`: the markers in its data folders are no longer needed.
pub(crate) fn record_saved(record: &Record) {
    for dir in &record.data_dirs {
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            remove_marker(dir);
        }
    }
}

fn process_alive(pid: u32) -> bool {
    pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists()
}

/// At launch: removes each data folder under `root` that an install left unrecorded when its
/// process died (an `Installing` marker whose process is gone), and the leftover marker of a
/// folder a record covers. Folders without a marker, and links, are never touched.
pub(crate) fn sweep_orphaned_data(root: &Path, recorded: &[PathBuf]) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = entry.path();
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if recorded.contains(&dir) {
            remove_marker(&dir);
            continue;
        }
        if let Some(DataMarker::Installing { pid, .. }) = read_marker(&dir) {
            if !process_alive(pid) {
                let _ = remove_path(&dir);
            }
        }
    }
}

/// Which files already in a data folder an install may overwrite with the download's copy.
enum Replace {
    /// Every one: an update of a record that listed no files, as updates always did.
    All,
    /// These paths (relative to the folder), the files an earlier install placed. Any other
    /// file is the user's, kept, and the download's copy of it skipped.
    Listed(std::collections::HashSet<PathBuf>),
}

impl Replace {
    fn allows(&self, rel: &Path) -> bool {
        match self {
            Replace::All => true,
            Replace::Listed(paths) => paths.contains(rel),
        }
    }
}

/// What `place_data` did.
pub(super) struct PlacedData {
    pub(super) dir: PathBuf,
    /// The folder did not exist before (or was an orphan): it goes again if the install fails.
    pub(super) created: bool,
    /// The files now in the folder as the download shipped them.
    pub(super) files: Vec<DataFile>,
}

/// Puts the data folder in place. New: copied beside it, marked `Installing` and renamed in.
/// Already there from this entry's own earlier install, or kept by its uninstall: merged file
/// by file, so what the plugin or the user wrote there stays. An orphan of an install that
/// died is replaced. Already there otherwise (the vendor's own installer, or another copy):
/// refused, never replaced.
pub(super) fn place_data(plan: &PlannedInstall, p: &Placement) -> Result<PlacedData, InstallError> {
    if std::fs::symlink_metadata(p.from.join(DATA_MARKER)).is_ok() {
        return Err(InstallError::Failed(format!(
            "the download's data folder holds a file named {DATA_MARKER}"
        )));
    }
    let name = p.to.file_name().map(PathBuf::from).unwrap_or_default();
    let mut replace = None;
    if let Ok(meta) = std::fs::symlink_metadata(&p.to) {
        if recorded_data(plan, &p.to) {
            if !meta.is_dir() {
                return Err(InstallError::Failed(format!(
                    "{} is not a folder; remove it first",
                    p.to.display()
                )));
            }
            replace = Some(
                match plan.previous.as_ref().and_then(|r| r.data_files.as_ref()) {
                    None => Replace::All,
                    Some(files) => Replace::Listed(
                        files
                            .iter()
                            .filter_map(|f| f.path.strip_prefix(&name).ok())
                            .map(Path::to_path_buf)
                            .collect(),
                    ),
                },
            );
        } else {
            let ours = |id: &str| id == plan.entry.catalog_id;
            match meta.is_dir().then(|| read_marker(&p.to)).flatten() {
                Some(DataMarker::Installing { catalog_id, pid })
                    if ours(&catalog_id) && !process_alive(pid) =>
                {
                    remove_path(&p.to).map_err(|e| format!("{}: {e}", p.to.display()))?;
                }
                Some(DataMarker::Kept {
                    catalog_id,
                    files_listed,
                }) if ours(&catalog_id) => {
                    replace = Some(if files_listed {
                        Replace::Listed(Default::default())
                    } else {
                        Replace::All
                    });
                }
                _ => {
                    return Err(InstallError::Failed(format!(
                        "{} already exists and was not installed by Slimphonic (the vendor's \
                         own installer?); remove it first",
                        p.to.display()
                    )))
                }
            }
        }
    }
    if let Some(parent) = p.to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let fail = |e: std::io::Error| InstallError::Failed(format!("{}: {e}", p.to.display()));
    let created = replace.is_none();
    let placed = match &replace {
        Some(replace) => {
            let mut placed = Vec::new();
            merge_tree(&p.from, &p.to, Path::new(""), replace, &mut placed).map_err(fail)?;
            placed
        }
        None => {
            let marker = DataMarker::Installing {
                catalog_id: plan.entry.catalog_id.clone(),
                pid: std::process::id(),
            };
            place_new_data(p, &marker).map_err(fail)?;
            let mut placed = Vec::new();
            tree_files(&p.from, Path::new(""), &mut placed).map_err(fail)?;
            placed
        }
    };
    let files = placed
        .into_iter()
        .map(|rel| {
            let sha256 = download::sha256_file(&p.from.join(&rel)).map_err(fail)?;
            Ok(DataFile {
                path: name.join(rel),
                sha256,
            })
        })
        .collect::<Result<Vec<_>, InstallError>>()?;
    Ok(PlacedData {
        dir: p.to.clone(),
        created,
        files,
    })
}

/// A new data folder: copied to a temporary sibling, marked, then renamed into place, so the
/// folder never exists without its marker.
fn place_new_data(p: &Placement, marker: &DataMarker) -> std::io::Result<()> {
    let tmp = temp_sibling(&p.to);
    let _ = remove_path(&tmp);
    let result = (|| {
        copy_tree(&p.from, &tmp)?;
        write_marker(&tmp, marker)?;
        std::fs::rename(&tmp, &p.to)
    })();
    if result.is_err() {
        let _ = remove_path(&tmp);
    }
    result
}

/// The regular files under `dir`, relative to it (`rel` is `dir`'s own relative path).
fn tree_files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let rel = rel.join(entry.file_name());
        if kind.is_dir() {
            tree_files(&entry.path(), &rel, out)?;
        } else if kind.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

/// Copies `from` into the existing folder `to` (`rel` is `to`'s path inside the data folder),
/// each file through a temporary sibling and a rename, and lists in `placed` the files that
/// now hold the download's copy. A path `replace` allows is overwritten (a link there is
/// replaced, never followed); any other file already there is the user's and stays, unless
/// it already holds the download's bytes. Files only in `to` are left alone.
fn merge_tree(
    from: &Path,
    to: &Path,
    rel: &Path,
    replace: &Replace,
    placed: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let rel = rel.join(entry.file_name());
        let kind = entry.file_type()?;
        let existing = std::fs::symlink_metadata(&target);
        if kind.is_dir() {
            match existing {
                Ok(m) if m.is_dir() => {}
                // The user's file or link where the download has a folder: theirs wins.
                Ok(_) if !matches!(replace, Replace::All) => continue,
                Ok(_) => {
                    remove_path(&target)?;
                    std::fs::create_dir(&target)?;
                }
                Err(_) => std::fs::create_dir(&target)?,
            }
            merge_tree(&entry.path(), &target, &rel, replace, placed)?;
        } else if kind.is_file() {
            if let Ok(m) = &existing {
                if !replace.allows(&rel) {
                    let same = m.is_file()
                        && download::sha256_file(&target)? == download::sha256_file(&entry.path())?;
                    if same {
                        placed.push(rel);
                    }
                    continue;
                }
                if m.is_dir() {
                    // A folder where the download had a file: only an old-style update
                    // replaced those.
                    if !matches!(replace, Replace::All) {
                        continue;
                    }
                    remove_path(&target)?;
                }
            }
            let tmp = temp_sibling(&target);
            std::fs::copy(entry.path(), &tmp)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            std::fs::rename(&tmp, &target)?;
            placed.push(rel);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptFolder {
    pub dir: PathBuf,
    /// Nothing in it was removed: the record (from an older Slimphonic) listed no files, so
    /// the download's files could not be told from the user's.
    pub untouched: bool,
}

/// A recorded data file's path: plain names only, at least a folder and a file, inside one of
/// the record's own data folders.
pub(super) fn data_file_path_ok(path: &Path, folder_names: &[&std::ffi::OsStr]) -> bool {
    let mut parts = path.components();
    let first = match parts.next() {
        Some(std::path::Component::Normal(first)) => first,
        _ => return false,
    };
    folder_names.contains(&first)
        && path.components().count() >= 2
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(n) if n != DATA_MARKER))
}

/// Removes from `dir` each of `files` (relative to it) that still holds the bytes the download
/// placed, then each folder that leaves empty, `dir` included. A file that changed is the
/// user's (or the plugin wrote it) and stays. Links are never followed: a file reached
/// through one, or that is one, is left alone. True when `dir` is gone.
pub(super) fn remove_data_files(dir: &Path, files: &[(&Path, &str)]) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(dir) {
        Err(_) => return Ok(true),
        Ok(m) if !m.is_dir() => return Ok(false),
        Ok(_) => {}
    }
    let mut folders = std::collections::BTreeSet::new();
    for &(rel, sha256) in files {
        let Some(path) = real_path_inside(dir, rel) else {
            continue;
        };
        folders.extend(
            rel.ancestors()
                .skip(1)
                .filter(|a| !a.as_os_str().is_empty()),
        );
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
            && download::sha256_file(&path)?.eq_ignore_ascii_case(sha256)
        {
            std::fs::remove_file(&path)?;
        }
    }
    // Deepest first, so a parent is tried after its children.
    let mut folders: Vec<&Path> = folders.into_iter().collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.components().count()));
    for folder in folders {
        if let Some(path) = real_path_inside(dir, folder) {
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::remove_dir(&path);
            }
        }
    }
    remove_marker(dir);
    Ok(std::fs::remove_dir(dir).is_ok())
}

/// `dir/rel`, when every folder between them is a real folder, not a link.
fn real_path_inside(dir: &Path, rel: &Path) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return None;
        };
        path.push(name);
        if parts.peek().is_some() && !std::fs::symlink_metadata(&path).ok()?.is_dir() {
            return None;
        }
    }
    Some(path)
}
